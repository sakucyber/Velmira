use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
};

use crossbeam_channel::{bounded, Receiver, TryRecvError};
use eframe::egui;
use vm_ai::{
    manga::{CharacterEntry, Draft, Layout, Page, Project, VersionInfo},
    pool::Config,
    route::Strategy,
    service::{legacy_config, ChatRequest, ComicService},
    CameraAngle, DepthOfField, Framing, Storyboard,
};

use crate::{
    model_settings::{
        ensure_task, read_settings, show_status_contents, write_config, write_settings,
        ConnectionSettings, Profile, Settings, SharedPool, MAX_CONNECTIONS,
    },
    theme, ui, ImportRequest,
};

#[path = "model_editor.rs"]
mod model_editor;

const MAX_SOURCE: usize = 12_000;

enum Output {
    Project {
        pages: Vec<Page>,
        selection: Option<i64>,
        characters: Vec<CharacterEntry>,
        versions: Vec<VersionInfo>,
        character_action: bool,
        status: String,
    },
    File(PathBuf, u32),
    Preview(vm_media::RgbaImage),
    VersionPreview(vm_media::RgbaImage),
    Cancelled,
}

struct Outcome {
    service: Option<Arc<ComicService>>,
    output: Result<Output, String>,
}

enum Action {
    Open,
    Save,
    Storyboard,
    Render,
    RenderPending,
    Preview,
    Move(bool),
    Duplicate,
    Restore(u32),
    PreviewVersion(u32),
    LoadVersions,
    SaveCharacter(CharacterEntry),
    RemoveCharacter(CharacterEntry),
    ImportCharacters,
    Remove,
    Export,
}

struct Editor {
    page: Option<Page>,
    draft: Draft,
}

impl Editor {
    fn saved(page: Page) -> Self {
        Self {
            draft: page.draft.clone(),
            page: Some(page),
        }
    }

    fn unsaved(&self) -> bool {
        self.page
            .as_ref()
            .map_or(!self.draft.source.is_empty(), |page| {
                page.draft != self.draft
            })
    }
}

struct ReaderContext {
    book_id: String,
    chapter: u32,
    source: String,
}

#[derive(Clone)]
struct CharacterEditor {
    entry: CharacterEntry,
    aliases: String,
    saved: Option<(CharacterEntry, String)>,
}

impl CharacterEditor {
    fn dirty(&self) -> bool {
        match &self.saved {
            Some((entry, aliases)) => &self.entry != entry || &self.aliases != aliases,
            None => {
                !self.entry.name.trim().is_empty()
                    || !self.entry.aliases.is_empty()
                    || !self.entry.appearance.trim().is_empty()
                    || !self.entry.notes.trim().is_empty()
                    || !self.aliases.trim().is_empty()
            }
        }
    }
}

pub struct Generator {
    pub open: bool,
    settings_path: PathBuf,
    project_path: PathBuf,
    settings: Settings,
    profile: Option<Config>,
    pool: Arc<SharedPool>,
    loaded: bool,
    keys: Vec<String>,
    service: Option<Arc<ComicService>>,
    book_id: String,
    reader_chapter: u32,
    reader_source: String,
    pending_reader: Option<ReaderContext>,
    pages: Vec<Page>,
    editor: Option<Editor>,
    characters: Vec<CharacterEntry>,
    character_editor: Option<CharacterEditor>,
    confirm_remove_character: Option<i64>,
    versions: Vec<VersionInfo>,
    version_preview: Option<egui::TextureHandle>,
    confirm_restore: Option<u32>,
    preview: Option<egui::TextureHandle>,
    truncated: bool,
    reload_project: bool,
    confirm_remove: bool,
    model_editor: model_editor::ModelEditor,
    model_settings_requested: bool,
    model_test: Option<Receiver<Result<String, String>>>,
    status: String,
    result: Option<Receiver<Outcome>>,
    pause_render: Option<Arc<AtomicBool>>,
}

impl Generator {
    pub fn new(data_dir: &Path, pool: Arc<SharedPool>) -> Self {
        Self {
            open: false,
            settings_path: data_dir.join("ai-model-pool.json"),
            project_path: data_dir.join("manga-projects.db"),
            settings: Settings::default(),
            profile: None,
            pool,
            loaded: false,
            keys: vec![String::new()],
            service: None,
            book_id: String::new(),
            reader_chapter: 0,
            reader_source: String::new(),
            pending_reader: None,
            pages: Vec::new(),
            editor: None,
            characters: Vec::new(),
            character_editor: None,
            confirm_remove_character: None,
            versions: Vec::new(),
            version_preview: None,
            confirm_restore: None,
            preview: None,
            truncated: false,
            reload_project: false,
            confirm_remove: false,
            model_editor: model_editor::ModelEditor::default(),
            model_settings_requested: false,
            model_test: None,
            status: String::new(),
            result: None,
            pause_render: None,
        }
    }

    pub fn open_config(&mut self) {
        if !self.loaded {
            self.load_configuration();
        }
    }

    pub fn take_model_settings_request(&mut self) -> bool {
        std::mem::take(&mut self.model_settings_requested)
    }

    fn load_configuration(&mut self) {
        self.loaded = true;
        self.model_test = None;
        match read_settings(&self.settings_path) {
            Ok(Profile::Legacy(settings)) => {
                let old_keys = std::mem::take(&mut self.keys);
                self.keys = settings
                    .connections
                    .iter()
                    .enumerate()
                    .map(|(index, connection)| {
                        if self
                            .settings
                            .connections
                            .get(index)
                            .is_some_and(|previous| previous.endpoint == connection.endpoint)
                        {
                            old_keys.get(index).cloned().unwrap_or_default()
                        } else {
                            String::new()
                        }
                    })
                    .collect();
                self.settings = settings;
                self.profile = None;
                self.service = None;
                self.model_editor.loaded(None);
            }
            Ok(Profile::Pools(config)) => {
                let service = self.pool.configured_from_file(&self.settings_path, &config);
                self.service = service.as_ref().ok().cloned();
                self.model_editor.loaded(service.err());
                self.profile = Some(config);
            }
            Err(error) => {
                self.service = None;
                self.model_editor.load_error(error);
            }
        }
    }

    pub fn show_models(&mut self, root: &mut egui::Ui) {
        use model_editor::{ModelCommand, ModelTab};
        self.poll_model_test();
        let palette = theme::palette(root.visuals().dark_mode);
        let tokens = theme::Tokens::desktop();
        let width =
            (root.available_width().min(root.clip_rect().width()) - 42.0).clamp(1.0, 1024.0);
        let mut command = None;
        egui::ScrollArea::vertical()
            .id_salt("model-library-page")
            .auto_shrink([false, false])
            .show(root, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(20, 0))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.add_space(tokens.space_lg);
                        ui.label(
                            egui::RichText::new("模型与连接")
                                .size(30.0)
                                .strong()
                                .color(palette.ink),
                        );
                        ui.weak("配置供阅读助手、漫画和漫剧共用的模型。");
                        ui.add_space(tokens.space_sm);
                        ui.horizontal_wrapped(|ui| {
                            let previous = self.model_editor.tab;
                            for (tab, label) in [
                                (ModelTab::Setup, "服务商与模型"),
                                (ModelTab::Pools, "模型池"),
                                (ModelTab::Tasks, "任务分配"),
                                (ModelTab::Status, "运行状态"),
                                (ModelTab::Advanced, "高级配置"),
                            ] {
                                ui.selectable_value(&mut self.model_editor.tab, tab, label);
                            }
                            if previous != self.model_editor.tab
                                && self.model_editor.tab == ModelTab::Status
                            {
                                self.refresh_model_status();
                            }
                        });
                        if self.model_editor.routing_pending(self.profile.as_ref()) {
                            ui.colored_label(palette.accent, "模型池与任务分配有未应用的更改。");
                        }
                        self.model_editor.show_notice(ui, palette);
                        ui.add_space(tokens.space_sm);
                        match self.model_editor.tab {
                            ModelTab::Setup => {
                                let configured = self.profile.is_none()
                                    && self.settings.connections.iter().any(|item| {
                                        !item.endpoint.trim().is_empty()
                                            || !item.text_model.trim().is_empty()
                                            || !item.image_model.trim().is_empty()
                                    });
                                command = self.model_editor.show_setup(ui, self.profile.as_ref(), configured);
                                if self.profile.is_none() && !self.model_editor.invalid_file() {
                                    ui::disclosure(ui, "旧版连接", configured, |ui| {
                                        ui.weak("保存后会在阅读与创作工作室中生效。");
                                        self.edit_connections(ui);
                                        ui.horizontal_wrapped(|ui| {
                                            if ui.button("保存旧版连接").clicked() {
                                                command = Some(ModelCommand::SaveLegacy);
                                            }
                                            if configured && ui.button("升级为模型池").on_hover_text("保留当前连接和任务，已填写的旧版密钥继续在本次运行有效。").clicked() {
                                                command = Some(ModelCommand::UpgradeLegacy);
                                            }
                                        });
                                    });
                                }
                            }
                            ModelTab::Pools | ModelTab::Tasks => {
                                command = self.model_editor.show_routing(ui, self.profile.as_ref());
                            }
                            ModelTab::Status => {
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button("刷新状态").clicked() {
                                        self.refresh_model_status();
                                    }
                                    let busy = self.model_test.is_some();
                                    if ui.add_enabled(!busy && !self.model_editor.invalid_file(), egui::Button::new("试用文本模型"))
                                        .on_hover_text("发送一条简短测试消息，可能计入服务商用量。")
                                        .clicked()
                                    {
                                        self.start_model_test(ui.ctx());
                                    }
                                    if busy {
                                        ui.spinner();
                                    }
                                });
                                show_status_contents(ui, &self.pool);
                            }
                            ModelTab::Advanced => {
                                command = self.model_editor.show_advanced(
                                    ui,
                                    &self.settings_path,
                                    self.profile.as_ref(),
                                );
                            }
                        }
                    });
            });
        if let Some(command) = command {
            match command {
                ModelCommand::Reload => self.load_configuration(),
                ModelCommand::SaveLegacy => {
                    let result = self
                        .pool
                        .legacy(&self.settings, |index| self.keys[index].clone(), true)
                        .and_then(|service| {
                            write_settings(&self.settings_path, &self.settings)?;
                            self.service = Some(service);
                            Ok(())
                        });
                    self.model_editor.report(result, "旧版连接已保存。");
                }
                ModelCommand::Save(config, credentials) => {
                    self.apply_model_config(*config, credentials);
                }
                ModelCommand::UpgradeLegacy => {
                    let connections = self.settings.connections(|index| self.keys[index].clone());
                    let (config, credentials) = legacy_config(connections, self.settings.strategy);
                    self.apply_model_config(config, credentials);
                }
                ModelCommand::SaveKey(reference, secret) => {
                    let result =
                        self.pool
                            .save_provider_key(&self.settings_path, &reference, &secret);
                    if result.is_ok() {
                        self.model_editor.clear_key();
                        self.refresh_model_status();
                    } else {
                        self.model_editor.report(result, "");
                    }
                }
            }
        }
    }

    fn configured_service(&self) -> Result<Arc<ComicService>, String> {
        match &self.profile {
            Some(config) => self.pool.configured_from_file(&self.settings_path, config),
            None => self
                .pool
                .legacy(&self.settings, |index| self.keys[index].clone(), true),
        }
    }

    fn refresh_model_status(&mut self) {
        if self.model_editor.invalid_file() {
            return;
        }
        match self.configured_service() {
            Ok(service) => {
                self.service = Some(service);
            }
            Err(error) => {
                self.service = None;
                self.model_editor.report(Err(error), "");
            }
        }
    }

    fn start_model_test(&mut self, ctx: &egui::Context) {
        let result = self.configured_service().and_then(|service| {
            let task = text_test_task(&service).ok_or(
                "没有可用于测试的文本路由。请在「任务分配」绑定文本模型，并检查服务商密钥。",
            )?;
            let (send, receive) = bounded(1);
            let ctx = ctx.clone();
            thread::Builder::new()
                .name("velmira-model-test".into())
                .spawn(move || {
                    let result = service
                        .chat(
                            &task,
                            ChatRequest {
                                system: "This is a connectivity check. Reply with OK.",
                                text: "Hello",
                                image: None,
                            },
                        )
                        .map(|(model, _)| model)
                        .map_err(|error| error.to_string());
                    let _ = send.send(result);
                    ctx.request_repaint();
                })
                .map_err(|error| error.to_string())?;
            Ok(receive)
        });
        match result {
            Ok(receive) => {
                self.model_test = Some(receive);
                self.model_editor
                    .report(Ok(()), "正在发送文本模型测试请求…");
            }
            Err(error) => self.model_editor.report(Err(error), ""),
        }
    }

    fn poll_model_test(&mut self) {
        match self.model_test.as_ref().map(Receiver::try_recv) {
            Some(Ok(Ok(model))) => {
                self.model_test = None;
                self.model_editor
                    .report(Ok(()), &format!("{model} 已响应测试请求。"));
            }
            Some(Ok(Err(error))) => {
                self.model_test = None;
                self.model_editor.report(Err(error), "");
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.model_test = None;
                self.model_editor
                    .report(Err("文本模型测试意外结束。".into()), "");
            }
            _ => {}
        }
    }

    fn apply_model_config(
        &mut self,
        config: Config,
        credentials: impl IntoIterator<Item = model_editor::ProviderCredential>,
    ) {
        match self.save_model_config(&config, credentials) {
            Ok(note) => {
                self.model_test = None;
                self.profile = Some(config);
                self.model_editor.saved(note);
            }
            Err(error) => self.model_editor.report(Err(error), ""),
        }
    }

    fn save_model_config(
        &mut self,
        config: &Config,
        credentials: impl IntoIterator<Item = model_editor::ProviderCredential>,
    ) -> Result<Option<String>, String> {
        config.validate().map_err(|error| error.to_string())?;
        for provider in config.providers.values() {
            if provider.keys.iter().any(|key| {
                self.profile.as_ref().is_some_and(|old| {
                    old.providers.values().any(|previous| {
                        previous.keys.contains(key) && previous.base_url != provider.base_url
                    }) && !old.providers.values().any(|previous| {
                        previous.keys.contains(key) && previous.base_url == provider.base_url
                    })
                })
            }) {
                return Err(
                    "检测到密钥引用将用于新的 API 地址。请改用新密钥或不同的密钥引用。".into(),
                );
            }
        }
        for (reference, secret) in credentials {
            self.pool
                .save_provider_key(&self.settings_path, &reference, &secret)?;
        }
        write_config(&self.settings_path, config)?;
        match self.pool.configured_from_file(&self.settings_path, config) {
            Ok(service) => {
                self.service = Some(service);
                Ok(None)
            }
            Err(error) => {
                self.service = None;
                Ok(Some(error))
            }
        }
    }

    pub fn prepare(&mut self, book_id: String, chapter: u32, source: String) {
        self.open = true;
        self.pending_reader = Some(ReaderContext {
            book_id,
            chapter,
            source,
        });
        self.apply_pending_reader();
    }

    fn apply_pending_reader(&mut self) {
        if self.result.is_some() {
            return;
        }
        let Some(ReaderContext {
            book_id,
            chapter,
            source,
        }) = self.pending_reader.take()
        else {
            return;
        };
        if self.book_id != book_id {
            if self.editor.as_ref().is_some_and(Editor::unsaved)
                || self
                    .character_editor
                    .as_ref()
                    .is_some_and(CharacterEditor::dirty)
            {
                self.status = "请先保存或放弃当前页面或角色编辑，再打开另一本书的项目。".into();
                return;
            }
            self.book_id = book_id;
            self.pages.clear();
            self.editor = None;
            self.characters.clear();
            self.character_editor = None;
            self.confirm_remove_character = None;
            self.versions.clear();
            self.version_preview = None;
            self.confirm_restore = None;
            self.preview = None;
            self.reload_project = true;
            self.confirm_remove = false;
            self.status.clear();
        }
        self.reader_chapter = chapter;
        self.truncated = source.chars().take(MAX_SOURCE + 1).count() > MAX_SOURCE;
        self.reader_source = source.chars().take(MAX_SOURCE).collect();
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<ImportRequest> {
        let ctx = ui.ctx().clone();
        let mut import = None;
        if self.open && !self.loaded && self.result.is_none() {
            self.load_configuration();
        }
        if let Some(result) = &self.result {
            match result.try_recv() {
                Ok(Outcome { service, output }) => {
                    self.result = None;
                    self.pause_render = None;
                    if service.is_some() {
                        self.service = service;
                    }
                    match output {
                        Ok(Output::Project {
                            pages,
                            selection,
                            characters,
                            versions,
                            character_action,
                            status,
                        }) => {
                            self.editor = selection.and_then(|id| {
                                pages
                                    .iter()
                                    .find(|page| page.id == id)
                                    .cloned()
                                    .map(Editor::saved)
                            });
                            self.pages = pages;
                            self.characters = characters;
                            self.versions = versions;
                            self.version_preview = None;
                            self.confirm_restore = None;
                            self.preview = None;
                            self.confirm_remove = false;
                            self.status = status;
                            if character_action {
                                self.character_editor = None;
                                self.confirm_remove_character = None;
                            }
                        }
                        Ok(Output::File(path, pages)) => {
                            self.status = format!("已导出 {pages} 页 CBZ：{}", path.display());
                            import = Some(ImportRequest::File(path));
                        }
                        Ok(Output::Preview(image)) => {
                            self.preview = Some(ctx.load_texture(
                                "manga-page-preview",
                                egui::ColorImage::from_rgba_unmultiplied(
                                    [image.width as usize, image.height as usize],
                                    &image.pixels,
                                ),
                                egui::TextureOptions::LINEAR,
                            ));
                            self.status.clear();
                        }
                        Ok(Output::VersionPreview(image)) => {
                            self.version_preview = Some(ctx.load_texture(
                                "manga-version-preview",
                                egui::ColorImage::from_rgba_unmultiplied(
                                    [image.width as usize, image.height as usize],
                                    &image.pixels,
                                ),
                                egui::TextureOptions::LINEAR,
                            ));
                            self.status.clear();
                        }
                        Ok(Output::Cancelled) => self.status = "已取消保存。".into(),
                        Err(error) => self.status = error,
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.result = None;
                    self.pause_render = None;
                    self.status = "任务意外结束。".into();
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        self.apply_pending_reader();
        if import.is_some() {
            return import;
        }
        if self.open && self.loaded && self.reload_project && self.result.is_none() {
            self.reload_project = false;
            self.start(&ctx, Action::Open);
        }

        let mut close = false;
        let mut action = None;
        let busy = self.result.is_some();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("漫画项目").strong().size(18.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("关闭").clicked() {
                    close = true;
                }
            });
        });
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if self.model_ready(false) && self.model_ready(true) {
                        ui.weak("分镜与图像任务已配置");
                    } else {
                        ui.label("漫画生成需要分镜模型与图像模型。");
                    }
                    if ui.button("模型与连接").clicked() {
                        self.model_settings_requested = true;
                    }
                });
                action = self.show_characters(ui);
                if action.is_none() {
                    action = self.show_project(ui);
                }
            });
            if busy {
                ui.spinner();
            }
            if self.pending_reader.is_some() {
                ui.label("当前任务完成后会打开所选书籍或章节。");
            }
            if let Some(pause) = &self.pause_render {
                let paused = pause.load(Ordering::Relaxed);
                if ui
                    .add_enabled(!paused, egui::Button::new("当前页完成后暂停"))
                    .clicked()
                {
                    pause.store(true, Ordering::Relaxed);
                }
            }
            if !self.status.is_empty() {
                ui.label(&self.status);
            }
        });
        if close {
            self.open = false;
        }
        if let Some(action) = action {
            self.start(&ctx, action);
        }
        None
    }

    fn show_characters(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        if self.editor.as_ref().is_some_and(Editor::unsaved) {
            ui.small("请先保存或放弃当前页编辑，再修改角色设定。");
            return None;
        }
        let mut action = None;
        let character_dirty = self
            .character_editor
            .as_ref()
            .is_some_and(CharacterEditor::dirty);
        if character_dirty {
            ui.small("角色编辑尚未保存，请先保存或取消。");
        }
        ui::disclosure(ui, "角色设定库", false, |ui| {
            ui.small("角色外观会随分镜和出图发送；原文证据只保存在本机。");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!character_dirty, egui::Button::new("新建角色"))
                    .clicked()
                {
                    self.character_editor = Some(CharacterEditor {
                        entry: CharacterEntry {
                            id: 0,
                            revision: 0,
                            name: String::new(),
                            aliases: Vec::new(),
                            appearance: String::new(),
                            notes: String::new(),
                            evidence: Vec::new(),
                        },
                        aliases: String::new(),
                        saved: None,
                    });
                    self.confirm_remove_character = None;
                }
                let chapter = self
                    .editor
                    .as_ref()
                    .map(|editor| editor.draft.chapter)
                    .unwrap_or(self.reader_chapter);
                if ui
                    .add_enabled(
                        !character_dirty
                            && self.book_id.len() == 64
                            && self.book_id.bytes().all(|byte| byte.is_ascii_hexdigit()),
                        egui::Button::new(format!("从第 {} 章分析导入", chapter + 1)),
                    )
                    .clicked()
                {
                    action = Some(Action::ImportCharacters);
                }
            });
            if let Some(editor) = &mut self.character_editor {
                ui.separator();
                ui.label(if editor.saved.is_some() {
                    "编辑角色"
                } else {
                    "新角色"
                });
                ui.label("姓名");
                ui.add(
                    egui::TextEdit::singleline(&mut editor.entry.name)
                        .char_limit(80)
                        .desired_width(f32::INFINITY),
                );
                ui.label("别名（用逗号分隔）");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut editor.aliases)
                            .char_limit(400)
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    editor.entry.aliases = editor
                        .aliases
                        .split([',', '，'])
                        .map(str::trim)
                        .filter(|alias| !alias.is_empty())
                        .take(8)
                        .map(str::to_owned)
                        .collect();
                }
                ui.label("固定外观");
                ui.add(
                    egui::TextEdit::multiline(&mut editor.entry.appearance)
                        .char_limit(600)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.label("备注（不发送给模型）");
                ui.add(
                    egui::TextEdit::multiline(&mut editor.entry.notes)
                        .char_limit(400)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                for evidence in &editor.entry.evidence {
                    ui.small(format!("原文证据：{}", evidence.quote));
                }
                let mut cancel = false;
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !editor.entry.name.trim().is_empty()
                                && !editor.entry.appearance.trim().is_empty(),
                            egui::Button::new("保存角色"),
                        )
                        .clicked()
                    {
                        action = Some(Action::SaveCharacter(editor.entry.clone()));
                    }
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                });
                if cancel {
                    self.character_editor = None;
                }
            }
            if self.characters.is_empty() {
                ui.small("还没有角色设定。可手动新建，或先分析本章再导入。");
            }
            for character in &self.characters {
                ui.push_id(character.id, |ui| {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(&character.name).strong());
                        if ui
                            .add_enabled(!character_dirty, egui::Button::new("编辑"))
                            .clicked()
                        {
                            self.character_editor = Some(CharacterEditor {
                                entry: character.clone(),
                                aliases: character.aliases.join("，"),
                                saved: Some((character.clone(), character.aliases.join("，"))),
                            });
                            self.confirm_remove_character = None;
                        }
                        if ui
                            .add_enabled(!character_dirty, egui::Button::new("移除"))
                            .clicked()
                        {
                            self.confirm_remove_character = Some(character.id);
                        }
                    });
                    if !character.aliases.is_empty() {
                        ui.small(format!("别名：{}", character.aliases.join("、")));
                    }
                    ui.label(&character.appearance);
                    if !character.notes.is_empty() {
                        ui.small(&character.notes);
                    }
                    for evidence in &character.evidence {
                        ui.small(format!("证据：{}", evidence.quote));
                    }
                    if self.confirm_remove_character == Some(character.id) {
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(!character_dirty, egui::Button::new("确认移除角色"))
                                .clicked()
                            {
                                action = Some(Action::RemoveCharacter(character.clone()));
                            }
                            if ui.button("取消").clicked() {
                                self.confirm_remove_character = None;
                            }
                        });
                    }
                });
            }
        });
        action
    }

    fn show_project(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        let pending = self.pages.iter().filter(|page| !page.rendered).count();
        let pending_ready = self
            .pages
            .iter()
            .all(|page| page.rendered || page.draft.storyboard.is_some());
        let dirty = self.editor.as_ref().is_some_and(Editor::unsaved);
        let can_image = self.model_ready(true);
        let can_text = self.model_ready(false);
        let characters = self.characters.clone();
        ui.label(format!(
            "漫画项目 · {} 页 · {} 页待出图",
            self.pages.len(),
            pending
        ));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!dirty, egui::Button::new("从当前章节新建页"))
                .clicked()
            {
                self.new_page();
            }
            if ui
                .add_enabled(
                    !dirty && pending > 0 && pending_ready && can_image,
                    egui::Button::new("生成待出图页"),
                )
                .clicked()
            {
                action = Some(Action::RenderPending);
            }
            if ui
                .add_enabled(
                    !dirty && !self.pages.is_empty() && pending == 0,
                    egui::Button::new("导出整部 CBZ"),
                )
                .clicked()
            {
                action = Some(Action::Export);
            }
            if ui
                .add_enabled(!dirty, egui::Button::new("重新读取项目"))
                .clicked()
            {
                action = Some(Action::Open);
            }
        });

        let selected = self
            .editor
            .as_ref()
            .and_then(|editor| editor.page.as_ref().map(|page| page.id));
        if !self.pages.is_empty() {
            let mut picked = None;
            egui::ScrollArea::horizontal()
                .id_salt("manga-pages")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, page) in self.pages.iter().enumerate() {
                            let label = if page.rendered { "已出图" } else { "草稿" };
                            if ui
                                .add_enabled(
                                    !dirty,
                                    egui::Button::new(format!("第 {} 页 · {label}", index + 1))
                                        .selected(selected == Some(page.id)),
                                )
                                .clicked()
                            {
                                picked = Some(page.clone());
                            }
                        }
                    });
                });
            if let Some(page) = picked {
                self.editor = Some(Editor::saved(page));
                self.preview = None;
                self.version_preview = None;
                self.versions.clear();
                self.confirm_restore = None;
                self.confirm_remove = false;
                action = Some(Action::LoadVersions);
            }
        }
        let Some(editor) = &mut self.editor else {
            return action;
        };
        ui.separator();
        ui.label(format!("原文 · 第 {} 章", editor.draft.chapter + 1));
        ui.label("生成分镜会发送正文，出图会发送分镜的画面描述。角色设定只用于保持外观一致。");
        if editor.page.is_none() && self.truncated {
            ui.label("已载入选段的前 12000 字。");
        }
        if ui
            .add(
                egui::TextEdit::multiline(&mut editor.draft.source)
                    .char_limit(MAX_SOURCE)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            )
            .changed()
        {
            editor.draft.storyboard = None;
        }

        egui::ComboBox::from_id_salt("manga-layout")
            .selected_text(layout_label(editor.draft.layout))
            .show_ui(ui, |ui| {
                for layout in [
                    Layout::Automatic,
                    Layout::Rows,
                    Layout::Columns,
                    Layout::LeadPanel,
                ] {
                    ui.selectable_value(&mut editor.draft.layout, layout, layout_label(layout));
                }
            });
        ui::disclosure(ui, "画面与角色", true, |ui| {
            ui.label("画风预设");
            ui.horizontal_wrapped(|ui| {
                for (label, style) in [
                    (
                        "水墨",
                        "Chinese ink wash, expressive brushwork, restrained color",
                    ),
                    (
                        "日系漫画",
                        "Japanese manga, clean line art, screentone shading",
                    ),
                    ("彩色", "full-color comic, luminous cel shading"),
                    ("素描", "pencil sketch, cross-hatching, monochrome"),
                    ("电影感", "cinematic comic realism, dramatic lighting"),
                ] {
                    if ui.button(label).clicked() {
                        editor.draft.settings.style = style.into();
                    }
                }
            });
            ui.label("画风");
            ui.add(
                egui::TextEdit::multiline(&mut editor.draft.settings.style)
                    .char_limit(400)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            ui.label("负面提示词");
            ui.add(
                egui::TextEdit::multiline(&mut editor.draft.settings.negative_prompt)
                    .char_limit(600)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if !characters.is_empty() {
                ui.label("本页角色");
                for character in &characters {
                    let mut selected = editor.draft.settings.character_ids.contains(&character.id);
                    if ui.checkbox(&mut selected, &character.name).changed() {
                        if selected {
                            editor.draft.settings.character_ids.push(character.id);
                        } else {
                            editor
                                .draft
                                .settings
                                .character_ids
                                .retain(|id| *id != character.id);
                        }
                        editor.draft.settings.character_ids.sort_unstable();
                        editor.draft.settings.character_ids.dedup();
                    }
                }
            }
        });
        if let Some(board) = &mut editor.draft.storyboard {
            edit_panels(ui, board);
        }
        let unsaved = editor.unsaved();
        let has_source = !editor.draft.source.trim().is_empty();
        let valid_board = editor
            .draft
            .storyboard
            .as_ref()
            .is_some_and(|board| board.validate(&editor.draft.source).is_ok());
        let can_render = can_image && valid_board;
        let page_index = editor
            .page
            .as_ref()
            .and_then(|page| self.pages.iter().position(|item| item.id == page.id));
        let rendered = editor.page.as_ref().is_some_and(|page| page.rendered);
        let has_saved_page = editor.page.is_some();
        let mut discard = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(has_source && unsaved, egui::Button::new("保存当前页"))
                .clicked()
            {
                action = Some(Action::Save);
            }
            if ui
                .add_enabled(can_text && has_source, egui::Button::new("生成分镜"))
                .clicked()
            {
                action = Some(Action::Storyboard);
            }
            if ui
                .add_enabled(can_render, egui::Button::new("生成当前页图像"))
                .clicked()
            {
                action = Some(Action::Render);
            }
            if ui
                .add_enabled(rendered && !unsaved, egui::Button::new("预览当前页"))
                .clicked()
            {
                action = Some(Action::Preview);
            }
            if ui
                .add_enabled(
                    editor.page.is_some() && !unsaved,
                    egui::Button::new("复制此页"),
                )
                .clicked()
            {
                action = Some(Action::Duplicate);
            }
            discard = ui
                .add_enabled(
                    unsaved || editor.page.is_none(),
                    egui::Button::new("放弃本次编辑"),
                )
                .clicked();
        });
        if discard {
            self.editor = editor.page.clone().map(Editor::saved);
            self.preview = None;
            self.version_preview = None;
            self.confirm_restore = None;
            self.confirm_remove = false;
        }
        if let Some(preview) = self.preview.as_ref().filter(|_| !unsaved) {
            let size = preview.size_vec2();
            let scale = (ui.available_width().min(480.0) / size.x).min(1.0);
            ui.vertical_centered(|ui| ui.image((preview.id(), size * scale)));
        }
        let versions = self.versions.clone();
        ui::disclosure(ui, "版本历史", false, |ui| {
            if versions.is_empty() {
                ui.small("保存编辑或重新生成图像后，旧版本会出现在这里。");
            }
            for version in &versions {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "r{} · 第 {} 章 · {} 格 · {}",
                        version.revision,
                        version.chapter + 1,
                        version.panels,
                        if version.rendered {
                            "有图像"
                        } else {
                            "草稿"
                        }
                    ));
                    if ui
                        .add_enabled(
                            version.rendered && has_saved_page && !unsaved,
                            egui::Button::new("预览"),
                        )
                        .clicked()
                    {
                        action = Some(Action::PreviewVersion(version.revision));
                    }
                    if ui
                        .add_enabled(!unsaved, egui::Button::new("回退"))
                        .clicked()
                    {
                        self.confirm_restore = Some(version.revision);
                    }
                });
                if self.confirm_restore == Some(version.revision) {
                    ui.horizontal_wrapped(|ui| {
                        ui.small("回退前会保存当前版本。");
                        if ui
                            .add_enabled(!unsaved, egui::Button::new("确认回退"))
                            .clicked()
                        {
                            action = Some(Action::Restore(version.revision));
                        }
                        if ui.button("取消").clicked() {
                            self.confirm_restore = None;
                        }
                    });
                }
            }
            if let Some(preview) = self.version_preview.as_ref().filter(|_| !unsaved) {
                ui.label("历史版本预览");
                let size = preview.size_vec2();
                let scale = (ui.available_width().min(420.0) / size.x).min(1.0);
                ui.vertical_centered(|ui| ui.image((preview.id(), size * scale)));
            }
        });
        if let Some(index) = page_index {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!unsaved && index > 0, egui::Button::new("前移此页"))
                    .clicked()
                {
                    action = Some(Action::Move(false));
                }
                if ui
                    .add_enabled(
                        !unsaved && index + 1 < self.pages.len(),
                        egui::Button::new("后移此页"),
                    )
                    .clicked()
                {
                    action = Some(Action::Move(true));
                }
                if ui
                    .add_enabled(!unsaved, egui::Button::new("删除此页"))
                    .clicked()
                {
                    self.confirm_remove = true;
                }
                if self.confirm_remove {
                    if ui
                        .add_enabled(!unsaved, egui::Button::new("确认删除"))
                        .clicked()
                    {
                        action = Some(Action::Remove);
                    }
                    if ui.button("取消").clicked() {
                        self.confirm_remove = false;
                    }
                }
            });
        }
        action
    }

    fn model_ready(&self, image: bool) -> bool {
        if self.model_editor.invalid_file() {
            return false;
        }
        if let Some(config) = &self.profile {
            use vm_ai::pool::Capability;
            let (task, capability) = if image {
                ("manga_image", Capability::ImageGeneration)
            } else {
                ("planner", Capability::Chat)
            };
            return config.task_bindings.get(task).is_some_and(|binding| {
                config.pools[&binding.pool].0.iter().any(|id| {
                    let capabilities = &config.models[id].capabilities;
                    capabilities.contains(&capability) && capabilities.contains(&binding.requires)
                })
            });
        }
        let connections = &self.settings.connections;
        connections
            .iter()
            .filter(|item| {
                !item.endpoint.trim().is_empty()
                    || !item.text_model.trim().is_empty()
                    || !item.image_model.trim().is_empty()
            })
            .all(|connection| {
                !connection.endpoint.trim().is_empty()
                    && (!connection.text_model.trim().is_empty()
                        || !connection.image_model.trim().is_empty())
            })
            && connections.iter().any(|connection| {
                let model = if image {
                    &connection.image_model
                } else {
                    &connection.text_model
                };
                !model.trim().is_empty()
            })
    }

    fn new_page(&mut self) {
        self.editor = Some(Editor {
            page: None,
            draft: Draft {
                chapter: self.reader_chapter,
                source: self.reader_source.clone(),
                layout: Layout::Automatic,
                storyboard: None,
                settings: Default::default(),
            },
        });
        self.preview = None;
        self.version_preview = None;
        self.versions.clear();
        self.confirm_restore = None;
        self.confirm_remove = false;
    }

    fn edit_connections(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        ui.horizontal(|ui| {
            for (strategy, label) in [
                (Strategy::Ordered, "按顺序"),
                (Strategy::RoundRobin, "轮询"),
                (Strategy::Random, "随机"),
            ] {
                changed |= ui
                    .selectable_value(&mut self.settings.strategy, strategy, label)
                    .changed();
            }
        });
        let mut remove = None;
        let mut reorder = None;
        let len = self.settings.connections.len();
        for (index, connection) in self.settings.connections.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("连接 {}", index + 1));
                    if ui
                        .add_enabled(index > 0, egui::Button::new("上移"))
                        .clicked()
                    {
                        reorder = Some(index);
                    }
                    if ui.add_enabled(len > 1, egui::Button::new("移除")).clicked() {
                        remove = Some(index);
                    }
                });
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut connection.endpoint)
                            .hint_text("https://api.example.com/v1")
                            .char_limit(512)
                            .desired_width(f32::INFINITY),
                    )
                    .changed();
                ui.horizontal_wrapped(|ui| {
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut connection.text_model)
                                .hint_text("文本模型")
                                .char_limit(160)
                                .desired_width(150.0),
                        )
                        .changed();
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut connection.image_model)
                                .hint_text("图像模型")
                                .char_limit(160)
                                .desired_width(150.0),
                        )
                        .changed();
                });
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut self.keys[index])
                            .hint_text("API 密钥（仅本次运行）")
                            .password(true)
                            .char_limit(512)
                            .desired_width(f32::INFINITY),
                    )
                    .changed();
                ui.horizontal(|ui| {
                    ui.label("每分钟请求上限（0 为不限）");
                    changed |= ui
                        .add(egui::DragValue::new(&mut connection.rpm).range(0..=6000))
                        .changed();
                    let mut concurrency = connection.concurrency.unwrap_or(1);
                    ui.label("并发上限");
                    if ui
                        .add(egui::DragValue::new(&mut concurrency).range(1..=16))
                        .changed()
                    {
                        connection.concurrency = Some(concurrency);
                        changed = true;
                    }
                });
            });
        }
        if let Some(index) = remove {
            self.settings.connections.remove(index);
            self.keys.remove(index);
            changed = true;
        } else if let Some(index) = reorder {
            self.settings.connections.swap(index - 1, index);
            self.keys.swap(index - 1, index);
            changed = true;
        }
        if ui
            .add_enabled(len < MAX_CONNECTIONS, egui::Button::new("添加连接"))
            .clicked()
        {
            self.settings
                .connections
                .push(ConnectionSettings::default());
            self.keys.push(String::new());
            changed = true;
        }
        if changed {
            self.service = None;
        }
    }

    fn start(&mut self, ctx: &egui::Context, action: Action) {
        let settings = self.settings.clone();
        let path = self.settings_path.clone();
        let keys = self.keys.clone();
        let profile = self.profile.clone();
        let pool = Arc::clone(&self.pool);
        let mut service = self.service.clone();
        let project_path = self.project_path.clone();
        let book_id = self.book_id.clone();
        let saved = self.editor.as_ref().and_then(|editor| editor.page.clone());
        let edit = self.editor.as_ref().map(|editor| editor.draft.clone());
        let import_chapter = edit
            .as_ref()
            .map(|draft| draft.chapter)
            .unwrap_or(self.reader_chapter);
        let analysis_path = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("ai-chapter-analysis.db");
        let pause =
            matches!(action, Action::RenderPending).then(|| Arc::new(AtomicBool::new(false)));
        self.pause_render = pause.clone();
        let label = match action {
            Action::Open => "正在读取漫画项目…",
            Action::Save | Action::Move(_) | Action::Remove | Action::Duplicate => "正在保存项目…",
            Action::Restore(_) => "正在回退漫画版本…",
            Action::SaveCharacter(_) | Action::RemoveCharacter(_) | Action::ImportCharacters => {
                "正在保存角色设定…"
            }
            Action::Storyboard => "正在生成分镜…",
            Action::Render => "正在生成当前页…",
            Action::RenderPending => "正在生成待出图页…",
            Action::Preview => "正在读取预览…",
            Action::PreviewVersion(_) => "正在读取历史预览…",
            Action::LoadVersions => "正在读取版本历史…",
            Action::Export => "正在导出 CBZ…",
        };
        self.spawn(ctx, label, move || {
            let output = (|| {
                use vm_ai::pool::Capability;
                let task = match action {
                    Action::Storyboard => Some(("planner", Capability::Chat)),
                    Action::Render | Action::RenderPending => {
                        Some(("manga_image", Capability::ImageGeneration))
                    }
                    _ => None,
                };
                if task.is_some() || matches!(action, Action::ImportCharacters) {
                    service = Some(if let Some(config) = &profile {
                        pool.configured_from_file(&path, config)?
                    } else {
                        let service = pool.legacy(&settings, |index| keys[index].clone(), true)?;
                        write_settings(&path, &settings)?;
                        service
                    });
                }
                if let (Some((task, capability)), Some(service)) = (task, &service) {
                    ensure_task(service, task, capability)?;
                }
                let mut project =
                    Project::open(&project_path, &book_id).map_err(|error| error.to_string())?;
                let continuity = if matches!(action, Action::Storyboard) {
                    if let (Some(parent), Some(draft)) = (path.parent(), edit.as_ref()) {
                        vm_ai::analysis::prior_continuity(
                            &parent.join("ai-chapter-analysis.db"),
                            &book_id,
                            draft.chapter,
                        )
                        .unwrap_or_default()
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                let import_source = if matches!(action, Action::ImportCharacters) {
                    let library = path
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .join("velmira.db");
                    Some(
                        vm_store::read_chapter(&library, &book_id, import_chapter)
                            .map_err(|error| error.to_string())?,
                    )
                } else {
                    None
                };
                project_action(
                    &mut project,
                    action,
                    ProjectContext {
                        saved,
                        edit,
                        service: service.as_deref(),
                        pause: pause.as_deref(),
                        continuity: &continuity,
                        analysis_path: &analysis_path,
                        book_id: &book_id,
                        import_chapter,
                        import_source,
                    },
                )
            })();
            Outcome { service, output }
        });
    }

    fn spawn(
        &mut self,
        ctx: &egui::Context,
        status: &str,
        work: impl FnOnce() -> Outcome + Send + 'static,
    ) {
        let ctx = ctx.clone();
        let (send, receive) = bounded(1);
        match thread::Builder::new()
            .name("velmira-comic-generation".into())
            .spawn(move || {
                let _ = send.send(work());
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.result = Some(receive);
                self.status = status.into();
            }
            Err(error) => {
                self.pause_render = None;
                self.status = error.to_string();
            }
        }
    }
}

fn text_test_task(service: &ComicService) -> Option<String> {
    use vm_ai::pool::Capability;
    let status = service.pool().snapshot();
    let selected = ["planner", "reply", "translate", "summary"]
        .into_iter()
        .chain(status.task_bindings.keys().map(String::as_str))
        .find(|task| {
            crate::model_settings::task_candidates(&status, task).any(|model| {
                model.capabilities.contains(&Capability::Chat)
                    && (model.ready_keys > 0 || model.cooling_keys > 0)
            })
        })
        .map(str::to_owned);
    selected
}

fn layout_label(layout: Layout) -> &'static str {
    match layout {
        Layout::Automatic => "自动布局",
        Layout::Rows => "横向分层",
        Layout::Columns => "双列布局",
        Layout::LeadPanel => "首格通栏",
    }
}

fn framing_label(framing: Framing) -> &'static str {
    match framing {
        Framing::Wide => "远景",
        Framing::Medium => "中景",
        Framing::CloseUp => "特写",
        Framing::ExtremeCloseUp => "大特写",
    }
}

fn angle_label(angle: CameraAngle) -> &'static str {
    match angle {
        CameraAngle::EyeLevel => "平视",
        CameraAngle::Low => "仰视",
        CameraAngle::High => "俯视",
        CameraAngle::Overhead => "顶视",
        CameraAngle::Dutch => "倾斜",
    }
}

fn depth_label(depth: DepthOfField) -> &'static str {
    match depth {
        DepthOfField::Deep => "深焦",
        DepthOfField::Shallow => "浅焦",
    }
}

fn edit_panels(ui: &mut egui::Ui, board: &mut Storyboard) {
    let total = board.panels.len();
    let mut reorder = None;
    let mut remove = None;
    for (index, panel) in board.panels.iter_mut().enumerate() {
        ui.push_id(index, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("第 {} 格", index + 1));
                if ui
                    .add_enabled(index > 0, egui::Button::new("前移"))
                    .clicked()
                {
                    reorder = Some((index, index - 1));
                }
                if ui
                    .add_enabled(index + 1 < total, egui::Button::new("后移"))
                    .clicked()
                {
                    reorder = Some((index, index + 1));
                }
                if ui
                    .add_enabled(total > 2, egui::Button::new("移除"))
                    .clicked()
                {
                    remove = Some(index);
                }
            });
            ui.label(&panel.source_quote);
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("panel-framing")
                    .selected_text(framing_label(panel.framing))
                    .show_ui(ui, |ui| {
                        for framing in [
                            Framing::Wide,
                            Framing::Medium,
                            Framing::CloseUp,
                            Framing::ExtremeCloseUp,
                        ] {
                            ui.selectable_value(
                                &mut panel.framing,
                                framing,
                                framing_label(framing),
                            );
                        }
                    });
                egui::ComboBox::from_id_salt("panel-angle")
                    .selected_text(angle_label(panel.angle))
                    .show_ui(ui, |ui| {
                        for angle in [
                            CameraAngle::EyeLevel,
                            CameraAngle::Low,
                            CameraAngle::High,
                            CameraAngle::Overhead,
                            CameraAngle::Dutch,
                        ] {
                            ui.selectable_value(&mut panel.angle, angle, angle_label(angle));
                        }
                    });
                egui::ComboBox::from_id_salt("panel-depth")
                    .selected_text(depth_label(panel.depth))
                    .show_ui(ui, |ui| {
                        for depth in [DepthOfField::Deep, DepthOfField::Shallow] {
                            ui.selectable_value(&mut panel.depth, depth, depth_label(depth));
                        }
                    });
            });
            ui.add(
                egui::TextEdit::multiline(&mut panel.visual)
                    .char_limit(400)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
        });
    }
    if let Some((left, right)) = reorder {
        board.panels.swap(left, right);
    } else if let Some(index) = remove {
        board.panels.remove(index);
    }
}

struct ProjectContext<'a> {
    saved: Option<Page>,
    edit: Option<Draft>,
    service: Option<&'a ComicService>,
    pause: Option<&'a AtomicBool>,
    continuity: &'a str,
    analysis_path: &'a Path,
    book_id: &'a str,
    import_chapter: u32,
    import_source: Option<vm_core::Chapter>,
}

fn project_action(
    project: &mut Project,
    action: Action,
    context: ProjectContext<'_>,
) -> Result<Output, String> {
    let ProjectContext {
        saved,
        edit,
        service,
        pause,
        continuity,
        analysis_path,
        book_id,
        import_chapter,
        import_source,
    } = context;
    let opening = matches!(action, Action::Open);
    let storyboarding = matches!(action, Action::Storyboard);
    let rendering = matches!(action, Action::Render);
    let character_action = matches!(
        action,
        Action::SaveCharacter(_) | Action::RemoveCharacter(_) | Action::ImportCharacters
    );
    let mut selection = saved.as_ref().map(|page| page.id);
    let status = match action {
        Action::Open => "".into(),
        Action::LoadVersions => "".into(),
        Action::Export => return export_comic(project),
        Action::Preview => {
            return project
                .preview(saved.as_ref().ok_or("请先选择漫画页。")?)
                .map(Output::Preview)
                .map_err(|error| error.to_string());
        }
        Action::PreviewVersion(revision) => {
            return project
                .preview_version(saved.as_ref().ok_or("请先选择漫画页。")?, revision)
                .map(Output::VersionPreview)
                .map_err(|error| error.to_string());
        }
        Action::SaveCharacter(entry) => {
            project
                .save_character(entry)
                .map_err(|error| error.to_string())?;
            "角色设定已保存。".into()
        }
        Action::RemoveCharacter(entry) => {
            project
                .remove_character(&entry)
                .map_err(|error| error.to_string())?;
            "角色设定已移除。".into()
        }
        Action::ImportCharacters => {
            let analysis = vm_ai::analysis::load_cached(
                analysis_path,
                book_id,
                import_chapter,
                import_source.as_ref().ok_or("无法读取当前章节。")?,
                service.ok_or("请先配置章节分析使用的文本模型。")?,
            )?
            .ok_or("没有与当前正文和模型池匹配的分析缓存，请先重新分析本章。")?;
            let count = analysis.characters.len();
            if count == 0 {
                return Err("本章分析没有可导入的角色。".into());
            }
            project
                .import_characters(analysis.characters)
                .map_err(|error| error.to_string())?;
            format!("已导入或合并 {count} 个角色。")
        }
        Action::Save | Action::Storyboard | Action::Render => {
            let mut draft = edit.ok_or("请先选择漫画页。")?;
            if storyboarding {
                let characters = project
                    .prompt_characters(&draft.settings.character_ids)
                    .map_err(|error| error.to_string())?;
                draft.storyboard = Some(
                    service
                        .ok_or("模型池不可用。")?
                        .storyboard_with_context(&draft.source, continuity, &characters)
                        .map_err(|error| error.to_string())?,
                );
            }
            let page = if let Some(mut page) = saved {
                page.draft = draft;
                project.save(page)
            } else {
                project.add(draft)
            }
            .map_err(|error| error.to_string())?;
            selection = Some(page.id);
            if rendering {
                match render_page(project, service.ok_or("模型池不可用。")?, &page) {
                    Ok(()) => "当前页已生成。".into(),
                    Err(error) => format!("草稿已保存，出图未完成：{error}"),
                }
            } else if storyboarding {
                "分镜草稿已保存。可编辑画面描述和选择布局，再生成图像。".into()
            } else {
                "漫画页已保存。".into()
            }
        }
        Action::RenderPending => {
            let service = service.ok_or("模型池不可用。")?;
            let mut rendered = 0;
            let mut error = None;
            for page in project
                .pages()
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|page| !page.rendered)
            {
                if pause.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                    break;
                }
                if let Err(failure) = render_page(project, service, &page) {
                    error = Some(failure);
                    break;
                }
                rendered += 1;
            }
            if let Some(error) = error {
                format!("本次生成 {rendered} 页，已保存进度。其余页未生成：{error}")
            } else if pause.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                format!("已暂停，保存了本次生成的 {rendered} 页。")
            } else {
                format!("已生成 {rendered} 页。")
            }
        }
        Action::Move(later) => {
            project
                .move_page(saved.as_ref().ok_or("请先保存漫画页。")?, later)
                .map_err(|error| error.to_string())?;
            "页序已保存。".into()
        }
        Action::Duplicate => {
            let page = project
                .duplicate(saved.as_ref().ok_or("请先选择漫画页。")?)
                .map_err(|error| error.to_string())?;
            selection = Some(page.id);
            "已复制页面草稿，原图未复制。".into()
        }
        Action::Restore(revision) => {
            let page = project
                .restore(saved.as_ref().ok_or("请先选择漫画页。")?, revision)
                .map_err(|error| error.to_string())?;
            selection = Some(page.id);
            "已回退，回退前的版本也已保存。".into()
        }
        Action::Remove => {
            project
                .remove(saved.as_ref().ok_or("请先选择漫画页。")?)
                .map_err(|error| error.to_string())?;
            selection = None;
            "漫画页已移除。".into()
        }
    };
    let pages = project.pages().map_err(|error| error.to_string())?;
    if selection.is_none() || opening {
        selection = selection
            .filter(|id| pages.iter().any(|page| page.id == *id))
            .or_else(|| pages.first().map(|page| page.id));
    }
    let versions = selection
        .and_then(|id| pages.iter().find(|page| page.id == id))
        .map(|page| project.versions(page))
        .transpose()
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    let characters = project.characters().map_err(|error| error.to_string())?;
    Ok(Output::Project {
        pages,
        selection,
        characters,
        versions,
        character_action,
        status,
    })
}

fn render_page(project: &mut Project, service: &ComicService, page: &Page) -> Result<(), String> {
    let board = page
        .draft
        .storyboard
        .as_ref()
        .ok_or("请先为当前页生成分镜。")?;
    board
        .validate(&page.draft.source)
        .map_err(|error| error.to_string())?;
    let rendered = service
        .render_page(
            board,
            &vm_ai::manga::RenderOptions {
                layout: page.draft.layout,
                style: page.draft.settings.style.clone(),
                negative_prompt: page.draft.settings.negative_prompt.clone(),
                characters: project
                    .prompt_characters(&page.draft.settings.character_ids)
                    .map_err(|error| error.to_string())?,
            },
        )
        .map_err(|error| error.to_string())?;
    project
        .store_render(page, &rendered)
        .map_err(|error| error.to_string())
}

fn export_comic(project: &mut Project) -> Result<Output, String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("CBZ", &["cbz"])
        .set_file_name("Velmira 漫画.cbz")
        .save_file()
    else {
        return Ok(Output::Cancelled);
    };
    let path = path.with_extension("cbz");
    if path.exists() {
        return Err("保存位置已有文件，请选用其他文件名。".into());
    }
    let dir = path.parent().ok_or("无效的保存位置")?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|error| error.to_string())?;
    let pages = project
        .export_cbz(file.as_file_mut())
        .map_err(|error| error.to_string())?;
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    file.persist_noclobber(&path)
        .map_err(|error| error.to_string())?;
    Ok(Output::File(path, pages))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vm_ai::Panel;

    #[test]
    fn studio_controls_render_in_the_existing_dock_without_a_window() {
        let mut generator = Generator::new(Path::new(""), Arc::new(SharedPool::default()));
        generator.open = true;
        generator.loaded = true;
        generator.book_id = "a".repeat(64);
        generator.pages = vec![Page {
            id: 1,
            revision: 1,
            draft: Draft {
                chapter: 0,
                source: "她推开门。".into(),
                layout: Layout::Columns,
                storyboard: Some(Storyboard {
                    panels: vec![
                        Panel {
                            visual: "Open the door".into(),
                            source_quote: "她推开门".into(),
                            ..Panel::default()
                        },
                        Panel {
                            visual: "Snow outside".into(),
                            source_quote: "她推开门".into(),
                            ..Panel::default()
                        },
                    ],
                }),
                settings: Default::default(),
            },
            rendered: false,
        }];
        generator.editor = generator.pages.first().cloned().map(Editor::saved);
        generator.characters = vec![CharacterEntry {
            id: 1,
            revision: 1,
            name: "林夏".into(),
            aliases: vec!["小夏".into()],
            appearance: "Black hair and a green coat.".into(),
            notes: String::new(),
            evidence: Vec::new(),
        }];
        let ctx = egui::Context::default();
        let mut shapes = 0;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(generator.show(ui).is_none());
                });
                shapes = ctx.graphics(|graphics| {
                    graphics
                        .get(egui::LayerId::background())
                        .map_or(0, |paint| paint.next_idx().0)
                });
            },
        );
        assert!(shapes > 80, "expected studio controls, got {shapes} shapes");
    }

    #[test]
    fn applies_latest_reader_context_after_worker_finishes() {
        let mut generator = Generator::new(Path::new(""), Arc::new(SharedPool::default()));
        generator.prepare("first".into(), 1, "First chapter".into());
        let (send, receive) = bounded(1);
        generator.result = Some(receive);
        generator.prepare("first".into(), 2, "Next chapter".into());
        generator.prepare("second".into(), 3, "A different book".into());
        assert_eq!(generator.book_id, "first");
        assert_eq!(generator.reader_chapter, 1);

        generator.open = false;
        send.send(Outcome {
            service: None,
            output: Ok(Output::Project {
                pages: Vec::new(),
                selection: None,
                characters: Vec::new(),
                versions: Vec::new(),
                character_action: false,
                status: String::new(),
            }),
        })
        .unwrap();
        let _ = egui::Context::default().run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(generator.show(ui).is_none());
            });
        });

        assert_eq!(generator.book_id, "second");
        assert_eq!(generator.reader_chapter, 3);
        assert_eq!(generator.reader_source, "A different book");
        assert!(generator.reload_project);
        assert!(generator.pending_reader.is_none());
    }
}
