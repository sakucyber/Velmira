//! Shared, non-blocking novel adaptation pane for desktop and Android.
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};
use eframe::egui::{self, RichText, TextureHandle};
use vm_ai::{cast::Cast, drama::DramaPlan, service::ComicService};

use crate::{audio::Clip, insights::Insights, theme};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Manga,
    Short,
    Motion,
}

impl Mode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Manga => "自动漫画",
            Self::Short => "自动短剧",
            Self::Motion => "自动漫剧",
        }
    }

    fn style(self) -> &'static str {
        match self {
            Self::Short=>"Cinematic short drama, realistic natural light, filmed actors, live-action still, no comic panels.",
            Self::Motion=>"Expressive color graphic novel, ink outlines, dramatic camera composition and consistent stylized characters.",
            Self::Manga=>"",
        }
    }
}

enum Update {
    Plan(DramaPlan, Cast),
    Frame(usize, vm_media::RgbaImage),
    Finished(Result<String, String>),
}

struct Task {
    receive: Receiver<Update>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

struct Episode {
    plan: DramaPlan,
    frames: Vec<Option<TextureHandle>>,
    files: Arc<tempfile::TempDir>,
}

impl Episode {
    fn complete(&self) -> bool {
        self.frames.iter().all(Option::is_some)
    }
    fn duration(&self, index: usize) -> Duration {
        let pcm = recording(self.files.path(), index);
        let audio = pcm.metadata().map_or(0, |m| m.len() * 1000 / 48_000);
        Duration::from_millis(audio.max(u64::from(self.plan.scenes[index].duration_secs) * 1000))
    }
}

fn recording(folder: &Path, index: usize) -> PathBuf {
    folder.join(format!("line-{index}.pcm"))
}
fn frame_path(folder: &Path, index: usize) -> PathBuf {
    folder.join(format!("frame-{index}.image"))
}

pub struct Adaptation {
    pub mode: Option<Mode>,
    root: PathBuf,
    files: Option<Arc<tempfile::TempDir>>,
    task: Option<Task>,
    episode: Option<Episode>,
    current: usize,
    start: Option<Instant>,
    // The completed PCM file length is stable throughout a shot.
    shot_duration: Duration,
    count: usize,
    status: String,
    failed: bool,
    book: String,
    episode_mode: Mode,
}

impl Adaptation {
    pub fn new(data: &Path) -> Self {
        Self {
            root: data.join("scene-preview"),
            mode: None,
            files: None,
            task: None,
            episode: None,
            current: 0,
            start: None,
            shot_duration: Duration::ZERO,
            count: 4,
            status: String::new(),
            failed: false,
            book: String::new(),
            episode_mode: Mode::Motion,
        }
    }

    pub fn open(&mut self, mode: Mode, book: &str) {
        if self.book != book || (mode != Mode::Manga && mode != self.episode_mode) {
            self.task = None;
            self.files = None;
            self.episode = None;
            self.current = 0;
            self.status.clear();
            self.start = None;
        }
        self.mode = Some(mode);
        if mode != Mode::Manga {
            self.episode_mode = mode;
        }
        self.book = book.into();
    }

    pub fn close(&mut self, cloud: &mut Insights) {
        if self.mode.take().is_some() {
            cloud.audio.stop();
            self.start = None;
            self.task = None;
        }
    }

    #[cfg(all(test, windows))]
    pub(crate) fn preview_frame(&mut self, ctx: &egui::Context) {
        let Some(file) = std::env::var_os("VELMIRA_TEST_IMAGE") else {
            return;
        };
        let image = vm_media::decode_page(&std::fs::read(file).unwrap(), 720).unwrap();
        let texture = ctx.load_texture(
            "fixture",
            egui::ColorImage::from_rgba_unmultiplied(
                [image.width as usize, image.height as usize],
                &image.pixels,
            ),
            egui::TextureOptions::LINEAR,
        );
        let scenes = ["开船吧。", "等等我！"]
            .into_iter()
            .map(|line| vm_ai::drama::DramaScene {
                title: "云港".into(),
                source_quote: line.into(),
                narration: line.into(),
                image_description: "晨光中的渡口".into(),
                duration_secs: 4,
            })
            .collect();
        self.status = "全部画面已就绪".into();
        self.episode = Some(Episode {
            plan: DramaPlan {
                title: "渡口来信".into(),
                visual_continuity: "早春".into(),
                scenes,
            },
            frames: vec![Some(texture.clone()), Some(texture)],
            files: Arc::new(tempfile::tempdir().unwrap()),
        });
    }

    pub fn busy(&self) -> bool {
        self.task.is_some()
    }

    fn launch(
        &mut self,
        ctx: &egui::Context,
        work: impl FnOnce(&dyn Fn(Update), &AtomicBool) -> Result<String, String> + Send + 'static,
    ) {
        let (send, receive) = bounded::<Update>(2);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("velmira-scenes".into())
            .spawn(move || {
                let notify = |update| publish(&send, &ctx, update);
                let result = work(&notify, &worker_cancel);
                notify(Update::Finished(result));
            }) {
            Ok(_) => {
                self.task = Some(Task { receive, cancel });
                self.failed = false;
            }
            Err(error) => {
                self.status = error.to_string();
                self.failed = true;
            }
        }
    }

    fn generate(
        &mut self,
        ctx: &egui::Context,
        service: Arc<ComicService>,
        source: String,
        cloud: &mut Insights,
    ) {
        let Ok(files) =
            std::fs::create_dir_all(&self.root).and_then(|_| tempfile::tempdir_in(&self.root))
        else {
            self.status = "无法创建预览目录，请检查可用空间。".into();
            self.failed = true;
            return;
        };
        cloud.audio.stop();
        self.start = None;
        self.episode = None;
        self.current = 0;
        let files = Arc::new(files);
        self.files = Some(Arc::clone(&files));
        let count = self.count;
        let mode = self.episode_mode;
        let cast = if cloud
            .cast
            .cards
            .iter()
            .any(|card| source.contains(&card.quote))
        {
            cloud.cast.clone()
        } else {
            Cast::default()
        };
        let need_voice = cloud.auto_voice();
        self.status = "正在准备分镜和字幕…".into();
        self.launch(ctx, move |notify, cancel| {
            let source: String = source
                .chars()
                .take(vm_ai::drama::MAX_SOURCE_CHARS)
                .collect();
            let cast = if need_voice && cast.cards.is_empty() {
                let text: String = source.chars().take(vm_ai::cast::MAX_PASSAGE).collect();
                Cast::analyze(&service, &text).unwrap_or_default()
            } else {
                cast
            };
            if cancel.load(Ordering::Acquire) {
                return Ok("已停止生成".into());
            }
            let plan = service
                .plan_drama_with_prompt(&source, count, mode.style())
                .map_err(|e| e.to_string())?;
            notify(Update::Plan(plan.clone(), cast));
            for index in 0..plan.scenes.len() {
                if cancel.load(Ordering::Acquire) {
                    return Ok("已停止生成".into());
                }
                let image = service
                    .render_drama_scene(&plan, index, mode.style())
                    .map_err(|e| format!("镜头 {} · {e}", index + 1))?;
                std::fs::write(frame_path(files.path(), index), &image.bytes)
                    .map_err(|e| e.to_string())?;
                let preview =
                    vm_media::decode_page(&image.bytes, 720).map_err(|e| e.to_string())?;
                notify(Update::Frame(index, preview));
            }
            Ok("全部画面已就绪".into())
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context, cloud: &mut Insights) {
        if !cloud.authorized() && self.task.is_some() {
            self.task = None;
            self.status = "云端授权已撤回，生成已停止。".into();
            self.start = None;
            cloud.audio.stop();
        }
        while let Some(task) = &self.task {
            match task.receive.try_recv() {
                Ok(Update::Plan(plan, mut cast)) => {
                    cloud.remember_tones(&self.book, &mut cast);
                    let Some(files) = self.files.clone() else {
                        continue;
                    };
                    let frames = vec![None; plan.scenes.len()];
                    if cloud.auto_voice() {
                        let clips = plan
                            .scenes
                            .iter()
                            .enumerate()
                            .map(|(index, scene)| Clip::Speak {
                                text: scene.narration.clone(),
                                voice: cloud
                                    .voice
                                    .select(cast.speaker(&scene.narration, &scene.source_quote)),
                                save: Some(recording(files.path(), index)),
                            })
                            .collect();
                        cloud.audio.play(ctx, &cloud.voice, clips);
                    }
                    self.status = "分镜已生成，正在绘制画面…".into();
                    self.episode = Some(Episode {
                        plan,
                        frames,
                        files,
                    });
                }
                Ok(Update::Frame(index, frame)) => {
                    if let Some(episode) = &mut self.episode {
                        episode.frames[index] = Some(ctx.load_texture(
                            format!("shot-{index}"),
                            egui::ColorImage::from_rgba_unmultiplied(
                                [frame.width as usize, frame.height as usize],
                                &frame.pixels,
                            ),
                            egui::TextureOptions::LINEAR,
                        ));
                        self.current = index;
                        self.status =
                            format!("已生成 {} / {} 个镜头", index + 1, episode.frames.len());
                    }
                }
                Ok(Update::Finished(result)) => {
                    self.failed = result.is_err();
                    self.status = result.unwrap_or_else(|e| e);
                    self.task = None;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.task = None;
                    self.failed = true;
                    self.status = "生成已中断".into();
                }
            }
        }
        if let (Some(start), Some(episode)) = (self.start, &self.episode) {
            if start.elapsed() >= self.shot_duration && !cloud.audio.busy() {
                if self.current + 1 < episode.frames.len() {
                    self.play(ctx, cloud, self.current + 1);
                } else {
                    self.start = None;
                }
            }
            // Let the renderer pace the preview alongside page transitions.
            ctx.request_repaint();
        }
    }

    fn play(&mut self, ctx: &egui::Context, cloud: &mut Insights, index: usize) {
        let Some(episode) = &self.episode else { return };
        cloud.audio.stop();
        self.shot_duration = episode.duration(index);
        self.start = Some(Instant::now());
        self.current = index;
        let file = recording(episode.files.path(), index);
        if file.is_file() {
            cloud.audio.play(ctx, &cloud.voice, vec![Clip::Saved(file)]);
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        cloud: &mut Insights,
        source: impl FnOnce() -> Option<String>,
        service: impl FnOnce() -> Result<Arc<ComicService>, String>,
    ) {
        let p = theme::palette(ui.visuals().dark_mode);
        let mode = self.episode_mode;
        let ctx = ui.ctx().clone();
        if self.busy() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(&self.status);
                if ui.button("停止生成").clicked() {
                    self.task = None;
                    cloud.audio.stop();
                    self.status = "已停止，保留已生成镜头".into();
                }
            });
        } else {
            ui.label(RichText::new(&self.status).color(if self.failed {
                p.danger
            } else {
                p.muted
            }));
        }
        if let Some(error) = &cloud.audio.error {
            ui.colored_label(p.danger, error);
        }
        let mut play = None;
        #[cfg(not(target_os = "android"))]
        let mut export = false;
        let busy = self.busy();
        if let Some(episode) = &self.episode {
            ui.strong(&episode.plan.title);
            ui.horizontal_wrapped(|ui| {
                for (index, frame) in episode.frames.iter().enumerate() {
                    let label = if frame.is_some() {
                        format!("{:02}", index + 1)
                    } else {
                        format!("·{:02}", index + 1)
                    };
                    if ui.selectable_label(index == self.current, label).clicked() {
                        self.current = index;
                        self.start = None;
                        cloud.audio.stop();
                    }
                }
            });
            let scene = &episode.plan.scenes[self.current];
            if let Some(texture) = &episode.frames[self.current] {
                let height = (ctx.screen_rect().height() * 0.49).max(110.0);
                let scale = (ui.available_width() / texture.size_vec2().x)
                    .min(height / texture.size_vec2().y);
                ui.vertical_centered(|ui| {
                    let mut image = egui::Image::new((texture.id(), texture.size_vec2() * scale));
                    if let Some(start) = self.start {
                        let elapsed = (start.elapsed().as_secs_f32()
                            / self.shot_duration.as_secs_f32())
                        .min(1.0);
                        let crop = if self.current.is_multiple_of(2) {
                            elapsed
                        } else {
                            1.0 - elapsed
                        } * 0.035;
                        image = image.uv(egui::Rect::from_min_max(
                            egui::pos2(crop, crop),
                            egui::pos2(1.0 - crop, 1.0 - crop),
                        ));
                    }
                    ui.add(image.corner_radius(8));
                });
            } else {
                ui.label(&scene.title);
                ui.weak(&scene.image_description);
            }
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(&scene.narration)
                        .strong()
                        .size(16.0)
                        .color(p.ink),
                );
                ui.weak(format!(
                    "镜头 {} · {} 秒",
                    self.current + 1,
                    scene.duration_secs
                ));
            });
            if let Some(start) = self.start {
                ui.add(egui::ProgressBar::new(
                    (start.elapsed().as_secs_f32() / self.shot_duration.as_secs_f32()).min(1.0),
                ));
            }
            ui.horizontal_wrapped(|ui| {
                if self.start.is_some() || cloud.audio.busy() {
                    if ui.button("停止播放").clicked() {
                        self.start = None;
                        cloud.audio.stop();
                    }
                } else if episode.complete() && !busy {
                    if ui.button("播放成片").clicked() {
                        play = Some(0);
                    }
                    #[cfg(not(target_os = "android"))]
                    if ui.button("导出 MP4").clicked() {
                        export = true;
                    }
                }
            });
            if episode.complete() && !busy && self.start.is_none() {
                ui.collapsing("查看完整分镜", |ui| {
                    for (n, scene) in episode.plan.scenes.iter().enumerate() {
                        ui.strong(format!("{}  {}", n + 1, scene.title));
                        ui.label(&scene.narration);
                    }
                });
            }
        }
        if let Some(index) = play {
            self.play(&ctx, cloud, index);
        }
        #[cfg(not(target_os = "android"))]
        if export {
            self.export(&ctx);
            return;
        }
        if !busy && self.start.is_none() {
            ui.separator();
            ui.label("优先使用选中文字，未选择时使用左侧当前页。");
            ui.horizontal_wrapped(|ui| {
                ui.label("镜头数");
                for n in [2, 4, 6, 8] {
                    ui.selectable_value(&mut self.count, n, n.to_string());
                }
            });
            ui.weak(if cloud.auto_voice() {
                "按角色配音 · 自动播放"
            } else {
                "字幕模式 · 可在朗读设置中开启配音"
            });
            let label = if self.episode.is_none() {
                format!("生成{}", mode.title())
            } else {
                "重新生成".into()
            };
            if ui
                .add_sized(
                    [ui.available_width(), 42.0],
                    egui::Button::new(RichText::new(label).color(p.on_accent)).fill(p.accent),
                )
                .clicked()
            {
                if !cloud.authorized() {
                    cloud.request_consent();
                    return;
                }
                match source()
                    .ok_or_else(|| "请先打开小说".to_owned())
                    .and_then(|s| service().map(|c| (s, c)))
                {
                    Ok((source, service)) => self.generate(&ctx, service, source, cloud),
                    Err(error) => {
                        self.failed = true;
                        self.status = error;
                    }
                }
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    fn export(&mut self, ctx: &egui::Context) {
        let Some(episode) = &self.episode else { return };
        let plan = episode.plan.clone();
        let files = Arc::clone(&episode.files);
        self.status = "正在导出视频…".into();
        self.launch(ctx, move |_, cancel| {
            let Some(output) = rfd::FileDialog::new()
                .set_file_name("Velmira.mp4")
                .add_filter("MP4", &["mp4"])
                .save_file()
            else {
                return Ok("已取消导出".into());
            };
            export_episode(&plan, files.path(), &output, cancel)?;
            Ok(format!("已保存到 {}", output.display()))
        });
    }
}

fn publish(send: &Sender<Update>, ctx: &egui::Context, update: Update) {
    if send.send(update).is_ok() {
        ctx.request_repaint();
    }
}

#[cfg(not(target_os = "android"))]
fn export_episode(
    plan: &DramaPlan,
    folder: &Path,
    output: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    use vm_media::drama::{export_mp4_cancellable, DramaShot};
    let mut assets = Vec::new();
    for i in 0..plan.scenes.len() {
        if cancel.load(Ordering::Acquire) {
            return Err("已取消".into());
        }
        let pcm = recording(folder, i);
        let audio = if pcm.is_file() {
            let wav = pcm.with_extension("wav");
            save_wav(&pcm, &wav).map_err(|e| e.to_string())?;
            Some(wav)
        } else {
            None
        };
        assets.push((frame_path(folder, i), audio));
    }
    let shots: Vec<_> = plan
        .scenes
        .iter()
        .zip(&assets)
        .map(|(scene, (image, audio))| DramaShot {
            image,
            subtitle: &scene.narration,
            narration: audio.as_deref(),
            duration_ms: u32::from(scene.duration_secs) * 1000,
        })
        .collect();
    export_mp4_cancellable(
        &shots,
        crate::workers::cjk_font(),
        output,
        |_, _| {},
        cancel,
    )
    .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "android"))]
fn save_wav(pcm: &Path, wav: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let mut input = std::fs::File::open(pcm)?;
    let n = u32::try_from(input.metadata()?.len()).map_err(std::io::Error::other)?;
    let mut output = std::fs::File::create(wav)?;
    output.write_all(b"RIFF")?;
    output.write_all(&(36 + n).to_le_bytes())?;
    output.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
    output.write_all(&24000u32.to_le_bytes())?;
    output.write_all(&48000u32.to_le_bytes())?;
    output.write_all(b"\x02\0\x10\0data")?;
    output.write_all(&n.to_le_bytes())?;
    std::io::copy(&mut input, &mut output)?;
    Ok(())
}

#[cfg(test)]
#[path = "adaptation/fixture.rs"]
mod fixture;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use vm_ai::drama::DramaScene;

    #[test]
    fn pcm_recording_is_accepted_by_the_video_encoder() {
        let temp = tempfile::tempdir().unwrap();
        let raw = recording(temp.path(), 0);
        let wav = raw.with_extension("wav");
        std::fs::write(&raw, vec![0; 48_000]).unwrap();
        save_wav(&raw, &wav).unwrap();
        assert_eq!(vm_media::drama::narration_duration_ms(&wav), Some(1000));
    }

    #[test]
    #[ignore = "requires VELMIRA_FFMPEG and VELMIRA_TEST_IMAGE, synthetic artwork only"]
    fn render_subtitled_episode() {
        exercise_encoder();
    }

    pub(crate) fn exercise_encoder() {
        let dir = tempfile::tempdir().unwrap();
        let text = ["云港的晨雾散了。", "小舟将信交给船长。"];
        let plan = DramaPlan {
            title: "渡口".into(),
            visual_continuity: "同一个晴朗清晨".into(),
            scenes: text
                .iter()
                .map(|&line| DramaScene {
                    title: "云港".into(),
                    source_quote: line.into(),
                    narration: line.into(),
                    image_description: "天光洒在港湾，渡船缓缓靠岸。".into(),
                    duration_secs: 4,
                })
                .collect(),
        };
        let image = PathBuf::from(std::env::var_os("VELMIRA_TEST_IMAGE").unwrap());
        for index in 0..text.len() {
            std::fs::copy(&image, frame_path(dir.path(), index)).unwrap();
            std::fs::write(recording(dir.path(), index), vec![0; 48_000]).unwrap();
        }
        let output = dir.path().join("episode.mp4");
        export_episode(&plan, dir.path(), &output, &AtomicBool::new(false)).unwrap();
        let bytes = std::fs::read(&output).unwrap();
        assert!(bytes.len() > 1000 && &bytes[4..8] == b"ftyp");
        let decoded = std::process::Command::new(std::env::var_os("VELMIRA_FFMPEG").unwrap())
            .args(["-hide_banner", "-loglevel", "error", "-threads", "1", "-i"])
            .arg(output)
            .args(["-map", "0:v", "-map", "0:a", "-f", "null", "-"])
            .status()
            .unwrap();
        assert!(decoded.success());
    }
}
