//! 平台适配层：与系统交互的唯一边界。
//!
//! Core 只依赖这里的 trait（`HotkeyBackend` / `Autostart` / `PermissionProbe`）以及
//! `paster::Paster`、`notify::Notifier`；测试注入 `testing` 模块里的 Fake 实现。

use enigo::Keyboard;
use std::sync::Arc;

use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_global_shortcut::GlobalShortcutExt;
#[cfg(not(target_os = "macos"))]
use tauri_plugin_notification::NotificationExt;

use crate::hotkey::HotkeySpec;
use crate::paster::Paster;
use crate::permissions::{self, AccessInfo};

/// 全局热键登记。
pub trait HotkeyBackend: Send {
    fn register(&mut self, spec: &HotkeySpec) -> Result<(), String>;
    fn unregister(&mut self, spec: &HotkeySpec) -> Result<(), String>;
}

/// 开机自启。
pub trait Autostart: Send + Sync {
    fn is_enabled(&self) -> bool;
    fn set_enabled(&self, enabled: bool) -> Result<(), String>;
}

/// 模拟按键的权限。
pub trait PermissionProbe: Send + Sync {
    fn can_post(&self) -> bool;
    fn access(&self) -> Option<AccessInfo>;
}

/// `tauri-plugin-global-shortcut`。
pub struct TauriHotkeyBackend(pub AppHandle);

impl HotkeyBackend for TauriHotkeyBackend {
    fn register(&mut self, spec: &HotkeySpec) -> Result<(), String> {
        self.0
            .global_shortcut()
            .register(spec.to_shortcut())
            .map_err(|e| e.to_string())
    }

    fn unregister(&mut self, spec: &HotkeySpec) -> Result<(), String> {
        self.0
            .global_shortcut()
            .unregister(spec.to_shortcut())
            .map_err(|e| e.to_string())
    }
}

/// `tauri-plugin-autostart`。
pub struct TauriAutostart(pub AppHandle);

impl Autostart for TauriAutostart {
    fn is_enabled(&self) -> bool {
        self.0.autolaunch().is_enabled().unwrap_or_else(|e| {
            log::warn!("读取开机自启状态失败：{e}");
            false
        })
    }

    fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        let manager = self.0.autolaunch();
        if enabled {
            manager.enable().map_err(|e| e.to_string())
        } else {
            manager.disable().map_err(|e| e.to_string())
        }
    }
}

/// 真实的系统权限查询。
pub struct SystemPermission;

impl PermissionProbe for SystemPermission {
    fn can_post(&self) -> bool {
        permissions::can_post()
    }

    fn access(&self) -> Option<AccessInfo> {
        permissions::access()
    }
}

/// 系统剪贴板（arboard）+ 按键注入（enigo）。
///
/// 两者都**懒创建并缓存**：macOS 上 `Enigo::new` 需要「辅助功能」已授权，
/// 启动时创建会因未授权失败，改成首次粘贴时再试，用户授权后无需重启即可恢复。
#[derive(Default)]
pub struct SystemPaster {
    clipboard: Option<arboard::Clipboard>,
    enigo: Option<enigo::Enigo>,
}

impl SystemPaster {
    fn clipboard(&mut self) -> Result<&mut arboard::Clipboard, String> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
        }
        Ok(self.clipboard.as_mut().expect("clipboard 已初始化"))
    }

    fn enigo(&mut self) -> Result<&mut enigo::Enigo, String> {
        if self.enigo.is_none() {
            let settings = enigo::Settings {
                // 不弹系统授权弹窗：页面顶部会给出明确的授权指引
                open_prompt_to_get_permissions: false,
                ..Default::default()
            };
            self.enigo = Some(match enigo::Enigo::new(&settings) {
                Ok(e) => e,
                Err(enigo::NewConError::NoPermission) => {
                    return Err("没有「辅助功能」权限，无法模拟 ⌘V".into());
                }
                Err(e) => return Err(format!("无法连接输入系统：{e}")),
            });
        }
        Ok(self.enigo.as_mut().expect("enigo 已初始化"))
    }
}

impl Paster for SystemPaster {
    fn can_post(&self) -> bool {
        permissions::can_post()
    }

    fn get_text(&mut self) -> Result<String, String> {
        self.clipboard()?.get_text().map_err(|e| e.to_string())
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        self.clipboard()?
            .set_text(text.to_string())
            .map_err(|e| e.to_string())
    }

    /// 预热：提前创建剪贴板句柄（实测约 13 ms），首次粘贴不必再付这笔开销；
    /// 按键注入的句柄在有「辅助功能」权限时一并建好，没权限就等首次粘贴再试（不算错误）。
    fn warm_up(&mut self) {
        let _ = self.clipboard();
        if self.can_post() {
            let _ = self.enigo();
        }
    }

    fn paste(&mut self) -> Result<(), String> {
        let enigo = self.enigo()?;
        let modifier = paste_modifier();
        enigo
            .key(modifier, enigo::Direction::Press)
            .map_err(|e| e.to_string())?;
        let result = enigo.key(paste_key(), enigo::Direction::Click);
        // 不论成败都要松开修饰键，不能把 ⌘ / Ctrl 留在按下状态
        let release = enigo.key(modifier, enigo::Direction::Release);
        result.and(release).map_err(|e| e.to_string())
    }
}

/// 粘贴快捷键的修饰键：macOS ⌘，其他平台 Ctrl。
fn paste_modifier() -> enigo::Key {
    if cfg!(target_os = "macos") {
        enigo::Key::Meta
    } else {
        enigo::Key::Control
    }
}

/// 粘贴快捷键的主键，用**固定的虚拟键码**：macOS `kVK_ANSI_V`、Windows `VK_V`、X11 keysym `'v'`。
///
/// 不能用 `Key::Unicode('v')`：enigo 在 macOS 上会把字符经 HIToolbox 的输入法接口换算成键码，
/// 而那组接口只允许在主线程调用——粘贴流程跑在后台线程，系统走到「校验输入法」的分支时就会
/// 触发断言、整个进程被杀（崩溃报告里的 `dispatch_assert_queue_fail` 即此）。
/// 固定键码只依赖物理键位，与输入法、键盘布局无关。
fn paste_key() -> enigo::Key {
    if cfg!(target_os = "macos") {
        enigo::Key::Other(0x09)
    } else if cfg!(target_os = "windows") {
        enigo::Key::Other(0x56)
    } else if cfg!(target_os = "linux") {
        enigo::Key::Other(0x76)
    } else {
        enigo::Key::Unicode('v')
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::{paste_key, paste_modifier};
    use core_graphics::event::CGKeyCode;

    /// K-1（macOS）粘贴键换算成固定的虚拟键码：V = 9、⌘ = 55；不经过输入法 / 键盘布局。
    #[test]
    fn paste_key_is_fixed_virtual_keycode() {
        let key: CGKeyCode = paste_key().try_into().expect("固定键码总能转换");
        assert_eq!(key, 0x09, "kVK_ANSI_V");
        let meta: CGKeyCode = paste_modifier().try_into().expect("⌘");
        assert_eq!(meta, 0x37, "kVK_Command");
    }
}

/// 创建通知实现：macOS 用系统 `osascript`，其他平台用 `tauri-plugin-notification`。
#[cfg_attr(target_os = "macos", allow(unused_variables))]
pub fn make_notifier(app: &AppHandle) -> Arc<dyn crate::notify::Notifier> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(ScriptNotifier)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(TauriNotifier(app.clone()))
    }
}

/// Windows / Linux：`tauri-plugin-notification`。
#[cfg(not(target_os = "macos"))]
pub struct TauriNotifier(pub AppHandle);

#[cfg(not(target_os = "macos"))]
impl crate::notify::Notifier for TauriNotifier {
    fn show(&self, title: &str, body: &str) -> Result<(), String> {
        self.0
            .notification()
            .builder()
            .title(title.to_string())
            .body(body.to_string())
            .show()
            .map_err(|e| e.to_string())
    }

    fn backend_name(&self) -> &'static str {
        notify_backend_name()
    }
}

/// macOS：经系统的 `osascript`（`display notification`）发通知，与 Python 版相同。
///
/// 不用 `tauri-plugin-notification`：它在开发模式下把通知伪装成「终端」应用发出——用户用的不是
/// Terminal.app、或「终端」没开通知权限时就完全看不到；底层又是已废弃的 `NSUserNotificationCenter`，
/// 被系统丢弃时也不报错（在本机 macOS 27.3 上实测：调用返回成功，但通知不出现）。
/// `osascript` 以「脚本编辑器」的身份发出，与开发 / 打包、用哪个终端都无关。
#[cfg(target_os = "macos")]
pub struct ScriptNotifier;

#[cfg(target_os = "macos")]
impl crate::notify::Notifier for ScriptNotifier {
    fn show(&self, title: &str, body: &str) -> Result<(), String> {
        // 在后台通知任务里调用，osascript 启动约 140 ms，不拖慢热键与粘贴
        let script = format!(
            "display notification {} with title {}",
            applescript_string(body),
            applescript_string(title)
        );
        let output = std::process::Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output()
            .map_err(|e| format!("无法运行 osascript：{e}"))?;
        if !output.status.success() {
            return Err(format!(
                "osascript 退出状态 {}：{}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }

    fn backend_name(&self) -> &'static str {
        notify_backend_name()
    }
}

/// 把文本转成 AppleScript 字符串字面量（转义反斜杠与双引号）。
#[cfg(any(target_os = "macos", test))]
fn applescript_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn notify_backend_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS 通知中心（osascript）"
    } else if cfg!(target_os = "linux") {
        "桌面通知（D-Bus）"
    } else {
        "Windows 通知"
    }
}

#[cfg(test)]
mod notifier_tests {
    use super::applescript_string;

    /// N-1（通知）AppleScript 字符串转义：正文里的引号、反斜杠、换行都不能破坏脚本。
    #[test]
    fn applescript_string_escapes() {
        assert_eq!(applescript_string("单号：JT123"), "\"单号：JT123\"");
        assert_eq!(applescript_string("a\"b"), "\"a\\\"b\"");
        assert_eq!(applescript_string("C:\\路径"), "\"C:\\\\路径\"");
        assert_eq!(applescript_string("第一行\n第二行"), "\"第一行\n第二行\"");
    }
}
