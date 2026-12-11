//! fastcv：跨平台快速粘贴工具（doc/01 §5）。
//!
//! 分层：
//! - 纯逻辑：`config` / `store` / `template` / `navigator` / `hotkey` / `notify` 的合并逻辑
//! - 平台适配：`platform`（trait + Tauri / 系统实现）、`paster`（流程 + trait）、`permissions`
//! - Tauri 胶水：`commands` / `state` / `tray` / 本文件的 `run`

pub mod actions;
pub mod commands;
pub mod config;
pub mod error;
pub mod hotkey;
pub mod navigator;
pub mod notify;
pub mod paster;
pub mod permissions;
pub mod platform;
pub mod state;
pub mod store;
pub mod template;
#[cfg(feature = "testing")]
pub mod testing;
pub mod tray;
pub mod util;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tauri::{Emitter, Manager};

use crate::error::AppError;
use crate::paster::PasteWorker;
use crate::state::{Core, CoreParts, EventSink, SharedCore};
use crate::tray::TrayState;

/// 把状态变化推送给前端。
struct TauriSink(tauri::AppHandle);

impl EventSink for TauriSink {
    fn emit(&self, event: &str, payload: &Value) {
        if let Err(e) = self.0.emit(event, payload.clone()) {
            log::warn!("向前端推送事件失败（{event}）：{e}");
        }
    }
}

/// 全局快捷键回调：按下与松开都交给状态机（松开用于识别「按住不放」的自动重复），
/// 并显式转回主线程（插件在 Windows / Linux 上是从它自己的线程回调的，而状态只允许在主线程修改）。
fn on_global_shortcut(
    app: &tauri::AppHandle,
    shortcut: &tauri_plugin_global_shortcut::Shortcut,
    event: tauri_plugin_global_shortcut::ShortcutEvent,
) {
    use tauri_plugin_global_shortcut::ShortcutState;
    let pressed = event.state == ShortcutState::Pressed;
    let spec = hotkey::HotkeySpec::from_shortcut(shortcut);
    let target = app.clone();
    if let Err(e) = app.run_on_main_thread(move || {
        if let Some(core) = target.try_state::<SharedCore>() {
            core.lock().on_hotkey_event(&spec, pressed);
        }
    }) {
        log::warn!("无法把热键事件转到主线程：{e}");
    }
}

/// 数据目录：环境变量 `FASTCV_CONFIG_DIR`（非空）优先，否则用 Tauri 的应用配置目录。
fn config_dir(app: &tauri::AppHandle) -> Result<PathBuf, AppError> {
    if let Some(dir) = std::env::var_os("FASTCV_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return util::expand_user_path(&dir.to_string_lossy()).map_err(AppError::from);
    }
    app.path()
        .app_config_dir()
        .map_err(|e| AppError::platform(format!("无法确定配置目录：{e}")))
}

fn setup(app: &mut tauri::App, hotkeys_enabled: bool) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();

    // 系统通知：常驻任务，合并 120 ms 内的请求（macOS 走 osascript，其他平台走通知插件）
    let notifier = platform::make_notifier(&handle);
    log::info!("系统通知：{}", notifier.backend_name());
    let (notify_queue, notify_rx) =
        notify::ChannelNotifyQueue::new(platform::notify_backend_name());
    tauri::async_runtime::spawn(notify::run_loop(notify_rx, notifier));

    // 粘贴：常驻任务，按顺序处理队列里的请求；失败时回到主线程回退位置
    let (paste_queue, paste_rx) = paster::ChannelPasteQueue::new();
    let fail_handle = handle.clone();
    let worker = PasteWorker::new(
        Box::new(platform::SystemPaster::default()),
        Arc::new(move |req| {
            let handle = fail_handle.clone();
            let target = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                if let Some(core) = target.try_state::<SharedCore>() {
                    core.lock().paste_failed(&req);
                }
            });
        }),
    );
    let worker = Arc::new(worker);
    tauri::async_runtime::spawn(paster::run_loop(paste_rx, worker.clone()));
    // 预热：提前创建剪贴板 / 按键注入的句柄，首次粘贴不必再等
    tauri::async_runtime::spawn(async move { worker.warm_up().await });

    // 应用状态
    let parts = CoreParts {
        config_dir: config_dir(&handle)?,
        sink: Arc::new(TauriSink(handle.clone())),
        hotkey_backend: Arc::new(Mutex::new(Box::new(platform::TauriHotkeyBackend(
            handle.clone(),
        )))),
        paste: paste_queue,
        notify: notify_queue,
        autostart: Arc::new(platform::TauriAutostart(handle.clone())),
        permission: Arc::new(platform::SystemPermission),
    };
    let core = Core::new(parts, hotkeys_enabled)?;
    core.log_startup();
    app.manage(SharedCore::new(core));

    // 托盘
    match tray::setup(app) {
        Ok(()) => tray::mark_available(app.handle(), true),
        Err(e) => {
            log::error!("创建托盘失败（关闭窗口将直接退出）：{e}");
            tray::mark_available(app.handle(), false);
        }
    }

    // 窗口配置为启动时隐藏，这里等状态就绪后再显示，避免首帧空白
    if let Some(window) = app.get_webview_window("main")
        && let Err(e) = window.show()
    {
        log::warn!("显示主窗口失败：{e}");
    }
    Ok(())
}

pub fn run() {
    let hotkeys_enabled = !std::env::args().any(|a| a == "--no-hotkeys");
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    log::info!(
        "fastcv 启动{}",
        if hotkeys_enabled {
            ""
        } else {
            "（--no-hotkeys：不登记全局热键）"
        }
    );

    let builder = tauri::Builder::default().plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(on_global_shortcut)
            .build(),
    );
    // macOS 的通知走系统 osascript（见 platform::ScriptNotifier），不加载通知插件
    #[cfg(not(target_os = "macos"))]
    let builder = builder.plugin(tauri_plugin_notification::init());
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_opener::init())
        // 标准菜单：macOS 的输入框依赖 Edit 菜单里的 ⌘C / ⌘V / ⌘X / ⌘A，App 菜单里有 ⌘Q
        .menu(tauri::menu::Menu::default)
        .manage(TrayState::default())
        .invoke_handler(commands::handler())
        .setup(move |app| setup(app, hotkeys_enabled))
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                tray::on_close_requested(window, api);
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_, event| {
            // 正常退出时留一行日志：没有这一行却不见了，说明是被系统终止的（崩溃）
            if let tauri::RunEvent::Exit = event {
                log::info!("fastcv 退出");
            }
        });
}
