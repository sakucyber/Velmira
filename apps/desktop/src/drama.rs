use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use crossbeam_channel::{unbounded, Receiver, Sender, TryRecvError};
use eframe::egui::{self, RichText, TextureHandle};
use tempfile::TempDir;
use vm_ai::{
    drama::{
        DramaPlan, MAX_IMAGE_DESCRIPTION_CHARS, MAX_NARRATION_CHARS, MAX_SCENES, MAX_SCENE_SECONDS,
        MAX_SOURCE_CHARS, MAX_STYLE_CHARS, MIN_SCENES, MIN_SCENE_SECONDS,
    },
    pool::Capability,
    reading::synthesize_speech,
    service::ComicService,
};
use vm_media::drama::{self, DramaShot};
use zeroize::Zeroizing;

use crate::{
    model_settings::{ensure_task, SharedPool},
    theme, ui,
    workers::cjk_font,
};

struct Asset {
    path: PathBuf,
    thumbnail: vm_media::RgbaImage,
}

#[derive(Default)]
struct Shot {
    image: Option<(PathBuf, TextureHandle)>,
    audio: Option<Narration>,
}

struct Narration {
    path: PathBuf,
    duration_ms: u32,
}

struct Episode {
    plan: DramaPlan,
    source: String,
    shots: Vec<Shot>,
    files: Arc<TempDir>,
}

enum Update {
    Planned(Episode),
    Image(usize, Asset),
    Audio(usize, Narration),
    Status(String, Option<f32>),
    Exported(PathBuf),
    Done(Result<(), String>),
}

enum Action {
    Plan,
    Render(Vec<usize>),
    Narrate(VoiceSource),
    Export,
    Models,
}

enum VoiceSource {
    Wav,
    #[cfg(windows)]
    System,
    Api,
}

pub struct Studio {
    pub open: bool,
    settings: PathBuf,
    pool: Arc<SharedPool>,
    offered_source: Option<(String, String)>,
    source: String,
    source_label: String,
    count: usize,
    style: String,
    episode: Option<Episode>,
    current: usize,
    tts_endpoint: String,
    tts_key: Zeroizing<String>,
    tts_model: String,
    tts_voice: String,
    work: Option<Receiver<Update>>,
    progress: Option<f32>,
    status: String,
    failed: bool,
    exported: Option<PathBuf>,
}

impl Studio {
    pub fn new(data_dir: &Path, pool: Arc<SharedPool>) -> Self {
        Self {
            open: false,
            settings: data_dir.join("ai-model-pool.json"),
            pool,
            offered_source: None,
            source: String::new(),
            source_label: String::new(),
            count: 4,
            style: String::new(),
            episode: None,
            current: 0,
            tts_endpoint: String::new(),
            tts_key: Zeroizing::default(),
            tts_model: "gpt-4o-mini-tts".into(),
            tts_voice: "alloy".into(),
            work: None,
            progress: None,
            status: String::new(),
            failed: false,
            exported: None,
        }
    }

    pub fn offer_source(&mut self, mut label: String, text: String) {
        let text = if text.chars().take(MAX_SOURCE_CHARS + 1).count() > MAX_SOURCE_CHARS {
            label.push_str(&format!("（已截取前 {MAX_SOURCE_CHARS} 字）"));
            text.chars().take(MAX_SOURCE_CHARS).collect()
        } else {
            text
        };
        self.offered_source = None;
        if self.source.trim().is_empty() && self.work.is_none() {
            self.source = text;
            self.source_label = label;
        } else if self.source != text {
            self.offered_source = Some((label, text));
        }
    }

    pub fn show(&mut self, root: &mut egui::Ui) -> bool {
        let palette = theme::palette(root.visuals().dark_mode);
        let tokens = theme::Tokens::desktop();
        let ctx = root.ctx().clone();
        let busy = self.work.is_some();
        let page_width =
            (root.available_width().min(root.clip_rect().width()) - 42.0).clamp(1.0, 1120.0);
        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt("motion-comic-studio")
            .auto_shrink([false, false])
            .show(root, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(20, 0))
                    .show(ui, |ui| {
                        ui.set_width(page_width);
                        ui.add_space(tokens.space_lg);
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.label(
                                RichText::new("小说转漫剧")
                                    .size(32.0)
                                    .strong()
                                    .color(palette.ink),
                            );
                            ui.label(
                                RichText::new("把小说片段改编成带字幕和可选配音的竖屏短片。")
                                    .color(palette.muted),
                            );
                            ui.add_space(tokens.space_lg);

                            if busy || !self.status.is_empty() {
                                ui::card(ui, palette, tokens, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal_wrapped(|ui| {
                                        if busy && self.progress.is_none() {
                                            ui.spinner();
                                        }
                                        let color = if self.failed {
                                            palette.danger
                                        } else {
                                            palette.ink
                                        };
                                        ui.label(RichText::new(&self.status).color(color));
                                    });
                                    if let Some(progress) = self.progress {
                                        ui.add(egui::ProgressBar::new(progress).show_percentage());
                                    }
                                    if let Some(path) = &self.exported {
                                        ui.label(
                                            RichText::new(path.display().to_string())
                                                .color(palette.muted),
                                        );
                                    }
                                });
                                ui.add_space(tokens.space_md);
                            }

                            ui.add_enabled_ui(!busy, |ui| {
                                if page_width >= 790.0 {
                                    let width = (page_width * 0.34).clamp(250.0, 360.0);
                                    let remaining = page_width - width - tokens.space_md;
                                    ui.horizontal_top(|ui| {
                                        ui.spacing_mut().item_spacing.x = tokens.space_md;
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(width, 0.0),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| self.show_source(ui, palette, tokens, &mut action),
                                        );
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(remaining, 0.0),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                self.show_episode(ui, palette, tokens, &mut action);
                                            },
                                        );
                                    });
                                } else {
                                    self.show_source(ui, palette, tokens, &mut action);
                                    ui.add_space(tokens.space_md);
                                    self.show_episode(ui, palette, tokens, &mut action);
                                }
                            });
                        });
                    });
            });
        match action {
            Some(Action::Plan) => self.plan(&ctx),
            Some(Action::Render(indices)) => self.render(&ctx, indices),
            Some(Action::Narrate(source)) => self.narrate(&ctx, source),
            Some(Action::Export) => self.export(&ctx),
            Some(Action::Models) => return true,
            None => {}
        }
        false
    }

    fn show_source(
        &mut self,
        ui: &mut egui::Ui,
        palette: theme::Palette,
        tokens: theme::Tokens,
        action: &mut Option<Action>,
    ) {
        ui::card(ui, palette, tokens, |ui| {
            ui.set_min_width(ui.available_width());
            ui::section_header(ui, palette, "小说原文", None);
            if let Some(source) = &self.offered_source {
                if ui
                    .button("载入阅读器中的片段")
                    .on_hover_text(&source.0)
                    .clicked()
                {
                    if let Some((label, source)) = self.offered_source.take() {
                        self.source_label = label;
                        self.source = source;
                    }
                }
            }
            if !self.source_label.is_empty() {
                ui.weak(&self.source_label);
            }
            if ui
                .add(
                    egui::TextEdit::multiline(&mut self.source)
                        .hint_text("粘贴小说片段")
                        .desired_rows(8)
                        .char_limit(MAX_SOURCE_CHARS)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                self.source_label.clear();
            }
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!(
                    "{}/{} 字",
                    self.source.chars().count(),
                    MAX_SOURCE_CHARS
                ));
                ui.separator();
                ui.label("镜头数");
                ui.add(egui::DragValue::new(&mut self.count).range(MIN_SCENES..=MAX_SCENES));
            });
            ui.label("画风");
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.style)
                        .hint_text("默认电影感漫画，可自定义")
                        .desired_width(f32::INFINITY)
                        .char_limit(MAX_STYLE_CHARS),
                )
                .changed()
            {
                if let Some(episode) = &mut self.episode {
                    episode.shots.iter_mut().for_each(|shot| shot.image = None);
                }
                self.exported = None;
            }
            ui.add_space(tokens.space_xs);
            let title = if self.episode.is_some() {
                "重新生成分镜"
            } else {
                "生成分镜"
            };
            let ready = !self.source.trim().is_empty();
            if ui
                .add_enabled_ui(ready, |ui| ui::primary_button(ui, palette, tokens, title))
                .inner
                .on_hover_text("成功生成后替换当前分镜和镜头素材")
                .clicked()
            {
                *action = Some(Action::Plan);
            }
            if ui.button("模型池设置").clicked() {
                *action = Some(Action::Models);
            }
            self.show_speech_settings(ui);
        });
    }

    fn show_speech_settings(&mut self, ui: &mut egui::Ui) {
        ui::disclosure(ui, "配音服务", false, |ui| {
            ui.weak("可选。使用支持 audio/speech 的 OpenAI 兼容服务，或为镜头导入 WAV。");
            ui.label("API 地址");
            ui.add(
                egui::TextEdit::singleline(&mut self.tts_endpoint)
                    .hint_text("https://example.com/v1")
                    .desired_width(f32::INFINITY)
                    .char_limit(1024),
            );
            ui.label("API 密钥");
            ui.add(
                egui::TextEdit::singleline(&mut *self.tts_key)
                    .password(true)
                    .desired_width(f32::INFINITY)
                    .char_limit(1024),
            );
            ui.label("配音模型");
            ui.add(
                egui::TextEdit::singleline(&mut self.tts_model)
                    .desired_width(f32::INFINITY)
                    .char_limit(256),
            );
            ui.label("音色");
            ui.add(
                egui::TextEdit::singleline(&mut self.tts_voice)
                    .desired_width(f32::INFINITY)
                    .char_limit(256),
            );
        });
    }

    fn show_episode(
        &mut self,
        ui: &mut egui::Ui,
        palette: theme::Palette,
        tokens: theme::Tokens,
        action: &mut Option<Action>,
    ) {
        ui::card(ui, palette, tokens, |ui| {
            ui.set_min_width(ui.available_width());
            let Some(episode) = &mut self.episode else {
                ui::section_header(
                    ui,
                    palette,
                    "分镜预览",
                    Some("生成分镜后可在这里编辑旁白、设置时长并生成画面。"),
                );
                ui.add_space(tokens.space_md);
                return;
            };
            let selected = &mut self.current;
            let count = episode.plan.scenes.len();
            let duration_ms: u32 = episode
                .plan
                .scenes
                .iter()
                .zip(&episode.shots)
                .map(|(scene, shot)| {
                    let requested = u32::from(scene.duration_secs) * 1000;
                    requested.max(shot.audio.as_ref().map_or(0, |audio| audio.duration_ms))
                })
                .sum();
            let seconds = duration_ms.div_ceil(1000);
            let missing: Vec<_> = episode
                .shots
                .iter()
                .enumerate()
                .filter_map(|(i, shot)| shot.image.is_none().then_some(i))
                .collect();
            let caption = format!(
                "{count} 个镜头  ·  约 {seconds} 秒  ·  {}/{} 已出图",
                count - missing.len(),
                count
            );
            ui::section_header(ui, palette, &episode.plan.title, Some(&caption));
            ui.add_space(tokens.space_xs);
            ui.horizontal_wrapped(|ui| {
                for (index, scene) in episode.plan.scenes.iter().enumerate() {
                    let rendered = episode.shots[index].image.is_some();
                    let label = RichText::new(format!("镜头 {}", index + 1));
                    let label = if rendered {
                        label.color(palette.success)
                    } else {
                        label
                    };
                    let state = if rendered { "已出图" } else { "待出图" };
                    ui.selectable_value(selected, index, label)
                        .on_hover_text(format!("{} · {state}", scene.title));
                }
            });
            ui.separator();

            let scene = &mut episode.plan.scenes[*selected];
            let shot = &mut episode.shots[*selected];
            if let Some((_, image)) = &shot.image {
                let size = image.size_vec2();
                let scale = (ui.available_width() / size.x).min(260.0 / size.y);
                ui.vertical_centered(|ui| {
                    ui.add(
                        egui::Image::new((image.id(), size * scale))
                            .corner_radius(tokens.radius_sm),
                    );
                });
            }
            ui.label(RichText::new(&scene.title).strong().color(palette.ink));
            ui::disclosure(ui, "原文引句", false, |ui| {
                ui.weak(&scene.source_quote);
            });
            ui.label("画面描述");
            if ui
                .add(
                    egui::TextEdit::multiline(&mut scene.image_description)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .char_limit(MAX_IMAGE_DESCRIPTION_CHARS),
                )
                .changed()
            {
                shot.image = None;
                self.exported = None;
            }
            ui.label("旁白 / 字幕");
            if ui
                .add(
                    egui::TextEdit::multiline(&mut scene.narration)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .char_limit(MAX_NARRATION_CHARS),
                )
                .changed()
            {
                shot.audio = None;
                self.exported = None;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("时长");
                if ui
                    .add(
                        egui::DragValue::new(&mut scene.duration_secs)
                            .range(MIN_SCENE_SECONDS..=MAX_SCENE_SECONDS)
                            .suffix(" 秒"),
                    )
                    .changed()
                {
                    self.exported = None;
                }
                ui.separator();
                if let Some(audio) = &shot.audio {
                    ui.weak(format!(
                        "配音 {:.1} 秒",
                        f64::from(audio.duration_ms) / 1000.0
                    ));
                } else {
                    ui.weak("无配音");
                }
                if ui.button("导入 WAV").clicked() {
                    *action = Some(Action::Narrate(VoiceSource::Wav));
                }
                #[cfg(windows)]
                if ui
                    .add_enabled(
                        !scene.narration.trim().is_empty(),
                        egui::Button::new("系统配音"),
                    )
                    .on_hover_text("使用 Windows 已安装的语音包。")
                    .clicked()
                {
                    *action = Some(Action::Narrate(VoiceSource::System));
                }
                let tts_ready = !self.tts_endpoint.trim().is_empty()
                    && !self.tts_model.trim().is_empty()
                    && !self.tts_voice.trim().is_empty()
                    && !scene.narration.trim().is_empty();
                if ui
                    .add_enabled(tts_ready, egui::Button::new("API 配音"))
                    .on_disabled_hover_text("请填写左侧配音服务和本镜头的旁白。")
                    .clicked()
                {
                    *action = Some(Action::Narrate(VoiceSource::Api));
                }
                if shot.audio.is_some() && ui.button("移除配音").clicked() {
                    shot.audio = None;
                    self.exported = None;
                }
            });
            ui.add_space(tokens.space_sm);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(if shot.image.is_some() {
                        "重绘此镜头"
                    } else {
                        "生成此镜头"
                    })
                    .clicked()
                {
                    *action = Some(Action::Render(vec![*selected]));
                }
                if ui
                    .add_enabled(!missing.is_empty(), egui::Button::new("生成剩余画面"))
                    .clicked()
                {
                    *action = Some(Action::Render(missing));
                }
            });
            ui.add_space(tokens.space_sm);
            let all_ready = episode.shots.iter().all(|shot| shot.image.is_some());
            if ui
                .add_enabled_ui(all_ready, |ui| {
                    ui::primary_button(ui, palette, tokens, "导出竖屏 MP4")
                })
                .inner
                .on_disabled_hover_text("所有镜头出图后可导出。")
                .clicked()
            {
                *action = Some(Action::Export);
            }
            ui.weak("720 × 1280 · 24 fps · 导出需要 FFmpeg");
            if let Some(path) = &self.exported {
                ui.label(RichText::new("MP4 已导出").color(palette.success))
                    .on_hover_text(path.display().to_string());
            }
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Some(result) = self.work.as_ref().map(Receiver::try_recv) {
            match result {
                Ok(Update::Planned(episode)) => {
                    self.episode = Some(episode);
                    self.current = 0;
                    self.exported = None;
                    self.status = "分镜已生成。".into();
                }
                Ok(Update::Image(index, asset)) => {
                    let image = &asset.thumbnail;
                    let texture = ctx.load_texture(
                        format!("drama-shot-{index}"),
                        egui::ColorImage::from_rgba_unmultiplied(
                            [image.width as usize, image.height as usize],
                            &image.pixels,
                        ),
                        egui::TextureOptions::LINEAR,
                    );
                    if let Some(episode) = &mut self.episode {
                        episode.shots[index].image = Some((asset.path, texture));
                    }
                    self.exported = None;
                }
                Ok(Update::Audio(index, path)) => {
                    if let Some(episode) = &mut self.episode {
                        episode.shots[index].audio = Some(path);
                    }
                    self.exported = None;
                }
                Ok(Update::Exported(path)) => {
                    self.exported = Some(path);
                    self.status = "MP4 已导出。".into();
                }
                Ok(Update::Status(status, progress)) => {
                    self.status = status;
                    self.progress = progress;
                }
                Ok(Update::Done(result)) => {
                    self.work = None;
                    self.progress = None;
                    if let Err(error) = result {
                        self.fail(error);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.work = None;
                    self.progress = None;
                    self.fail("任务意外结束，可重试当前操作。".into());
                }
            }
        }
    }

    fn fail(&mut self, error: String) {
        self.failed = true;
        self.status = error;
    }

    fn spawn(
        &mut self,
        ctx: &egui::Context,
        status: &str,
        action: impl FnOnce(&Job) -> Result<(), String> + Send + 'static,
    ) {
        self.status = status.into();
        self.failed = false;
        let (sender, receiver) = unbounded();
        let job = Job {
            sender,
            context: ctx.clone(),
        };
        match std::thread::Builder::new()
            .name("velmira-drama".into())
            .spawn(move || {
                let result = action(&job);
                job.send(Update::Done(result));
            }) {
            Ok(_) => self.work = Some(receiver),
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn plan(&mut self, ctx: &egui::Context) {
        let source = self.source.trim().to_owned();
        let count = self.count;
        let pool = Arc::clone(&self.pool);
        let settings = self.settings.clone();
        self.spawn(ctx, "正在生成分镜…", move |job| {
            let service = load_service(&pool, &settings)?;
            ensure_task(&service, "planner", Capability::Chat)?;
            let base = settings.parent().unwrap_or_else(|| Path::new("."));
            let prompt = crate::plugins::Registry::load(base)?
                .prompt_for_hook(crate::plugins::HookPoint::DramaPlan);
            let plan = service
                .plan_drama_with_prompt(&source, count, &prompt)
                .map_err(|error| error.to_string())?;
            let shots = plan.scenes.iter().map(|_| Shot::default()).collect();
            let files = tempfile::tempdir().map_err(|error| error.to_string())?;
            job.send(Update::Planned(Episode {
                plan,
                source,
                shots,
                files: Arc::new(files),
            }));
            Ok(())
        });
    }

    fn render(&mut self, ctx: &egui::Context, indices: Vec<usize>) {
        let Some(episode) = &self.episode else {
            return;
        };
        let plan = episode.plan.clone();
        let source = episode.source.clone();
        let files = Arc::clone(&episode.files);
        let style = self.style.clone();
        let pool = Arc::clone(&self.pool);
        let settings = self.settings.clone();
        self.spawn(ctx, "正在准备生成画面…", move |job| {
            plan.validate(&source).map_err(|error| error.to_string())?;
            let service = load_service(&pool, &settings)?;
            ensure_task(&service, "manga_image", Capability::ImageGeneration)?;
            let count = indices.len();
            for (done, index) in indices.into_iter().enumerate() {
                job.send(Update::Status(
                    format!("正在生成镜头 {} 的画面（{}/{count}）", index + 1, done + 1),
                    Some(done as f32 / count as f32),
                ));
                let asset = service
                    .render_drama_scene(&plan, index, &style)
                    .map_err(|error| format!("镜头 {} 生成失败：{error}", index + 1))?;
                let thumbnail =
                    vm_media::decode_page(&asset.bytes, 480).map_err(|error| error.to_string())?;
                let path = save_asset(&files, asset.extension, &asset.bytes)?;
                job.send(Update::Image(index, Asset { path, thumbnail }));
            }
            job.send(Update::Status(format!("已生成 {count} 个镜头画面。"), None));
            Ok(())
        });
    }

    fn narrate(&mut self, ctx: &egui::Context, voice_source: VoiceSource) {
        let Some(episode) = &self.episode else {
            return;
        };
        let files = Arc::clone(&episode.files);
        let index = self.current;
        let line = episode.plan.scenes[index].narration.trim().to_owned();
        let endpoint = self.tts_endpoint.trim().to_owned();
        let key = self.tts_key.clone();
        let model = self.tts_model.clone();
        let voice = self.tts_voice.clone();
        self.spawn(ctx, "正在准备配音…", move |job| {
            let path = match voice_source {
                VoiceSource::Wav => {
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("WAV", &["wav"])
                        .pick_file()
                    else {
                        job.send(Update::Status("已取消导入配音。".into(), None));
                        return Ok(());
                    };
                    save_asset(&files, "wav", &read_wav(&path)?)?
                }
                #[cfg(windows)]
                VoiceSource::System => {
                    let dir =
                        tempfile::tempdir_in(files.path()).map_err(|error| error.to_string())?;
                    let path = dir.path().join("narration.wav");
                    drama::synthesize_narration(&line, &path).map_err(|error| error.to_string())?;
                    dir.keep().join("narration.wav")
                }
                VoiceSource::Api => {
                    let audio = synthesize_speech(
                        &endpoint,
                        key.to_string(),
                        &model,
                        &voice,
                        &line,
                        Duration::from_secs(45),
                    )
                    .map_err(|error| error.to_string())?;
                    save_asset(&files, "wav", &audio)?
                }
            };
            let Some(duration_ms) = drama::narration_duration_ms(&path) else {
                let _ = std::fs::remove_file(path);
                return Err("请选择时长不超过 60 秒的 PCM WAV 配音。".into());
            };
            job.send(Update::Audio(index, Narration { path, duration_ms }));
            job.send(Update::Status(
                format!("镜头 {} 的配音已就绪。", index + 1),
                None,
            ));
            Ok(())
        });
    }

    fn export(&mut self, ctx: &egui::Context) {
        let Some(episode) = &self.episode else {
            return;
        };
        let plan = episode.plan.clone();
        let source = episode.source.clone();
        let files = Arc::clone(&episode.files);
        let assets: Vec<_> = episode
            .shots
            .iter()
            .map(|shot| {
                (
                    shot.image.as_ref().map(|(path, _)| path.clone()),
                    shot.audio.as_ref().map(|audio| audio.path.clone()),
                )
            })
            .collect();
        self.spawn(ctx, "正在检查导出环境…", move |job| {
            plan.validate(&source).map_err(|error| error.to_string())?;
            if !drama::ffmpeg_available() {
                return Err(drama::DramaExportError::FfmpegUnavailable.to_string());
            }
            let shots: Vec<_> = plan
                .scenes
                .iter()
                .zip(&assets)
                .map(|(scene, (image, audio))| {
                    Ok(DramaShot {
                        image: image.as_deref().ok_or("请先生成所有镜头画面。")?,
                        subtitle: scene.narration.trim(),
                        narration: audio.as_deref(),
                        duration_ms: u32::from(scene.duration_secs) * 1000,
                    })
                })
                .collect::<Result<_, &str>>()?;
            let Some(path) = rfd::FileDialog::new()
                .add_filter("MP4", &["mp4"])
                .set_file_name("Velmira 漫剧.mp4")
                .save_file()
            else {
                job.send(Update::Status("已取消导出。".into(), None));
                return Ok(());
            };
            let path = if path.extension().is_none() {
                path.with_extension("mp4")
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
            {
                path
            } else {
                return Err("请使用 .mp4 文件名。".into());
            };
            let result = drama::export_mp4(&shots, cjk_font(), &path, |done, total| {
                let message = if done < total {
                    format!("正在编码镜头 {} / {total}", done + 1)
                } else {
                    "正在合成 MP4…".into()
                };
                job.send(Update::Status(message, Some(done as f32 / total as f32)));
            });
            drop(files);
            result.map_err(|error| error.to_string())?;
            job.send(Update::Exported(path));
            Ok(())
        });
    }
}

struct Job {
    sender: Sender<Update>,
    context: egui::Context,
}

impl Job {
    fn send(&self, update: Update) {
        let _ = self.sender.send(update);
        self.context.request_repaint();
    }
}

fn load_service(pool: &SharedPool, settings: &Path) -> Result<Arc<ComicService>, String> {
    pool.reading(settings, "", "", "")
        .map_err(|error| format!("无法使用模型池，请检查 Planner 和漫画图像任务的配置：{error}"))
}

fn save_asset(dir: &TempDir, extension: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let mut file = tempfile::Builder::new()
        .suffix(&format!(".{extension}"))
        .tempfile_in(dir.path())
        .map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    let (_, path) = file.keep().map_err(|error| error.to_string())?;
    Ok(path)
}

fn read_wav(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;

    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let mut wav = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut wav))
        .map_err(|error| error.to_string())?;
    if wav.len() as u64 > MAX_BYTES {
        return Err("配音文件须小于 16 MiB。".into());
    }
    Ok(wav)
}
