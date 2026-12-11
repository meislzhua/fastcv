//! 全部 IPC 命令（doc/04 §2.2）。
//!
//! 都是**同步命令**：Tauri 在主线程执行它们，与热键回调串行，状态修改不需要跨线程协调。
//! 修改类命令成功时直接返回最新快照（随后到达的同版本 `state-changed` 事件由前端去重）。
//! 参数名统一 snake_case（`rename_all`），与 JSON 字段一致。

use tauri::State;

use crate::actions::Action;
use crate::config::{Config, ConfigPatch};
use crate::error::AppError;
use crate::state::{FileContent, SharedCore, StateSnapshot, TestNotifyResult};
use crate::store::ExtraEntryInput;

#[tauri::command(rename_all = "snake_case")]
pub fn get_state(core: State<'_, SharedCore>) -> Result<StateSnapshot, AppError> {
    let core = core.lock();
    core.note_frontend_ready();
    Ok(core.snapshot())
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_config(core: State<'_, SharedCore>) -> Result<Config, AppError> {
    Ok(core.lock().get_config())
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_config(
    core: State<'_, SharedCore>,
    patch: ConfigPatch,
) -> Result<StateSnapshot, AppError> {
    core.lock().set_config(patch)
}

#[tauri::command(rename_all = "snake_case")]
pub fn add_files(
    core: State<'_, SharedCore>,
    paths: Vec<String>,
) -> Result<StateSnapshot, AppError> {
    core.lock().add_files(paths)
}

#[tauri::command(rename_all = "snake_case")]
pub fn remove_file(
    core: State<'_, SharedCore>,
    path: String,
    delete_disk: bool,
) -> Result<StateSnapshot, AppError> {
    core.lock().remove_file(&path, delete_disk)
}

#[tauri::command(rename_all = "snake_case")]
pub fn create_file(
    core: State<'_, SharedCore>,
    name: Option<String>,
) -> Result<StateSnapshot, AppError> {
    core.lock().create_file(name)
}

#[tauri::command(rename_all = "snake_case")]
pub fn reload_files(core: State<'_, SharedCore>) -> Result<StateSnapshot, AppError> {
    Ok(core.lock().reload_files())
}

#[tauri::command(rename_all = "snake_case")]
pub fn save_extra(
    core: State<'_, SharedCore>,
    path: String,
    entries: Vec<ExtraEntryInput>,
) -> Result<StateSnapshot, AppError> {
    core.lock().save_extra(path, entries)
}

#[tauri::command(rename_all = "snake_case")]
pub fn get_file_content(
    core: State<'_, SharedCore>,
    path: String,
) -> Result<FileContent, AppError> {
    Ok(core.lock().get_file_content(&path))
}

#[tauri::command(rename_all = "snake_case")]
pub fn save_file_content(
    core: State<'_, SharedCore>,
    path: String,
    content: String,
) -> Result<StateSnapshot, AppError> {
    core.lock().save_file_content(path, content)
}

#[tauri::command(rename_all = "snake_case")]
pub fn save_item(
    core: State<'_, SharedCore>,
    path: String,
    a: String,
    b: String,
    index: Option<usize>,
) -> Result<StateSnapshot, AppError> {
    core.lock().save_item(path, index, a, b)
}

#[tauri::command(rename_all = "snake_case")]
pub fn delete_item(
    core: State<'_, SharedCore>,
    path: String,
    index: usize,
) -> Result<StateSnapshot, AppError> {
    core.lock().delete_item(path, index)
}

#[tauri::command(rename_all = "snake_case")]
pub fn navigate(
    core: State<'_, SharedCore>,
    action: Option<Action>,
    file_index: Option<usize>,
) -> Result<StateSnapshot, AppError> {
    core.lock().navigate(action, file_index)
}

#[tauri::command(rename_all = "snake_case")]
pub fn test_notify(core: State<'_, SharedCore>) -> Result<TestNotifyResult, AppError> {
    Ok(core.lock().test_notify())
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_autostart(
    core: State<'_, SharedCore>,
    enabled: bool,
) -> Result<StateSnapshot, AppError> {
    core.lock().set_autostart(enabled)
}

/// 全部命令组成的调用器：`run()` 与集成测试共用同一份清单。
pub fn handler<R: tauri::Runtime>() -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static
{
    tauri::generate_handler![
        get_state,
        get_config,
        set_config,
        add_files,
        remove_file,
        create_file,
        reload_files,
        save_extra,
        get_file_content,
        save_file_content,
        save_item,
        delete_item,
        navigate,
        test_notify,
        set_autostart,
    ]
}
