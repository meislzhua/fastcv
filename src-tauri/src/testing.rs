//! 测试替身：只在 `cargo test`（`testing` feature）下编译，生产二进制不包含。
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::hotkey::HotkeySpec;
use crate::paster::{PasteRequest, Paster};
use crate::platform::{Autostart, HotkeyBackend, PermissionProbe};
use crate::state::EventSink;

/// 记录全部事件（`state-changed` / `last-action` / `notice` …）。
#[derive(Debug, Default)]
pub struct RecordingSink(pub Mutex<Vec<(String, Value)>>);

impl RecordingSink {
    pub fn of(&self, event: &str) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(e, _)| e == event)
            .map(|(_, v)| v.clone())
            .collect()
    }

    pub fn last_of(&self, event: &str) -> Option<Value> {
        self.of(event).last().cloned()
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: &str, payload: &Value) {
        self.0
            .lock()
            .unwrap()
            .push((event.to_string(), payload.clone()));
    }
}

/// 记录登记 / 注销的热键；可选让登记失败。
#[derive(Default)]
pub struct FakeHotkeyBackend {
    pub registered: Mutex<Vec<HotkeySpec>>,
    pub calls: Mutex<Vec<String>>,
    pub fail_register: bool,
}

impl HotkeyBackend for FakeHotkeyBackend {
    fn register(&mut self, spec: &HotkeySpec) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("+{spec}"));
        if self.fail_register {
            return Err("系统拒绝".into());
        }
        self.registered.lock().unwrap().push(*spec);
        Ok(())
    }

    fn unregister(&mut self, spec: &HotkeySpec) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("-{spec}"));
        self.registered.lock().unwrap().retain(|s| s != spec);
        Ok(())
    }
}

/// 开机自启的可控实现。
#[derive(Default)]
pub struct FakeAutostart(pub AtomicBool);

impl Autostart for FakeAutostart {
    fn is_enabled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.0.store(enabled, Ordering::SeqCst);
        Ok(())
    }
}

/// 固定结果的权限探针。
#[derive(Debug, Clone, Copy)]
pub struct FixedPermission(pub bool);

impl PermissionProbe for FixedPermission {
    fn can_post(&self) -> bool {
        self.0
    }

    fn access(&self) -> Option<crate::permissions::AccessInfo> {
        Some(crate::permissions::AccessInfo {
            post: self.0,
            advice: crate::permissions::advice_for(self.0),
        })
    }
}

#[derive(Debug, Default)]
pub struct FakePasterState {
    pub log: Vec<String>,
    pub clipboard: Option<String>,
}

/// 记录调用序列的剪贴板 + 按键注入。
#[derive(Debug)]
pub struct FakePaster {
    pub state: Arc<Mutex<FakePasterState>>,
    pub can_post: bool,
    pub fail_get: bool,
    pub fail_set: bool,
    pub fail_paste: bool,
    /// 恢复前的检查（第二次 get）之前把剪贴板换成这个值，模拟用户复制了新内容。
    pub user_copies_before_check: Option<String>,
    gets: usize,
}

impl FakePaster {
    pub fn new(clipboard: &str) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakePasterState {
                log: Vec::new(),
                clipboard: Some(clipboard.to_string()),
            })),
            can_post: true,
            fail_get: false,
            fail_set: false,
            fail_paste: false,
            user_copies_before_check: None,
            gets: 0,
        }
    }

    pub fn state(&self) -> Arc<Mutex<FakePasterState>> {
        self.state.clone()
    }
}

impl Paster for FakePaster {
    fn can_post(&self) -> bool {
        self.can_post
    }

    fn get_text(&mut self) -> Result<String, String> {
        self.state.lock().unwrap().log.push("get".into());
        self.gets += 1;
        if self.fail_get {
            return Err("剪贴板里没有文本".into());
        }
        if self.gets == 2
            && let Some(user) = self.user_copies_before_check.take()
        {
            self.state.lock().unwrap().clipboard = Some(user);
        }
        Ok(self
            .state
            .lock()
            .unwrap()
            .clipboard
            .clone()
            .unwrap_or_default())
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        self.state.lock().unwrap().log.push(format!("set:{text}"));
        if self.fail_set {
            return Err("写入失败".into());
        }
        self.state.lock().unwrap().clipboard = Some(text.to_string());
        Ok(())
    }

    fn paste(&mut self) -> Result<(), String> {
        self.state.lock().unwrap().log.push("paste".into());
        if self.fail_paste {
            return Err("注入失败".into());
        }
        Ok(())
    }
}

/// 直接记录请求的粘贴队列（测试里再交给 worker 处理）。
#[derive(Debug, Default)]
pub struct RecordingPasteQueue(pub Mutex<Vec<PasteRequest>>);

impl crate::paster::PasteQueue for RecordingPasteQueue {
    fn submit(&self, req: PasteRequest) {
        self.0.lock().unwrap().push(req);
    }
}

/// 直接记录的通知队列（绕过合并，便于断言）。
#[derive(Debug, Default)]
pub struct RecordingNotifyQueue(pub Mutex<Vec<(String, String)>>);

impl crate::notify::NotifyQueue for RecordingNotifyQueue {
    fn submit(&self, title: String, body: String) {
        self.0.lock().unwrap().push((title, body));
    }

    fn backend_name(&self) -> &'static str {
        "测试通知"
    }
}

/// 一套完整的测试环境：临时数据目录 + 记录型的各组件 + 可随时重建的 `Core`。
pub struct Harness {
    pub dir: tempfile::TempDir,
    pub config_dir: PathBuf,
    pub config_path: PathBuf,
    pub sink: Arc<RecordingSink>,
    pub hotkeys: Arc<Mutex<Box<dyn HotkeyBackend>>>,
    pub paste: Arc<RecordingPasteQueue>,
    pub notify: Arc<RecordingNotifyQueue>,
    pub autostart: Arc<FakeAutostart>,
    pub permission: Arc<FixedPermission>,
}

impl Harness {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("cfg");
        Self::with_permission(dir, config_dir, true)
    }

    pub fn new_with_permission(can_post: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("cfg");
        Self::with_permission(dir, config_dir, can_post)
    }

    pub fn with_permission(dir: tempfile::TempDir, config_dir: PathBuf, can_post: bool) -> Self {
        Self {
            config_path: config_dir.join("config.json"),
            dir,
            config_dir,
            sink: Arc::default(),
            hotkeys: Arc::new(Mutex::new(Box::new(FakeHotkeyBackend::default()))),
            paste: Arc::default(),
            notify: Arc::default(),
            autostart: Arc::default(),
            permission: Arc::new(FixedPermission(can_post)),
        }
    }

    /// 让之后的所有热键登记都失败（模拟系统拒绝）。
    pub fn set_fail_register(&self) {
        *self.hotkeys.lock().unwrap() = Box::new(FakeHotkeyBackend {
            fail_register: true,
            ..Default::default()
        });
    }

    pub fn parts(&self) -> crate::state::CoreParts {
        crate::state::CoreParts {
            config_dir: self.config_dir.clone(),
            sink: self.sink.clone(),
            hotkey_backend: self.hotkeys.clone(),
            paste: self.paste.clone(),
            notify: self.notify.clone(),
            autostart: self.autostart.clone(),
            permission: self.permission.clone(),
        }
    }

    pub fn core(&self) -> crate::state::Core {
        self.core_with_hotkeys(true)
    }

    pub fn core_with_hotkeys(&self, enabled: bool) -> crate::state::Core {
        crate::state::Core::new(self.parts(), enabled).unwrap()
    }

    /// 写一个信息文件到临时目录，返回规范化后的路径。
    pub fn write_file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        crate::util::normalize_path(&path)
    }
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}
