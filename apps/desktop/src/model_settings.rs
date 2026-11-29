use std::{
    fs::File,
    io::Read,
    path::Path,
    sync::{Arc, Mutex},
};

use crate::{theme, ui};
use serde::{Deserialize, Serialize};
use vm_ai::{
    pool::{Config, FailureKind, ModelStatus, PoolStatus},
    route::Strategy,
    service::{legacy_config, ComicService, Connection, SessionKeys},
};

pub const MAX_CONNECTIONS: usize = 8;
const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionSettings {
    pub endpoint: String,
    pub text_model: String,
    pub image_model: String,
    pub rpm: u32,
    #[serde(default)]
    pub concurrency: Option<u16>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub strategy: Strategy,
    pub connections: Vec<ConnectionSettings>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            strategy: Strategy::Ordered,
            connections: vec![ConnectionSettings::default()],
        }
    }
}

impl Settings {
    pub fn connections(&self, mut key: impl FnMut(usize) -> String) -> Vec<Connection> {
        self.connections
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                if item.endpoint.trim().is_empty()
                    && item.text_model.trim().is_empty()
                    && item.image_model.trim().is_empty()
                {
                    return None;
                }
                Some(Connection {
                    endpoint: item.endpoint.clone(),
                    key: key(index),
                    text_model: item.text_model.clone(),
                    image_model: item.image_model.clone(),
                    rpm: item.rpm,
                    concurrency: item.concurrency.unwrap_or(1),
                })
            })
            .collect()
    }
}

pub enum Profile {
    Legacy(Settings),
    Pools(Config),
}

pub fn read_settings(path: &Path) -> Result<Profile, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Profile::Legacy(Settings::default()));
        }
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err("模型池配置文件过大。".into());
    }
    let document: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if document.get("schema_version").is_some() {
        return parse_config(&bytes).map(Profile::Pools);
    }
    let settings: Settings = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if !(1..=MAX_CONNECTIONS).contains(&settings.connections.len()) {
        return Err("模型池连接数量超出范围。".into());
    }
    Ok(Profile::Legacy(settings))
}

pub fn parse_config(bytes: &[u8]) -> Result<Config, String> {
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err("模型池配置文件过大。".into());
    }
    let config: Config = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    config.validate().map_err(|error| error.to_string())?;
    Ok(config)
}

#[cfg(windows)]
fn has_environment_key(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .map(zeroize::Zeroizing::new)
        .is_some_and(|secret| !secret.trim().is_empty())
}

pub fn write_settings(path: &Path, settings: &Settings) -> Result<(), String> {
    if matches!(read_settings(path)?, Profile::Pools(_)) {
        return Err("当前使用新版模型池，请编辑 JSON 配置。".into());
    }
    write_document(path, settings)
}

pub fn write_config(path: &Path, config: &Config) -> Result<(), String> {
    config.validate().map_err(|error| error.to_string())?;
    write_document(path, config)
}

fn write_document(path: &Path, document: &impl Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(document).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err("模型池配置文件超过 1 MiB，无法保存。".into());
    }
    write_atomically(path, |file| {
        use std::io::Write;
        file.write_all(&bytes).map_err(|error| error.to_string())
    })
}

fn write_atomically(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<(), String> {
    let parent = path.parent().ok_or("配置目录无效。")?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let mut output = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    write(output.as_file_mut())?;
    output
        .as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    output.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn valid_key_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && !matches!(name, "." | "..")
}

#[cfg(windows)]
fn credentials_path(settings: &Path, name: &str) -> Result<std::path::PathBuf, String> {
    if !valid_key_name(name) {
        return Err("密钥引用无效。".into());
    }
    let root = settings.parent().ok_or("配置目录无效。")?;
    Ok(root.join("credentials").join(format!("{name}.dpapi")))
}

#[cfg(windows)]
fn read_local_key(settings: &Path, name: &str) -> Option<zeroize::Zeroizing<String>> {
    let path = credentials_path(settings, name).ok()?;
    let mut sealed = Vec::new();
    File::open(path)
        .ok()?
        .take(4097)
        .read_to_end(&mut sealed)
        .ok()?;
    let secret = crate::pairing_cli::dpapi::unprotect(&mut sealed).ok()?;
    let text = std::str::from_utf8(&secret).ok()?;
    (!text.trim().is_empty()).then(|| zeroize::Zeroizing::new(text.to_owned()))
}

struct ActivePool {
    config: Config,
    keys: SessionKeys,
    service: Arc<ComicService>,
}

#[derive(Default)]
pub struct SharedPool {
    active: Mutex<Option<ActivePool>>,
    #[cfg(not(target_os = "android"))]
    session_keys: Mutex<SessionKeys>,
}

impl SharedPool {
    pub fn configured(
        &self,
        config: &Config,
        keys: &SessionKeys,
    ) -> Result<Arc<ComicService>, String> {
        self.activate(config.clone(), keys.clone(), false)
    }

    #[cfg(not(target_os = "android"))]
    pub fn configured_from_file(
        &self,
        path: &Path,
        config: &Config,
    ) -> Result<Arc<ComicService>, String> {
        #[cfg(not(windows))]
        let _ = path;
        let mut keys = self
            .session_keys
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        keys.retain(|name, _| {
            config
                .providers
                .values()
                .any(|provider| provider.keys.contains(name))
        });
        #[cfg(windows)]
        {
            use std::collections::BTreeSet;

            let references: BTreeSet<_> = config
                .providers
                .values()
                .flat_map(|provider| &provider.keys)
                .filter_map(|reference| reference.strip_prefix("env:"))
                .collect();
            for name in references {
                if has_environment_key(name) {
                    continue;
                }
                if let Some(secret) = read_local_key(path, name) {
                    keys.insert(format!("env:{name}"), secret);
                }
            }
        }
        self.configured(config, &keys)
    }

    #[cfg(not(target_os = "android"))]
    pub fn save_provider_key(
        &self,
        settings: &Path,
        reference: &str,
        secret: &str,
    ) -> Result<(), String> {
        let (kind, name) = reference.split_once(':').ok_or("密钥引用无效。")?;
        if !valid_key_name(name) {
            return Err("密钥名称仅支持字母、数字、点、连字符或下划线。".into());
        }
        let secret = secret.trim();
        if secret.is_empty() || secret.len() > 3072 || secret.chars().any(char::is_control) {
            return Err("API 密钥为空、长度超过限制或包含控制字符。".into());
        }
        let secret = zeroize::Zeroizing::new(secret.to_owned());
        match kind {
            "session" => {
                self.session_keys
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert(reference.to_owned(), secret);
                Ok(())
            }
            #[cfg(windows)]
            "env" => {
                if has_environment_key(name) {
                    return Err(format!(
                        "当前由环境变量 {name} 提供密钥。请在环境变量中更新，或使用其他密钥引用。"
                    ));
                }
                let mut bytes = zeroize::Zeroizing::new(secret.as_bytes().to_vec());
                let sealed = crate::pairing_cli::dpapi::protect(&mut bytes)
                    .map_err(|error| format!("Windows 无法加密密钥：{error}"))?;
                let path = credentials_path(settings, name)?;
                write_atomically(&path, |file| {
                    use std::io::Write;
                    file.write_all(&sealed).map_err(|error| error.to_string())
                })
            }
            #[cfg(not(windows))]
            "env" => {
                let _ = settings;
                Err("请通过对应的系统环境变量设置持久密钥，或使用本次运行的密钥。".into())
            }
            _ => Err("密钥引用应以 env: 或 session: 开头。".into()),
        }
    }

    pub fn legacy(
        &self,
        settings: &Settings,
        input: impl FnMut(usize) -> String,
        inherit: bool,
    ) -> Result<Arc<ComicService>, String> {
        let (config, keys) = legacy_config(settings.connections(input), settings.strategy);
        self.activate(config, keys, inherit)
    }

    #[cfg(not(target_os = "android"))]
    pub fn reading(
        &self,
        path: &Path,
        endpoint: &str,
        model: &str,
        key: &str,
    ) -> Result<Arc<ComicService>, String> {
        match read_settings(path)? {
            Profile::Pools(config) => self.configured_from_file(path, &config),
            Profile::Legacy(settings) => {
                let selected = settings
                    .connections
                    .iter()
                    .position(|item| item.endpoint == endpoint && item.text_model == model);
                let has_legacy = settings.connections.iter().any(|item| {
                    !item.endpoint.trim().is_empty() && !item.text_model.trim().is_empty()
                });
                let (config, keys) = if has_legacy
                    && (selected.is_some() || (endpoint.is_empty() && model.is_empty()))
                {
                    legacy_config(
                        settings.connections(|i| {
                            if selected == Some(i) {
                                key.into()
                            } else {
                                String::new()
                            }
                        }),
                        settings.strategy,
                    )
                } else {
                    legacy_config(
                        vec![Connection {
                            endpoint: endpoint.into(),
                            text_model: model.into(),
                            key: key.into(),
                            image_model: String::new(),
                            rpm: 0,
                            concurrency: 1,
                        }],
                        Strategy::Ordered,
                    )
                };
                self.activate(config, keys, true)
            }
        }
    }

    fn activate(
        &self,
        mut config: Config,
        mut keys: SessionKeys,
        inherit_legacy: bool,
    ) -> Result<Arc<ComicService>, String> {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(existing) = &*active {
            if inherit_legacy {
                for (id, provider) in &mut config.providers {
                    let reference = format!("session:{id}");
                    if provider.keys.is_empty()
                        && existing
                            .config
                            .providers
                            .get(id)
                            .is_some_and(|old| old.base_url == provider.base_url)
                    {
                        if let Some(key) = existing.keys.get(&reference) {
                            keys.insert(reference.clone(), key.clone());
                            provider.keys.push(reference);
                        }
                    }
                }
            }
        }
        for reference in config
            .providers
            .values()
            .flat_map(|provider| &provider.keys)
        {
            if let Some(key) = reference
                .strip_prefix("env:")
                .and_then(|name| std::env::var(name).ok())
                .map(zeroize::Zeroizing::new)
                .filter(|key| !key.trim().is_empty())
            {
                keys.insert(reference.clone(), key);
            }
        }
        if let Some(existing) = active
            .as_ref()
            .filter(|active| active.config == config && active.keys == keys)
        {
            return Ok(Arc::clone(&existing.service));
        }
        let service = Arc::new(
            ComicService::from_config(config.clone(), |reference| {
                keys.get(reference).map(|key| key.to_string())
            })
            .map_err(|error| error.to_string())?,
        );
        *active = Some(ActivePool {
            config,
            keys,
            service: Arc::clone(&service),
        });
        Ok(service)
    }

    pub fn status(&self) -> Option<PoolStatus> {
        let service = Arc::clone(
            &self
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_ref()?
                .service,
        );
        Some(service.pool().snapshot())
    }
}

pub fn task_label(task: &str) -> &str {
    match task {
        "planner" => "分镜规划",
        "manga_image" => "漫画与漫剧出图",
        "reply" => "阅读解释",
        "summary" => "阅读摘要",
        "translate" => "阅读翻译",
        "book_analysis" => "章节分析",
        "book_qa" => "书籍问答",
        "vision" => "图片理解",
        task => task,
    }
}

pub fn strategy_label(strategy: vm_ai::pool::Strategy) -> &'static str {
    match strategy {
        vm_ai::pool::Strategy::Ordered => "按顺序",
        vm_ai::pool::Strategy::RoundRobin => "轮询",
        vm_ai::pool::Strategy::Random => "随机",
        vm_ai::pool::Strategy::LeastUsage => "优先少用模型",
    }
}

pub fn task_candidates<'a>(
    status: &'a PoolStatus,
    task: &str,
) -> impl Iterator<Item = &'a ModelStatus> + use<'a> {
    let route = status
        .task_bindings
        .get(task)
        .and_then(|binding| Some((binding, status.pools.get(&binding.pool)?)));
    route.into_iter().flat_map(move |(binding, pool)| {
        pool.0.iter().filter_map(move |id| {
            status.models.iter().find(|model| {
                model.model_id == *id && model.capabilities.contains(&binding.requires)
            })
        })
    })
}

#[cfg(not(target_os = "android"))]
pub fn ensure_task(
    service: &ComicService,
    task: &str,
    capability: vm_ai::pool::Capability,
) -> Result<(), String> {
    let status = service.pool().snapshot();
    let mut candidates = task_candidates(&status, task)
        .filter(|model| model.capabilities.contains(&capability))
        .peekable();
    let label = task_label(task);
    if candidates.peek().is_none() {
        return Err(format!("请在「模型与连接」中为「{label}」绑定兼容模型。"));
    }
    if candidates.all(|model| model.ready_keys == 0 && model.cooling_keys == 0) {
        return Err(format!(
            "「{label}」没有可用密钥，请在「模型与连接」中检查或更新密钥。"
        ));
    }
    Ok(())
}

fn failure_help(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::Authentication => "认证失败，检查密钥及模型访问权限",
        FailureKind::Quota => "额度不足，检查服务商余额或用量上限",
        FailureKind::RateLimit => "触发限流，稍后重试或使用其他备用模型",
        FailureKind::Connect => "连接失败，检查 API 地址和网络",
        FailureKind::Timeout => "请求超时，检查网络或适当延长超时时间",
        FailureKind::Server => "服务商暂时异常，稍后重试",
        FailureKind::ModelUnavailable => "模型不可用，核对模型名称和访问权限",
        FailureKind::InvalidRequest => "服务商拒绝请求，检查模型能力和接口协议",
        FailureKind::InvalidResponse => "响应格式不符合要求，检查模型能力或更换模型",
        FailureKind::Cancelled => "请求已取消",
    }
}

pub fn show_status(ui: &mut eframe::egui::Ui, pool: &SharedPool) {
    ui::disclosure(ui, "运行状态与调用记录", false, |ui| {
        show_status_contents(ui, pool)
    });
}

pub fn show_status_contents(ui: &mut eframe::egui::Ui, pool: &SharedPool) {
    let Some(status) = pool.status() else {
        ui.weak("模型池尚未启动。应用配置或发起一次任务后，这里会显示状态。");
        return;
    };
    if status
        .models
        .iter()
        .any(|model| model.in_flight > 0 || model.cooling_keys > 0 || model.degraded)
    {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(1));
    }
    let palette = theme::palette(ui.visuals().dark_mode);
    #[cfg(target_os = "android")]
    let tokens = theme::Tokens::android(1.0);
    #[cfg(not(target_os = "android"))]
    let tokens = theme::Tokens::desktop();
    ui::section_header(ui, palette, "任务路由", None);
    for (task, binding) in &status.task_bindings {
        ui.horizontal_wrapped(|ui| {
            ui.strong(task_label(task)).on_hover_text(task);
            let (ready, total) = task_candidates(&status, task)
                .fold((0, 0), |(ready, total), model| {
                    (ready + usize::from(model.ready_keys > 0), total + 1)
                });
            ui.weak(format!(
                "{} · {} · {ready}/{total} 个具备可用连接",
                binding.pool,
                strategy_label(binding.strategy)
            ));
        });
    }
    ui.add_space(tokens.space_md);
    ui::section_header(ui, palette, "模型健康", None);
    for model in status.models {
        let latency = model
            .average_ms
            .map_or("—".into(), |value| format!("{value:.0} ms"));
        let failure = model.failure_rate.map_or("尚无调用".into(), |value| {
            format!("失败率 {:.1}%", value * 100.0)
        });
        let tokens_used = model
            .total_tokens
            .map_or("—".into(), |value| value.to_string());
        let (health, ready) = match &model {
            m if m.ready_keys > 0 && m.degraded => ("已降权", false),
            m if m.ready_keys > 0 => ("可调用", true),
            m if m.cooling_keys > 0 => ("冷却中", false),
            m if m.rejected_keys > 0 => ("认证失败", false),
            _ => ("缺少密钥", false),
        };
        ui::card(ui, palette, tokens, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(&model.model_name);
                ui::status_chip(ui, palette, health, ready);
                ui.weak(&model.provider);
            });
            ui.small(format!(
                "{} 次调用 · {failure} · 平均 {latency} · 并发 {} · Token {tokens_used}",
                model.calls, model.in_flight
            ));
            for (count, label) in [
                (model.missing_keys, "个密钥无法读取或尚未设置"),
                (model.rejected_keys, "个连接认证失败"),
                (model.cooling_keys, "个连接冷却中"),
            ] {
                if count > 0 {
                    ui.small(format!("{count} {label}"));
                }
            }
            if let Some(error) = model.last_error {
                ui.small(eframe::egui::RichText::new(failure_help(error)).color(palette.danger));
            }
        });
        ui.add_space(tokens.space_sm);
    }
    ui::disclosure(ui, "最近调用", false, |ui| {
        if status.recent_attempts.is_empty() {
            ui.weak("暂无调用记录。");
        }
        for attempt in status.recent_attempts.iter().rev().take(12) {
            ui.small(format!(
                "{} · {} · {} ms · {}",
                task_label(&attempt.task),
                attempt.model,
                attempt.elapsed_ms,
                attempt.error.map_or("成功", failure_help)
            ));
        }
    });
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;
    use vm_ai::pool::Capability;

    fn example_pool(reference: &str) -> Config {
        serde_json::from_value(serde_json::json!({
            "schema_version": 2,
            "providers": {"local": {"base_url": "http://127.0.0.1:8999/v1", "keys": [reference]}},
            "models": {
                "draw": {"provider": "local", "model_name": "draw", "capabilities": ["image_generation"]},
                "chat": {"provider": "local", "model_name": "chat", "capabilities": ["chat"]}
            },
            "pools": {"mixed": ["draw", "chat"]},
            "task_bindings": {"planner": {"pool": "mixed", "strategy": "round_robin", "requires": "chat"}}
        }))
        .unwrap()
    }

    #[test]
    fn session_keys_activate_matching_tasks_without_being_saved_to_json() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pool.json");
        let reference = "session:planner-test";
        let secret = "temporary-fixture-test-key";
        let config = example_pool(reference);
        let pool = SharedPool::default();
        write_config(&path, &config).unwrap();
        let service = pool.configured_from_file(&path, &config).unwrap();
        assert!(ensure_task(&service, "planner", Capability::Chat)
            .unwrap_err()
            .contains("没有可用密钥"));

        pool.save_provider_key(&path, reference, secret).unwrap();
        let service = pool.configured_from_file(&path, &config).unwrap();
        ensure_task(&service, "planner", Capability::Chat).unwrap();
        assert!(
            ensure_task(&service, "manga_image", Capability::ImageGeneration)
                .unwrap_err()
                .contains("绑定兼容模型")
        );
        let status = pool.status().unwrap();
        let candidates: Vec<_> = task_candidates(&status, "planner")
            .map(|m| m.model_id.as_str())
            .collect();
        assert_eq!(candidates, ["chat"]);
        assert!(!std::fs::read_to_string(path).unwrap().contains(secret));
    }

    #[cfg(windows)]
    #[test]
    fn windows_credentials_are_encrypted_and_available_in_a_fresh_pool() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pool.json");
        let name = "VELMIRA_FIXTURE_DPAPI_POOL_KEY_FOR_TEST";
        let reference = format!("env:{name}");
        let secret = "local-fixture-secret-not-a-real-key";
        SharedPool::default()
            .save_provider_key(&path, &reference, secret)
            .unwrap();
        let bytes = std::fs::read(credentials_path(&path, name).unwrap()).unwrap();
        assert!(!bytes
            .windows(secret.len())
            .any(|window| window == secret.as_bytes()));
        let service = SharedPool::default()
            .configured_from_file(&path, &example_pool(&reference))
            .unwrap();
        ensure_task(&service, "planner", Capability::Chat).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn unreadable_windows_key_does_not_disable_a_working_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pool.json");
        let name = "VELMIRA_FIXTURE_DAMAGED_DPAPI_TEST";
        let reference = format!("env:{name}");
        let mut config = example_pool(&reference);
        let local = config.providers.get_mut("local").unwrap();
        local.keys.push("session:fixture-backup".into());
        let file = credentials_path(&path, name).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"invalid encrypted fixture").unwrap();
        let pool = SharedPool::default();
        pool.save_provider_key(&path, "session:fixture-backup", "local-fixture-key")
            .unwrap();
        let service = pool.configured_from_file(&path, &config).unwrap();
        assert_eq!(service.pool().snapshot().models[0].missing_keys, 1);
        ensure_task(&service, "planner", Capability::Chat).unwrap();
    }
}
