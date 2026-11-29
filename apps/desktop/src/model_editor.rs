use std::{collections::BTreeMap, path::Path};

use eframe::egui::{self, RichText};
use vm_ai::pool::{
    Capability, Config, ModelEntry, ModelPool, ModelProvider, Protocol, Strategy, TaskBinding,
    SCHEMA_VERSION,
};
use zeroize::Zeroizing;

use crate::{
    model_settings::{parse_config, strategy_label, task_label},
    theme::{self, Palette, Tokens},
    ui,
};

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const STRATEGIES: [Strategy; 4] = [
    Strategy::Ordered,
    Strategy::RoundRobin,
    Strategy::Random,
    Strategy::LeastUsage,
];
const TASKS: [(&str, Capability); 7] = [
    ("planner", Capability::Chat),
    ("manga_image", Capability::ImageGeneration),
    ("reply", Capability::Chat),
    ("summary", Capability::Chat),
    ("translate", Capability::Chat),
    ("book_analysis", Capability::Chat),
    ("book_qa", Capability::Chat),
];

pub(super) type ProviderCredential = (String, Zeroizing<String>);

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum ModelTab {
    #[default]
    Setup,
    Pools,
    Tasks,
    Status,
    Advanced,
}

pub(super) enum ModelCommand {
    Save(Box<Config>, Option<ProviderCredential>),
    SaveLegacy,
    UpgradeLegacy,
    SaveKey(String, Zeroizing<String>),
    Reload,
}

#[derive(Default)]
pub(super) struct ModelEditor {
    pub tab: ModelTab,
    setup: ConnectionForm,
    routes: Option<Config>,
    new_pool: String,
    selected_pool: String,
    candidate_model: String,
    first_model: String,
    raw: Option<String>,
    credential_ref: String,
    credential_key: Zeroizing<String>,
    provider_edit: Option<ProviderEdit>,
    model_edit: Option<(String, String)>,
    notice: Option<(String, bool)>,
    invalid_file: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum KeyInput {
    None,
    #[default]
    Paste,
    Environment,
}

#[derive(Default)]
struct ConnectionForm {
    existing: String,
    name: String,
    address: String,
    chat_model: String,
    image_model: String,
    key_input: KeyInput,
    environment: String,
    secret: Zeroizing<String>,
}

struct ProviderEdit {
    id: String,
    address: String,
    rpm: u32,
    concurrency: u16,
    credentials: ConnectionForm,
    reconfigure_auth: bool,
}

impl ProviderEdit {
    fn show(&mut self, ui: &mut egui::Ui, provider: &ModelProvider) -> (bool, bool) {
        let changed = self.address.trim() != provider.base_url.trim();
        field(
            ui,
            "API 地址",
            &mut self.address,
            "https://api.example.com/v1",
            1024,
        );
        ui.horizontal_wrapped(|ui| {
            ui.label("每分钟请求上限");
            ui.add(egui::DragValue::new(&mut self.rpm).range(0..=10_000));
            ui.label("并发上限");
            ui.add(egui::DragValue::new(&mut self.concurrency).range(1..=256));
        });
        ui.weak("每分钟请求上限设为 0 时不限流。");
        ui.checkbox(&mut self.reconfigure_auth, "重新设置鉴权");
        if changed && !provider.keys.is_empty() {
            ui.weak("更换地址时需要重新选择鉴权方式。");
        }
        if self.reconfigure_auth {
            self.credentials.show_auth(ui);
        }
        ui.horizontal_wrapped(|ui| {
            (
                ui.add_enabled(
                    !changed || provider.keys.is_empty() || self.reconfigure_auth,
                    egui::Button::new("保存连接"),
                )
                .clicked(),
                ui.button("取消").clicked(),
            )
        })
        .inner
    }

    fn update(&self, config: &Config) -> Result<(Config, Option<ProviderCredential>), String> {
        let mut updated = config.clone();
        let provider = updated
            .providers
            .get_mut(&self.id)
            .ok_or("服务商不存在。")?;
        let address = self.address.trim();
        vm_ai::validate_endpoint(address).map_err(|error| error.to_string())?;
        if address != provider.base_url.trim()
            && !provider.keys.is_empty()
            && !self.reconfigure_auth
        {
            return Err("更换 API 地址时请重新设置鉴权。".into());
        }
        provider.base_url = address.to_owned();
        provider.rpm = self.rpm;
        provider.max_concurrency = self.concurrency;
        let credential = if self.reconfigure_auth {
            let (keys, credential) = self.credentials.key_spec()?;
            provider.keys = keys;
            credential
        } else {
            None
        };
        updated.validate().map_err(|error| error.to_string())?;
        Ok((updated, credential))
    }
}

impl ModelEditor {
    pub fn loaded(&mut self, warning: Option<String>) {
        self.invalid_file = false;
        self.raw = None;
        self.routes = None;
        self.candidate_model.clear();
        self.provider_edit = None;
        self.model_edit = None;
        self.notice = warning.map(|error| (error, true));
    }

    pub fn load_error(&mut self, error: String) {
        self.invalid_file = true;
        self.raw = None;
        self.routes = None;
        self.candidate_model.clear();
        self.provider_edit = None;
        self.model_edit = None;
        self.notice = Some((
            format!("无法读取配置：{error}。请从高级配置修复后保存。"),
            true,
        ));
    }

    pub fn invalid_file(&self) -> bool {
        self.invalid_file
    }

    pub fn routing_pending(&self, config: Option<&Config>) -> bool {
        self.routes
            .as_ref()
            .zip(config)
            .is_some_and(|(draft, saved)| draft != saved)
    }

    pub fn report(&mut self, result: Result<(), String>, success: &str) {
        self.notice = Some(match result {
            Ok(()) => (success.to_owned(), false),
            Err(error) => (error, true),
        });
    }

    pub fn saved(&mut self, warning: Option<String>) {
        self.loaded(warning.map(|error| format!("配置已保存，模型池尚未激活：{error}")));
        self.setup = ConnectionForm::default();
        self.clear_key();
        if self.notice.is_none() {
            self.report(Ok(()), "配置已保存，阅读和创作工具将使用此模型池。");
        }
    }

    pub fn clear_key(&mut self) {
        self.credential_key.clear();
    }

    pub fn show_notice(&self, ui: &mut egui::Ui, palette: Palette) {
        if let Some((message, error)) = &self.notice {
            ui.add(
                egui::Label::new(RichText::new(message).color(if *error {
                    palette.danger
                } else {
                    palette.success
                }))
                .wrap(),
            );
        }
    }

    pub fn show_setup(
        &mut self,
        ui: &mut egui::Ui,
        config: Option<&Config>,
        existing_legacy: bool,
    ) -> Option<ModelCommand> {
        let palette = theme::palette(ui.visuals().dark_mode);
        let tokens = Tokens::desktop();
        let mut command = None;
        if self.invalid_file {
            if ui.button("前往高级配置修复").clicked() {
                self.tab = ModelTab::Advanced;
            }
            return None;
        }
        if self.routing_pending(config) {
            ui.weak("模型池或任务分配有未应用的更改。");
            if ui.button("返回处理更改").clicked() {
                self.tab = ModelTab::Tasks;
            }
            return None;
        }
        if let Some(config) = config {
            self.show_catalog(ui, palette, tokens, config, &mut command);
            ui.add_space(tokens.space_md);
        }
        if !self.invalid_file && !existing_legacy {
            ui::card(ui, palette, tokens, |ui| {
                ui.set_min_width(ui.available_width());
                ui::section_header(
                    ui,
                    palette,
                    if config.is_some() {
                        "添加模型"
                    } else {
                        "连接第一个模型"
                    },
                    Some("填写 OpenAI 兼容 API 的地址和服务商提供的模型名称。"),
                );
                if self.setup.show(ui, config) {
                    match self.setup.with_connection(config) {
                        Ok((updated, credential)) => {
                            command = Some(ModelCommand::Save(Box::new(updated), credential))
                        }
                        Err(error) => self.report(Err(error), ""),
                    }
                }
            });
        }
        command
    }

    fn show_catalog(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        tokens: Tokens,
        config: &Config,
        command: &mut Option<ModelCommand>,
    ) {
        ui::section_header(ui, palette, "已配置的服务商", None);
        for (id, provider) in &config.providers {
            ui.push_id(id, |ui| {
                ui::card(ui, palette, tokens, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(id).strong());
                        ui.weak(match provider.protocol {
                            Protocol::OpenaiCompatible => "OpenAI 兼容",
                            Protocol::Comfyui => "ComfyUI",
                        });
                        if ui.button("编辑连接").clicked() {
                            self.provider_edit = Some(ProviderEdit {
                                id: id.clone(),
                                address: provider.base_url.clone(),
                                rpm: provider.rpm,
                                concurrency: provider.max_concurrency,
                                credentials: ConnectionForm::default(),
                                reconfigure_auth: false,
                            });
                        }
                    });
                    ui.weak(&provider.base_url);
                    ui.small(if provider.keys.is_empty() {
                        "无密钥连接".to_owned()
                    } else {
                        format!("{} 个密钥引用", provider.keys.len())
                    });
                    if self
                        .provider_edit
                        .as_ref()
                        .is_some_and(|edit| edit.id == *id)
                    {
                        let edit = self.provider_edit.as_mut().unwrap();
                        let (save, cancel) = edit.show(ui, provider);
                        if save {
                            match edit.update(config) {
                                Ok((config, key)) => {
                                    *command = Some(ModelCommand::Save(Box::new(config), key))
                                }
                                Err(error) => self.report(Err(error), ""),
                            }
                        } else if cancel {
                            self.provider_edit = None;
                        }
                    }
                    for (model_id, entry) in config
                        .models
                        .iter()
                        .filter(|(_, model)| &model.provider == id)
                    {
                        ui.push_id(model_id, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(&entry.model_name);
                                for capability in &entry.capabilities {
                                    ui.weak(match capability {
                                        Capability::Chat => "文本",
                                        Capability::Vision => "视觉",
                                        Capability::ImageGeneration => "生图",
                                    });
                                }
                                if ui.button("修改模型名").clicked() {
                                    self.model_edit =
                                        Some((model_id.clone(), entry.model_name.clone()));
                                }
                            });
                            let Some((_, name)) =
                                self.model_edit.as_mut().filter(|(id, _)| id == model_id)
                            else {
                                return;
                            };
                            field(ui, "服务商提供的模型 ID", name, "", 256);
                            let cancel = ui
                                .horizontal_wrapped(|ui| {
                                    if ui.button("保存模型名").clicked() {
                                        let mut updated = config.clone();
                                        updated.models.get_mut(model_id).unwrap().model_name =
                                            name.trim().into();
                                        *command =
                                            Some(ModelCommand::Save(Box::new(updated), None));
                                    }
                                    ui.button("取消").clicked()
                                })
                                .inner;
                            if cancel {
                                self.model_edit = None;
                            }
                        });
                    }
                })
            });
            ui.add_space(tokens.space_sm);
        }
        self.edit_key(ui, config, command);
    }

    pub fn show_routing(
        &mut self,
        ui: &mut egui::Ui,
        config: Option<&Config>,
    ) -> Option<ModelCommand> {
        if self.invalid_file {
            if ui.button("前往高级配置修复").clicked() {
                self.tab = ModelTab::Advanced;
            }
            return None;
        }
        let palette = theme::palette(ui.visuals().dark_mode);
        let tokens = Tokens::desktop();
        let from_pools = self.tab == ModelTab::Pools;
        ui::card(ui, palette, tokens, |ui| {
            ui.set_min_width(ui.available_width());
            let title = if from_pools {
                "模型池"
            } else {
                "任务分配"
            };
            ui::section_header(ui, palette, title, None);
            let Some(config) = config else {
                ui.weak("添加服务商和模型后，即可管理模型池和任务。旧版连接可先升级。");
                if ui.button("前往服务商").clicked() {
                    self.tab = ModelTab::Setup;
                }
                return None;
            };
            let draft = self.routes.get_or_insert_with(|| config.clone());
            let issue = if from_pools {
                ui.weak("一个模型可加入多个池。同优先级的模型在「按顺序」策略下按列表顺序尝试。");
                edit_pools(
                    ui,
                    draft,
                    &mut self.selected_pool,
                    &mut self.new_pool,
                    &mut self.candidate_model,
                    &mut self.first_model,
                )
            } else {
                ui.weak("为各项功能选择模型池与调度策略。");
                for (task, capability) in TASKS {
                    let choices = eligible_pools(draft, capability);
                    task_row(ui, task, capability, &choices, &mut draft.task_bindings);
                }
                None
            };
            if let Some(error) = issue {
                ui.colored_label(palette.danger, error);
            }
            if draft == config {
                return None;
            }
            let validation = draft.validate().err();
            if let Some(error) = &validation {
                ui.colored_label(palette.danger, error.to_string());
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("放弃更改").clicked() {
                    *draft = config.clone();
                    return false;
                }
                ui.add_enabled(validation.is_none(), egui::Button::new("应用池与任务配置"))
                    .clicked()
            })
            .inner
            .then(|| ModelCommand::Save(Box::new(draft.clone()), None))
        })
        .inner
    }

    fn edit_key(&mut self, ui: &mut egui::Ui, config: &Config, command: &mut Option<ModelCommand>) {
        let references = config
            .providers
            .values()
            .flat_map(|provider| &provider.keys);
        let references: std::collections::BTreeSet<_> = references
            .filter(|reference| cfg!(windows) || reference.starts_with("session:"))
            .collect();
        if references.is_empty() {
            return;
        }
        ui::disclosure(ui, "更新密钥", false, |ui| {
            if !references
                .iter()
                .any(|name| name.as_str() == self.credential_ref)
            {
                self.credential_ref = (*references.first().unwrap()).clone();
            }
            egui::ComboBox::from_id_salt("model-key-reference")
                .selected_text(&self.credential_ref)
                .show_ui(ui, |ui| {
                    for reference in references {
                        if ui
                            .selectable_value(
                                &mut self.credential_ref,
                                reference.clone(),
                                reference,
                            )
                            .changed()
                        {
                            self.clear_key();
                        }
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut *self.credential_key)
                    .hint_text("新的 API 密钥")
                    .password(true)
                    .char_limit(1024)
                    .desired_width(f32::INFINITY),
            );
            if ui
                .add_enabled(
                    !self.credential_key.trim().is_empty(),
                    egui::Button::new("保存密钥"),
                )
                .clicked()
            {
                *command = Some(ModelCommand::SaveKey(
                    self.credential_ref.clone(),
                    self.credential_key.clone(),
                ));
            }
        });
    }

    pub fn show_advanced(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Path,
        config: Option<&Config>,
    ) -> Option<ModelCommand> {
        if self.routing_pending(config) {
            ui.weak("请先应用或放弃模型池与任务分配的更改，再编辑 JSON。");
            if ui.button("返回任务分配").clicked() {
                self.tab = ModelTab::Tasks;
            }
            return None;
        }
        let palette = theme::palette(ui.visuals().dark_mode);
        let tokens = Tokens::desktop();
        let mut command = None;
        ui::card(ui, palette, tokens, |ui| {
            ui.set_min_width(ui.available_width());
            ui::section_header(
                ui,
                palette,
                "模型池 JSON",
                Some(
                    "在这里配置 ComfyUI 工作流、独立模型池、限流和多密钥。JSON 中只填写密钥引用。",
                ),
            );
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button("重新读取磁盘")
                    .on_hover_text("放弃页面中的未保存修改")
                    .clicked()
                {
                    command = Some(ModelCommand::Reload);
                }
                if ui.button("载入 JSON 文件").clicked() {
                    if let Some(file) = rfd::FileDialog::new()
                        .add_filter("JSON", &["json"])
                        .pick_file()
                    {
                        match read_config_text(&file) {
                            Ok(raw) => self.raw = Some(raw),
                            Err(error) => self.report(Err(error), ""),
                        }
                    }
                }
            });
            let raw = self.raw.get_or_insert_with(|| {
                if self.invalid_file {
                    read_config_text(settings).unwrap_or_default()
                } else if let Some(config) = config {
                    serde_json::to_string_pretty(config).unwrap_or_default()
                } else {
                    String::new()
                }
            });
            ui.add(
                egui::TextEdit::multiline(raw)
                    .hint_text("粘贴 schema_version 为 2 的模型池 JSON")
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(14)
                    .char_limit(MAX_CONFIG_BYTES as usize)
                    .desired_width(f32::INFINITY),
            );
            let valid_size = !raw.trim().is_empty();
            if ui
                .add_enabled(valid_size, egui::Button::new("校验并保存 JSON"))
                .clicked()
            {
                match parse_config(raw.as_bytes()) {
                    Ok(config) => command = Some(ModelCommand::Save(Box::new(config), None)),
                    Err(error) => self.report(Err(error), ""),
                }
            }
        });
        command
    }
}

impl ConnectionForm {
    fn show(&mut self, ui: &mut egui::Ui, config: Option<&Config>) -> bool {
        if let Some(config) = config {
            egui::ComboBox::from_id_salt("model-add-provider")
                .selected_text(if self.existing.is_empty() {
                    "新提供商"
                } else {
                    &self.existing
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.existing, String::new(), "新提供商");
                    for (id, provider) in &config.providers {
                        if provider.protocol == Protocol::OpenaiCompatible {
                            ui.selectable_value(&mut self.existing, id.clone(), id);
                        }
                    }
                });
        }
        if self.existing.is_empty() {
            field(
                ui,
                "提供商标识（可留空）",
                &mut self.name,
                "例如 openai 或 local",
                64,
            );
            field(
                ui,
                "API 地址",
                &mut self.address,
                "https://api.example.com/v1",
                1024,
            );
            self.show_auth(ui);
        }
        field(
            ui,
            "文本模型（分镜与阅读）",
            &mut self.chat_model,
            "例如 gpt-4.1-mini",
            256,
        );
        field(
            ui,
            "图像模型（漫画与漫剧）",
            &mut self.image_model,
            "例如 gpt-image-1",
            256,
        );
        ui.small("至少填写一个模型。只配置文本模型也可以使用阅读助手。");
        ui.add_space(6.0);
        ui.button(if config.is_some() {
            "添加并保存"
        } else {
            "保存连接"
        })
        .clicked()
    }

    fn show_auth(&mut self, ui: &mut egui::Ui) {
        ui.label("鉴权方式");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.key_input, KeyInput::Paste, "填写密钥");
            ui.selectable_value(&mut self.key_input, KeyInput::Environment, "环境变量");
            ui.selectable_value(&mut self.key_input, KeyInput::None, "无需密钥");
        });
        match self.key_input {
            KeyInput::None => {}
            KeyInput::Environment => field(
                ui,
                "环境变量名",
                &mut self.environment,
                "例如 MY_PROVIDER_API_KEY",
                64,
            ),
            KeyInput::Paste => {
                ui.add(
                    egui::TextEdit::singleline(&mut *self.secret)
                        .hint_text("API 密钥")
                        .password(true)
                        .char_limit(1024)
                        .desired_width(f32::INFINITY),
                );
                ui.small(if cfg!(windows) {
                    "密钥由 Windows 加密保存在本机。"
                } else {
                    "此处填写的密钥仅在本次运行有效。"
                });
            }
        }
    }

    fn with_connection(
        &self,
        config: Option<&Config>,
    ) -> Result<(Config, Option<ProviderCredential>), String> {
        if self.chat_model.trim().is_empty() && self.image_model.trim().is_empty() {
            return Err("请填写文本模型或图像模型名称。".into());
        }
        let mut config = config.cloned().unwrap_or_else(empty_config);
        let (provider_id, credential) = self.ensure_provider(&mut config)?;
        for (name, capability, kind) in [
            (self.chat_model.trim(), Capability::Chat, "text"),
            (
                self.image_model.trim(),
                Capability::ImageGeneration,
                "image",
            ),
        ] {
            if !name.is_empty() {
                add_model(&mut config, &provider_id, name, capability, kind);
            }
        }
        config.validate().map_err(|error| error.to_string())?;
        Ok((config, credential))
    }

    fn ensure_provider(
        &self,
        config: &mut Config,
    ) -> Result<(String, Option<ProviderCredential>), String> {
        if !self.existing.is_empty() {
            return config
                .providers
                .get(&self.existing)
                .filter(|provider| provider.protocol == Protocol::OpenaiCompatible)
                .map(|_| (self.existing.clone(), None))
                .ok_or_else(|| "请选择可用的 OpenAI 兼容提供商。".into());
        }
        let address = self.address.trim();
        vm_ai::validate_endpoint(address)
            .map_err(|_| "请输入有效的 HTTPS API 地址。回环地址也支持 HTTP。")?;
        let requested = self.name.trim();
        let id = if requested.is_empty() {
            available_id(&config.providers, "provider")
        } else if config.providers.contains_key(requested) {
            return Err("提供商标识已存在，请选择已有提供商或输入其他标识。".into());
        } else if let Some(name) = checked_id(requested) {
            name.to_owned()
        } else {
            return Err("提供商标识只能使用字母、数字、点、下划线与连字符。".into());
        };
        let (keys, credential) = self.key_spec()?;
        config.providers.insert(
            id.clone(),
            ModelProvider {
                protocol: Protocol::OpenaiCompatible,
                base_url: address.to_owned(),
                keys,
                attempt_timeout_ms: None,
                max_retries: None,
                rpm: 0,
                max_concurrency: 1,
            },
        );
        Ok((id, credential))
    }

    fn key_spec(&self) -> Result<(Vec<String>, Option<ProviderCredential>), String> {
        let mut credential = None;
        let keys = match self.key_input {
            KeyInput::None => Vec::new(),
            KeyInput::Environment => {
                let name = checked_id(self.environment.trim()).ok_or("请输入有效的环境变量名。")?;
                vec![format!("env:{name}")]
            }
            KeyInput::Paste => {
                if self.secret.trim().is_empty() {
                    return Err("请输入 API 密钥，或选择无需密钥。".into());
                }
                if cfg!(windows) {
                    let name = format!("VELMIRA_KEY_{:016X}", random_name());
                    let mut reference = format!("env:{name}");
                    while std::env::var_os(&reference[4..]).is_some() {
                        reference = format!("env:VELMIRA_KEY_{:016X}", random_name());
                    }
                    credential = Some((reference.clone(), self.secret.clone()));
                    vec![reference]
                } else {
                    let reference = format!("session:velmira-key-{:016x}", random_name());
                    credential = Some((reference.clone(), self.secret.clone()));
                    vec![reference]
                }
            }
        };
        Ok((keys, credential))
    }
}

fn field(ui: &mut egui::Ui, label: &str, text: &mut String, placeholder: &str, limit: usize) {
    ui.label(label);
    ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(placeholder)
            .char_limit(limit)
            .desired_width(f32::INFINITY),
    );
}

fn eligible_pools(config: &Config, capability: Capability) -> Vec<String> {
    config
        .pools
        .iter()
        .filter(|(_, pool)| {
            pool.0
                .iter()
                .any(|model| config.models[model].capabilities.contains(&capability))
        })
        .map(|(id, _)| id.clone())
        .collect()
}

fn edit_pools(
    ui: &mut egui::Ui,
    config: &mut Config,
    selected: &mut String,
    new_pool: &mut String,
    candidate: &mut String,
    first_model: &mut String,
) -> Option<String> {
    if !config.pools.contains_key(selected) {
        *selected = config.pools.keys().next().cloned().unwrap_or_default();
    }
    egui::ComboBox::from_id_salt("pool_to_edit")
        .selected_text(selected.as_str())
        .show_ui(ui, |ui| {
            for id in config.pools.keys() {
                if ui.selectable_value(selected, id.clone(), id).changed() {
                    candidate.clear();
                }
            }
        });
    if let Some(pool) = config.pools.get(selected) {
        let mut edit = None;
        for (index, id) in pool.0.iter().enumerate() {
            let entry = &config.models[id];
            ui.push_id(id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(&entry.model_name);
                    ui.weak(&entry.provider);
                    if entry.priority != 0 {
                        ui.weak(format!("优先级 {}", entry.priority));
                    }
                    if ui
                        .add_enabled(index > 0, egui::Button::new("上移"))
                        .clicked()
                    {
                        edit = Some(PoolEdit::Move(index, index - 1));
                    }
                    if ui
                        .add_enabled(index + 1 < pool.0.len(), egui::Button::new("下移"))
                        .clicked()
                    {
                        edit = Some(PoolEdit::Move(index, index + 1));
                    }
                    if ui
                        .add_enabled(pool.0.len() > 1, egui::Button::new("移出"))
                        .clicked()
                    {
                        edit = Some(PoolEdit::Remove(index));
                    }
                });
            });
        }
        if let Some(edit) = edit {
            apply_pool_edit(config.pools.get_mut(selected).unwrap(), edit);
        }
    }
    ui.separator();
    if let Some(current) = config.pools.get(selected) {
        let available: Vec<_> = config
            .models
            .keys()
            .filter(|id| !current.0.contains(id))
            .collect();
        if !available.iter().any(|id| id.as_str() == candidate.as_str()) {
            *candidate = available
                .first()
                .map_or_else(String::new, |id| (*id).clone());
        }
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("pool_candidate")
                .selected_text(
                    config
                        .models
                        .get(candidate)
                        .map_or("所有模型已在此池中", |model| {
                            model.model_name.as_str()
                        }),
                )
                .show_ui(ui, |ui| {
                    for id in available {
                        let model = &config.models[id];
                        ui.selectable_value(
                            candidate,
                            id.clone(),
                            format!("{} · {}", model.model_name, model.provider),
                        );
                    }
                });
            if ui
                .add_enabled(!candidate.is_empty(), egui::Button::new("加入此池"))
                .clicked()
            {
                config
                    .pools
                    .get_mut(selected)
                    .unwrap()
                    .0
                    .push(std::mem::take(candidate));
            }
        });
    }
    ui.separator();
    let mut issue = None;
    if !config.models.contains_key(first_model) {
        *first_model = config.models.keys().next().cloned().unwrap_or_default();
    }
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(new_pool)
                .hint_text("新池 ID")
                .char_limit(64),
        );
        egui::ComboBox::from_id_salt("new_pool_model")
            .selected_text(
                config
                    .models
                    .get(first_model)
                    .map_or("选择首个模型", |entry| entry.model_name.as_str()),
            )
            .show_ui(ui, |ui| {
                for (id, model) in &config.models {
                    ui.selectable_value(
                        first_model,
                        id.clone(),
                        format!("{} · {}", model.model_name, model.provider),
                    );
                }
            });
        if ui
            .add_enabled(
                !new_pool.trim().is_empty() && !first_model.is_empty(),
                egui::Button::new("创建模型池"),
            )
            .clicked()
        {
            match checked_id(new_pool.trim()) {
                Some(id) if !config.pools.contains_key(id) => {
                    config
                        .pools
                        .insert(id.to_owned(), ModelPool(vec![first_model.clone()]));
                    *selected = id.to_owned();
                    new_pool.clear();
                }
                _ => issue = Some("请输入有效且未使用的模型池 ID。".into()),
            }
        }
    });
    let can_delete = config.pools.len() > 1
        && !config
            .task_bindings
            .values()
            .any(|binding| binding.pool == *selected);
    if ui
        .add_enabled(can_delete, egui::Button::new("删除此池"))
        .on_disabled_hover_text("请先迁移使用此池的任务，并保留至少一个池。")
        .clicked()
    {
        config.pools.remove(selected);
        selected.clear();
    }
    issue
}

enum PoolEdit {
    Move(usize, usize),
    Remove(usize),
}

fn apply_pool_edit(pool: &mut ModelPool, edit: PoolEdit) {
    match edit {
        PoolEdit::Move(a, b) => pool.0.swap(a, b),
        PoolEdit::Remove(index) => {
            pool.0.remove(index);
        }
    }
}

fn task_row(
    ui: &mut egui::Ui,
    task: &str,
    capability: Capability,
    choices: &[String],
    bindings: &mut BTreeMap<String, TaskBinding>,
) {
    let existing = bindings.get(task).cloned();
    let mut pool = existing
        .as_ref()
        .map_or_else(String::new, |binding| binding.pool.clone());
    let mut strategy = existing
        .as_ref()
        .map_or(Strategy::Ordered, |binding| binding.strategy);
    ui.push_id(task, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(task_label(task)).on_hover_text(task);
            let pool_label = if pool.is_empty() { "未绑定" } else { &pool };
            egui::ComboBox::from_id_salt("pool")
                .selected_text(pool_label)
                .width(126.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut pool, String::new(), "未绑定");
                    for choice in choices {
                        ui.selectable_value(&mut pool, choice.clone(), choice);
                    }
                });
            ui.add_enabled_ui(!pool.is_empty(), |ui| {
                egui::ComboBox::from_id_salt("strategy")
                    .selected_text(strategy_label(strategy))
                    .width(104.0)
                    .show_ui(ui, |ui| {
                        for option in STRATEGIES {
                            ui.selectable_value(&mut strategy, option, strategy_label(option));
                        }
                    });
            });
            if choices.is_empty() {
                ui.weak("先添加相应能力的模型");
            }
        });
    });
    if existing
        .as_ref()
        .is_some_and(|binding| binding.pool == pool && binding.strategy == strategy)
    {
        return;
    }
    if pool.is_empty() {
        bindings.remove(task);
    } else {
        bindings.insert(
            task.to_owned(),
            TaskBinding {
                pool,
                strategy,
                requires: capability,
            },
        );
    }
}

fn empty_config() -> Config {
    Config {
        schema_version: SCHEMA_VERSION,
        defaults: Default::default(),
        providers: BTreeMap::new(),
        models: BTreeMap::new(),
        pools: BTreeMap::new(),
        task_bindings: BTreeMap::new(),
    }
}

fn add_model(config: &mut Config, provider: &str, name: &str, capability: Capability, kind: &str) {
    let existing = config
        .models
        .iter_mut()
        .find(|(_, entry)| entry.provider == provider && entry.model_name == name);
    let model = if let Some((id, entry)) = existing {
        if !entry.capabilities.contains(&capability) {
            entry.capabilities.push(capability);
        }
        id.clone()
    } else {
        let id = available_id(&config.models, kind);
        config.models.insert(
            id.clone(),
            ModelEntry {
                provider: provider.to_owned(),
                model_name: name.to_owned(),
                priority: 0,
                weight: 1,
                capabilities: vec![capability],
                workflow: None,
            },
        );
        id
    };
    let default_task = if capability == Capability::Chat {
        "planner"
    } else {
        "manga_image"
    };
    let pool_id = config
        .task_bindings
        .get(default_task)
        .filter(|binding| binding.requires == capability)
        .map_or_else(|| format!("velmira-{kind}"), |binding| binding.pool.clone());
    let pool = config
        .pools
        .entry(pool_id.clone())
        .or_insert_with(|| ModelPool(Vec::new()));
    if !pool.0.contains(&model) {
        pool.0.push(model);
    }
    for (task, requires) in TASKS {
        if requires == capability {
            config
                .task_bindings
                .entry(task.to_owned())
                .or_insert_with(|| TaskBinding {
                    pool: pool_id.clone(),
                    strategy: Strategy::Ordered,
                    requires,
                });
        }
    }
}

fn available_id<T>(values: &BTreeMap<String, T>, prefix: &str) -> String {
    (1..)
        .map(|index| format!("{prefix}-{index}"))
        .find(|id| !values.contains_key(id))
        .expect("available model ID")
}

fn checked_id(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        && !matches!(value, "." | ".."))
    .then_some(value)
}

fn random_name() -> u64 {
    use std::hash::{BuildHasher, RandomState};

    RandomState::new().hash_one(std::time::SystemTime::now())
}

fn read_config_text(path: &Path) -> Result<String, String> {
    use std::{fs::File, io::Read};

    let mut text = String::new();
    File::open(path)
        .and_then(|file| file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text))
        .map_err(|error| error.to_string())?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err("模型池配置不能超过 1 MiB。".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_form() -> ConnectionForm {
        ConnectionForm {
            name: "example".into(),
            address: "http://127.0.0.1:18080/v1".into(),
            chat_model: "chat-test".into(),
            key_input: KeyInput::None,
            ..Default::default()
        }
    }

    #[test]
    fn guided_setup_keeps_pasted_secrets_out_of_the_serialized_config() {
        let mut form = new_form();
        form.key_input = KeyInput::Paste;
        form.secret = Zeroizing::new("fixture-secret-not-for-json".into());
        form.image_model = form.chat_model.clone();
        let (config, credential) = form.with_connection(None).unwrap();
        let (reference, secret) = credential.unwrap();
        assert_eq!(config.providers["example"].keys, [reference]);
        assert!(!serde_json::to_string(&config)
            .unwrap()
            .contains(secret.as_str()));
    }

    #[test]
    fn guided_setup_rejects_unprotected_remote_http_and_empty_input() {
        let mut form = new_form();
        form.address = "http://provider.example/v1".into();
        assert!(form.with_connection(None).is_err());
        form.address = "https://provider.example/v1".into();
        form.chat_model.clear();
        assert!(form.with_connection(None).is_err());
    }
    fn local_connection(chat: &str, image: &str) -> ConnectionForm {
        ConnectionForm {
            address: "http://127.0.0.1:8080/v1".into(),
            chat_model: chat.into(),
            image_model: image.into(),
            key_input: KeyInput::None,
            ..ConnectionForm::default()
        }
    }

    #[test]
    fn first_connection_prepares_only_the_supported_tasks() {
        let (text_only, credential) = local_connection("chat-local", "")
            .with_connection(None)
            .unwrap();
        assert!(credential.is_none());
        assert!(text_only.task_bindings.contains_key("planner"));
        assert!(text_only.task_bindings.contains_key("translate"));
        assert!(!text_only.task_bindings.contains_key("manga_image"));

        let image = ConnectionForm {
            existing: "provider-1".into(),
            ..local_connection("", "image-local")
        };
        let (config, _) = image.with_connection(Some(&text_only)).unwrap();
        assert_eq!(config.providers.len(), 1);
        assert_eq!(
            config.task_bindings["planner"],
            text_only.task_bindings["planner"]
        );
        assert_eq!(
            config.task_bindings["manga_image"].requires,
            Capability::ImageGeneration
        );
    }

    #[test]
    fn quick_setup_keeps_existing_strategy_and_merges_model_capabilities() {
        let connection = local_connection("multimodal", "multimodal");
        let (mut config, _) = connection.with_connection(None).unwrap();
        assert_eq!(config.models.len(), 1);
        assert_eq!(config.models.values().next().unwrap().capabilities.len(), 2);
        config.task_bindings.get_mut("planner").unwrap().strategy = Strategy::LeastUsage;
        let addition = ConnectionForm {
            existing: "provider-1".into(),
            ..local_connection("backup", "")
        };
        let (after, _) = addition.with_connection(Some(&config)).unwrap();
        let planner = &after.task_bindings["planner"];
        assert_eq!(planner.strategy, Strategy::LeastUsage);
        assert_eq!(after.pools[&planner.pool].0.len(), 2);
    }

    #[test]
    fn editing_a_provider_retains_routes_and_requires_auth_choice_on_address_change() {
        let mut form = new_form();
        form.key_input = KeyInput::Environment;
        form.environment = "VELMIRA_PROVIDER_EDIT_FIXTURE".into();
        let (original, _) = form.with_connection(None).unwrap();
        let mut edit = ProviderEdit {
            id: "example".into(),
            address: form.address.clone(),
            rpm: 25,
            concurrency: 4,
            credentials: ConnectionForm {
                key_input: KeyInput::None,
                ..Default::default()
            },
            reconfigure_auth: false,
        };
        let (limited, _) = edit.update(&original).unwrap();
        assert_eq!(
            limited.providers["example"].keys,
            original.providers["example"].keys
        );
        assert_eq!(limited.providers["example"].rpm, 25);
        assert_eq!(limited.providers["example"].max_concurrency, 4);
        edit.address = "http://127.0.0.1:18081/v1".into();
        assert!(edit.update(&original).is_err());
        edit.reconfigure_auth = true;
        let (updated, _) = edit.update(&original).unwrap();
        assert!(updated.providers["example"].keys.is_empty());
        assert_eq!(updated.models, original.models);
        assert_eq!(updated.task_bindings, original.task_bindings);
    }

    #[test]
    fn task_picker_filters_pools_and_reordering_changes_ordered_selection() {
        let (config, _) = local_connection("main-chat", "image-only")
            .with_connection(None)
            .unwrap();
        let addition = ConnectionForm {
            existing: "provider-1".into(),
            ..local_connection("fallback-chat", "")
        };
        let (mut config, _) = addition.with_connection(Some(&config)).unwrap();
        let chat_pool = config.task_bindings["planner"].pool.clone();
        let image_pool = config.task_bindings["manga_image"].pool.clone();
        assert_eq!(
            eligible_pools(&config, Capability::Chat),
            std::slice::from_ref(&chat_pool)
        );
        assert_eq!(
            eligible_pools(&config, Capability::ImageGeneration),
            [image_pool]
        );
        let ids = config.pools[&chat_pool].0.clone();
        apply_pool_edit(
            config.pools.get_mut(&chat_pool).unwrap(),
            PoolEdit::Move(0, 1),
        );
        let service = vm_ai::service::ComicService::from_config(config, |_| None).unwrap();
        let selected = service.pool().get_model_for_task("planner").unwrap();
        assert_eq!(selected.model_id, ids[1]);
    }
}
