//! Per-page cloud reading. No polling loop can submit a passage without consent.
//! A single in-flight request and a small RAM cache bound work while paging.
use std::{
    collections::VecDeque,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use crossbeam_channel::{bounded, Receiver};
use eframe::egui::{self, RichText};
use serde::{Deserialize, Serialize};
use vm_ai::{
    cast::{Cast, Kind, MAX_PASSAGE},
    service::ComicService,
};
use vm_core::Loc;

use crate::{
    audio::{Audio, Clip, Voice},
    reader::Reader,
    theme,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub book: String,
    pub start: Loc,
    pub end: Option<Loc>,
}

#[derive(Clone)]
pub struct Marker {
    pub start: Loc,
    pub end: Loc,
    pub index: usize,
    pub place: bool,
}

#[derive(Default)]
pub struct Highlights {
    pub marks: Vec<Marker>,
    pub tapped: Option<usize>,
}

pub fn markers(cast: &Cast, page: &Page, paragraphs: &[String]) -> Vec<Marker> {
    let mut marks = Vec::new();
    let end = page
        .end
        .map_or(paragraphs.len(), |loc| loc.para as usize + 1);
    for (para, paragraph) in paragraphs
        .iter()
        .enumerate()
        .take(end)
        .skip(page.start.para as usize)
    {
        for (index, card) in cast.cards.iter().enumerate() {
            for name in card.names().filter(|name| !name.is_empty()) {
                for (byte, _) in paragraph.match_indices(name) {
                    let start = Loc {
                        chapter: page.start.chapter,
                        para: para as u32,
                        off: paragraph[..byte].chars().count() as u32,
                    };
                    if start < page.start || page.end.is_some_and(|last| start >= last) {
                        continue;
                    }
                    let end = Loc {
                        off: start.off + name.chars().count() as u32,
                        ..start
                    };
                    marks.push(Marker {
                        start,
                        end,
                        index,
                        place: card.kind == Kind::Place,
                    });
                    if marks.len() >= 256 {
                        return marks;
                    }
                }
            }
        }
    }
    marks.sort_by_key(|m| (m.start, std::cmp::Reverse(m.end)));
    let mut last = None;
    marks.retain(|m| {
        if last.is_some_and(|end| m.start < end) {
            return false;
        }
        last = Some(m.end);
        true
    });
    marks
}

#[derive(Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct Settings {
    approved: bool,
    analyze: bool,
    narrate: bool,
    endpoint: String,
    model: String,
    voices: String,
}

type Answer = (Page, Result<Cast, String>);

pub struct Insights {
    path: PathBuf,
    settings: Settings,
    pub voice: Voice,
    pub audio: Audio,
    pub cast: Cast,
    // Only the current book contributes to automatic voice choices.
    book_tones: VecDeque<(String, String, vm_ai::cast::Tone)>,
    composing: bool,
    pub open: bool,
    pub status: String,
    prompt: bool,
    pending: Option<(Page, Instant)>,
    current: Option<Page>,
    task: Option<Receiver<Answer>>,
    cache: VecDeque<(Page, Cast)>,
    // Opening the dock can change the page bounds. Retain the tapped card
    // while it is visible, even if the new layout no longer includes the name.
    selected: Option<vm_ai::cast::Card>,
    #[cfg(target_os = "android")]
    editing: Option<usize>,
    #[cfg(target_os = "android")]
    android: android_activity::AndroidApp,
}

impl Insights {
    pub fn new(
        data: &Path,
        #[cfg(target_os = "android")] android: android_activity::AndroidApp,
    ) -> Self {
        let path = data.join("reading-cloud.json");
        let settings: Settings = std::fs::File::open(&path)
            .ok()
            .and_then(|file| serde_json::from_reader(file.take(16 * 1024)).ok())
            .unwrap_or_default();
        let mut voice = Voice::default();
        voice.endpoint.clone_from(&settings.endpoint);
        if !settings.model.is_empty() {
            voice.model.clone_from(&settings.model);
        }
        if !settings.voices.is_empty() {
            voice.voices.clone_from(&settings.voices);
        }
        Self {
            path,
            settings,
            voice,
            audio: Audio::new(
                #[cfg(target_os = "android")]
                android.clone(),
            ),
            cast: Cast::default(),
            book_tones: VecDeque::new(),
            composing: false,
            open: false,
            status: String::new(),
            prompt: false,
            pending: None,
            current: None,
            task: None,
            cache: VecDeque::new(),
            selected: None,
            #[cfg(target_os = "android")]
            editing: None,
            #[cfg(target_os = "android")]
            android,
        }
    }

    fn speak_page(&mut self, ctx: &egui::Context) {
        if !self.auto_voice() || self.composing || self.audio.busy() {
            return;
        }
        let clips = self
            .cast
            .dialogue
            .iter()
            .map(|line| Clip::Speak {
                text: line.text.clone(),
                voice: self.voice.select(self.cast.person(&line.speaker)),
                save: None,
            })
            .collect();
        self.audio.play_page(ctx, &self.voice, clips);
    }

    pub fn remember_tones(&mut self, book: &str, cast: &mut Cast) {
        for card in cast.cards.iter_mut().filter(|c| c.kind == Kind::Person) {
            if let Some(index) = self
                .book_tones
                .iter()
                .position(|(id, name, _)| id == book && card.names().any(|n| n == name))
            {
                let (_, _, old) = self.book_tones.remove(index).unwrap();
                if old != vm_ai::cast::Tone::Neutral {
                    card.tone = old;
                }
            }
            self.book_tones
                .push_front((book.to_owned(), card.name.clone(), card.tone));
        }
        self.book_tones.truncate(256);
    }

    pub fn auto_voice(&self) -> bool {
        self.settings.approved && self.settings.narrate && self.voice.configured()
    }

    pub fn dialog_open(&self) -> bool {
        self.open || self.prompt || self.selected.is_some()
    }

    pub fn dismiss_dialog(&mut self) {
        if self.prompt {
            self.prompt = false;
        } else if self.selected.is_some() {
            self.selected = None;
        } else {
            self.open = false;
        }
    }

    pub fn request_consent(&mut self) {
        self.prompt = true;
    }

    pub fn authorized(&self) -> bool {
        self.settings.approved
    }

    fn save(&mut self) {
        if !self.voice.endpoint.trim().is_empty()
            && vm_ai::validate_endpoint(self.voice.endpoint.trim()).is_err()
        {
            // Never persist a URL containing user information, secrets or a query.
            self.settings.endpoint.clear();
        } else {
            self.settings.endpoint = self.voice.endpoint.trim().to_owned();
        }
        self.settings.model = self.voice.model.trim().to_owned();
        self.settings.voices = self.voice.voices.trim().to_owned();
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let folder = self.path.parent().unwrap();
            std::fs::create_dir_all(folder)?;
            let file = tempfile::NamedTempFile::new_in(folder)?;
            serde_json::to_writer(file.as_file(), &self.settings)?;
            file.persist(&self.path)?;
            Ok(())
        })();
        if let Err(e) = result {
            self.status = format!("保存失败 · {e}");
        }
    }

    fn reset(&mut self, reader: &mut Reader) {
        self.current = None;
        self.pending = None;
        self.cast = Cast::default();
        reader.highlights = Highlights::default();
        self.selected = None;
        self.audio.stop_page();
    }

    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        reader: &mut Reader,
        composing: bool,
        service: impl FnOnce() -> Result<Arc<ComicService>, String>,
    ) {
        self.audio.poll();
        self.composing = composing;
        if composing {
            self.audio.stop_page();
        }
        #[cfg(target_os = "android")]
        self.poll_edit(ctx);
        if let Some(index) = reader.highlights.tapped.take() {
            self.selected = self.cast.cards.get(index).cloned();
        }
        if !self.settings.approved || !self.settings.analyze || !reader.is_open() {
            if self.current.is_some() {
                self.reset(reader);
            }
            return;
        }
        let Some(page) = reader.visible_page() else {
            return;
        };
        if self.selected.is_some()
            && self.current.as_ref().is_some_and(|previous| {
                previous.book == page.book && previous.start.chapter == page.start.chapter
            })
        {
            // A narrower text area alone should never trigger a new request
            // while the user is inspecting the card.
            return;
        }
        if self.current.as_ref() != Some(&page) {
            self.reset(reader);
            self.current = Some(page.clone());
            if let Some((_, cast)) = self.cache.iter().find(|(key, _)| key == &page) {
                self.cast = cast.clone();
                reader.set_cards(&page, &self.cast);
                self.status = format!("本页已识别 {} 张卡片", self.cast.cards.len());
                self.speak_page(ctx);
            } else {
                self.pending = Some((page.clone(), Instant::now() + Duration::from_millis(650)));
                self.status = "等待页面停稳".into();
            }
        }
        if let Some(receive) = &self.task {
            match receive.try_recv() {
                Ok((key, result)) => {
                    self.task = None;
                    match result {
                        Ok(mut cast) => {
                            self.remember_tones(&key.book, &mut cast);
                            self.cache.push_front((key.clone(), cast.clone()));
                            self.cache.truncate(16);
                            if key == page {
                                self.pending = None;
                                self.status = format!("本页已识别 {} 张卡片", cast.cards.len());
                                self.cast = cast;
                                reader.set_cards(&page, &self.cast);
                                self.speak_page(ctx);
                            }
                        }
                        Err(error) if key == page => self.status = error,
                        Err(_) => {}
                    }
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.task = None;
                    self.status = "分析中断，请重试。".into();
                }
                Err(_) => return,
            }
        }
        let Some((_, due)) = &self.pending else {
            return;
        };
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            ctx.request_repaint_after(wait);
            return;
        }
        self.pending = None;
        let passage = reader.page_text(&page, MAX_PASSAGE);
        if passage.trim().is_empty() {
            self.status = "本页没有可识别的文字".into();
            return;
        }
        let service = match service() {
            Ok(s) => s,
            Err(error) => {
                self.status = error;
                return;
            }
        };
        let (send, receive) = bounded(1);
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("velmira-reading-cards".into())
            .spawn(move || {
                let result = Cast::analyze(&service, &passage).map_err(|e| e.to_string());
                let _ = send.send((page, result));
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.task = Some(receive);
                self.status = "正在识别人物与地点…".into();
            }
            Err(e) => self.status = e.to_string(),
        }
    }

    #[cfg(target_os = "android")]
    fn poll_edit(&mut self, ctx: &egui::Context) {
        let Some(index) = self.editing else { return };
        match crate::saf::take_field(&self.android) {
            Ok(None) => ctx.request_repaint_after(Duration::from_millis(80)),
            Ok(Some(value)) => {
                self.editing = None;
                if let Some(text) = value {
                    match index {
                        0 => {
                            if self.voice.endpoint != text {
                                self.voice.key.clear();
                            }
                            self.voice.endpoint = text;
                        }
                        1 => self.voice.key = zeroize::Zeroizing::new(text),
                        2 => self.voice.model = text,
                        _ => self.voice.voices = text,
                    }
                }
            }
            Err(error) => {
                self.editing = None;
                self.status = error;
            }
        }
    }

    fn voice_fields(&mut self, ui: &mut egui::Ui) {
        ui.strong("流式配音 · OpenAI 兼容");
        ui.weak("需支持 /audio/speech 和 24 kHz PCM。密钥仅保留在本次运行中。");
        #[cfg(not(target_os = "android"))]
        {
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.voice.endpoint)
                        .hint_text("https://…/v1")
                        .char_limit(1024)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                self.voice.key.clear();
            }
            ui.add(
                egui::TextEdit::singleline(&mut *self.voice.key)
                    .password(true)
                    .hint_text("API 密钥")
                    .char_limit(4096)
                    .desired_width(f32::INFINITY),
            );
            ui.label("语音模型");
            ui.add(
                egui::TextEdit::singleline(&mut self.voice.model)
                    .char_limit(256)
                    .desired_width(f32::INFINITY),
            );
            ui.label("音色依次为旁白、温暖、明亮、低沉、平静");
            ui.add(
                egui::TextEdit::singleline(&mut self.voice.voices)
                    .char_limit(1024)
                    .desired_width(f32::INFINITY),
            );
        }
        #[cfg(target_os = "android")]
        for (index, (name, value, mode)) in [
            ("服务地址", self.voice.endpoint.as_str(), 1),
            ("API 密钥", self.voice.key.as_str(), 2),
            ("语音模型", self.voice.model.as_str(), 0),
            (
                "旁白、温暖、明亮、低沉、平静",
                self.voice.voices.as_str(),
                0,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let display = if value.is_empty() {
                "未填写"
            } else if mode == 2 {
                "已设置"
            } else {
                value
            };
            if ui
                .add_sized(
                    [ui.available_width(), 40.0],
                    egui::Button::new(format!("{name} · {display}")).truncate(),
                )
                .clicked()
            {
                match crate::saf::edit_field(
                    &self.android,
                    name,
                    value,
                    mode,
                    if mode == 2 { 4096 } else { 1024 },
                ) {
                    Ok(()) => self.editing = Some(index),
                    Err(error) => self.status = error,
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, reader: &mut Reader) {
        let title = if self.prompt {
            "云端阅读授权"
        } else if let Some(card) = &self.selected {
            &card.name
        } else if self.open {
            "人物、地点与朗读"
        } else {
            return;
        };
        let nested = self.open && (self.prompt || self.selected.is_some());
        if pane_header(ui, title, if nested { "返回" } else { "关闭" }) {
            self.dismiss_dialog();
            ui.ctx().request_repaint();
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt(("reading-assistance", self.prompt, self.selected.is_some()))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                if self.prompt {
                    self.consent(ui);
                } else if self.selected.is_some() {
                    self.card(ui);
                } else {
                    self.preferences(ui, reader);
                }
            });
    }

    fn consent(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.visuals().dark_mode);
        ui.strong("允许将当前阅读片段发送到云端吗？");
        ui.label("页面停稳后，应用会把当前片段（最多 4,000 字）发送给你配置的文本服务，识别人物、地点和对话。");
        ui.label(
            "启用配音后，对话会发给语音服务。自动创作会使用所选章节或片段。服务商可能按量收费。",
        );
        ui.weak("可随时在「人物、地点与朗读」撤回授权。");
        ui.add_space(6.0);
        let size = [ui.available_width(), 42.0];
        if ui
            .add_sized(
                size,
                egui::Button::new(RichText::new("同意并开启").color(p.on_accent)).fill(p.accent),
            )
            .clicked()
        {
            self.settings.approved = true;
            self.settings.analyze = true;
            self.settings.narrate = self.voice.configured();
            self.prompt = false;
            self.save();
            ui.ctx().request_repaint();
        }
        if ui.add_sized(size, egui::Button::new("暂不开启")).clicked() {
            self.prompt = false;
            ui.ctx().request_repaint();
        }
    }

    fn preferences(&mut self, ui: &mut egui::Ui, reader: &mut Reader) {
        let p = theme::palette(ui.visuals().dark_mode);
        ui.label("开启后自动分析当前阅读片段。点按绿色人物或蓝色地名即可查看卡片。");
        ui.weak("先在「模型与连接」配置云端文本服务。");
        if !self.settings.approved {
            if ui.button("启用云端阅读").clicked() {
                self.prompt = true;
            }
        } else {
            if ui
                .checkbox(&mut self.settings.analyze, "自动标记人物和地点")
                .changed()
            {
                self.reset(reader);
                self.save();
            }
            if ui
                .checkbox(&mut self.settings.narrate, "生成对话后自动朗读")
                .changed()
            {
                if !self.settings.narrate {
                    self.audio.stop();
                } else {
                    self.speak_page(ui.ctx());
                }
                self.save();
            }
            if ui.small_button("撤回云端授权").clicked() {
                self.settings.approved = false;
                self.settings.narrate = false;
                self.settings.analyze = false;
                self.task = None;
                self.audio.stop();
                self.book_tones.clear();
                self.cache.clear();
                self.reset(reader);
                self.status.clear();
                self.save();
            }
        }
        ui.separator();
        self.voice_fields(ui);
        ui.horizontal_wrapped(|ui| {
            if ui.button("保存设置").clicked() {
                if !self.voice.endpoint.trim().is_empty()
                    && vm_ai::validate_endpoint(self.voice.endpoint.trim()).is_err()
                {
                    self.status = "请输入有效的 HTTPS 服务地址，密钥请单独填写。".into();
                    return;
                }
                let first_voice = self.settings.endpoint.is_empty() && self.voice.configured();
                if self.settings.approved && first_voice {
                    self.settings.narrate = true;
                    self.speak_page(ui.ctx());
                }
                self.status = "已保存设置".into();
                self.save();
                if !self.settings.approved {
                    self.prompt = true;
                }
            }
            if self.audio.busy() && ui.button("停止朗读").clicked() {
                self.audio.stop();
            }
            if self.settings.approved && self.voice.configured() && ui.button("试听").clicked() {
                self.audio.play(
                    ui.ctx(),
                    &self.voice,
                    vec![Clip::Speak {
                        text: "清晨，云港的第一班渡船刚刚靠岸。".into(),
                        voice: self.voice.select(None),
                        save: None,
                    }],
                );
            }
            if self.settings.approved
                && self.task.is_none()
                && reader.is_open()
                && ui.button("重新识别本页").clicked()
            {
                self.cache.clear();
                self.reset(reader);
                self.settings.analyze = true;
                self.save();
            }
        });
        ui.colored_label(p.muted, &self.status);
        if let Some(error) = &self.audio.error {
            ui.colored_label(p.danger, error);
        }
        ui.horizontal_wrapped(|ui| {
            for card in &self.cast.cards {
                if ui.button(&card.name).clicked() {
                    self.selected = Some(card.clone());
                }
            }
        });
    }

    fn card(&mut self, ui: &mut egui::Ui) {
        let Some(card) = &self.selected else {
            return;
        };
        let p = theme::palette(ui.visuals().dark_mode);
        let person = card.kind == Kind::Person;
        ui.colored_label(p.accent, if person { "人物卡" } else { "地点卡" });
        ui.add_space(4.0);
        ui.label(RichText::new(&card.description).size(16.0));
        if !card.aliases.is_empty() {
            ui.weak(format!("别称 · {}", card.aliases.join("、")));
        }
        ui.separator();
        ui.weak(format!("原文  “{}”", card.quote));
        if person && self.settings.approved && self.voice.configured() {
            let voice = self.voice.select(Some(card));
            if self.audio.busy() {
                if ui.button("停止朗读").clicked() {
                    self.audio.stop();
                }
            } else if ui.button(format!("试听 · {voice}")).clicked() {
                self.audio.play(
                    ui.ctx(),
                    &self.voice,
                    vec![Clip::Speak {
                        text: card.quote.clone(),
                        voice,
                        save: None,
                    }],
                );
            }
        }
    }
}

pub(crate) fn pane_header(ui: &mut egui::Ui, title: &str, close_label: &str) -> bool {
    let p = theme::palette(ui.visuals().dark_mode);
    let mut closed = false;
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            closed = ui
                .add_sized([60.0, 38.0], egui::Button::new(close_label))
                .clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(
                    egui::Label::new(RichText::new(title).strong().size(18.0).color(p.ink))
                        .truncate(),
                );
            });
        });
    });
    ui.separator();
    ui.add_space(6.0);
    closed
}

#[cfg(test)]
mod tests {
    use super::*;
    use vm_ai::cast::{Card, Tone};

    #[test]
    fn page_marks_track_scalars_and_disambiguate_overlaps() {
        let text = ["春天🌿叶舟在青石码头等小叶，叶舟回头。".to_owned()];
        let person = Card {
            name: "叶舟".into(),
            description: "等人".into(),
            quote: "叶舟在青石码头".into(),
            aliases: vec!["小叶".into(), "叶".into()],
            kind: Kind::Person,
            tone: Tone::Warm,
        };
        let place = Card {
            name: "青石码头".into(),
            kind: Kind::Place,
            aliases: vec![],
            description: "渡口".into(),
            quote: "青石码头".into(),
            tone: Tone::Neutral,
        };
        let cast = Cast {
            cards: vec![person, place],
            dialogue: vec![],
        };
        let page = Page {
            book: "book".into(),
            start: Loc {
                chapter: 4,
                para: 0,
                off: 2,
            },
            end: Some(Loc {
                chapter: 4,
                para: 0,
                off: 14,
            }),
        };
        let marks = markers(&cast, &page, &text);
        assert_eq!(marks.len(), 3);
        assert_eq!((marks[0].start.off, marks[0].end.off), (3, 5));
        assert!(marks[1].place);
        assert_eq!((marks[1].start.off, marks[1].end.off), (6, 10));
        assert_eq!(marks[2].index, 0);
        assert_eq!(marks[2].start.off, 11);
        let provider = Voice::default();
        assert_eq!(provider.select(Some(&cast.cards[0])), "coral");
        assert_eq!(provider.select(Some(&cast.cards[1])), "alloy");
    }

    #[test]
    fn compact_dock_returns_to_settings_without_granting_consent() {
        let folder = tempfile::tempdir().unwrap();
        let mut cloud = Insights::new(folder.path());
        cloud.open = true;
        cloud.request_consent();
        let mut reader = Reader::new(crate::workers::LayoutWorker {
            send: bounded(1).0,
            receive: bounded(1).1,
        });
        let ctx = egui::Context::default();
        let mut draw = |cloud: &mut Insights| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 360.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let width = ui.available_width();
                    cloud.show(ui, &mut reader);
                    assert!(ui.min_rect().width() <= width + 1.0);
                });
            });
        };
        draw(&mut cloud);
        cloud.dismiss_dialog();
        assert!(!cloud.authorized() && cloud.open && !cloud.prompt);
        draw(&mut cloud);
        cloud.selected = Some(Card {
            name: "渡口".into(),
            description: "早市".into(),
            quote: "在渡口相见".into(),
            aliases: vec![],
            kind: Kind::Place,
            tone: Tone::Neutral,
        });
        draw(&mut cloud);
        cloud.dismiss_dialog();
        assert!(cloud.open && cloud.selected.is_none());
        cloud.dismiss_dialog();
        assert!(!cloud.dialog_open());
        assert!(!cloud.path.exists());
    }

    #[test]
    fn consent_is_explicit_and_credentials_are_session_only() {
        let folder = tempfile::tempdir().unwrap();
        let mut cloud = Insights::new(folder.path());
        cloud.voice.endpoint = "https://example.invalid/v1".into();
        cloud.voice.key = zeroize::Zeroizing::new("session-only-value".into());
        cloud.settings.narrate = true;
        assert!(!cloud.authorized() && !cloud.auto_voice());
        cloud.request_consent();
        assert!(!cloud.auto_voice());
        cloud.settings.approved = true;
        cloud.save();
        assert!(!std::fs::read_to_string(&cloud.path)
            .unwrap()
            .contains("session-only-value"));
        let reloaded = Insights::new(folder.path());
        assert!(reloaded.authorized());
        assert!(reloaded.voice.key.is_empty());
    }
}
