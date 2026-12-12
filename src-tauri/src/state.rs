//! 应用状态（`Core`）：配置 + 仓库 + 导航 + 已登记热键。
//!
//! 约定：**只在主线程修改**（同步命令、热键回调都经主线程执行），所以
//! 「改状态 → 重新登记热键 → 生成快照 → emit」是一个不可分割的序列。
//! 每次修改后调用 [`Core::changed`]，返回的快照既是命令的返回值，也是 `state-changed` 事件的载荷。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};

use crate::actions::{Action, NavAction};
use crate::config::{Config, ConfigFile, ConfigPatch};
use crate::error::AppError;
use crate::hotkey::{self, HotkeySpec};
use crate::navigator::Navigator;
use crate::notify::NotifyQueue;
use crate::paster::{PasteQueue, PasteRequest, PasteSettings};
use crate::permissions::{self, AccessInfo};
use crate::platform::{Autostart, HotkeyBackend, PermissionProbe};
use crate::store::{
    self, ExtraEntry, ExtraEntryInput, FileEntry, FileInfo, InfoFile, Item, Structure,
};
use crate::template;
use crate::util;

/// 向前端推送事件。
pub trait EventSink: Send + Sync {
    fn emit(&self, event: &str, payload: &Value);
}

/// Core 依赖的全部外部组件（生产环境是 Tauri 实现，测试是 Fake）。
pub struct CoreParts {
    pub config_dir: PathBuf,
    pub sink: Arc<dyn EventSink>,
    pub hotkey_backend: Arc<Mutex<Box<dyn HotkeyBackend>>>,
    pub paste: Arc<dyn PasteQueue>,
    pub notify: Arc<dyn NotifyQueue>,
    pub autostart: Arc<dyn Autostart>,
    pub permission: Arc<dyn PermissionProbe>,
}

/// 事件名。
pub const EVENT_STATE: &str = "state-changed";
pub const EVENT_LAST_ACTION: &str = "last-action";
pub const EVENT_NOTICE: &str = "notice";
pub const EVENT_FILES_RELOADED: &str = "files-reloaded";
/// 粘贴被拒绝的提示最多多久一次。
const DENIED_NOTICE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemView {
    pub a: String,
    pub b: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InfoView {
    pub key: String,
    pub text: String,
    /// 针对当前条目的最终粘贴文本
    pub value: String,
    pub hotkey: String,
    pub auto_advance: bool,
    /// 实际登记生效的热键；`None` = 未设置或未能登记
    pub registered: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NextInfo {
    pub key: String,
    pub hotkey: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettingsView {
    pub restore_clipboard: bool,
    pub paste_delay_ms: u64,
    pub restore_delay_ms: u64,
    pub notify_enabled: bool,
}

/// 页面需要的全部状态；命令返回值与 `state-changed` 事件载荷（doc/04 §2.4）。
#[derive(Debug, Clone, Serialize)]
pub struct StateSnapshot {
    /// 单调递增，每次状态变化 +1；前端用它去重
    pub version: u64,
    pub files: Vec<FileInfo>,
    pub file_index: usize,
    pub item_index: usize,
    pub item: Option<ItemView>,
    /// 当前文件的全部条目
    pub items: Vec<ItemView>,
    /// 当前文件的公共信息（按编号排序）
    pub infos: Vec<InfoView>,
    pub next_info: NextInfo,
    pub hotkeys: BTreeMap<String, String>,
    pub hotkey_defaults: BTreeMap<String, String>,
    pub hotkey_errors: BTreeMap<String, String>,
    pub registered_hotkeys: BTreeMap<String, String>,
    pub config_path: String,
    pub action_labels: BTreeMap<String, String>,
    pub action_order: Vec<String>,
    pub permissions: Option<AccessInfo>,
    pub autostart: bool,
    pub notify_backend: String,
    /// `--no-hotkeys` 启动时为 false：不登记任何热键
    pub hotkeys_enabled: bool,
    pub settings: SettingsView,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LastAction {
    pub action: String,
    pub label: String,
    /// Unix 秒
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Notice {
    pub level: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileContent {
    pub path: String,
    pub name: String,
    pub structure: Option<Structure>,
    pub count: usize,
    pub error: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TestNotifyResult {
    pub ok: bool,
    pub backend: String,
}

/// 由 Tauri 托管的状态；`lock()` 忽略中毒（锁内不会 panic 后再被使用）。
pub struct SharedCore(pub Mutex<Core>);

impl SharedCore {
    pub fn new(core: Core) -> Self {
        Self(Mutex::new(core))
    }

    pub fn lock(&self) -> MutexGuard<'_, Core> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Core {
    parts: CoreParts,
    config_path: PathBuf,
    cfg: ConfigFile,
    store: store::Store,
    nav: Navigator,
    /// 已登记的热键 → 动作
    registered: HashMap<HotkeySpec, Action>,
    /// 当前文件的公共信息热键没能登记的原因（导航热键的原因在 `cfg.hotkey_errors`）
    hotkey_errors: BTreeMap<String, String>,
    version: u64,
    last_action: Option<LastAction>,
    last_denied_notice: Option<Instant>,
    hotkeys_enabled: bool,
    /// 前端首次拉取状态时记一条日志（确认页面已加载、IPC 已连通）
    frontend_ready: std::cell::Cell<bool>,
    /// 正处于「按下」状态的热键及其按下时刻：按住不放时系统会连续发按下事件，松开之前只算一次
    down: HashMap<HotkeySpec, Instant>,
}

/// 按住超过这个时长仍未收到松开事件，就允许下一次按下事件重新触发（防止松开事件丢失后热键失效）。
const HOLD_TIMEOUT: Duration = Duration::from_secs(1);

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

impl Core {
    /// 加载配置与信息文件，登记热键。
    pub fn new(parts: CoreParts, hotkeys_enabled: bool) -> Result<Self, AppError> {
        std::fs::create_dir_all(&parts.config_dir)?;
        let config_path = parts.config_dir.join("config.json");
        let cfg = ConfigFile::load(&config_path)?;
        let store = store::Store::load(&cfg.config.files, &cfg.legacy);
        let mut core = Self {
            parts,
            config_path,
            cfg,
            store,
            nav: Navigator::new(),
            registered: HashMap::new(),
            hotkey_errors: BTreeMap::new(),
            version: 1,
            last_action: None,
            last_denied_notice: None,
            hotkeys_enabled,
            frontend_ready: std::cell::Cell::new(false),
            down: HashMap::new(),
        };
        core.clamp_position();
        core.sync_hotkeys();
        Ok(core)
    }

    /// 前端第一次拉取状态：说明页面已加载、IPC 已连通，只记录一次。
    pub fn note_frontend_ready(&self) {
        if !self.frontend_ready.replace(true) {
            log::info!("前端已就绪");
        }
    }

    /// 启动时输出到日志的自检信息。
    pub fn log_startup(&self) {
        log::info!("配置文件：{}", self.config_path.display());
        log::info!(
            "{}",
            permissions::summary(self.parts.permission.access().as_ref())
        );
        for (action, reason) in &self.cfg.hotkey_errors {
            log::warn!("导航热键 {action}：{reason}");
        }
        if !self.hotkeys_enabled {
            log::info!("已用 --no-hotkeys 启动：不登记全局热键");
        }
    }

    // ---------- 只读 ----------

    pub fn config(&self) -> &Config {
        &self.cfg.config
    }

    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    fn lens(&self) -> Vec<usize> {
        self.store.files.iter().map(|e| e.item_count()).collect()
    }

    fn current_entry(&self) -> Option<&FileEntry> {
        let (fi, _) = self.nav.position();
        self.store.files.get(fi)
    }

    /// 当前文件的内容；文件出错或没有文件时为 `None`（视为空文件）。
    fn current_info(&self) -> Option<&InfoFile> {
        self.current_entry().and_then(FileEntry::info)
    }

    fn current_path(&self) -> Option<&Path> {
        let (fi, _) = self.nav.position();
        self.cfg.config.files.get(fi).map(PathBuf::as_path)
    }

    /// 生成当前状态的快照。
    pub fn snapshot(&self) -> StateSnapshot {
        let (fi, ii) = self.nav.position();
        let entry = self.current_entry();
        let info = entry.and_then(FileEntry::info);
        let item = info.and_then(|i| i.items.get(ii));
        let registered_by_action: HashMap<&Action, &HotkeySpec> = self
            .registered
            .iter()
            .map(|(spec, action)| (action, spec))
            .collect();
        let infos: Vec<InfoView> = info
            .map(|i| {
                i.extra
                    .iter()
                    .map(|e| InfoView {
                        registered: registered_by_action
                            .get(&Action::Info(e.key.clone()))
                            .map(|s| s.display()),
                        value: resolve_for(e, item),
                        key: e.key.clone(),
                        text: e.text.clone(),
                        hotkey: e.hotkey.clone(),
                        auto_advance: e.auto_advance,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let next_key = info
            .map(|i| store::next_numeric_key(i.extra.iter().map(|e| e.key.as_str())))
            .unwrap_or_else(|| "1".to_string());
        let mut hotkey_errors = self.cfg.hotkey_errors.clone();
        hotkey_errors.extend(self.hotkey_errors.clone());
        StateSnapshot {
            version: self.version,
            files: self.store.files.iter().map(FileEntry::file_info).collect(),
            file_index: fi,
            item_index: ii,
            item: item.map(ItemView::from),
            items: info
                .map(|i| i.items.iter().map(ItemView::from).collect())
                .unwrap_or_default(),
            infos,
            next_info: NextInfo {
                hotkey: next_key
                    .parse::<u32>()
                    .ok()
                    .and_then(hotkey::default_hotkey_for)
                    .unwrap_or("")
                    .to_string(),
                key: next_key,
            },
            hotkeys: NavAction::ALL
                .iter()
                .map(|a| (a.id().to_string(), self.cfg.config.hotkey(*a).to_string()))
                .collect(),
            hotkey_defaults: NavAction::ALL
                .iter()
                .map(|a| (a.id().to_string(), a.default_hotkey().to_string()))
                .collect(),
            hotkey_errors,
            registered_hotkeys: self
                .registered
                .iter()
                .map(|(spec, action)| (action.id(), spec.display()))
                .collect(),
            config_path: self.config_path.to_string_lossy().into_owned(),
            action_labels: NavAction::ALL
                .iter()
                .map(|a| (a.id().to_string(), a.label().to_string()))
                .collect(),
            action_order: NavAction::ALL.iter().map(|a| a.id().to_string()).collect(),
            permissions: self.parts.permission.access(),
            autostart: self.parts.autostart.is_enabled(),
            notify_backend: self.parts.notify.backend_name().to_string(),
            hotkeys_enabled: self.hotkeys_enabled,
            settings: SettingsView {
                restore_clipboard: self.cfg.config.restore_clipboard,
                paste_delay_ms: self.cfg.config.paste_delay_ms,
                restore_delay_ms: self.cfg.config.restore_delay_ms,
                notify_enabled: self.cfg.config.notify_enabled,
            },
        }
    }

    /// 读取配置（含默认值合并结果）。
    pub fn get_config(&self) -> Config {
        self.cfg.config.clone()
    }

    /// 读取某文件的全文（解析失败的文件同样返回原文，便于修复）。
    pub fn get_file_content(&self, path: &str) -> FileContent {
        let path = PathBuf::from(path);
        let entry = FileEntry::load(&path, &self.cfg.legacy);
        let content = store::read_content(&path).unwrap_or_default();
        FileContent {
            path: path.to_string_lossy().into_owned(),
            name: entry.name(),
            structure: entry.info.as_ref().map(|i| i.structure),
            count: entry.item_count(),
            error: entry.error.clone(),
            content,
        }
    }

    // ---------- 内部：状态变更 ----------

    /// 一次修改的收尾：版本 +1、重新登记热键、生成快照并推送 `state-changed`。
    fn changed(&mut self) -> StateSnapshot {
        self.version += 1;
        self.sync_hotkeys();
        let snapshot = self.snapshot();
        self.parts.sink.emit(
            EVENT_STATE,
            &serde_json::to_value(&snapshot).unwrap_or(Value::Null),
        );
        snapshot
    }

    /// 差量登记热键（doc/03 §1）。**先把要注销的全部注销，再登记要登记的**：换了动作的热键
    /// （如切换文件后同一个热键给了另一条公共信息）此时已经从系统注销，重新登记才不会被系统拒绝。
    fn sync_hotkeys(&mut self) {
        let nav_owned: Vec<(NavAction, String)> = NavAction::ALL
            .iter()
            .map(|a| (*a, self.cfg.config.hotkey(*a).to_string()))
            .collect();
        let infos: Vec<(String, String)> = self
            .current_info()
            .map(|i| {
                i.extra
                    .iter()
                    .map(|e| (e.key.clone(), e.hotkey.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let (desired, mut errors) = if self.hotkeys_enabled {
            let nav: Vec<(NavAction, &str)> =
                nav_owned.iter().map(|(a, h)| (*a, h.as_str())).collect();
            let infos: Vec<(String, &str)> =
                infos.iter().map(|(k, h)| (k.clone(), h.as_str())).collect();
            hotkey::build_desired(&nav, &infos)
        } else {
            (Vec::new(), BTreeMap::new())
        };
        let plan = hotkey::plan(&desired, &self.registered);
        let mut backend = self
            .parts
            .hotkey_backend
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for spec in &plan.unregister {
            if let Err(e) = backend.unregister(spec) {
                log::warn!("注销热键失败：{e}");
            }
            self.registered.remove(spec);
        }
        for (spec, action) in plan.register {
            match backend.register(&spec) {
                Ok(()) => {
                    self.registered.insert(spec, action);
                }
                Err(e) => {
                    errors.insert(action.id(), format!("无法登记热键「{spec}」：{e}"));
                }
            }
        }
        drop(backend);
        self.hotkey_errors = errors;
    }

    fn clamp_position(&mut self) {
        let lens = self.lens();
        self.nav.clamp(self.store.files.len(), |i| {
            lens.get(i).copied().unwrap_or(0)
        });
    }

    fn reload_store(&mut self) {
        self.store = store::Store::load(&self.cfg.config.files, &self.cfg.legacy);
        self.clamp_position();
    }

    fn save_config(&self) -> Result<(), AppError> {
        self.cfg.save(&self.config_path)
    }

    fn emit(&self, event: &str, payload: &Value) {
        self.parts.sink.emit(event, payload);
    }

    fn emit_last_action(&mut self, action: &Action) {
        self.last_action = Some(LastAction {
            action: action.id(),
            label: action.label(),
            at: now_secs(),
        });
        if let Some(last) = &self.last_action {
            self.emit(
                EVENT_LAST_ACTION,
                &serde_json::to_value(last).unwrap_or(Value::Null),
            );
        }
    }

    // ---------- 热键 ----------

    /// 热键回调入口（主线程）：`pressed == false` 表示松开。
    ///
    /// 按住不放时系统会连续发「按下」事件（自动重复），松开之前的重复事件只算一次，
    /// 否则会积压出一长串粘贴 / 切换。
    pub fn on_hotkey_event(&mut self, spec: &HotkeySpec, pressed: bool) {
        if !pressed {
            self.down.remove(spec);
            return;
        }
        match self.down.get(spec) {
            // 仍按着：这是自动重复
            Some(t) if t.elapsed() < HOLD_TIMEOUT => return,
            _ => {
                self.down.insert(*spec, Instant::now());
            }
        }
        self.on_hotkey(spec);
    }

    /// 一次「按下」：按已登记的动作分发（主线程）。
    pub fn on_hotkey(&mut self, spec: &HotkeySpec) {
        let Some(action) = self.registered.get(spec).cloned() else {
            return;
        };
        // 先发 last-action 再改状态：前端据此判断「位置变化来自热键」并让预览区闪一下
        self.emit_last_action(&action);
        match action {
            Action::Nav(nav) => {
                self.navigate_nav(nav, true);
            }
            Action::Info(key) => self.paste_info(&key),
        }
    }

    /// 导航动作；`notify` 为 true 时（热键触发）位置变化后弹系统通知。返回位置是否变化。
    fn navigate_nav(&mut self, action: NavAction, notify: bool) -> bool {
        let (old_file, old_item) = self.nav.position();
        let lens = self.lens();
        match action {
            NavAction::PrevItem | NavAction::NextItem => self
                .nav
                .move_item(action, lens.get(old_file).copied().unwrap_or(0)),
            NavAction::PrevFile | NavAction::NextFile => {
                self.nav.move_file(action, &self.cfg.config.files, |i| {
                    lens.get(i).copied().unwrap_or(0)
                })
            }
        }
        let (new_file, new_item) = self.nav.position();
        let file_changed = new_file != old_file
            || self.cfg.config.files.get(old_file) != self.cfg.config.files.get(new_file);
        if !file_changed && new_item == old_item {
            return false;
        }
        self.changed();
        if notify {
            self.send_position_notify(file_changed);
        }
        true
    }

    /// 粘贴当前文件里编号为 `key` 的公共信息。
    fn paste_info(&mut self, key: &str) {
        let Some(info) = self.current_info() else {
            return;
        };
        let Some(entry) = info.extra.iter().find(|e| e.key == key) else {
            return;
        };
        // 空文件：粘贴热键静默不执行
        if info.items.is_empty() {
            return;
        }
        let item = info.items.get(self.nav.position().1);
        let text = template::resolve(&entry.text, |k| item.and_then(|i| i.lookup(k)));
        if !self.parts.permission.can_post() {
            let message = permissions::denied_message();
            log::warn!("{message}");
            self.notice_denied(message.to_string());
            return;
        }
        let path = self
            .current_path()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let index_before = self.nav.position().1;
        // 先投递（文本取自当前条目），再前进
        self.parts.paste.submit(PasteRequest {
            text,
            settings: PasteSettings {
                restore_clipboard: self.cfg.config.restore_clipboard,
                paste_delay_ms: self.cfg.config.paste_delay_ms,
                restore_delay_ms: self.cfg.config.restore_delay_ms,
            },
            origin: entry.auto_advance.then_some((path, index_before)),
        });
        // 「粘贴后切换到下一条」在触发的瞬间就生效，不等粘贴流程结束（写入、注入、恢复要几百毫秒）：
        // 否则连按两次时第二次取到的还是同一条，粘出两条相同内容
        if entry.auto_advance {
            self.navigate_nav(NavAction::NextItem, true);
        }
    }

    /// 粘贴没能执行（tokio 任务经 `run_on_main_thread` 回到主线程）：把触发时前进过的位置退回去。
    pub fn paste_failed(&mut self, req: &PasteRequest) {
        let Some((path, index)) = &req.origin else {
            return;
        };
        // 期间已经切到别的文件：不回退
        if self.current_path() != Some(path.as_path()) {
            return;
        }
        let len = self.current_info().map_or(0, |i| i.items.len());
        // 位置已经不是触发时前进到的那一条（用户随后手动切换过）：保持现状
        if len == 0 || self.nav.position().1 != (index + 1) % len {
            return;
        }
        self.nav.set_item_index(*index, len);
        self.changed();
    }

    fn notice_denied(&mut self, message: String) {
        let now = Instant::now();
        if self
            .last_denied_notice
            .is_none_or(|t| now.duration_since(t) >= DENIED_NOTICE_INTERVAL)
        {
            self.last_denied_notice = Some(now);
            self.emit(
                EVENT_NOTICE,
                &json!({ "level": "warn", "message": message }),
            );
        }
    }

    /// 位置变化后的系统通知（doc/03 §7）。
    fn send_position_notify(&self, file_changed: bool) {
        if !self.cfg.config.notify_enabled {
            return;
        }
        let Some(entry) = self.current_entry() else {
            return;
        };
        let (fi, ii) = self.nav.position();
        let count = entry.item_count();
        let (k, m) = (ii + 1, count);
        if file_changed {
            let n = self.store.files.len();
            self.parts.notify.submit(
                format!("fastcv · {}", entry.name()),
                format!("第 {}/{} 个文件\n条目 {k}/{m}", fi + 1, n),
            );
            return;
        }
        let Some(item) = entry.info().and_then(|i| i.items.get(ii)) else {
            return;
        };
        let body: Vec<String> = item
            .scalar_fields()
            .into_iter()
            .map(|(key, value)| format!("{key}: {}", crate::notify::truncate_line(&value, 100)))
            .collect();
        self.parts.notify.submit(
            format!("fastcv · {} · 条目 {k}/{m}", entry.name()),
            body.join("\n"),
        );
    }

    // ---------- 命令 ----------

    /// 局部更新配置；导航热键变化时自动重新登记。
    pub fn set_config(&mut self, patch: ConfigPatch) -> Result<StateSnapshot, AppError> {
        self.cfg.apply_patch(&patch)?;
        self.save_config()?;
        self.reload_store();
        Ok(self.changed())
    }

    /// 把路径加入文件列表（选择文件 / 拖放 / 按路径添加共用）。
    pub fn add_files(&mut self, paths: Vec<String>) -> Result<StateSnapshot, AppError> {
        let mut resolved: Vec<PathBuf> = Vec::new();
        for input in paths {
            let input = input.trim();
            if input.is_empty() {
                continue;
            }
            let path = util::expand_user_path(input)
                .map_err(|e| AppError::invalid(format!("路径「{input}」无效：{e}")))?;
            if !path.is_file() {
                return Err(AppError::invalid(format!("文件不存在：{input}")));
            }
            resolved.push(util::normalize_path(&path));
        }
        for path in resolved {
            if !self.cfg.config.files.contains(&path) {
                self.cfg.config.files.push(path);
            }
        }
        self.reload_store();
        self.save_config()?;
        Ok(self.changed())
    }

    /// 从列表移除；`delete_disk` 为 true 时同时删除磁盘上的文件。
    pub fn remove_file(
        &mut self,
        path: &str,
        delete_disk: bool,
    ) -> Result<StateSnapshot, AppError> {
        let target = Path::new(path);
        let Some(index) = self.cfg.config.files.iter().position(|p| p == target) else {
            return Err(AppError::invalid(format!("文件不在列表中：{path}")));
        };
        if delete_disk {
            match std::fs::remove_file(target) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let removed = self.cfg.config.files.remove(index);
        self.nav.forget_file(&removed);
        self.reload_store();
        self.save_config()?;
        Ok(self.changed())
    }

    /// 在数据目录新建空的信息文件，加入列表并切换为当前文件。
    pub fn create_file(&mut self, name: Option<String>) -> Result<StateSnapshot, AppError> {
        let (path, _) = store::create_file(&self.parts.config_dir.join("files"), name.as_deref())?;
        self.cfg.config.files.push(path);
        self.reload_store();
        let index = self.cfg.config.files.len() - 1;
        let lens = self.lens();
        self.nav.select_file(index, &self.cfg.config.files, |i| {
            lens.get(i).copied().unwrap_or(0)
        });
        self.save_config()?;
        Ok(self.changed())
    }

    /// 强制从磁盘重新加载全部信息文件。
    pub fn reload_files(&mut self) -> StateSnapshot {
        self.reload_store();
        let snapshot = self.changed();
        self.emit(EVENT_FILES_RELOADED, &json!({}));
        snapshot
    }

    /// 整体替换某文件的公共信息并写回。
    pub fn save_extra(
        &mut self,
        path: String,
        entries: Vec<ExtraEntryInput>,
    ) -> Result<StateSnapshot, AppError> {
        let path = PathBuf::from(path);
        store::save_extra(&path, &self.cfg.legacy, &entries)?;
        self.store.reload_one(&path, &self.cfg.legacy);
        Ok(self.changed())
    }

    /// 用整份内容替换文件（先校验）。
    pub fn save_file_content(
        &mut self,
        path: String,
        content: String,
    ) -> Result<StateSnapshot, AppError> {
        let path = PathBuf::from(path);
        store::save_content(&path, &self.cfg.legacy, &content)?;
        self.store.reload_one(&path, &self.cfg.legacy);
        self.clamp_position();
        Ok(self.changed())
    }

    /// 新增（`index` 为 `None`）或替换条目并写回。
    pub fn save_item(
        &mut self,
        path: String,
        index: Option<usize>,
        a: String,
        b: String,
    ) -> Result<StateSnapshot, AppError> {
        let path = PathBuf::from(path);
        let index = store::save_item(&path, &self.cfg.legacy, index, a, b)?;
        let is_current = self.current_path() == Some(path.as_path());
        self.store.reload_one(&path, &self.cfg.legacy);
        // 新增条目后把当前位置移到它上面，方便立刻预览 / 编辑
        if is_current && let Some(i) = self.store.index_of(&path) {
            let count = self.store.files[i].item_count();
            self.nav.set_item_index(index, count);
        }
        self.clamp_position();
        Ok(self.changed())
    }

    pub fn delete_item(&mut self, path: String, index: usize) -> Result<StateSnapshot, AppError> {
        let path = PathBuf::from(path);
        store::delete_item(&path, &self.cfg.legacy, index)?;
        self.store.reload_one(&path, &self.cfg.legacy);
        self.clamp_position();
        Ok(self.changed())
    }

    /// 页面发起的导航（与热键同一套逻辑，但不弹系统通知）。
    pub fn navigate(
        &mut self,
        action: Option<Action>,
        file_index: Option<usize>,
    ) -> Result<StateSnapshot, AppError> {
        if let Some(index) = file_index {
            let lens = self.lens();
            self.nav.select_file(index, &self.cfg.config.files, |i| {
                lens.get(i).copied().unwrap_or(0)
            });
            return Ok(self.changed());
        }
        match action {
            Some(Action::Nav(nav)) => {
                self.navigate_nav(nav, false);
                Ok(self.snapshot())
            }
            Some(Action::Info(_)) => Err(AppError::invalid("navigate 只接受导航动作")),
            None => Err(AppError::invalid("必须给出 action 或 file_index")),
        }
    }

    /// 按当前设置弹一条测试通知。
    pub fn test_notify(&self) -> TestNotifyResult {
        let state = if self.cfg.config.notify_enabled {
            "开"
        } else {
            "关"
        };
        self.parts.notify.submit(
            "fastcv · 测试通知".to_string(),
            format!("能看到这条通知说明系统通知可用。\n当前开关：{state}"),
        );
        TestNotifyResult {
            ok: true,
            backend: self.parts.notify.backend_name().to_string(),
        }
    }

    /// 开机自启开关。
    pub fn set_autostart(&mut self, enabled: bool) -> Result<StateSnapshot, AppError> {
        self.parts
            .autostart
            .set_enabled(enabled)
            .map_err(AppError::platform)?;
        Ok(self.changed())
    }

    /// 供测试与调试读取：已登记的热键。
    pub fn registered_hotkeys(&self) -> &HashMap<HotkeySpec, Action> {
        &self.registered
    }

    /// 供测试读取：已加载的文件。
    pub fn store(&self) -> &store::Store {
        &self.store
    }
}

impl From<&Item> for ItemView {
    fn from(item: &Item) -> Self {
        Self {
            a: item.a.clone(),
            b: item.b.clone(),
        }
    }
}

fn resolve_for(entry: &ExtraEntry, item: Option<&Item>) -> String {
    template::resolve(&entry.text, |k| item.and_then(|i| i.lookup(k)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paster::PasteWorker;
    use crate::paster::{PasteRequest, PasteSettings};
    use crate::testing::Harness;

    const FILE_A: &str = r#"{
        "extra": {
            "1": {"text": "单号${item.a}", "hotkey": "ctrl+shift+alt+1", "auto_advance": true},
            "2": {"text": "第二条", "hotkey": "ctrl+shift+alt+2", "auto_advance": false}
        },
        "items": [{"a": "A1", "b": ""}, {"a": "A2", "b": ""}, {"a": "A3", "b": ""}]
    }"#;
    const FILE_B: &str = r#"{"extra": {"1": {"text": "B-${item.a}", "hotkey": "ctrl+shift+alt+1"}}, "items": [{"a": "B1"}]}"#;

    fn setup() -> (Harness, Core) {
        let h = Harness::new();
        let a = h.write_file("a.json", FILE_A);
        let b = h.write_file("b.json", FILE_B);
        let mut core = h.core();
        core.add_files(vec![
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        ])
        .unwrap();
        (h, core)
    }

    /// 模拟一次完整的「按下 + 松开」。
    fn press(core: &mut Core, hotkey: &str) {
        let spec = HotkeySpec::parse(hotkey).unwrap();
        core.on_hotkey_event(&spec, true);
        core.on_hotkey_event(&spec, false);
    }

    fn event_names(h: &Harness) -> Vec<String> {
        h.sink
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|(e, _)| e.clone())
            .collect()
    }

    fn json_of(snapshot: &StateSnapshot) -> Value {
        serde_json::to_value(snapshot).unwrap()
    }

    /// A-1 状态结构：公共信息列表、最终粘贴文本、登记的热键、下一条默认值、当前文件条目。
    #[test]
    fn a1_snapshot_shape() {
        let (_h, core) = setup();
        let s = core.snapshot();
        let v = json_of(&s);
        assert_eq!(v["files"][0]["name"], "a.json");
        assert_eq!(v["files"][0]["count"], 3);
        assert_eq!(v["infos"][0]["value"], "单号A1");
        assert_eq!(v["infos"][0]["registered"], "ctrl+shift+alt+1");
        assert_eq!(v["infos"][1]["auto_advance"], false);
        assert_eq!(v["next_info"]["key"], "3");
        assert_eq!(v["next_info"]["hotkey"], "ctrl+shift+alt+3");
        assert_eq!(v["items"].as_array().unwrap().len(), 3);
        assert_eq!(v["item"]["a"], "A1");
        assert_eq!(v["file_index"], 0);
        assert_eq!(v["registered_hotkeys"]["info:2"], "ctrl+shift+alt+2");
        assert_eq!(v["registered_hotkeys"]["prev_item"], "ctrl+shift+alt+z");
        assert_eq!(v["action_order"][0], "prev_item");
        assert_eq!(v["action_labels"]["next_file"], "下一个信息 JSON");
        assert_eq!(v["hotkey_defaults"]["next_item"], "ctrl+shift+alt+x");
        assert_eq!(v["settings"]["paste_delay_ms"], 80);
        assert_eq!(v["hotkeys_enabled"], true);
        assert_eq!(
            v["config_path"],
            core.config_path().to_string_lossy().as_ref()
        );
        assert!(v["permissions"].is_object());
    }

    /// A-2 `add_files`：规范化、去重、不存在的路径报错。
    #[test]
    fn a2_add_files() {
        let h = Harness::new();
        let a = h.write_file("a.json", FILE_A);
        let mut core = h.core();
        let a_str = a.to_string_lossy().into_owned();
        core.add_files(vec![a_str.clone(), a_str.clone()]).unwrap();
        assert_eq!(core.config().files.len(), 1);
        let err = core
            .add_files(vec!["/definitely/missing/file.json".into()])
            .unwrap_err();
        assert!(err.to_string().contains("不存在"));
        core.add_files(vec!["   ".into()]).unwrap();
        assert_eq!(core.config().files.len(), 1, "空字符串忽略");
        // 配置已落盘
        let saved = std::fs::read_to_string(h.config_path.clone()).unwrap();
        assert!(saved.contains("a.json"));
    }

    /// A-3 `remove_file`：从列表移除；`delete_disk` 删除磁盘文件；不在列表报错。
    #[test]
    fn a3_remove_file() {
        let (h, mut core) = setup();
        let b = core.config().files[1].clone();
        let b_str = b.to_string_lossy().into_owned();
        assert!(core.remove_file("/nope.json", false).is_err());
        core.remove_file(&b_str, false).unwrap();
        assert_eq!(core.config().files.len(), 1);
        assert!(b.exists(), "移除不删文件");
        core.add_files(vec![b_str.clone()]).unwrap();
        core.remove_file(&b_str, true).unwrap();
        assert!(!b.exists(), "delete_disk 删除文件");
        assert_eq!(core.config().files.len(), 1);
        let _ = h;
    }

    /// A-4 `create_file`：命名清理、重名编号、加入列表并切换为当前文件。
    #[test]
    fn a4_create_file() {
        let (h, mut core) = setup();
        let s = core.create_file(Some("话术".into())).unwrap();
        assert_eq!(s.files.len(), 3);
        assert_eq!(s.files[2].name, "话术.json");
        assert_eq!(s.file_index, 2, "新建后切换为当前文件");
        assert!(s.items.is_empty());
        let s = core.create_file(Some("话术.json".into())).unwrap();
        assert_eq!(s.files[3].name, "话术-2.json");
        assert!(h.config_dir.join("files").join("话术.json").exists());
        // 新文件上按粘贴热键静默不执行
        press(&mut core, "ctrl+shift+alt+1");
        assert!(h.paste.0.lock().unwrap().is_empty());
    }

    /// A-5 导航：条目循环、文件切换恢复记忆、页面导航不弹通知、位置不变时也不弹。
    #[test]
    fn a5_navigate_and_notify() {
        let h = Harness::new();
        let a = h.write_file("a.json", FILE_A);
        let mut core = h.core();
        core.add_files(vec![a.to_string_lossy().into_owned()])
            .unwrap();
        core.navigate(Some(Action::Nav(NavAction::NextItem)), None)
            .unwrap();
        assert_eq!(core.snapshot().item_index, 1);
        assert!(h.notify.0.lock().unwrap().is_empty(), "页面操作不弹通知");
        // 热键：下一个条目 → 通知；末尾绕回
        press(&mut core, "ctrl+shift+alt+x");
        assert_eq!(core.snapshot().item_index, 2);
        press(&mut core, "ctrl+shift+alt+x");
        assert_eq!(core.snapshot().item_index, 0, "循环");
        {
            let n = h.notify.0.lock().unwrap().clone();
            assert_eq!(n.len(), 2);
            assert!(n[1].0.contains("a.json") && n[1].0.contains("条目 1/3"));
            assert_eq!(n[1].1, "a: A1\nb: ");
        }
        // 只有一个文件时切换文件：位置不变，不通知、不重绘
        h.notify.0.lock().unwrap().clear();
        h.sink.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+w");
        assert!(h.notify.0.lock().unwrap().is_empty());
        assert_eq!(h.sink.of(EVENT_STATE).len(), 0, "位置不变不重绘");
        // 加入第二个文件
        let b = h.write_file("b.json", FILE_B);
        core.add_files(vec![b.to_string_lossy().into_owned()])
            .unwrap();
        h.notify.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+w");
        let s = core.snapshot();
        assert_eq!((s.file_index, s.item_index), (1, 0));
        assert_eq!(s.infos[0].value, "B-B1");
        {
            let n = h.notify.0.lock().unwrap().clone();
            assert_eq!(n[0].0, "fastcv · b.json");
            assert!(n[0].1.contains("第 2/2 个文件"));
            assert!(n[0].1.contains("条目 1/1"));
        }
        // 切回 a：恢复记住的下标 0；再走到第 3 条后切走再切回，恢复为 2
        press(&mut core, "ctrl+shift+alt+q");
        assert_eq!(core.snapshot().item_index, 0);
        core.navigate(Some(Action::Nav(NavAction::NextItem)), None)
            .unwrap();
        core.navigate(Some(Action::Nav(NavAction::NextItem)), None)
            .unwrap();
        press(&mut core, "ctrl+shift+alt+w");
        press(&mut core, "ctrl+shift+alt+q");
        assert_eq!(core.snapshot().item_index, 2, "恢复记忆");
        // 页面的「切换」与非法参数
        let s = core.navigate(None, Some(1)).unwrap();
        assert_eq!(s.file_index, 1);
        assert!(core.navigate(Some(Action::Info("1".into())), None).is_err());
        assert!(core.navigate(None, None).is_err());
    }

    /// A-6 粘贴热键属于文件：切换文件后登记的热键随之切换；冲突 / 非法的热键不登记并报告。
    #[test]
    fn a6_hotkeys_follow_file() {
        let (_h, mut core) = setup();
        let registered = |core: &Core| {
            let mut v: Vec<String> = core.registered_hotkeys().values().map(Action::id).collect();
            v.sort();
            v
        };
        assert_eq!(
            registered(&core),
            vec![
                "info:1",
                "info:2",
                "next_file",
                "next_item",
                "prev_file",
                "prev_item"
            ]
        );
        press(&mut core, "ctrl+shift+alt+w");
        assert_eq!(
            registered(&core),
            vec!["info:1", "next_file", "next_item", "prev_file", "prev_item"],
            "只登记当前文件的粘贴热键"
        );
        let h = Harness::new();
        let a = h.write_file("a.json", FILE_A);
        let mut core = h.core();
        core.add_files(vec![a.to_string_lossy().into_owned()])
            .unwrap();
        let a_str = a.to_string_lossy().into_owned();
        // 与导航热键冲突：保存本身成功（文件内不重复），登记时报告
        let s = core
            .save_extra(
                a_str.clone(),
                vec![ExtraEntryInput {
                    key: Some("1".into()),
                    text: "x".into(),
                    hotkey: Some("ctrl+shift+alt+x".into()),
                    auto_advance: false,
                }],
            )
            .unwrap();
        assert!(s.hotkey_errors["info:1"].contains("下一个 item"));
        assert!(!s.registered_hotkeys.contains_key("info:1"));
        // 经源码写入的冲突热键：不登记并报告
        core.save_file_content(
            a_str,
            r#"{"extra": {"1": {"text": "x", "hotkey": "ctrl+shift+alt+x"}, "2": {"text": "y", "hotkey": "ctrl+bad"}}, "items": []}"#.into(),
        )
        .unwrap();
        let s = core.snapshot();
        assert!(s.hotkey_errors["info:1"].contains("下一个 item"));
        assert!(s.hotkey_errors["info:2"].contains("热键无效"));
        assert!(!s.registered_hotkeys.contains_key("info:1"));
        // 系统拒绝登记也会报告
        let h2 = Harness::new();
        let a = h2.write_file("a.json", FILE_A);
        h2.set_fail_register();
        let mut core = h2.core();
        core.add_files(vec![a.to_string_lossy().into_owned()])
            .unwrap();
        let s = core.snapshot();
        assert!(s.hotkey_errors["info:1"].contains("无法登记"));
        assert!(!s.registered_hotkeys.contains_key("info:1"));
        // --no-hotkeys：全部不登记
        let h3 = Harness::new();
        let a = h3.write_file("a.json", FILE_A);
        let mut core = h3.core_with_hotkeys(false);
        core.add_files(vec![a.to_string_lossy().into_owned()])
            .unwrap();
        let s = core.snapshot();
        assert!(s.registered_hotkeys.is_empty());
        assert!(!s.hotkeys_enabled);
    }

    /// A-7 热键粘贴：组装文本并投递；勾选自动前进时按下的同时就前进，连按两次取到两条不同内容；
    /// 无权限时不投递、不前进并提示。
    #[tokio::test]
    async fn a7_paste_flow() {
        let (h, mut core) = setup();
        let a = core.config().files[0].clone();
        press(&mut core, "ctrl+shift+alt+1");
        {
            let q = h.paste.0.lock().unwrap();
            assert_eq!(q.len(), 1);
            assert_eq!(q[0].text, "单号A1");
            assert_eq!(
                q[0].origin,
                Some((a.clone(), 0)),
                "记录了发起时的位置，失败时回退用"
            );
            assert_eq!(q[0].settings.paste_delay_ms, 80);
        }
        assert_eq!(core.snapshot().item_index, 1, "按下的同时就前进");
        // 连按两次：第二次取到的是下一条
        press(&mut core, "ctrl+shift+alt+1");
        {
            let q = h.paste.0.lock().unwrap();
            assert_eq!(q.len(), 2);
            assert_eq!(q[1].text, "单号A2");
        }
        assert_eq!(core.snapshot().item_index, 2);
        // 队列里的请求交给 worker 能正常执行，不算失败
        let failed: Arc<Mutex<Vec<PasteRequest>>> = Arc::default();
        let f = failed.clone();
        let worker = PasteWorker::new(
            Box::new(crate::testing::FakePaster::new("")),
            Arc::new(move |r| f.lock().unwrap().push(r)),
        );
        let requests: Vec<PasteRequest> = h.paste.0.lock().unwrap().drain(..).collect();
        for req in requests {
            let job = worker.begin(&req, None).await.unwrap();
            worker.finish(job, true).await;
        }
        assert!(failed.lock().unwrap().is_empty());
        // 没有权限：不投递、不前进，发 notice
        let h = Harness::new_with_permission(false);
        let a = h.write_file("a.json", FILE_A);
        let mut core = h.core();
        core.add_files(vec![a.to_string_lossy().into_owned()])
            .unwrap();
        press(&mut core, "ctrl+shift+alt+1");
        assert!(h.paste.0.lock().unwrap().is_empty());
        assert_eq!(core.snapshot().item_index, 0);
        assert_eq!(h.sink.of(EVENT_NOTICE).len(), 1);
        assert!(
            h.sink.last_of(EVENT_NOTICE).unwrap()["message"]
                .as_str()
                .unwrap()
                .contains("⌘V")
        );
        press(&mut core, "ctrl+shift+alt+1");
        assert_eq!(h.sink.of(EVENT_NOTICE).len(), 1, "5 秒内不重复提示");
    }

    /// A-8 「粘贴后切换到下一条」按条目各自生效；粘贴失败回退；
    /// 期间手动切换过、或文件已被切走时不回退。
    #[test]
    fn a8_auto_advance_and_rollback() {
        let (h, mut core) = setup();
        let a = core.config().files[0].clone();
        press(&mut core, "ctrl+shift+alt+1");
        assert_eq!(core.snapshot().item_index, 1, "按下的同时就前进");
        press(&mut core, "ctrl+shift+alt+1");
        assert_eq!(core.snapshot().item_index, 2);
        {
            let q = h.paste.0.lock().unwrap();
            assert_eq!(q.len(), 2);
            assert_eq!(q[0].text, "单号A1");
            assert_eq!(q[1].text, "单号A2", "连按两次取到两条不同的内容");
            assert_eq!(q[1].origin, Some((a.clone(), 1)));
        }
        // 第 2 条没勾选：只粘贴，位置不动，也没有需要回退的位置
        press(&mut core, "ctrl+shift+alt+2");
        assert_eq!(core.snapshot().item_index, 2);
        assert_eq!(h.paste.0.lock().unwrap()[2].origin, None);

        let failed = |origin: Option<(PathBuf, usize)>| PasteRequest {
            text: String::new(),
            settings: PasteSettings::default(),
            origin,
        };
        // 粘贴失败：位置退回到发起时的那一条
        core.paste_failed(&failed(Some((a.clone(), 1))));
        assert_eq!(core.snapshot().item_index, 1);
        // 期间已被手动切换过：保持现状
        press(&mut core, "ctrl+shift+alt+x");
        assert_eq!(core.snapshot().item_index, 2);
        core.paste_failed(&failed(Some((a.clone(), 0))));
        assert_eq!(core.snapshot().item_index, 2);
        // 没有前进过的请求：无事发生
        core.paste_failed(&failed(None));
        assert_eq!(core.snapshot().item_index, 2);
        // 文件已被切走：不回退
        press(&mut core, "ctrl+shift+alt+w");
        assert_eq!(core.snapshot().file_index, 1);
        core.paste_failed(&failed(Some((a.clone(), 2))));
        assert_eq!(core.snapshot().file_index, 1);
        assert_eq!(core.snapshot().item_index, 0);
    }

    /// A-8b 按住不放：松开之前的重复「按下」事件只算一次；松开后可再次触发。
    #[test]
    fn a8b_hold_repeat_counts_once() {
        let (h, mut core) = setup();
        let spec = HotkeySpec::parse("ctrl+shift+alt+1").unwrap();
        core.on_hotkey_event(&spec, true);
        core.on_hotkey_event(&spec, true);
        core.on_hotkey_event(&spec, true);
        assert_eq!(
            h.paste.0.lock().unwrap().len(),
            1,
            "自动重复的按下事件不重复粘贴"
        );
        assert_eq!(core.snapshot().item_index, 1);
        core.on_hotkey_event(&spec, false);
        core.on_hotkey_event(&spec, true);
        assert_eq!(h.paste.0.lock().unwrap().len(), 2);
        assert_eq!(core.snapshot().item_index, 2);
        // 按住超过 1 秒仍未收到松开：允许再次触发（防止松开事件丢失后热键失效）
        core.down
            .insert(spec, Instant::now() - Duration::from_secs(4));
        core.on_hotkey_event(&spec, true);
        assert_eq!(h.paste.0.lock().unwrap().len(), 3);
    }

    /// A-9 热键事件：位置变化发 last-action + state-changed；位置不变只有 last-action；未登记的热键无反应。
    #[test]
    fn a9_events() {
        let (h, mut core) = setup();
        h.sink.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+x");
        assert_eq!(
            event_names(&h),
            vec!["last-action".to_string(), EVENT_STATE.to_string()]
        );
        let last = h.sink.last_of(EVENT_LAST_ACTION).unwrap();
        assert_eq!(last["label"], "下一个 item");
        assert!(last["at"].as_f64().unwrap() > 0.0);
        let state = h.sink.last_of(EVENT_STATE).unwrap();
        assert_eq!(state["item_index"], 1);
        // 粘贴（已勾选自动前进）：按下的同时位置就前进，随后才轮到粘贴流程本身
        h.sink.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+1");
        assert_eq!(
            event_names(&h),
            vec!["last-action".to_string(), EVENT_STATE.to_string()]
        );
        assert_eq!(h.paste.0.lock().unwrap().len(), 1);
        assert_eq!(core.snapshot().item_index, 2);
        assert_eq!(
            h.paste.0.lock().unwrap()[0].text,
            "单号A2",
            "文本取自按下时的那一条"
        );
        // 未登记的热键没有任何反应
        h.sink.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+9");
        assert!(h.sink.0.lock().unwrap().is_empty());
        // 只有一个文件时切换文件：位置不变，同样只有 last-action
        let single = Harness::new();
        let a = single.write_file("a.json", FILE_A);
        let mut core = single.core();
        core.add_files(vec![a.to_string_lossy().into_owned()])
            .unwrap();
        single.sink.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+w");
        assert_eq!(event_names(&single), vec!["last-action".to_string()]);
    }

    /// A-10 `version` 单调递增，`state-changed` 事件载荷等于命令返回值。
    #[test]
    fn a10_version_and_payload() {
        let (h, mut core) = setup();
        let v0 = core.snapshot().version;
        let s = core
            .navigate(Some(Action::Nav(NavAction::NextItem)), None)
            .unwrap();
        assert!(s.version > v0);
        let emitted = h.sink.last_of(EVENT_STATE).unwrap();
        assert_eq!(emitted, json_of(&s));
        let v1 = s.version;
        let s = core.set_autostart(true).unwrap();
        assert!(s.version > v1);
        assert!(s.autostart);
        assert_eq!(h.sink.last_of(EVENT_STATE).unwrap(), json_of(&s));
    }

    /// A-11 条目增删改落盘；整份内容替换可修复坏文件；重新加载。
    #[test]
    fn a11_items_and_content() {
        let (h, mut core) = setup();
        let a = core.config().files[0].clone();
        let a_str = a.to_string_lossy().into_owned();
        core.save_item(a_str.clone(), Some(0), "改".into(), "b".into())
            .unwrap();
        assert!(
            std::fs::read_to_string(&a)
                .unwrap()
                .contains("\"a\": \"改\"")
        );
        let s = core
            .save_item(a_str.clone(), None, "新".into(), String::new())
            .unwrap();
        assert_eq!((s.item_index, s.items.len()), (3, 4));
        core.delete_item(a_str.clone(), 3).unwrap();
        assert_eq!(core.snapshot().items.len(), 3);
        // 删到当前位置越界时拉回
        core.navigate(Some(Action::Nav(NavAction::NextItem)), None)
            .unwrap();
        core.navigate(Some(Action::Nav(NavAction::NextItem)), None)
            .unwrap();
        core.delete_item(a_str.clone(), 2).unwrap();
        assert_eq!(core.snapshot().item_index, 1);
        // 坏文件：error 状态、读取原文、保存后修复
        let bad = h.write_file("bad.json", "broken");
        core.add_files(vec![bad.to_string_lossy().into_owned()])
            .unwrap();
        let fc = core.get_file_content(&bad.to_string_lossy());
        assert_eq!(fc.content, "broken");
        assert!(fc.error.as_deref().unwrap().contains("JSON"));
        assert!(
            core.save_item(
                bad.to_string_lossy().into_owned(),
                None,
                "a".into(),
                "b".into()
            )
            .is_err()
        );
        let s = core
            .save_file_content(
                bad.to_string_lossy().into_owned(),
                r#"{"items": [{"a": "修好了", "b": ""}]}"#.into(),
            )
            .unwrap();
        assert!(s.files[2].error.is_none());
        assert!(bad.exists());
        core.navigate(None, Some(2)).unwrap();
        assert_eq!(core.snapshot().item.unwrap().a, "修好了");
        // 重新加载
        std::fs::write(&bad, r#"{"items": [{"a": "外部修改", "b": ""}]}"#).unwrap();
        let s = core.reload_files();
        assert_eq!(s.item.unwrap().a, "外部修改");
        assert_eq!(h.sink.of(EVENT_FILES_RELOADED).len(), 1);
    }

    /// A-12 `save_extra` 走磁盘并刷新热键；条目其他键保留；`get_file_content` 的结构信息。
    #[test]
    fn a12_save_extra_and_structure() {
        let (h, mut core) = setup();
        let a = core.config().files[0].clone();
        let a_str = a.to_string_lossy().into_owned();
        core.save_extra(
            a_str.clone(),
            vec![ExtraEntryInput {
                key: None,
                text: "${item.b}".into(),
                hotkey: Some("ctrl+shift+alt+7".into()),
                auto_advance: true,
            }],
        )
        .unwrap();
        let s = core.snapshot();
        assert_eq!(s.infos.len(), 1);
        assert_eq!(s.infos[0].key, "3");
        assert_eq!(s.infos[0].value, "");
        assert!(s.registered_hotkeys.contains_key("info:3"));
        assert!(!s.registered_hotkeys.contains_key("info:1"));
        // 数组文件：structure = array
        let arr = h.write_file("arr.json", r#"[{"a": "1", "b": ""}]"#);
        core.add_files(vec![arr.to_string_lossy().into_owned()])
            .unwrap();
        let fc = core.get_file_content(&arr.to_string_lossy());
        assert_eq!(fc.structure, Some(Structure::Array));
        assert_eq!(fc.count, 1);
    }

    /// A-13 通知开关关闭时不弹；`test_notify` 返回通知方式。
    #[test]
    fn a13_notify_switch() {
        let (h, mut core) = setup();
        core.set_config(ConfigPatch {
            notify_enabled: Some(false),
            ..Default::default()
        })
        .unwrap();
        press(&mut core, "ctrl+shift+alt+x");
        assert!(h.notify.0.lock().unwrap().is_empty());
        let r = core.test_notify();
        assert!(r.ok);
        assert_eq!(r.backend, "测试通知");
        assert_eq!(h.notify.0.lock().unwrap().len(), 1);
    }

    /// A-14 配置里的文件路径经符号链接时仍可编辑（列表里的路径是规范化后的真实路径）。
    #[cfg(unix)]
    #[test]
    fn a14_symlink_paths() {
        let (h, core) = setup();
        let link = h.dir.path().join("link.json");
        std::os::unix::fs::symlink(&core.config().files[0], &link).unwrap();
        let mut other = h.core();
        other
            .add_files(vec![link.to_string_lossy().into_owned()])
            .unwrap();
        let listed = other.config().files[0].clone();
        assert_eq!(listed, core.config().files[0], "解析成真实路径");
        other
            .save_item(
                listed.to_string_lossy().into_owned(),
                Some(0),
                "链".into(),
                String::new(),
            )
            .unwrap();
        assert!(
            std::fs::read_to_string(&core.config().files[0])
                .unwrap()
                .contains("链")
        );
    }

    /// A-15 `set_config`：深合并、导航热键变化后重新登记、非法值报错不保存。
    #[test]
    fn a15_set_config() {
        let (h, mut core) = setup();
        let s = core
            .set_config(ConfigPatch {
                hotkeys: Some(
                    [("next_item".to_string(), "ctrl+alt+n".to_string())]
                        .into_iter()
                        .collect(),
                ),
                paste_delay_ms: Some(150),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(s.hotkeys["next_item"], "ctrl+alt+n");
        assert_eq!(s.settings.paste_delay_ms, 150);
        assert!(s.registered_hotkeys["next_item"] == "ctrl+alt+n");
        press(&mut core, "ctrl+alt+n");
        assert_eq!(core.snapshot().item_index, 1);
        let err = core
            .set_config(ConfigPatch {
                hotkeys: Some(
                    [("prev_item".to_string(), "ctrl".to_string())]
                        .into_iter()
                        .collect(),
                ),
                notify_enabled: Some(false),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.to_string().contains("上一个 item"));
        assert!(core.config().notify_enabled, "校验失败不修改");
        // files 变化时重载
        let b = core.config().files[1].clone();
        let s = core
            .set_config(ConfigPatch {
                files: Some(vec![b.to_string_lossy().into_owned()]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(s.files.len(), 1);
        assert_eq!(s.file_index, 0);
        assert_eq!(s.infos[0].value, "B-B1");
        let _ = h;
    }

    /// A-16 旧文件迁移：热键与自动切换取自旧配置，前缀失效。
    #[test]
    fn a16_legacy_file() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("config.json"),
            r#"{"hotkeys": {"paste_info1": "ctrl+shift+alt+9"}, "auto_advance_fields": {"info1": true}}"#,
        )
        .unwrap();
        let h = Harness::with_permission(dir, config_dir, true);
        let old = h.write_file(
            "old.json",
            r#"{"prefix": "P", "extra": {"info1": "${item.a}"}, "items": [{"a": "旧", "b": ""}]}"#,
        );
        let mut core = h.core();
        core.add_files(vec![old.to_string_lossy().into_owned()])
            .unwrap();
        let s = core.snapshot();
        assert_eq!(s.infos[0].hotkey, "ctrl+shift+alt+9");
        assert!(s.infos[0].auto_advance);
        assert_eq!(s.infos[0].value, "旧");
        assert_eq!(s.registered_hotkeys["info:1"], "ctrl+shift+alt+9");
        let text = std::fs::read_to_string(&old).unwrap();
        assert!(text.contains("prefix"), "加载时不改写文件");
        press(&mut core, "ctrl+shift+alt+9");
        assert_eq!(h.paste.0.lock().unwrap()[0].text, "旧");
    }

    /// A-17 没有文件 / 文件出错时，粘贴与条目切换静默不执行。
    #[test]
    fn a17_silent_when_empty() {
        let h = Harness::new();
        let mut core = h.core();
        press(&mut core, "ctrl+shift+alt+x");
        press(&mut core, "ctrl+shift+alt+1");
        assert_eq!(core.snapshot().item_index, 0);
        assert!(h.paste.0.lock().unwrap().is_empty());
        let bad = h.write_file("bad.json", "nope");
        core.add_files(vec![bad.to_string_lossy().into_owned()])
            .unwrap();
        press(&mut core, "ctrl+shift+alt+1");
        assert!(h.paste.0.lock().unwrap().is_empty());
        assert_eq!(h.sink.of(EVENT_STATE).len(), 1, "热键没有改变任何状态");
        // 文件能解析、也配了公共信息，但没有任何条目：同样静默不执行
        let empty = h.write_file(
            "empty.json",
            r#"{"extra": {"1": {"text": "x", "hotkey": "ctrl+shift+alt+1", "auto_advance": true}}, "items": []}"#,
        );
        core.add_files(vec![empty.to_string_lossy().into_owned()])
            .unwrap();
        press(&mut core, "ctrl+shift+alt+1");
        assert!(h.paste.0.lock().unwrap().is_empty(), "空文件不粘贴");
        assert_eq!(core.snapshot().item_index, 0);
    }

    /// 把热键后端的调用序列拆成（注销，登记）两段：登记必须全部排在注销之后
    /// （系统不允许重复登记同一个热键）。每段内部按字母序排好再比较，不依赖热键位序。
    fn call_phases(calls: &[String]) -> (Vec<&str>, Vec<&str>) {
        let split = calls
            .iter()
            .position(|c| c.starts_with('+'))
            .unwrap_or(calls.len());
        let (unregister, register) = calls.split_at(split);
        assert!(
            register.iter().all(|c| c.starts_with('+')),
            "注销必须全部排在登记之前：{calls:?}"
        );
        let mut unregister: Vec<&str> = unregister.iter().map(String::as_str).collect();
        let mut register: Vec<&str> = register.iter().map(String::as_str).collect();
        unregister.sort_unstable();
        register.sort_unstable();
        (unregister, register)
    }

    /// A-18 两个文件把同一个热键给了不同编号的公共信息：切换文件时，换了归属的热键**先注销、再按新文件的
    /// 动作重新登记**（登记全部排在注销之后），按下时粘贴的是当前文件里用它的那一条；归属没变的热键保持登记、
    /// 不惊动系统。不切换文件、只改当前文件里的热键归属（源码编辑）同样如此。
    #[test]
    fn a18_shared_hotkey_follows_file() {
        let h = Harness::new();
        let a = h.write_file(
            "a.json",
            r#"{"extra": {
                "1": {"text": "A-1", "hotkey": "ctrl+shift+alt+1"},
                "2": {"text": "A-2", "hotkey": "ctrl+shift+alt+2"},
                "3": {"text": "A-3", "hotkey": "ctrl+shift+alt+3"}
            }, "items": [{"a": "A1", "b": ""}]}"#,
        );
        // b.json：1 号沿用同一个热键；2 号的热键换给 5 号；3 号的热键不再使用；多了一条 6 号
        let b = h.write_file(
            "b.json",
            r#"{"extra": {
                "1": {"text": "B-1", "hotkey": "ctrl+shift+alt+1"},
                "5": {"text": "B-5", "hotkey": "ctrl+shift+alt+2"},
                "6": {"text": "B-6", "hotkey": "ctrl+shift+alt+7"}
            }, "items": [{"a": "B1", "b": ""}]}"#,
        );
        let mut core = h.core();
        core.add_files(vec![
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        ])
        .unwrap();
        let texts = |h: &Harness| -> Vec<String> {
            h.paste
                .0
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.text.clone())
                .collect()
        };
        press(&mut core, "ctrl+shift+alt+2");
        assert_eq!(texts(&h), ["A-2"]);

        // 切到 b.json：换了归属的 2 号、不再使用的 3 号先注销，再登记新文件要用的
        h.clear_hotkey_calls();
        press(&mut core, "ctrl+shift+alt+w");
        let s = core.snapshot();
        assert_eq!(s.file_index, 1);
        assert!(s.hotkey_errors.is_empty(), "两个文件各自内部不重复");
        assert_eq!(
            call_phases(&h.hotkey_calls()),
            (
                vec!["-ctrl+shift+alt+2", "-ctrl+shift+alt+3"],
                vec!["+ctrl+shift+alt+2", "+ctrl+shift+alt+7"],
            ),
            "1 号热键归属没变，保持登记"
        );
        assert_eq!(s.registered_hotkeys.len(), 7, "4 个导航 + 3 条公共信息");
        assert_eq!(s.registered_hotkeys["info:5"], "ctrl+shift+alt+2");
        assert_eq!(s.registered_hotkeys["info:6"], "ctrl+shift+alt+7");
        let registered: Vec<Option<&str>> =
            s.infos.iter().map(|i| i.registered.as_deref()).collect();
        assert_eq!(
            registered,
            vec![
                Some("ctrl+shift+alt+1"),
                Some("ctrl+shift+alt+2"),
                Some("ctrl+shift+alt+7")
            ]
        );
        h.paste.0.lock().unwrap().clear();
        for key in ["1", "2", "7", "3"] {
            press(&mut core, &format!("ctrl+shift+alt+{key}"));
        }
        assert_eq!(
            texts(&h),
            ["B-1", "B-5", "B-6"],
            "按下的是 b.json 里用这些热键的条目；3 号热键已注销"
        );

        // 不切换文件，只把当前文件里的热键换给另一条（源码编辑）：同样先注销、再按新归属登记
        h.clear_hotkey_calls();
        let b_str = core.config().files[1].to_string_lossy().into_owned();
        core.save_file_content(
            b_str,
            r#"{"extra": {"9": {"text": "B-9", "hotkey": "ctrl+shift+alt+1"}}, "items": [{"a": "B1", "b": ""}]}"#.into(),
        )
        .unwrap();
        assert_eq!(
            call_phases(&h.hotkey_calls()),
            (
                vec![
                    "-ctrl+shift+alt+1",
                    "-ctrl+shift+alt+2",
                    "-ctrl+shift+alt+7"
                ],
                vec!["+ctrl+shift+alt+1"],
            )
        );
        h.paste.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+1");
        assert_eq!(texts(&h), ["B-9"]);

        // 切回 a.json：热键按 a.json 重新归属
        press(&mut core, "ctrl+shift+alt+q");
        assert_eq!(core.snapshot().file_index, 0);
        h.paste.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+1");
        press(&mut core, "ctrl+shift+alt+2");
        press(&mut core, "ctrl+shift+alt+3");
        assert_eq!(texts(&h), ["A-1", "A-2", "A-3"]);
        // 状态里的登记表与「系统」里实际登记的热键始终一致
        let mut mine: Vec<String> = core
            .registered_hotkeys()
            .keys()
            .map(|s| s.display())
            .collect();
        mine.sort();
        assert_eq!(mine, h.system_hotkeys());
        // 页面上切换文件走的是同一条路径
        core.navigate(None, Some(1)).unwrap();
        h.paste.0.lock().unwrap().clear();
        press(&mut core, "ctrl+shift+alt+1");
        assert_eq!(texts(&h), ["B-9"]);
    }

    /// A-19 两个导航动作互换热键：先把「下一个 item」设成与「上一个 item」相同（登记时被占、报重复），
    /// 再把「上一个 item」改到别的键——原来的热键要先注销、再按新动作登记，按下时触发的是**现在**拥有它的动作。
    #[test]
    fn a19_nav_hotkey_rebinds_after_swap() {
        let (h, mut core) = setup();
        let patch = |id: &str, hotkey: &str| ConfigPatch {
            hotkeys: Some([(id.to_string(), hotkey.to_string())].into_iter().collect()),
            ..Default::default()
        };
        let s = core
            .set_config(patch("next_item", "ctrl+shift+alt+z"))
            .unwrap();
        assert!(
            s.hotkey_errors["next_item"].contains("上一个 item"),
            "同一个热键只能属于一个动作"
        );
        assert!(!s.registered_hotkeys.contains_key("next_item"));
        h.clear_hotkey_calls();
        // 「上一个 item」让出这个热键：它归「下一个 item」
        let s = core.set_config(patch("prev_item", "ctrl+alt+p")).unwrap();
        assert!(s.hotkey_errors.is_empty(), "{:?}", s.hotkey_errors);
        assert_eq!(s.registered_hotkeys["next_item"], "ctrl+shift+alt+z");
        assert_eq!(s.registered_hotkeys["prev_item"], "ctrl+alt+p");
        assert_eq!(
            call_phases(&h.hotkey_calls()),
            (
                vec!["-ctrl+shift+alt+z"],
                vec!["+ctrl+alt+p", "+ctrl+shift+alt+z"],
            ),
            "换了动作的热键先注销、再重新登记"
        );
        press(&mut core, "ctrl+shift+alt+z");
        assert_eq!(core.snapshot().item_index, 1, "现在是「下一个 item」");
        press(&mut core, "ctrl+alt+p");
        assert_eq!(core.snapshot().item_index, 0, "现在是「上一个 item」");
    }
}
