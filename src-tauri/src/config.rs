//! 应用配置 `config.json`：默认值深合并、字段校验、加载 / 保存、旧配置读取。
//!
//! 规则（doc/02 §3）：读取为 `serde_json::Value` → 与默认值深合并 → 逐字段校验成强类型 `Config`
//! （非法热键回退默认并记录原因）→ 保存时把强类型字段写回原 `Value` 再输出（未知键与键序不丢失）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::actions::NavAction;
use crate::error::AppError;
use crate::hotkey::{HotkeySpec, default_hotkey_for};
use crate::util;

/// 强类型配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// 已加载的信息文件绝对路径，顺序即切换顺序。
    pub files: Vec<PathBuf>,
    /// 4 个导航热键（已归一化），下标对应 `NavAction::index()`。
    pub hotkeys: [String; 4],
    pub restore_clipboard: bool,
    pub paste_delay_ms: u64,
    pub restore_delay_ms: u64,
    pub notify_enabled: bool,
}

impl Config {
    pub fn hotkey(&self, action: NavAction) -> &str {
        &self.hotkeys[action.index()]
    }

    fn default_hotkeys() -> [String; 4] {
        NavAction::ALL.map(|a| a.default_hotkey().to_string())
    }
}

impl Serialize for Config {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let files: Vec<String> = self
            .files
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let hotkeys: Map<String, Value> = NavAction::ALL
            .iter()
            .map(|a| {
                (
                    a.id().to_string(),
                    Value::String(self.hotkey(*a).to_string()),
                )
            })
            .collect();
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("Config", 6)?;
        s.serialize_field("files", &files)?;
        s.serialize_field("hotkeys", &hotkeys)?;
        s.serialize_field("restore_clipboard", &self.restore_clipboard)?;
        s.serialize_field("paste_delay_ms", &self.paste_delay_ms)?;
        s.serialize_field("restore_delay_ms", &self.restore_delay_ms)?;
        s.serialize_field("notify_enabled", &self.notify_enabled)?;
        s.end()
    }
}

/// `set_config` 的局部更新：只有给出的字段会被修改。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ConfigPatch {
    #[serde(default)]
    pub files: Option<Vec<String>>,
    #[serde(default)]
    pub hotkeys: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub restore_clipboard: Option<bool>,
    #[serde(default)]
    pub paste_delay_ms: Option<u64>,
    #[serde(default)]
    pub restore_delay_ms: Option<u64>,
    #[serde(default)]
    pub notify_enabled: Option<bool>,
}

/// 旧版配置里迁移信息文件需要的值。只读取，不进入新配置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyExtra {
    /// 旧 `hotkeys.paste_info{N}`
    pub hotkeys: BTreeMap<u32, String>,
    /// 旧 `auto_advance_fields.info{N}`
    pub auto_advance: BTreeMap<u32, bool>,
}

/// 旧版公共信息条目的默认值（编号 1 / 2），旧配置里没有对应键时使用。
pub fn legacy_default_hotkey(number: u32) -> Option<&'static str> {
    match number {
        1 => Some("ctrl+shift+alt+d"),
        2 => Some("ctrl+shift+alt+f"),
        other => default_hotkey_for(other),
    }
}

/// 磁盘上的配置：强类型 + 原始 `Value`（保留未知键与键序）+ 加载时发现的错误 + 旧配置值。
#[derive(Debug, Clone)]
pub struct ConfigFile {
    pub config: Config,
    raw: Value,
    pub hotkey_errors: BTreeMap<String, String>,
    pub legacy: LegacyExtra,
}

fn default_value() -> Value {
    let mut hotkeys = Map::new();
    for a in NavAction::ALL {
        hotkeys.insert(
            a.id().to_string(),
            Value::String(a.default_hotkey().to_string()),
        );
    }
    serde_json::json!({
        "files": [],
        "hotkeys": hotkeys,
        "restore_clipboard": true,
        "paste_delay_ms": 80,
        "restore_delay_ms": 500,
        "notify_enabled": true
    })
}

/// 把 `defaults` 里缺失的键补进 `base`（两边都是对象时递归；其余情况保留用户的值）。
fn deep_merge(base: &mut Value, defaults: &Value) {
    let (Some(b), Some(d)) = (base.as_object_mut(), defaults.as_object()) else {
        return;
    };
    for (k, v) in d {
        match b.get_mut(k) {
            Some(bv) if bv.is_object() && v.is_object() => deep_merge(bv, v),
            Some(_) => {}
            None => {
                b.insert(k.clone(), v.clone());
            }
        }
    }
}

/// 丢弃旧版的粘贴热键与自动切换开关（迁移所需的值已由 `read_legacy_config` 取走）。
fn remove_legacy_keys(raw: &mut Value) {
    if let Some(Value::Object(hotkeys)) = raw.get_mut("hotkeys") {
        hotkeys.retain(|k, _| !k.starts_with("paste_"));
    }
    if let Some(obj) = raw.as_object_mut() {
        obj.remove("auto_advance");
        obj.remove("auto_advance_fields");
    }
}

/// 从旧配置文本里读取迁移信息文件所需的值。
pub fn read_legacy_config(text: &str) -> LegacyExtra {
    let mut legacy = LegacyExtra::default();
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(text) else {
        return legacy;
    };
    if let Some(Value::Object(hotkeys)) = root.get("hotkeys") {
        for (k, v) in hotkeys {
            if let Some(n) = k
                .strip_prefix("paste_info")
                .and_then(|n| n.parse::<u32>().ok())
                && let Some(s) = v.as_str()
            {
                legacy.hotkeys.insert(n, s.to_string());
            }
        }
    }
    if let Some(Value::Object(fields)) = root.get("auto_advance_fields") {
        for (k, v) in fields {
            if let Some(n) = k.strip_prefix("info").and_then(|n| n.parse::<u32>().ok())
                && let Some(b) = v.as_bool()
            {
                legacy.auto_advance.insert(n, b);
            }
        }
    }
    legacy
}

fn get_bool(raw: &Value, key: &str, default: bool) -> bool {
    match raw.get(key) {
        Some(Value::Bool(b)) => *b,
        _ => default,
    }
}

/// 数值字段：数字或数字字符串都可以；负数截到下限；其他类型回退默认值。
fn get_u64(raw: &Value, key: &str, default: u64, min: u64) -> u64 {
    let parsed = match raw.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .map(|v| (v.max(min as i64)) as u64),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .ok()
            .map(|v| v.max(min as i64) as u64),
        _ => None,
    };
    parsed.unwrap_or(default)
}

fn get_files(raw: &Value) -> Vec<PathBuf> {
    match raw.get("files") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| util::normalize_path(Path::new(s)))
            .collect(),
        _ => Vec::new(),
    }
}

/// 逐字段校验：得到强类型配置，以及回退了默认值的导航热键的原因。
fn validate(raw: &Value) -> (Config, BTreeMap<String, String>) {
    let mut hotkeys = Config::default_hotkeys();
    let mut errors = BTreeMap::new();
    let hotkeys_obj = raw.get("hotkeys").and_then(|h| h.as_object());
    for a in NavAction::ALL {
        let id = a.id();
        let Some(value) = hotkeys_obj.and_then(|o| o.get(id)) else {
            continue;
        };
        match value {
            Value::String(s) => match HotkeySpec::parse(s) {
                Ok(spec) => hotkeys[a.index()] = spec.display(),
                Err(e) => {
                    errors.insert(id.to_string(), format!("已保存的值无效（{e}），已回退默认"));
                }
            },
            _ => {
                errors.insert(
                    id.to_string(),
                    "已保存的值不是字符串，已回退默认".to_string(),
                );
            }
        }
    }
    let config = Config {
        files: get_files(raw),
        hotkeys,
        restore_clipboard: get_bool(raw, "restore_clipboard", true),
        paste_delay_ms: get_u64(raw, "paste_delay_ms", 80, 0),
        restore_delay_ms: get_u64(raw, "restore_delay_ms", 500, 0),
        notify_enabled: get_bool(raw, "notify_enabled", true),
    };
    (config, errors)
}

impl ConfigFile {
    /// 加载配置。文件不存在时写入默认配置；文件损坏时按默认值启动（不覆盖，等下次保存）。
    pub fn load(path: &Path) -> Result<Self, AppError> {
        let text = util::read_optional(path)?;
        let legacy = text.as_deref().map(read_legacy_config).unwrap_or_default();
        let mut raw = match &text {
            None => default_value(),
            Some(t) => match serde_json::from_str::<Value>(t) {
                Ok(v) if v.is_object() => v,
                Ok(_) => {
                    log::warn!("配置文件顶层不是对象，按默认值启动：{}", path.display());
                    default_value()
                }
                Err(e) => {
                    log::warn!(
                        "配置文件不是合法 JSON（{e}），按默认值启动：{}",
                        path.display()
                    );
                    default_value()
                }
            },
        };
        deep_merge(&mut raw, &default_value());
        remove_legacy_keys(&mut raw);
        let (config, hotkey_errors) = validate(&raw);
        let file = Self {
            config,
            raw,
            hotkey_errors,
            legacy,
        };
        if text.is_none() {
            file.save(path)?;
            log::info!("首次启动，已写入默认配置：{}", path.display());
        }
        Ok(file)
    }

    /// 保存：把强类型字段写回原始 `Value` 后原子写回磁盘（未知键与键序保留）。
    pub fn save(&self, path: &Path) -> Result<(), AppError> {
        let mut raw = self.raw.clone();
        let files: Vec<Value> = self
            .config
            .files
            .iter()
            .map(|p| Value::String(p.to_string_lossy().into_owned()))
            .collect();
        let mut hotkeys = Map::new();
        for a in NavAction::ALL {
            hotkeys.insert(
                a.id().to_string(),
                Value::String(self.config.hotkey(a).to_string()),
            );
        }
        raw["files"] = Value::Array(files);
        raw["hotkeys"] = Value::Object(hotkeys);
        raw["restore_clipboard"] = Value::Bool(self.config.restore_clipboard);
        raw["paste_delay_ms"] = Value::from(self.config.paste_delay_ms);
        raw["restore_delay_ms"] = Value::from(self.config.restore_delay_ms);
        raw["notify_enabled"] = Value::Bool(self.config.notify_enabled);
        let mut text = serde_json::to_string_pretty(&raw)?;
        text.push('\n');
        util::write_atomic(path, &text)?;
        Ok(())
    }

    /// 应用局部更新。非法值直接报错、不保存（与加载时「回退默认」不同：这里是用户正在主动保存）。
    pub fn apply_patch(&mut self, patch: &ConfigPatch) -> Result<(), AppError> {
        if let Some(files) = &patch.files {
            let mut list: Vec<PathBuf> = Vec::new();
            for f in files {
                let f = f.trim();
                if f.is_empty() {
                    continue;
                }
                let path = util::expand_user_path(f)
                    .map_err(|e| AppError::invalid(format!("文件路径无效「{f}」：{e}")))?;
                let path = util::normalize_path(&path);
                if !list.contains(&path) {
                    list.push(path);
                }
            }
            self.config.files = list;
        }
        if let Some(hotkeys) = &patch.hotkeys {
            let mut errors = Vec::new();
            for a in NavAction::ALL {
                if let Some(value) = hotkeys.get(a.id()) {
                    match HotkeySpec::parse(value) {
                        Ok(spec) => self.config.hotkeys[a.index()] = spec.display(),
                        Err(e) => errors.push(format!("「{}」的热键无效：{e}", a.label())),
                    }
                }
            }
            if !errors.is_empty() {
                return Err(AppError::invalid(errors.join("；")));
            }
            self.hotkey_errors.clear();
        }
        if let Some(v) = patch.restore_clipboard {
            self.config.restore_clipboard = v;
        }
        if let Some(v) = patch.paste_delay_ms {
            self.config.paste_delay_ms = v;
        }
        if let Some(v) = patch.restore_delay_ms {
            self.config.restore_delay_ms = v;
        }
        if let Some(v) = patch.notify_enabled {
            self.config.notify_enabled = v;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        (dir, path)
    }

    fn write(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
    }

    /// C-1 首次启动不存在配置文件时写入默认配置。
    #[test]
    fn c1_first_run_writes_defaults() {
        let (dir, path) = temp_config("config.json");
        let file = ConfigFile::load(&path).unwrap();
        assert_eq!(
            file.config,
            Config {
                files: vec![],
                hotkeys: Config::default_hotkeys(),
                restore_clipboard: true,
                paste_delay_ms: 80,
                restore_delay_ms: 500,
                notify_enabled: true,
            }
        );
        assert!(path.exists());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"prev_item\": \"ctrl+shift+alt+z\""));
        drop(dir);
    }

    /// C-2 默认值深合并：缺失的键补默认值，未知键原样保留，保存往返一致（键序 + 未知键）。
    #[test]
    fn c2_deep_merge_and_roundtrip() {
        let (_dir, path) = temp_config("config.json");
        write(
            &path,
            r#"{"custom_note": "hi", "restore_clipboard": false, "paste_delay_ms": "120"}"#,
        );
        let file = ConfigFile::load(&path).unwrap();
        assert!(!file.config.restore_clipboard);
        assert_eq!(file.config.paste_delay_ms, 120);
        assert_eq!(file.config.restore_delay_ms, 500);
        file.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"custom_note\": \"hi\""), "未知键保留");
        let value: Value = serde_json::from_str(&text).unwrap();
        // 用户原有的键仍在最前面（键序保留）
        assert_eq!(
            value.as_object().unwrap().keys().next().unwrap(),
            "custom_note"
        );
        let again = ConfigFile::load(&path).unwrap();
        assert_eq!(again.config, file.config);
    }

    /// C-3 配置文件损坏（非法 JSON / 顶层不是对象）时按默认值启动。
    #[test]
    fn c3_corrupt_falls_back() {
        let (_dir, path) = temp_config("config.json");
        write(&path, "{not json");
        let file = ConfigFile::load(&path).unwrap();
        assert_eq!(file.config.paste_delay_ms, 80);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{not json",
            "损坏文件不覆盖"
        );
        write(&path, "[1,2]");
        let file = ConfigFile::load(&path).unwrap();
        assert!(file.config.notify_enabled);
    }

    /// C-4 只有 4 个导航动作；缺失 / 非法 / 非 ASCII 热键回退默认并记录原因。
    #[test]
    fn c4_invalid_hotkeys_fall_back() {
        let (_dir, path) = temp_config("config.json");
        write(
            &path,
            r#"{"hotkeys": {"next_item": "ctrl+shift", "prev_file": "ctrl+shift+alt+å", "jump": "ctrl+j", "next_file": "Cmd + X"}}"#,
        );
        let file = ConfigFile::load(&path).unwrap();
        assert_eq!(
            file.config.hotkeys,
            [
                "ctrl+shift+alt+z",
                "ctrl+shift+alt+x",
                "ctrl+shift+alt+q",
                "cmd+x",
            ]
        );
        assert_eq!(file.hotkey_errors.len(), 2);
        assert!(file.hotkey_errors["next_item"].contains("已回退默认"));
        assert!(file.hotkey_errors["prev_file"].contains("已回退默认"));
        assert!(!file.hotkey_errors.contains_key("jump"), "未知动作忽略");
    }

    /// C-5 数值 / 布尔的宽松解析：数字字符串可以，负数截到 0，其他类型回退默认。
    #[test]
    fn c5_loose_scalars() {
        let (_dir, path) = temp_config("config.json");
        write(
            &path,
            r#"{"restore_clipboard": "yes", "notify_enabled": false, "paste_delay_ms": -5, "restore_delay_ms": true}"#,
        );
        let file = ConfigFile::load(&path).unwrap();
        assert!(file.config.restore_clipboard, "非布尔回退默认 true");
        assert!(!file.config.notify_enabled);
        assert_eq!(file.config.paste_delay_ms, 0, "负数截到下限");
        assert_eq!(file.config.restore_delay_ms, 500, "非数字回退默认");
    }

    /// C-6 旧版粘贴热键与自动切换开关被丢弃；`read_legacy_config` 只取迁移所需的值。
    #[test]
    fn c6_legacy_keys_dropped() {
        let (_dir, path) = temp_config("config.json");
        let legacy_text = r#"{
            "hotkeys": {"paste_a": "ctrl+a", "paste_b": "ctrl+b", "paste_info1": "ctrl+shift+alt+d", "paste_info2": "ctrl+shift+alt+f", "next_item": "ctrl+n"},
            "auto_advance": true,
            "auto_advance_fields": {"info1": true, "info2": false}
        }"#;
        write(&path, legacy_text);
        let file = ConfigFile::load(&path).unwrap();
        assert_eq!(file.config.hotkey(NavAction::NextItem), "ctrl+n");
        assert_eq!(file.legacy.hotkeys.len(), 2);
        assert_eq!(file.legacy.hotkeys[&1], "ctrl+shift+alt+d");
        assert!(file.legacy.auto_advance[&1]);
        assert_eq!(file.legacy.auto_advance.get(&2), Some(&false));
        file.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("\"paste_a\"") && !text.contains("\"paste_info"),
            "旧热键不再写回"
        );
        assert!(!text.contains("auto_advance"), "自动切换开关不再写回");
    }

    /// C-7 `apply_patch` 深合并：只改给出的字段；非法热键报错且不修改；已下线键被忽略。
    #[test]
    fn c7_apply_patch() {
        let (_dir, path) = temp_config("config.json");
        write(&path, r#"{"ui_port": 17610, "open_browser": false}"#);
        let mut file = ConfigFile::load(&path).unwrap();
        file.apply_patch(&ConfigPatch {
            paste_delay_ms: Some(200),
            hotkeys: Some(
                [("next_item".to_string(), "ALT+CTRL+F5".to_string())]
                    .into_iter()
                    .collect(),
            ),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(file.config.paste_delay_ms, 200);
        assert_eq!(file.config.restore_delay_ms, 500, "未给出的字段不变");
        assert_eq!(file.config.hotkey(NavAction::NextItem), "ctrl+alt+f5");
        assert_eq!(file.config.hotkey(NavAction::PrevItem), "ctrl+shift+alt+z");
        let before = file.config.clone();
        let err = file
            .apply_patch(&ConfigPatch {
                hotkeys: Some(
                    [("prev_item".to_string(), "å".to_string())]
                        .into_iter()
                        .collect(),
                ),
                notify_enabled: Some(false),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.to_string().contains("上一个 item"));
        assert_eq!(file.config, before, "校验失败时整体不修改");
        file.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\"ui_port\": 17610"),
            "已下线字段作为未知键原样保留"
        );
        assert!(!text.contains("\"paste_info"), "旧热键不再写回");
    }

    /// C-8 `apply_patch` 的文件列表：去重、规范化。
    #[test]
    fn c8_patch_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.json");
        std::fs::write(&a, "{}").unwrap();
        let mut file = ConfigFile::load(&dir.path().join("config.json")).unwrap();
        let a_str = a.to_string_lossy().into_owned();
        file.apply_patch(&ConfigPatch {
            files: Some(vec![a_str.clone(), a_str.clone(), "  ".to_string()]),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(file.config.files.len(), 1);
        assert_eq!(file.config.files[0], util::normalize_path(&a));
    }

    /// C-9 `FASTCV_CONFIG_DIR` 之外的默认值本身合法；旧版公共信息默认热键按编号。
    #[test]
    fn c9_defaults_valid() {
        for h in Config::default_hotkeys() {
            assert!(HotkeySpec::parse(&h).is_ok());
        }
        assert_eq!(legacy_default_hotkey(1), Some("ctrl+shift+alt+d"));
        assert_eq!(legacy_default_hotkey(2), Some("ctrl+shift+alt+f"));
        assert_eq!(legacy_default_hotkey(3), Some("ctrl+shift+alt+3"));
        assert_eq!(legacy_default_hotkey(99), None);
    }
}
