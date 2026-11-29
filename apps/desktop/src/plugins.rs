use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Read,
    path::Path,
};

use eframe::egui;
use serde::{Deserialize, Serialize};
use vm_ai::reading::Action;

use crate::{theme, ui};

const MAX_PLUGIN_BYTES: u64 = 64 * 1024;
const MAX_PROMPT_CHARS: usize = 2_000;
const MAX_HOOKS: usize = 16;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u8,
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub prompts: Prompts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<Hook>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookPoint {
    Translate,
    Explain,
    Summarize,
    DramaPlan,
}

impl HookPoint {
    fn label(self) -> &'static str {
        match self {
            Self::Translate => "阅读翻译",
            Self::Explain => "阅读解释",
            Self::Summarize => "阅读摘要",
            Self::DramaPlan => "漫剧分镜",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookOrder {
    Early,
    #[default]
    Normal,
    Late,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    pub id: String,
    pub point: HookPoint,
    #[serde(default)]
    pub order: HookOrder,
    pub prompt: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prompts {
    pub translate: Option<String>,
    pub explain: Option<String>,
    pub summarize: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StoredPlugin {
    #[serde(flatten)]
    manifest: Manifest,
    #[serde(default)]
    enabled: bool,
}

#[derive(Clone, Debug)]
pub struct Plugin {
    pub manifest: Manifest,
    pub enabled: bool,
}

#[derive(Default)]
pub struct Registry {
    plugins: Vec<Plugin>,
    search: String,
    detail: Option<String>,
    remove_confirm: Option<String>,
    preview: Option<Manifest>,
    paste_open: bool,
    raw: String,
    notice: Option<(String, bool)>,
    skipped: usize,
}

pub enum PluginAction {
    #[cfg(not(target_os = "android"))]
    Import,
    Toggle(String, bool),
    Remove(String),
}

impl Registry {
    pub fn load(data_dir: &Path) -> Result<Self, String> {
        let folder = data_dir.join("plugins");
        let mut plugins = Vec::new();
        let mut skipped = 0;
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(error) => return Err(error.to_string()),
        };
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            if entry.path().extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                skipped += 1;
                continue;
            }
            let Ok(stored) = read_stored(&entry.path()) else {
                skipped += 1;
                continue;
            };
            if entry.path().file_stem().and_then(|stem| stem.to_str()) == Some(&stored.manifest.id)
                && stored.manifest.validate().is_ok()
            {
                plugins.push(Plugin {
                    manifest: stored.manifest,
                    enabled: stored.enabled,
                });
            } else {
                skipped += 1;
            }
        }
        plugins.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        Ok(Self {
            plugins,
            skipped,
            ..Self::default()
        })
    }

    #[cfg(not(target_os = "android"))]
    pub fn import(&mut self, path: &Path) -> Result<(), String> {
        self.preview = None;
        let file = File::open(path).map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        file.take(MAX_PLUGIN_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        self.preview_manifest(parse_manifest(&bytes)?)
    }

    fn preview_manifest(&mut self, manifest: Manifest) -> Result<(), String> {
        manifest.validate()?;
        self.preview = Some(manifest);
        Ok(())
    }

    fn install(&mut self, data_dir: &Path, manifest: Manifest) -> Result<(), String> {
        manifest.validate()?;
        let existing = self
            .plugins
            .iter()
            .position(|p| p.manifest.id == manifest.id);
        let stored = StoredPlugin {
            manifest: manifest.clone(),
            enabled: false,
        };
        write_stored(&data_dir.join("plugins"), &stored)?;
        self.detail = Some(manifest.id.clone());
        let plugin = Plugin {
            manifest,
            enabled: false,
        };
        if let Some(index) = existing {
            self.plugins[index] = plugin;
        } else {
            self.plugins.push(plugin);
        }
        self.plugins
            .sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        Ok(())
    }

    pub fn set_enabled(&mut self, data_dir: &Path, id: &str, enabled: bool) -> Result<(), String> {
        let plugin = self
            .plugins
            .iter_mut()
            .find(|plugin| plugin.manifest.id == id)
            .ok_or("插件不存在。")?;
        write_stored(
            &data_dir.join("plugins"),
            &StoredPlugin {
                manifest: plugin.manifest.clone(),
                enabled,
            },
        )?;
        plugin.enabled = enabled;
        Ok(())
    }

    pub fn remove(&mut self, data_dir: &Path, id: &str) -> Result<(), String> {
        let index = self
            .plugins
            .iter()
            .position(|plugin| plugin.manifest.id == id)
            .ok_or("插件不存在。")?;
        fs::remove_file(data_dir.join("plugins").join(format!("{id}.json")))
            .map_err(|error| error.to_string())?;
        self.plugins.remove(index);
        Ok(())
    }

    pub fn prompt_for(&self, action: Action) -> String {
        self.prompt_for_hook(match action {
            Action::Translate => HookPoint::Translate,
            Action::Explain => HookPoint::Explain,
            Action::Summarize => HookPoint::Summarize,
        })
    }

    pub fn prompt_for_hook(&self, point: HookPoint) -> String {
        let mut matches = Vec::new();
        for plugin in self.plugins.iter().filter(|plugin| plugin.enabled) {
            matches.extend(
                plugin
                    .manifest
                    .hooks
                    .iter()
                    .filter(|hook| hook.point == point)
                    .map(|hook| {
                        (
                            hook.order,
                            plugin.manifest.id.as_str(),
                            hook.id.as_str(),
                            hook.prompt.trim(),
                        )
                    }),
            );
            if let Some(value) = plugin.manifest.legacy_prompt(point) {
                matches.push((
                    HookOrder::Normal,
                    plugin.manifest.id.as_str(),
                    "",
                    value.trim(),
                ));
            }
        }
        matches.sort_unstable_by_key(|&(order, plugin, hook, _)| (order, plugin, hook));
        let mut remaining = MAX_PROMPT_CHARS;
        let mut prompt = String::new();
        for (_, _, _, value) in matches {
            let separator = usize::from(!prompt.is_empty());
            if separator >= remaining {
                break;
            }
            if separator > 0 {
                prompt.push('\n');
            }
            let limit = remaining - separator;
            for ch in value.chars().take(limit) {
                prompt.push(ch);
                remaining -= 1;
            }
            remaining -= separator;
        }
        prompt
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

impl Manifest {
    fn legacy_prompt(&self, point: HookPoint) -> Option<&str> {
        match point {
            HookPoint::Translate => self.prompts.translate.as_deref(),
            HookPoint::Explain => self.prompts.explain.as_deref(),
            HookPoint::Summarize => self.prompts.summarize.as_deref(),
            HookPoint::DramaPlan => None,
        }
        .filter(|value| !value.trim().is_empty())
    }

    fn validate(&self) -> Result<(), String> {
        if !matches!(self.schema_version, 1 | 2)
            || (self.schema_version == 1 && !self.hooks.is_empty())
        {
            return Err("提示词插件需使用版本 1 或 2。命名扩展点需要版本 2。".into());
        }
        if !valid_id(&self.id) {
            return Err("插件 ID 须为 1–64 位小写字母、数字或连字符。".into());
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 80 {
            return Err("插件名称须为 1–80 字。".into());
        }
        if self.description.chars().count() > 280 {
            return Err("插件说明不能超过 280 字。".into());
        }
        if self.version.trim().is_empty() || self.version.chars().count() > 32 {
            return Err("插件版本号不能为空或超过 32 字。".into());
        }
        if self
            .author
            .as_ref()
            .is_some_and(|author| author.chars().count() > 80)
        {
            return Err("作者信息不能超过 80 字。".into());
        }
        let mut has_prompt = false;
        for value in [
            &self.prompts.translate,
            &self.prompts.explain,
            &self.prompts.summarize,
        ]
        .into_iter()
        .flatten()
        {
            if value.contains('\0') || value.chars().count() > MAX_PROMPT_CHARS {
                return Err("单个提示词不能超过 2000 字。".into());
            }
            has_prompt |= !value.trim().is_empty();
        }
        let mut ids = BTreeSet::new();
        if self.hooks.len() > MAX_HOOKS
            || self.hooks.iter().any(|hook| {
                !valid_id(&hook.id)
                    || !ids.insert(hook.id.as_str())
                    || hook.prompt.trim().is_empty()
                    || hook.prompt.contains('\0')
                    || hook.prompt.chars().count() > MAX_PROMPT_CHARS
            })
        {
            return Err(
                "每个插件最多可声明 16 个扩展点处理项。ID 须唯一，提示词须为 1–2000 字。".into(),
            );
        }
        if !has_prompt && self.hooks.is_empty() {
            return Err("插件至少需要一个非空提示词。".into());
        }
        Ok(())
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_PLUGIN_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    parse_json(&bytes)
}

fn parse_json<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, String> {
    if bytes.len() as u64 > MAX_PLUGIN_BYTES {
        return Err("插件文件不能超过 64 KiB。".into());
    }
    serde_json::from_slice(bytes).map_err(|error| error.to_string())
}

fn parse_manifest(bytes: &[u8]) -> Result<Manifest, String> {
    let value: serde_json::Value = parse_json(bytes)?;
    if value.get("manifest_version").is_some() && value.get("schema_version").is_none() {
        return Err(
            "此文件是其他插件运行时的清单。请用「复制示例」作为 Velmira JSON 的起点。".into(),
        );
    }
    // Validate the original bytes to reject duplicate fields.
    parse_json(bytes)
}

fn read_stored(path: &Path) -> Result<StoredPlugin, String> {
    read_json(path)
}

fn write_stored(folder: &Path, stored: &StoredPlugin) -> Result<(), String> {
    fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let file = tempfile::NamedTempFile::new_in(folder).map_err(|error| error.to_string())?;
    serde_json::to_writer(file.as_file(), stored).map_err(|error| error.to_string())?;
    file.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    file.persist(folder.join(format!("{}.json", stored.manifest.id)))
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn show(
    ui: &mut egui::Ui,
    registry: &mut Registry,
    data_dir: &Path,
    night: bool,
) -> Option<PluginAction> {
    let palette = theme::palette(night);
    let tokens = theme::Tokens::desktop();
    let mut action = None;
    let width = (ui.available_width().min(ui.clip_rect().width()) - 32.0).clamp(1.0, 1000.0);
    egui::ScrollArea::vertical()
        .id_salt("plugin_manager")
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(14, 0))
                .show(ui, |ui| {
                    ui.set_max_width(width);
                    ui.add_space(tokens.space_md);
                    ui::section_header(
                        ui,
                        palette,
                        "插件",
                        Some("为阅读助手和漫剧分镜添加提示词扩展。"),
                    );
                    ui.add_space(tokens.space_sm);
                    ui.horizontal_wrapped(|ui| {
                        #[cfg(not(target_os = "android"))]
                        if ui.button("导入 JSON 文件").clicked() {
                            action = Some(PluginAction::Import);
                        }
                        if ui.button("粘贴插件 JSON").clicked() {
                            registry.paste_open = !registry.paste_open;
                        }
                        if ui.button("复制示例").clicked() {
                            ui.ctx().copy_text(EXAMPLE.to_owned());
                            registry.notice = Some(("插件示例已复制。".into(), false));
                        }
                    });
                    if let Some((message, error)) = &registry.notice {
                        ui.colored_label(
                            if *error {
                                palette.danger
                            } else {
                                palette.success
                            },
                            message,
                        );
                    }
                    if registry.skipped > 0 {
                        ui.weak(format!(
                            "已跳过 {} 个无法读取的插件文件。请核对 JSON 格式和文件名。",
                            registry.skipped
                        ));
                    }
                    if registry.paste_open {
                        if ui
                            .add(
                                egui::TextEdit::multiline(&mut registry.raw)
                                    .hint_text("粘贴 Velmira 插件 JSON")
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(7)
                                    .char_limit(MAX_PLUGIN_BYTES as usize),
                            )
                            .changed()
                        {
                            registry.preview = None;
                            registry.notice = None;
                        }
                        if ui
                            .add_enabled(
                                !registry.raw.trim().is_empty(),
                                egui::Button::new("检查插件"),
                            )
                            .clicked()
                        {
                            registry.preview = None;
                            let result = parse_manifest(registry.raw.as_bytes())
                                .and_then(|manifest| registry.preview_manifest(manifest));
                            registry.notice = result.err().map(|error| (error, true));
                        }
                    }
                    if let Some(manifest) = &registry.preview {
                        let update = registry
                            .plugins
                            .iter()
                            .any(|plugin| plugin.manifest.id == manifest.id);
                        let mut confirm = false;
                        let mut cancel = false;
                        ui::card(ui, palette, tokens, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui::section_header(ui, palette, "安装预览", None);
                            ui.strong(&manifest.name);
                            show_manifest(ui, manifest, true);
                            ui.weak(if update {
                                "安装后将替换同 ID 的插件。请核对扩展点后重新启用。"
                            } else {
                                "安装后默认停用。启用后，扩展提示词会随对应任务发送给已配置的模型。"
                            });
                            ui.horizontal_wrapped(|ui| {
                                confirm = ui
                                    .button(if update {
                                        "替换为此版本"
                                    } else {
                                        "安装插件"
                                    })
                                    .clicked();
                                cancel = ui.button("取消").clicked();
                            });
                        });
                        if confirm {
                            if let Some(manifest) = registry.preview.clone() {
                                match registry.install(data_dir, manifest) {
                                    Ok(()) => {
                                        registry.preview = None;
                                        registry.paste_open = false;
                                        registry.raw.clear();
                                        registry.notice =
                                            Some(("插件已安装，可在下方启用。".into(), false));
                                    }
                                    Err(error) => registry.notice = Some((error, true)),
                                }
                            }
                        } else if cancel {
                            registry.preview = None;
                        }
                        ui.add_space(tokens.space_md);
                    }
                    if registry.plugins.is_empty() {
                        ui::empty_state(
                            ui,
                            palette,
                            "还没有插件",
                            "导入已有插件，或复制示例以制作自己的插件。",
                        );
                        return;
                    }
                    let enabled = registry
                        .plugins
                        .iter()
                        .filter(|plugin| plugin.enabled)
                        .count();
                    ui.add_space(tokens.space_md);
                    ui::section_header(
                        ui,
                        palette,
                        "已安装",
                        Some(&format!("{enabled} / {} 已启用", registry.plugins.len())),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut registry.search)
                            .hint_text("按插件名称或 ID 搜索")
                            .char_limit(100),
                    );
                    let search = registry.search.trim().to_lowercase();
                    let mut shown = 0;
                    for plugin in &registry.plugins {
                        if !search.is_empty()
                            && !plugin.manifest.name.to_lowercase().contains(&search)
                            && !plugin.manifest.id.contains(&search)
                        {
                            continue;
                        }
                        shown += 1;
                        let id = &plugin.manifest.id;
                        ui::card(ui, palette, tokens, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(&plugin.manifest.name)
                                        .strong()
                                        .color(palette.ink),
                                );
                                let mut enabled = plugin.enabled;
                                if ui.checkbox(&mut enabled, "启用").changed() {
                                    action = Some(PluginAction::Toggle(
                                        plugin.manifest.id.clone(),
                                        enabled,
                                    ));
                                }
                                if ui.button("详情").clicked() {
                                    registry.detail = if registry.detail.as_ref() == Some(id) {
                                        None
                                    } else {
                                        Some(id.clone())
                                    };
                                }
                            });
                            let detail = registry.detail.as_ref() == Some(id);
                            show_manifest(ui, &plugin.manifest, detail);
                            if detail {
                                ui.horizontal_wrapped(|ui| {
                                    if registry.remove_confirm.as_ref() == Some(id) {
                                        if ui.button("确认删除").clicked() {
                                            registry.remove_confirm = None;
                                            action = Some(PluginAction::Remove(id.clone()));
                                        }
                                        if ui.button("取消").clicked() {
                                            registry.remove_confirm = None;
                                        }
                                    } else if ui.button("删除插件").clicked() {
                                        registry.remove_confirm = Some(id.clone());
                                    }
                                });
                            }
                        });
                        ui.add_space(tokens.space_sm);
                    }
                    if shown == 0 {
                        ui.weak("没有匹配的插件。");
                    }
                });
        });
    action
}

const EXAMPLE: &str = r#"{
  "schema_version": 2,
  "id": "reading-style",
  "name": "简明阅读助手",
  "version": "1.0.0",
  "description": "让阅读摘要更简明。",
  "hooks": [
    {
      "id": "summary-format",
      "point": "summarize",
      "order": "normal",
      "prompt": "用三句话概括人物、事件和结果。"
    }
  ]
}"#;

fn show_manifest(ui: &mut egui::Ui, manifest: &Manifest, detail: bool) {
    ui.weak(format!(
        "{} · v{} · {}",
        manifest.id,
        manifest.version,
        manifest.author.as_deref().unwrap_or("本地作者")
    ));
    if !manifest.description.is_empty() {
        ui.label(&manifest.description);
    }
    let mut labels = Vec::new();
    for point in [
        HookPoint::Translate,
        HookPoint::Explain,
        HookPoint::Summarize,
        HookPoint::DramaPlan,
    ] {
        let legacy = manifest.legacy_prompt(point);
        let hooks: Vec<_> = manifest
            .hooks
            .iter()
            .filter(|hook| hook.point == point)
            .collect();
        if legacy.is_none() && hooks.is_empty() {
            continue;
        }
        labels.push(point.label());
        if detail {
            ui.strong(point.label());
            if let Some(prompt) = legacy {
                ui.label(prompt);
            }
            for hook in hooks {
                let order = match hook.order {
                    HookOrder::Early => "前置",
                    HookOrder::Normal => "常规",
                    HookOrder::Late => "后置",
                };
                ui.weak(format!("{} · {order}", hook.id));
                ui.label(&hook.prompt);
            }
        }
    }
    if !detail {
        ui.small(labels.join(" · "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            schema_version: 1,
            id: "sample-prompts".into(),
            name: "示例提示词".into(),
            description: "用于测试".into(),
            version: "1.0.0".into(),
            author: None,
            prompts: Prompts {
                translate: Some("忠实翻译".into()),
                explain: None,
                summarize: Some("简短摘要".into()),
            },
            hooks: vec![],
        }
    }

    #[test]
    fn imports_enables_and_combines_prompt_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("plugin.json");
        serde_json::to_writer(File::create(&source).unwrap(), &manifest()).unwrap();
        let mut registry = Registry::default();
        registry.import(&source).unwrap();
        assert!(registry.prompt_for(Action::Translate).is_empty());
        let preview = registry.preview.take().unwrap();
        registry.install(dir.path(), preview).unwrap();
        assert!(registry.prompt_for(Action::Translate).is_empty());
        registry
            .set_enabled(dir.path(), "sample-prompts", true)
            .unwrap();
        assert_eq!(registry.prompt_for(Action::Translate), "忠实翻译");
        registry
            .set_enabled(dir.path(), "sample-prompts", false)
            .unwrap();
        assert!(registry.prompt_for(Action::Translate).is_empty());
        registry
            .set_enabled(dir.path(), "sample-prompts", true)
            .unwrap();
        assert_eq!(
            Registry::load(dir.path())
                .unwrap()
                .prompt_for(Action::Summarize),
            "简短摘要"
        );
        registry.remove(dir.path(), "sample-prompts").unwrap();
        assert!(registry.plugins.is_empty());
    }

    #[test]
    fn rejects_unsafe_ids_and_empty_plugins() {
        let mut item = manifest();
        item.id = "../escape".into();
        assert!(item.validate().is_err());
        item.id = "safe-id".into();
        item.prompts = Prompts::default();
        assert!(item.validate().is_err());
    }

    #[test]
    fn reports_unreadable_plugins_and_distinguishes_foreign_manifests() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("plugins");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("broken.json"), b"{").unwrap();
        fs::write(
            folder.join("different-id.json"),
            serde_json::to_vec(&manifest()).unwrap(),
        )
        .unwrap();
        let registry = Registry::load(dir.path()).unwrap();
        assert_eq!(registry.skipped, 2);
        assert!(registry.plugins.is_empty());
        assert!(parse_manifest(br#"{"manifest_version":2}"#)
            .unwrap_err()
            .contains("其他插件运行时"));
    }

    #[test]
    fn ordered_hooks_and_legacy_prompts_are_scoped_to_the_requested_task() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::default();
        let mut advanced = manifest();
        advanced.schema_version = 2;
        advanced.id = "ordered-example".into();
        advanced.prompts = Prompts::default();
        advanced.hooks = [
            ("b-late", HookPoint::Summarize, HookOrder::Late, "后置"),
            ("a-early", HookPoint::Summarize, HookOrder::Early, "前置"),
            (
                "drama",
                HookPoint::DramaPlan,
                HookOrder::Normal,
                "定格长镜头",
            ),
        ]
        .into_iter()
        .map(|(id, point, order, prompt)| Hook {
            id: id.into(),
            point,
            order,
            prompt: prompt.into(),
        })
        .collect();
        registry.install(dir.path(), advanced).unwrap();
        registry.install(dir.path(), manifest()).unwrap();
        registry
            .set_enabled(dir.path(), "ordered-example", true)
            .unwrap();
        registry
            .set_enabled(dir.path(), "sample-prompts", true)
            .unwrap();
        let reloaded = Registry::load(dir.path()).unwrap();
        assert_eq!(
            reloaded.prompt_for(Action::Summarize),
            "前置\n简短摘要\n后置"
        );
        assert_eq!(reloaded.prompt_for_hook(HookPoint::DramaPlan), "定格长镜头");
        assert_eq!(reloaded.prompt_for(Action::Explain), "");
    }

    #[test]
    fn replacing_plugin_requires_reenabling_and_keeps_legacy_file_readable() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::default();
        let mut item = manifest();
        registry.install(dir.path(), item.clone()).unwrap();
        registry
            .set_enabled(dir.path(), "sample-prompts", true)
            .unwrap();
        item.version = "2.0.0".into();
        registry.install(dir.path(), item).unwrap();
        let saved = Registry::load(dir.path()).unwrap();
        assert_eq!(saved.plugins.len(), 1);
        assert_eq!(saved.plugins[0].manifest.version, "2.0.0");
        assert!(!saved.plugins[0].enabled);
        assert!(saved.prompt_for(Action::Translate).is_empty());
    }
}
