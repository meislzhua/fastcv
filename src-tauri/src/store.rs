//! 信息文件：解析（含旧格式迁移）、写回（原子写）、公共信息与条目的增删改。
//!
//! 格式（doc/02 §2）：
//! - 顶层数组：只有条目（旧格式），有了公共信息后升级为对象；
//! - 顶层对象：`extra`（编号 → {text, hotkey, auto_advance}）+ `items`（条目），其他顶层键原样保留。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::{LegacyExtra, legacy_default_hotkey};
use crate::error::AppError;
use crate::hotkey::HotkeySpec;
use crate::util;

pub type JsonMap = Map<String, Value>;

/// 文件顶层结构。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Structure {
    Array,
    Object,
}

/// 一条公共信息。
#[derive(Debug, Clone, PartialEq)]
pub struct ExtraEntry {
    pub key: String,
    pub text: String,
    /// 归一化后的热键字符串；空串 = 未设置。
    pub hotkey: String,
    pub auto_advance: bool,
    /// 条目里未知的其他键，原样保留。
    pub other: JsonMap,
}

/// 一个条目：`raw` 是原始对象（保留全部键与键序），`a` / `b` 是转换后的字符串。
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub raw: JsonMap,
    pub a: String,
    pub b: String,
}

fn scalar_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

impl Item {
    pub fn new(a: impl Into<String>, b: impl Into<String>) -> Self {
        let a = a.into();
        let b = b.into();
        let mut raw = JsonMap::new();
        raw.insert("a".into(), Value::String(a.clone()));
        raw.insert("b".into(), Value::String(b.clone()));
        Self { raw, a, b }
    }

    /// 修改 a / b，其他键与键序不变。
    pub fn set(&mut self, a: String, b: String) {
        self.raw.insert("a".into(), Value::String(a.clone()));
        self.raw.insert("b".into(), Value::String(b.clone()));
        self.a = a;
        self.b = b;
    }

    /// 模板查找：键存在且是标量时返回其字符串形式。
    pub fn lookup(&self, key: &str) -> Option<String> {
        self.raw.get(key).and_then(scalar_string)
    }

    /// 全部标量字段（a、b 及其他标量键），按原始键序；通知用。
    pub fn scalar_fields(&self) -> Vec<(String, String)> {
        self.raw
            .iter()
            .filter_map(|(k, v)| scalar_string(v).map(|s| (k.clone(), s)))
            .collect()
    }
}

/// 解析后的信息文件。
#[derive(Debug, Clone, PartialEq)]
pub struct InfoFile {
    pub structure: Structure,
    /// 对象结构时的全部顶层键（`extra` / `items` 写回时重新生成）。
    pub top: JsonMap,
    /// 原文件里是否有 `extra` 键（没有且为空时写回不补这个键）。
    pub had_extra_key: bool,
    pub extra: Vec<ExtraEntry>,
    pub items: Vec<Item>,
}

/// 编号排序：数字编号按数值在前，非数字键按字典序在后。
fn key_order(key: &str) -> (u8, u64, String) {
    match key.parse::<u64>() {
        Ok(n) => (0, n, String::new()),
        Err(_) => (1, 0, key.to_string()),
    }
}

pub fn sort_extra(entries: &mut [ExtraEntry]) {
    entries.sort_by_key(|x| key_order(&x.key));
}

/// 下一个可分配的数字编号（已有最大编号 + 1，没有则从 1 开始）。
pub fn next_numeric_key<'a>(keys: impl IntoIterator<Item = &'a str>) -> String {
    let max = keys
        .into_iter()
        .filter_map(|k| k.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    max.saturating_add(1).to_string()
}

impl ExtraEntry {
    pub fn to_value(&self) -> Value {
        let mut obj = JsonMap::new();
        obj.insert("text".into(), Value::String(self.text.clone()));
        obj.insert("hotkey".into(), Value::String(self.hotkey.clone()));
        obj.insert("auto_advance".into(), Value::Bool(self.auto_advance));
        for (k, v) in &self.other {
            obj.insert(k.clone(), v.clone());
        }
        Value::Object(obj)
    }
}

impl InfoFile {
    pub fn extra_object(&self) -> JsonMap {
        self.extra
            .iter()
            .map(|e| (e.key.clone(), e.to_value()))
            .collect()
    }

    /// 序列化成 JSON 值：数组结构在没有公共信息时保持为数组，否则是对象。
    pub fn to_value(&self) -> Value {
        let items: Vec<Value> = self
            .items
            .iter()
            .map(|i| Value::Object(i.raw.clone()))
            .collect();
        if self.structure == Structure::Array && self.extra.is_empty() {
            return Value::Array(items);
        }
        let mut top = if self.structure == Structure::Array {
            JsonMap::new()
        } else {
            self.top.clone()
        };
        if self.had_extra_key || !self.extra.is_empty() {
            top.insert("extra".into(), Value::Object(self.extra_object()));
        }
        top.insert("items".into(), Value::Array(items));
        top.shift_remove("prefix");
        Value::Object(top)
    }

    pub fn to_text(&self) -> Result<String, AppError> {
        let mut text = serde_json::to_string_pretty(&self.to_value())?;
        text.push('\n');
        Ok(text)
    }

    /// 整体替换公共信息：自动编号、热键归一化、重复 / 非法报错（此时文件不变）。
    pub fn set_extra(&mut self, inputs: &[ExtraEntryInput]) -> Result<(), String> {
        // 自动编号：已有最大编号 + 1；每个空编号依次分配，中途出现的显式编号会抬高最大值
        let mut max_num = self
            .extra
            .iter()
            .map(|e| e.key.as_str())
            .filter_map(|k| k.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        let mut entries: Vec<ExtraEntry> = Vec::with_capacity(inputs.len());
        let mut seen_keys: HashSet<String> = HashSet::new();
        let mut seen_hotkeys: HashMap<HotkeySpec, usize> = HashMap::new();
        for (i, input) in inputs.iter().enumerate() {
            let key = match input
                .key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                Some(explicit) => {
                    if let Ok(n) = explicit.parse::<u64>() {
                        max_num = max_num.max(n);
                    }
                    explicit.to_string()
                }
                None => {
                    max_num = max_num.saturating_add(1);
                    max_num.to_string()
                }
            };
            if !seen_keys.insert(key.clone()) {
                return Err(format!("编号「{key}」重复"));
            }
            let raw_hotkey = input.hotkey.as_deref().map(str::trim).unwrap_or("");
            let mut hotkey = String::new();
            if !raw_hotkey.is_empty() {
                let spec = HotkeySpec::parse(raw_hotkey)
                    .map_err(|e| format!("第 {} 条（编号 {key}）的热键无效：{e}", i + 1))?;
                if let Some(prev) = seen_hotkeys.get(&spec) {
                    return Err(format!(
                        "热键「{spec}」在第 {} 条和第 {} 条重复",
                        prev + 1,
                        i + 1
                    ));
                }
                seen_hotkeys.insert(spec, i);
                hotkey = spec.display();
            }
            entries.push(ExtraEntry {
                key,
                text: input.text.clone(),
                hotkey,
                auto_advance: input.auto_advance,
                other: JsonMap::new(),
            });
        }
        sort_extra(&mut entries);
        if self.structure == Structure::Array && !entries.is_empty() {
            // 数组结构有了公共信息 → 升级为对象
            self.structure = Structure::Object;
            self.top = JsonMap::new();
        }
        self.extra = entries;
        Ok(())
    }

    /// 新增（`index` 为 `None`，追加）或替换条目；返回条目下标。
    pub fn set_item(
        &mut self,
        index: Option<usize>,
        a: String,
        b: String,
    ) -> Result<usize, String> {
        match index {
            None => {
                self.items.push(Item::new(a, b));
                Ok(self.items.len() - 1)
            }
            Some(i) => {
                let item = self
                    .items
                    .get_mut(i)
                    .ok_or_else(|| format!("第 {} 个条目不存在", i + 1))?;
                item.set(a, b);
                Ok(i)
            }
        }
    }

    pub fn remove_item(&mut self, index: usize) -> Result<(), String> {
        if index >= self.items.len() {
            return Err(format!("第 {} 个条目不存在", index + 1));
        }
        self.items.remove(index);
        Ok(())
    }
}

/// `save_extra` 命令的一条输入。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ExtraEntryInput {
    /// 为空时自动分配下一个编号。
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub hotkey: Option<String>,
    #[serde(default)]
    pub auto_advance: bool,
}

fn parse_items(items: &[Value]) -> Result<Vec<Item>, String> {
    items
        .iter()
        .enumerate()
        .map(|(i, v)| parse_item(v, i))
        .collect()
}

fn parse_item(v: &Value, idx: usize) -> Result<Item, String> {
    let Value::Object(raw) = v else {
        return Err(format!("第 {} 个 item 不是对象", idx + 1));
    };
    let a = coerce_field(raw, "a", idx)?;
    let b = coerce_field(raw, "b", idx)?;
    Ok(Item {
        raw: raw.clone(),
        a,
        b,
    })
}

/// a / b：缺失或 null 视为空串，其他标量转字符串，数组 / 对象报错。
fn coerce_field(raw: &JsonMap, key: &str, idx: usize) -> Result<String, String> {
    match raw.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(v) => scalar_string(v).ok_or_else(|| {
            format!(
                "第 {} 个 item 的 {key} 必须是标量（字符串 / 数字 / 布尔）",
                idx + 1
            )
        }),
    }
}

fn parse_extra(extra: &JsonMap, legacy: &LegacyExtra) -> Result<Vec<ExtraEntry>, String> {
    let mut entries: Vec<ExtraEntry> = Vec::new();
    for (k, v) in extra {
        let entry = match v {
            // 旧格式：值是字符串。键为 infoN 时改成数字编号 N，并补上旧配置里的热键 / 自动切换。
            Value::String(_) | Value::Number(_) | Value::Bool(_) => {
                let number = k.strip_prefix("info").and_then(|n| n.parse::<u32>().ok());
                let key = number.map(|n| n.to_string()).unwrap_or_else(|| k.clone());
                let hotkey = number
                    .and_then(|n| legacy.hotkeys.get(&n).cloned())
                    .or_else(|| number.and_then(legacy_default_hotkey).map(str::to_string))
                    .unwrap_or_default();
                let auto_advance = number
                    .and_then(|n| legacy.auto_advance.get(&n))
                    .copied()
                    .unwrap_or(false);
                ExtraEntry {
                    key,
                    text: scalar_string(v).unwrap_or_default(),
                    hotkey,
                    auto_advance,
                    other: JsonMap::new(),
                }
            }
            Value::Object(obj) => {
                let text = match obj.get("text") {
                    None | Some(Value::Null) => String::new(),
                    Some(v) => scalar_string(v)
                        .ok_or_else(|| format!("extra 的「{k}」的 text 必须是标量"))?,
                };
                let hotkey = match obj.get("hotkey") {
                    None => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(_) => return Err(format!("extra 的「{k}」的 hotkey 必须是字符串")),
                };
                let auto_advance = match obj.get("auto_advance") {
                    None => false,
                    Some(Value::Bool(b)) => *b,
                    Some(_) => {
                        return Err(format!("extra 的「{k}」的 auto_advance 必须是布尔值"));
                    }
                };
                let other: JsonMap = obj
                    .iter()
                    .filter(|(kk, _)| !matches!(kk.as_str(), "text" | "hotkey" | "auto_advance"))
                    .map(|(kk, vv)| (kk.clone(), vv.clone()))
                    .collect();
                ExtraEntry {
                    key: k.clone(),
                    text,
                    hotkey,
                    auto_advance,
                    other,
                }
            }
            _ => return Err(format!("extra 的「{k}」必须是字符串或对象")),
        };
        if entries.iter().any(|e| e.key == entry.key) {
            return Err(format!("extra 的编号「{}」重复", entry.key));
        }
        entries.push(entry);
    }
    sort_extra(&mut entries);
    Ok(entries)
}

fn parse_object(mut top: JsonMap, legacy: &LegacyExtra) -> Result<InfoFile, String> {
    let items = match top.get("items") {
        None => return Err("顶层对象必须包含 items 数组".into()),
        Some(Value::Array(items)) => parse_items(items)?,
        Some(_) => return Err("items 必须是数组".into()),
    };
    let had_extra_key = top.contains_key("extra");
    let extra = match top.get("extra") {
        None => Vec::new(),
        Some(Value::Object(extra)) => parse_extra(extra, legacy)?,
        Some(_) => return Err("extra 必须是对象（编号 → 公共信息）".into()),
    };
    // 旧版前缀不再保留
    top.shift_remove("prefix");
    Ok(InfoFile {
        structure: Structure::Object,
        top,
        had_extra_key,
        extra,
        items,
    })
}

/// 解析一份信息文件文本。失败时返回给用户看的原因。
pub fn parse(text: &str, legacy: &LegacyExtra) -> Result<InfoFile, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("JSON 解析失败：{e}"))?;
    match value {
        Value::Array(items) => {
            let items = parse_items(&items)?;
            Ok(InfoFile {
                structure: Structure::Array,
                top: JsonMap::new(),
                had_extra_key: false,
                extra: Vec::new(),
                items,
            })
        }
        Value::Object(top) => parse_object(top, legacy),
        _ => Err("顶层必须是条目数组，或含 items 数组的对象".into()),
    }
}

/// 列表里的一个文件：解析成功时带 `info`，失败时带 `error`（不中断其他文件）。
#[derive(Debug, Clone)]
pub struct FileEntry {
    pub path: PathBuf,
    pub info: Option<InfoFile>,
    pub error: Option<String>,
}

/// 快照里的文件信息。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileInfo {
    pub path: String,
    pub name: String,
    pub count: usize,
    pub error: Option<String>,
}

impl FileEntry {
    pub fn load(path: &Path, legacy: &LegacyExtra) -> Self {
        let loaded = load_info(path, legacy);
        Self {
            path: path.to_path_buf(),
            info: loaded.as_ref().ok().cloned(),
            error: loaded.as_ref().err().cloned(),
        }
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned())
    }

    /// 解析成功（没有错误）时才返回内容；出错时视为空文件。
    pub fn info(&self) -> Option<&InfoFile> {
        self.info.as_ref().filter(|_| self.error.is_none())
    }

    pub fn item_count(&self) -> usize {
        self.info.as_ref().map_or(0, |i| i.items.len())
    }

    pub fn file_info(&self) -> FileInfo {
        FileInfo {
            path: self.path.to_string_lossy().into_owned(),
            name: self.name(),
            count: self.item_count(),
            error: self.error.clone(),
        }
    }
}

fn load_info(path: &Path, legacy: &LegacyExtra) -> Result<InfoFile, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("无法读取文件：{e}"))?;
    parse(&text, legacy)
}

/// 读取文件全文（解析失败的文件同样返回原文，便于修复）。
pub fn read_content(path: &Path) -> Result<String, AppError> {
    Ok(fs::read_to_string(path)?)
}

/// 已加载的全部文件。
#[derive(Debug, Clone, Default)]
pub struct Store {
    pub files: Vec<FileEntry>,
}

impl Store {
    pub fn load(paths: &[PathBuf], legacy: &LegacyExtra) -> Self {
        Self {
            files: paths.iter().map(|p| FileEntry::load(p, legacy)).collect(),
        }
    }

    pub fn reload_one(&mut self, path: &Path, legacy: &LegacyExtra) {
        if let Some(entry) = self.files.iter_mut().find(|e| e.path == path) {
            *entry = FileEntry::load(path, legacy);
        }
    }

    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.files.iter().position(|e| e.path == path)
    }
}

fn write_info(path: &Path, info: &InfoFile) -> Result<(), AppError> {
    util::write_atomic(path, &info.to_text()?)?;
    Ok(())
}

fn load_for_write(path: &Path, legacy: &LegacyExtra) -> Result<InfoFile, AppError> {
    load_info(path, legacy).map_err(|e| {
        AppError::invalid(format!(
            "「{}」无法解析，不能保存：{e}。请先在「文件内容」区修复",
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned())
        ))
    })
}

/// 整体替换某文件的公共信息并写回磁盘。
pub fn save_extra(
    path: &Path,
    legacy: &LegacyExtra,
    inputs: &[ExtraEntryInput],
) -> Result<Vec<ExtraEntry>, AppError> {
    let mut info = load_for_write(path, legacy)?;
    info.set_extra(inputs).map_err(AppError::invalid)?;
    write_info(path, &info)?;
    Ok(info.extra)
}

/// 新增 / 替换条目并写回；返回条目下标。
pub fn save_item(
    path: &Path,
    legacy: &LegacyExtra,
    index: Option<usize>,
    a: String,
    b: String,
) -> Result<usize, AppError> {
    let mut info = load_for_write(path, legacy)?;
    let index = info.set_item(index, a, b).map_err(AppError::invalid)?;
    write_info(path, &info)?;
    Ok(index)
}

pub fn delete_item(path: &Path, legacy: &LegacyExtra, index: usize) -> Result<(), AppError> {
    let mut info = load_for_write(path, legacy)?;
    info.remove_item(index).map_err(AppError::invalid)?;
    write_info(path, &info)?;
    Ok(())
}

/// 用整份内容替换文件：先校验，合法才按用户输入原样写回（不重新格式化）。
pub fn save_content(
    path: &Path,
    legacy: &LegacyExtra,
    content: &str,
) -> Result<InfoFile, AppError> {
    let info = parse(content, legacy).map_err(AppError::invalid)?;
    util::write_atomic(path, content)?;
    Ok(info)
}

/// 在数据目录新建一个空的信息文件；返回（规范化路径, 文件名）。
pub fn create_file(dir: &Path, name: Option<&str>) -> Result<(PathBuf, String), AppError> {
    fs::create_dir_all(dir)?;
    let name = util::sanitize_filename(name.unwrap_or(""));
    let path = util::unique_path(dir, &name);
    util::write_atomic(&path, "{\n  \"extra\": {},\n  \"items\": []\n}\n")?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(name);
    Ok((util::normalize_path(&path), file_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy() -> LegacyExtra {
        LegacyExtra::default()
    }

    fn dir(tag: &str) -> tempfile::TempDir {
        let base = std::env::temp_dir().join(format!("fastcv-store-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        tempfile::tempdir_in(base).unwrap()
    }

    fn input(key: Option<&str>, text: &str, hotkey: &str, auto: bool) -> ExtraEntryInput {
        ExtraEntryInput {
            key: key.map(str::to_string),
            text: text.to_string(),
            hotkey: Some(hotkey.to_string()),
            auto_advance: auto,
        }
    }

    /// S-1 顶层数组：只有条目；a / b 的标量转换。
    #[test]
    fn s1_parse_array() {
        let info = parse(
            r#"[{"a": "x", "b": ""}, {"a": 12, "b": true, "phone": "138"}]"#,
            &legacy(),
        )
        .unwrap();
        assert_eq!(info.structure, Structure::Array);
        assert_eq!(info.items.len(), 2);
        assert_eq!(info.items[1].a, "12");
        assert_eq!(info.items[1].b, "true");
        assert_eq!(info.items[1].lookup("phone").as_deref(), Some("138"));
        assert!(info.extra.is_empty());
        // 写回仍是数组，其他键保留
        let text = info.to_text().unwrap();
        assert!(text.trim_start().starts_with('['));
        assert!(text.contains("\"phone\": \"138\""));
    }

    /// S-2 对象：公共信息条目解析与数字编号排序（"2" 排在 "10" 前，非数字键最后）。
    #[test]
    fn s2_parse_extra_order() {
        let info = parse(
            r#"{"name": "话术", "extra": {
                "10": {"text": "b", "hotkey": "ctrl+shift+alt+0", "auto_advance": true},
                "2": {"text": "a"},
                "1": {"text": 3, "hotkey": "ctrl+shift+alt+1", "auto_advance": false, "note": "keep"},
                "greeting": {"text": "hi"}
            }, "items": []}"#,
            &legacy(),
        )
        .unwrap();
        let keys: Vec<&str> = info.extra.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, vec!["1", "2", "10", "greeting"]);
        assert_eq!(info.extra[0].text, "3", "数字转字符串");
        assert_eq!(info.extra[1].hotkey, "", "缺失 hotkey 为空");
        assert!(!info.extra[1].auto_advance);
        assert_eq!(info.extra[3].key, "greeting");
        assert_eq!(
            info.extra[0].other.get("note").and_then(|v| v.as_str()),
            Some("keep")
        );
        assert_eq!(info.top.get("name").and_then(|v| v.as_str()), Some("话术"));
    }

    /// S-3 结构错误的检测（标记 error 的原因）。
    #[test]
    fn s3_parse_errors() {
        let cases = [
            ("not json", "JSON 解析失败"),
            (r#"{"a": 1}"#, "必须包含 items"),
            (r#"{"items": {}}"#, "items 必须是数组"),
            (r#"{"items": [1]}"#, "第 1 个 item 不是对象"),
            (r#"{"items": [{"a": []}]}"#, "第 1 个 item 的 a 必须是标量"),
            (r#"{"items": [], "extra": []}"#, "extra 必须是对象"),
            (
                r#"{"items": [], "extra": {"1": null}}"#,
                "必须是字符串或对象",
            ),
            (
                r#"{"items": [], "extra": {"1": {"text": []}}}"#,
                "text 必须是标量",
            ),
            (
                r#"{"items": [], "extra": {"1": {"hotkey": 5}}}"#,
                "hotkey 必须是字符串",
            ),
            (
                r#"{"items": [], "extra": {"1": {"auto_advance": "yes"}}}"#,
                "auto_advance 必须是布尔值",
            ),
            (r#""str""#, "顶层必须是"),
        ];
        for (text, expect) in cases {
            let err = parse(text, &legacy()).err().unwrap_or_default();
            assert!(err.contains(expect), "{text} → {err}");
        }
        // 旧格式迁移造成编号重复
        let err = parse(
            r#"{"extra": {"1": {"text": "a"}, "info1": "b"}, "items": []}"#,
            &legacy(),
        )
        .err()
        .unwrap();
        assert!(err.contains("重复"), "{err}");
    }

    /// S-4 旧格式迁移：prefix 忽略、infoN → 数字编号、热键 / 自动切换取自旧配置；写回转成新格式。
    #[test]
    fn s4_legacy_migration() {
        let mut old = LegacyExtra::default();
        old.hotkeys.insert(1, "ctrl+shift+alt+d".into());
        old.auto_advance.insert(1, true);
        let info = parse(
            r#"{"prefix": "前缀", "extra": {"info1": "单号${item.a}", "info2": "投诉"}, "items": [{"a": "1", "b": ""}]}"#,
            &old,
        )
        .unwrap();
        assert_eq!(info.structure, Structure::Object);
        let e1 = &info.extra[0];
        assert_eq!((e1.key.as_str(), e1.text.as_str()), ("1", "单号${item.a}"));
        assert_eq!(e1.hotkey, "ctrl+shift+alt+d");
        assert!(e1.auto_advance);
        let e2 = &info.extra[1];
        assert_eq!(e2.key, "2");
        assert_eq!(e2.hotkey, "ctrl+shift+alt+f", "旧配置没有时用旧版默认值");
        assert!(!e2.auto_advance);
        let text = info.to_text().unwrap();
        assert!(!text.contains("prefix"), "写回不再带 prefix");
        assert!(!text.contains("info1"));
        assert!(text.contains("\"auto_advance\": true"));
        // 旧配置不存在时 info1 用旧版默认热键；没有 items 顶层键则解析失败
        let info = parse(
            r#"{"extra": {"info1": "x"}, "items": []}"#,
            &LegacyExtra::default(),
        )
        .unwrap();
        assert_eq!(info.extra[0].hotkey, "ctrl+shift+alt+d");
        assert!(parse(r#"{"extra": {"info1": "x"}}"#, &legacy()).is_err());
    }

    /// S-5 保存公共信息：自动编号、热键归一化、数组结构升级。
    #[test]
    fn s5_save_extra() {
        let d = dir("s5");
        let path = d.path().join("a.json");
        fs::write(&path, r#"[{"a": "1", "b": ""}]"#).unwrap();
        let saved = store_save(
            &path,
            &[
                input(Some(""), "单号${item.a}", "Ctrl + Shift + Alt + 1", true),
                input(Some("3"), "投诉", "", false),
                input(None, "自动编号", "ctrl+shift+alt+f5", false),
            ],
        )
        .unwrap();
        let keys: Vec<&str> = saved.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["1", "3", "4"],
            "空编号从 1 起，第二个自动编号接着 +1"
        );
        assert_eq!(saved[0].hotkey, "ctrl+shift+alt+1");
        let info = parse(&fs::read_to_string(&path).unwrap(), &legacy()).unwrap();
        assert_eq!(info.structure, Structure::Object, "数组结构升级为对象");
        assert_eq!(info.items.len(), 1, "条目保留");
        // 再保存：已有 1、3、4 → 新的自动编号是 5
        let saved = store_save(
            &path,
            &[
                input(Some("1"), "x", "", false),
                input(None, "y", "", false),
            ],
        )
        .unwrap();
        assert_eq!(saved[1].key, "5");
    }

    /// S-5 的辅助：直接走磁盘保存路径。
    fn store_save(path: &Path, inputs: &[ExtraEntryInput]) -> Result<Vec<ExtraEntry>, AppError> {
        save_extra(path, &LegacyExtra::default(), inputs)
    }

    /// S-6 保存被拒（热键重复 / 非法 / 编号重复）且文件不变。
    #[test]
    fn s6_save_extra_rejected() {
        let d = dir("s6");
        let path = d.path().join("a.json");
        let original =
            r#"{"extra": {"1": {"text": "原", "hotkey": "", "auto_advance": false}}, "items": []}"#;
        fs::write(&path, original).unwrap();
        let cases: Vec<Vec<ExtraEntryInput>> = vec![
            vec![
                input(Some("1"), "a", "ctrl+shift+alt+d", false),
                input(Some("2"), "b", "Ctrl+Shift+Alt+D", false),
            ],
            vec![input(Some("1"), "a", "ctrl+bad", false)],
            vec![
                input(Some("1"), "a", "", false),
                input(Some("1"), "b", "", false),
            ],
        ];
        for inputs in cases {
            let err = store_save(&path, &inputs).err().unwrap();
            assert!(!err.to_string().is_empty());
            assert_eq!(fs::read_to_string(&path).unwrap(), original, "文件不变");
        }
        // 没有公共信息时数组结构保持数组
        fs::write(&path, "[]").unwrap();
        store_save(&path, &[]).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), "[]");
        // 解析失败的文件不能保存
        fs::write(&path, "broken").unwrap();
        assert!(store_save(&path, &[input(None, "a", "", false)]).is_err());
    }

    /// S-7 改 a / b 保留条目的其他键与键序；新增 / 删除条目。
    #[test]
    fn s7_items() {
        let d = dir("s7");
        let path = d.path().join("a.json");
        fs::write(
            &path,
            r#"[{"phone": "1", "a": "x", "b": "y"}, {"a": "2", "b": ""}]"#,
        )
        .unwrap();
        let idx = save_item(&path, &legacy(), Some(0), "新a".into(), "新b".into()).unwrap();
        assert_eq!(idx, 0);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"phone\": \"1\""));
        assert!(
            text.find("\"phone\"").unwrap() < text.find("\"a\"").unwrap(),
            "键序保留"
        );
        let info = parse(&text, &legacy()).unwrap();
        assert_eq!(
            (info.items[0].a.as_str(), info.items[0].b.as_str()),
            ("新a", "新b")
        );
        let idx = save_item(&path, &legacy(), None, "三".into(), String::new()).unwrap();
        assert_eq!(idx, 2);
        assert!(save_item(&path, &legacy(), Some(9), "a".into(), "b".into()).is_err());
        delete_item(&path, &legacy(), 1).unwrap();
        let info = parse(&fs::read_to_string(&path).unwrap(), &legacy()).unwrap();
        assert_eq!(info.items.len(), 2);
        assert_eq!(info.items[1].a, "三");
        assert!(delete_item(&path, &legacy(), 5).is_err());
        // 条目的标量字段列表（通知用）
        let fields = info.items[0].scalar_fields();
        assert_eq!(fields[0], ("phone".to_string(), "1".to_string()));
    }

    /// S-8 整份内容替换：校验失败文件不变；合法时原样写回（不重新格式化）。
    #[test]
    fn s8_save_content() {
        let d = dir("s8");
        let path = d.path().join("a.json");
        fs::write(&path, "broken").unwrap();
        let err = save_content(&path, &legacy(), "{bad").err().unwrap();
        assert!(err.to_string().contains("JSON"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken");
        let compact = r#"{"extra":{"1":{"text":"a","hotkey":"","auto_advance":false}},"items":[{"a":"1","b":""}]}"#;
        let info = save_content(&path, &legacy(), compact).unwrap();
        assert_eq!(info.items.len(), 1);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            compact,
            "按用户输入原样保存"
        );
    }

    /// S-9 新建文件：空信息文件、命名清理、重名自动编号；解析失败与读取失败的 error 状态。
    #[test]
    fn s9_create_and_errors() {
        let d = dir("s9");
        let files_dir = d.path().join("files");
        let (p1, n1) = create_file(&files_dir, Some("../话术")).unwrap();
        assert_eq!(n1, "话术.json");
        let info = parse(&fs::read_to_string(&p1).unwrap(), &legacy()).unwrap();
        assert!(info.extra.is_empty() && info.items.is_empty());
        let (_, n2) = create_file(&files_dir, Some("话术.json")).unwrap();
        assert_eq!(n2, "话术-2.json");
        let (_, n3) = create_file(&files_dir, None).unwrap();
        assert_eq!(n3, "新建信息.json");
        // Store：坏文件与缺失文件都标记 error，不影响其他文件
        fs::write(d.path().join("bad.json"), "nope").unwrap();
        let store = Store::load(
            &[
                p1.clone(),
                d.path().join("bad.json"),
                d.path().join("none.json"),
            ],
            &legacy(),
        );
        assert_eq!(store.files.len(), 3);
        assert!(store.files[0].error.is_none());
        assert!(store.files[1].error.as_deref().unwrap().contains("JSON"));
        assert!(
            store.files[2]
                .error
                .as_deref()
                .unwrap()
                .contains("无法读取")
        );
        assert_eq!(store.files[2].item_count(), 0);
        assert_eq!(store.index_of(&p1), Some(0));
        let fi = store.files[2].file_info();
        assert_eq!(fi.name, "none.json");
        assert_eq!(fi.count, 0);
        assert!(fi.error.is_some());
    }

    /// S-10 空文件合法（0 个条目）；null / 缺失 a 视为空串。
    #[test]
    fn s10_empty_and_null_fields() {
        let info = parse(
            r#"{"extra": {"1": {"text": "a", "hotkey": "ctrl+shift+alt+1"}}, "items": []}"#,
            &legacy(),
        )
        .unwrap();
        assert!(info.items.is_empty());
        assert!(!info.extra.is_empty());
        let info = parse(r#"[{"a": null}, {"b": "x"}]"#, &legacy()).unwrap();
        assert_eq!(
            (info.items[0].a.as_str(), info.items[0].b.as_str()),
            ("", "")
        );
        assert_eq!(
            (info.items[1].a.as_str(), info.items[1].b.as_str()),
            ("", "x")
        );
    }
}
