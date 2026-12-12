//! 命令层集成测试：用 Tauri 的 MockRuntime 构造应用，走真实的 IPC 路径调用命令
//! （参数名、JSON 序列化、错误形态都按线上方式验证）。用例编号见 doc/05 §2 的 `A-`。

#![cfg(feature = "testing")]

use std::sync::Arc;

use fastcv_lib::commands;
use fastcv_lib::state::{Core, SharedCore};
use fastcv_lib::testing::Harness;
use serde_json::{Value, json};
use tauri::ipc::{CallbackFn, InvokeBody, InvokeResponseBody};
use tauri::webview::InvokeRequest;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

type MockApp = tauri::App<tauri::test::MockRuntime>;
type MockWindow = tauri::WebviewWindow<tauri::test::MockRuntime>;

const FILE_A: &str = r#"{
    "extra": {
        "1": {"text": "单号${item.a}", "hotkey": "ctrl+shift+alt+1", "auto_advance": true},
        "2": {"text": "第二条", "hotkey": "", "auto_advance": false}
    },
    "items": [{"a": "A1", "b": ""}, {"a": "A2", "b": ""}]
}"#;

struct TestApp {
    app: MockApp,
    window: MockWindow,
    /// 与应用管理器一致的 invoke key（真实 IPC 请求都会带上，不匹配会被静默丢弃）
    invoke_key: String,
}

fn build(harness: Arc<Harness>, hotkeys_enabled: bool) -> TestApp {
    let app = tauri::test::mock_builder()
        .manage(SharedCore::new(
            Core::new(harness.parts(), hotkeys_enabled).unwrap(),
        ))
        .invoke_handler(commands::handler())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", WebviewUrl::App("index.html".into()))
        .build()
        .unwrap();
    let invoke_key = app.invoke_key().to_string();
    TestApp {
        app,
        window,
        invoke_key,
    }
}

/// 按前端 `invoke(cmd, args)` 的方式调用命令；成功返回 JSON，失败返回错误文本。
fn call(t: &TestApp, cmd: &str, args: Value) -> Result<Value, Value> {
    let body = tauri::test::get_ipc_response(
        &t.window,
        InvokeRequest {
            cmd: cmd.to_string(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: "tauri://localhost".parse().unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: t.invoke_key.clone(),
        },
    )?;
    match body {
        InvokeResponseBody::Json(text) => Ok(serde_json::from_str(&text).unwrap_or(Value::Null)),
        InvokeResponseBody::Raw(_) => Ok(Value::Null),
    }
}

fn ok(t: &TestApp, cmd: &str, args: Value) -> Value {
    match call(t, cmd, args) {
        Ok(v) => v,
        Err(e) => panic!("{cmd} 应成功，却返回错误：{e}"),
    }
}

fn err(t: &TestApp, cmd: &str, args: Value) -> String {
    match call(t, cmd, args) {
        Ok(v) => panic!("{cmd} 应失败，却返回：{v}"),
        Err(e) => e.as_str().unwrap_or(&e.to_string()).to_string(),
    }
}

fn setup() -> (Arc<Harness>, TestApp, String) {
    let harness = Arc::new(Harness::new());
    let a = harness.write_file("a.json", FILE_A);
    let a_str = a.to_string_lossy().into_owned();
    let app = build(harness.clone(), true);
    ok(&app, "add_files", json!({ "paths": [a_str.clone()] }));
    (harness, app, a_str)
}

/// I-1 `get_state`：参数名 snake_case、返回结构完整。
#[test]
fn i1_get_state_shape() {
    let (_h, app, _a) = setup();
    let s = ok(&app, "get_state", json!({}));
    assert_eq!(s["files"][0]["name"], "a.json");
    assert_eq!(s["file_index"], 0);
    assert_eq!(s["infos"][0]["value"], "单号A1");
    assert_eq!(s["infos"][0]["registered"], "ctrl+shift+alt+1");
    assert!(s["infos"][1]["registered"].is_null(), "未设置热键 → null");
    assert_eq!(s["items"].as_array().unwrap().len(), 2);
    assert_eq!(s["registered_hotkeys"]["next_item"], "ctrl+shift+alt+x");
    assert_eq!(s["action_order"][0], "prev_item");
    assert_eq!(s["hotkeys_enabled"], true);
    assert_eq!(s["settings"]["restore_delay_ms"], 500);
    assert_eq!(s["notify_backend"], "测试通知");
    assert_eq!(s["autostart"], false);
    // 配置读取：含默认值
    let c = ok(&app, "get_config", json!({}));
    assert_eq!(c["hotkeys"]["prev_item"], "ctrl+shift+alt+z");
    assert_eq!(c["paste_delay_ms"], 80);
    assert_eq!(c["files"].as_array().unwrap().len(), 1);
}

/// I-2 导航命令：`navigate` 的 action 与 file_index；非法参数返回可读错误。
#[test]
fn i2_navigate() {
    let (_h, app, _a) = setup();
    let s = ok(&app, "navigate", json!({ "action": "next_item" }));
    assert_eq!(s["item_index"], 1);
    let s = ok(&app, "navigate", json!({ "action": "prev_item" }));
    assert_eq!(s["item_index"], 0);
    let s = ok(&app, "navigate", json!({ "file_index": 0 }));
    assert_eq!(s["file_index"], 0);
    let e = err(&app, "navigate", json!({ "action": "info:1" }));
    assert!(e.contains("只接受导航动作"), "{e}");
    let e = err(&app, "navigate", json!({}));
    assert!(e.contains("必须给出"), "{e}");
    let e = err(&app, "navigate", json!({ "action": "jump" }));
    assert!(e.contains("无法识别的动作"), "{e}");
}

/// I-3 公共信息保存：自动编号与归一化落盘；被拒时返回原因、文件不变。
#[test]
fn i3_save_extra() {
    let (h, app, a) = setup();
    let s = ok(
        &app,
        "save_extra",
        json!({ "path": a, "entries": [
            { "key": "1", "text": "改过", "hotkey": "Ctrl + Shift + Alt + 7", "auto_advance": true },
            { "key": "", "text": "新的", "hotkey": "", "auto_advance": false }
        ] }),
    );
    assert_eq!(s["infos"][0]["hotkey"], "ctrl+shift+alt+7");
    assert_eq!(s["infos"][1]["key"], "3");
    assert_eq!(s["registered_hotkeys"]["info:1"], "ctrl+shift+alt+7");
    let text = std::fs::read_to_string(h.dir.path().join("a.json")).unwrap();
    assert!(text.contains("\"hotkey\": \"ctrl+shift+alt+7\""));
    let e = err(
        &app,
        "save_extra",
        json!({ "path": a, "entries": [
            { "key": "1", "text": "a", "hotkey": "ctrl+shift+alt+7", "auto_advance": false },
            { "key": "2", "text": "b", "hotkey": "ctrl+shift+alt+7", "auto_advance": false }
        ] }),
    );
    assert!(e.contains("重复"), "{e}");
    assert_eq!(
        std::fs::read_to_string(h.dir.path().join("a.json")).unwrap(),
        text,
        "文件不变"
    );
    let e = err(
        &app,
        "save_extra",
        json!({ "path": a, "entries": [{ "key": "1", "text": "a", "hotkey": "ctrl+alt", "auto_advance": false }] }),
    );
    assert!(e.contains("热键无效"), "{e}");
}

/// I-4 条目增删改：`index` 省略为新增；下标越界报错。
#[test]
fn i4_items() {
    let (_h, app, a) = setup();
    let s = ok(
        &app,
        "save_item",
        json!({ "path": a, "a": "新条目", "b": "备注" }),
    );
    assert_eq!(s["items"].as_array().unwrap().len(), 3);
    assert_eq!(s["item_index"], 2, "新增后移到它上面");
    assert_eq!(s["item"]["a"], "新条目");
    let s = ok(
        &app,
        "save_item",
        json!({ "path": a, "index": 0, "a": "替换", "b": "" }),
    );
    assert_eq!(s["items"][0]["a"], "替换");
    assert_eq!(s["item_index"], 0, "保存后当前位置移到被编辑的条目");
    let e = err(
        &app,
        "save_item",
        json!({ "path": a, "index": 99, "a": "x", "b": "" }),
    );
    assert!(e.contains("不存在"), "{e}");
    let s = ok(&app, "delete_item", json!({ "path": a, "index": 2 }));
    assert_eq!(s["items"].as_array().unwrap().len(), 2);
    assert_eq!(s["item_index"], 0, "删除不影响前面的条目");
    let e = err(&app, "delete_item", json!({ "path": a, "index": 9 }));
    assert!(e.contains("不存在"), "{e}");
}

/// I-5 文件内容读写：坏文件可读原文、保存后修复；`reload_files` 推送事件。
#[test]
fn i5_file_content() {
    let (h, app, _a) = setup();
    let bad = h.write_file("bad.json", "broken {");
    let bad_str = bad.to_string_lossy().into_owned();
    ok(&app, "add_files", json!({ "paths": [bad_str.clone()] }));
    let fc = ok(&app, "get_file_content", json!({ "path": bad_str }));
    assert_eq!(fc["content"], "broken {");
    assert!(fc["error"].as_str().unwrap().contains("JSON"));
    let e = err(
        &app,
        "save_file_content",
        json!({ "path": bad_str, "content": "{" }),
    );
    assert!(e.contains("JSON"), "{e}");
    let s = ok(
        &app,
        "save_file_content",
        json!({ "path": bad_str, "content": r#"{"items": [{"a": "修好", "b": ""}]}"# }),
    );
    assert!(s["files"][1]["error"].is_null());
    let s = ok(&app, "reload_files", json!({}));
    assert_eq!(s["files"].as_array().unwrap().len(), 2);
    assert_eq!(
        h.sink.of("files-reloaded").len(),
        1,
        "reload_files 额外推送 files-reloaded"
    );
}

/// I-6 文件列表：`add_files` 去重与错误、`create_file`、`remove_file`。
#[test]
fn i6_files() {
    let (_h, app, a) = setup();
    let s = ok(&app, "add_files", json!({ "paths": [a.clone()] }));
    assert_eq!(s["files"].as_array().unwrap().len(), 1, "重复添加去重");
    let e = err(&app, "add_files", json!({ "paths": ["/nope/none.json"] }));
    assert!(e.contains("不存在"), "{e}");
    let s = ok(&app, "create_file", json!({ "name": "新话术" }));
    assert_eq!(s["files"][1]["name"], "新话术.json");
    assert_eq!(s["file_index"], 1);
    let path = s["files"][1]["path"].as_str().unwrap().to_string();
    let e = err(
        &app,
        "remove_file",
        json!({ "path": "/not/listed.json", "delete_disk": false }),
    );
    assert!(e.contains("不在列表"), "{e}");
    let s = ok(
        &app,
        "remove_file",
        json!({ "path": path, "delete_disk": true }),
    );
    assert_eq!(s["files"].as_array().unwrap().len(), 1);
    assert!(
        !std::path::Path::new(&path).exists(),
        "delete_disk 删除了磁盘文件"
    );
}

/// I-7 配置与开关：`set_config` 局部更新、非法值报错；`set_autostart`；`test_notify`。
#[test]
fn i7_config_and_toggles() {
    let (h, app, _a) = setup();
    let s = ok(
        &app,
        "set_config",
        json!({ "patch": { "paste_delay_ms": 120, "notify_enabled": false, "hotkeys": { "next_item": "ctrl+alt+n" } } }),
    );
    assert_eq!(s["settings"]["paste_delay_ms"], 120);
    assert_eq!(s["settings"]["notify_enabled"], false);
    assert_eq!(s["hotkeys"]["next_item"], "ctrl+alt+n");
    assert_eq!(s["registered_hotkeys"]["next_item"], "ctrl+alt+n");
    let e = err(
        &app,
        "set_config",
        json!({ "patch": { "hotkeys": { "prev_item": "å" }, "paste_delay_ms": 1 } }),
    );
    assert!(e.contains("上一个 item"), "{e}");
    let s = ok(&app, "set_autostart", json!({ "enabled": true }));
    assert_eq!(s["autostart"], true);
    let r = ok(&app, "test_notify", json!({}));
    assert_eq!(r["ok"], true);
    assert_eq!(h.notify.0.lock().unwrap().len(), 1);
}

/// I-8 错误形态：命令以可读的中文说明字符串 reject（与前端 `invoke` 的 reject 一致）。
#[test]
fn i8_error_is_string() {
    let (_h, app, _a) = setup();
    match call(
        &app,
        "save_item",
        json!({ "path": "/nope.json", "a": "x", "b": "" }),
    ) {
        Ok(v) => panic!("应失败：{v}"),
        Err(Value::String(message)) => assert!(message.contains("无法解析"), "{message}"),
        Err(other) => panic!("错误应是字符串：{other}"),
    }
    // 参数缺失：Tauri 自身的反序列化错误
    assert!(call(&app, "save_item", json!({})).is_err());
}

/// I-9 `--no-hotkeys` 启动：状态里不登记任何热键。
#[test]
fn i9_no_hotkeys() {
    let harness = Arc::new(Harness::new());
    let a = harness.write_file("a.json", FILE_A);
    let app = build(harness.clone(), false);
    let s = ok(
        &app,
        "add_files",
        json!({ "paths": [a.to_string_lossy().into_owned()] }),
    );
    assert_eq!(s["hotkeys_enabled"], false);
    assert_eq!(s["registered_hotkeys"].as_object().unwrap().len(), 0);
    let core = app.app.state::<SharedCore>();
    assert!(core.lock().registered_hotkeys().is_empty());
}

/// I-10 热键回调入口与命令共用同一份状态。
#[test]
fn i10_hotkey_entry_shares_state() {
    let (_h, app, _a) = setup();
    let core = app.app.state::<SharedCore>();
    let spec = fastcv_lib::hotkey::HotkeySpec::parse("ctrl+shift+alt+x").unwrap();
    core.lock().on_hotkey(&spec);
    let s = ok(&app, "get_state", json!({}));
    assert_eq!(s["item_index"], 1);
    assert!(app.app.get_webview_window("main").is_some());
}

/// I-11 切换到「同一个热键对应另一条公共信息」的文件：经 IPC 切换后，热键回调粘贴的是新文件里的那一条
/// （热键先注销、再按新动作登记，不是沿用旧文件的登记）。
#[test]
fn i11_shared_hotkey_after_file_switch() {
    let harness = Arc::new(Harness::new());
    let a = harness.write_file("a.json", FILE_A);
    let b = harness.write_file(
        "b.json",
        r#"{"extra": {"3": {"text": "B-${item.a}", "hotkey": "ctrl+shift+alt+1"}}, "items": [{"a": "B1", "b": ""}]}"#,
    );
    let app = build(harness.clone(), true);
    ok(
        &app,
        "add_files",
        json!({ "paths": [
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned()
        ] }),
    );
    let s = ok(&app, "navigate", json!({ "file_index": 1 }));
    assert_eq!(s["registered_hotkeys"]["info:3"], "ctrl+shift+alt+1");
    assert!(
        s["registered_hotkeys"]["info:1"].is_null(),
        "旧文件的登记已注销"
    );
    let core = app.app.state::<SharedCore>();
    core.lock()
        .on_hotkey(&fastcv_lib::hotkey::HotkeySpec::parse("ctrl+shift+alt+1").unwrap());
    let q = harness.paste.0.lock().unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].text, "B-B1");
}
