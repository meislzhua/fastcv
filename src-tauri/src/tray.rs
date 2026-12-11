//! 系统托盘：常驻图标，左键切换窗口显隐，菜单「显示主窗口 / 退出」。
//!
//! 托盘创建失败（例如 Linux 缺少 AppIndicator 组件）时不影响其他功能，
//! 但此时关闭窗口会直接退出，否则窗口隐藏后无法再打开。

use std::sync::atomic::{AtomicBool, Ordering};

use crate::state::SharedCore;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Runtime};

/// 托盘是否创建成功；关闭窗口时的行为取决于它。
#[derive(Debug, Default)]
pub struct TrayState(pub AtomicBool);

/// macOS 菜单栏用单色 template 图（自动适配深浅色）；其他平台用彩色图标。
#[cfg(target_os = "macos")]
const TRAY_ICON: &[u8] = include_bytes!("../icons/tray-template.png");
#[cfg(not(target_os = "macos"))]
const TRAY_ICON: &[u8] = include_bytes!("../icons/64x64.png");

fn show_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// 从托盘打开窗口：顺便重新读取磁盘上的信息文件（用户可能在别处改过）。
fn on_open_window<R: Runtime>(app: &AppHandle<R>) {
    show_main_window(app);
    if let Some(core) = app.try_state::<SharedCore>() {
        core.lock().reload_files();
    }
}

fn toggle_window<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let visible_and_focused =
        window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false);
    if visible_and_focused {
        let _ = window.hide();
    } else {
        on_open_window(app);
    }
}

/// 创建托盘；失败只记日志，由调用方记录「托盘不可用」。
pub fn setup(app: &tauri::App) -> Result<(), tauri::Error> {
    let show = tauri::menu::MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let quit = tauri::menu::MenuItem::with_id(app, "quit", "退出 fastcv", true, None::<&str>)?;
    let menu = tauri::menu::Menu::with_items(app, &[&show, &quit])?;
    let icon = tauri::image::Image::from_bytes(TRAY_ICON)?;
    let builder = TrayIconBuilder::with_id("main")
        .menu(&menu)
        .tooltip("fastcv")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => on_open_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_window(tray.app_handle());
            }
        });
    #[cfg(target_os = "macos")]
    let builder = builder.icon_templated(icon);
    #[cfg(not(target_os = "macos"))]
    let builder = builder.icon(icon);
    builder.build(app)?;
    Ok(())
}

/// 关闭按钮 = 隐藏到托盘；托盘不可用时直接退出，避免窗口「不见了」也退不掉。
pub fn on_close_requested<R: Runtime>(window: &tauri::Window<R>, api: &tauri::CloseRequestApi) {
    let app = window.app_handle();
    let tray_available = app
        .try_state::<TrayState>()
        .map(|s| s.0.load(Ordering::SeqCst))
        .unwrap_or(false);
    if tray_available {
        api.prevent_close();
        let _ = window.hide();
    } else {
        app.exit(0);
    }
}

pub fn mark_available(app: &AppHandle, available: bool) {
    if let Some(state) = app.try_state::<TrayState>() {
        state.0.store(available, Ordering::SeqCst);
    }
}
