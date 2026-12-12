//! 热键字符串：解析、归一化展示、键表，以及登记计划（期望集合与差量）。
//!
//! 存储 / 展示格式：`修饰键+…+主键`，例如 `ctrl+shift+alt+a`（不区分大小写、修饰键顺序无关）。
//! `HotkeySpec` 用物理键码（`Code`）表示主键，与输入法、键盘布局、Option 组合字符无关。

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

use crate::actions::{Action, NavAction};

/// 一个解析后的热键：修饰键 + 物理键码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeySpec {
    pub mods: Modifiers,
    pub code: Code,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    #[error("热键为空")]
    Empty,
    #[error("缺少主键（如 ctrl+shift+alt+a 里的 a）")]
    NoMainKey,
    #[error("缺少修饰键（ctrl / shift / alt / cmd 至少一个）")]
    NoModifier,
    #[error("只能有一个主键")]
    MultipleMainKeys,
    #[error("无法识别的键「{0}」")]
    UnknownKey(String),
    #[error(
        "主键「{0}」不是 ASCII 字符或受支持的命名键（按住 Option 录制会产生这种字符，请重新录制）"
    )]
    NonAscii(String),
}

struct KeyDef {
    name: &'static str,
    code: Code,
}

macro_rules! key_defs {
    ($($name:literal => $code:ident),* $(,)?) => {
        &[$(KeyDef { name: $name, code: Code::$code }),*]
    };
}

/// 主键名 → 物理键码。这张表是前后端共用的约定（doc/02 §4）。
const KEYS: &[KeyDef] = key_defs![
    "q" => KeyQ, "w" => KeyW, "e" => KeyE, "r" => KeyR, "t" => KeyT, "y" => KeyY, "u" => KeyU,
    "i" => KeyI, "o" => KeyO, "p" => KeyP, "a" => KeyA, "s" => KeyS, "d" => KeyD, "f" => KeyF,
    "g" => KeyG, "h" => KeyH, "j" => KeyJ, "k" => KeyK, "l" => KeyL, "z" => KeyZ, "x" => KeyX,
    "c" => KeyC, "v" => KeyV, "b" => KeyB, "n" => KeyN, "m" => KeyM,
    "0" => Digit0, "1" => Digit1, "2" => Digit2, "3" => Digit3, "4" => Digit4, "5" => Digit5,
    "6" => Digit6, "7" => Digit7, "8" => Digit8, "9" => Digit9,
    "`" => Backquote, "-" => Minus, "=" => Equal, "[" => BracketLeft, "]" => BracketRight,
    "\\" => Backslash, ";" => Semicolon, "'" => Quote, "," => Comma, "." => Period, "/" => Slash,
    "f1" => F1, "f2" => F2, "f3" => F3, "f4" => F4, "f5" => F5, "f6" => F6, "f7" => F7,
    "f8" => F8, "f9" => F9, "f10" => F10, "f11" => F11, "f12" => F12, "f13" => F13,
    "f14" => F14, "f15" => F15, "f16" => F16, "f17" => F17, "f18" => F18, "f19" => F19,
    "f20" => F20, "f21" => F21, "f22" => F22, "f23" => F23, "f24" => F24,
    "space" => Space, "tab" => Tab, "enter" => Enter, "backspace" => Backspace, "esc" => Escape,
    "insert" => Insert, "delete" => Delete, "home" => Home, "end" => End, "pageup" => PageUp,
    "pagedown" => PageDown,
    "up" => ArrowUp, "down" => ArrowDown, "left" => ArrowLeft, "right" => ArrowRight,
    "numpad0" => Numpad0, "numpad1" => Numpad1, "numpad2" => Numpad2, "numpad3" => Numpad3,
    "numpad4" => Numpad4, "numpad5" => Numpad5, "numpad6" => Numpad6, "numpad7" => Numpad7,
    "numpad8" => Numpad8, "numpad9" => Numpad9, "numpadadd" => NumpadAdd,
    "numpadsub" => NumpadSubtract, "numpadmul" => NumpadMultiply, "numpaddiv" => NumpadDivide,
];

/// 键名别名：`return` = `enter` 等。
const ALIASES: &[(&str, &str)] = &[("return", "enter"), ("escape", "esc"), ("del", "delete")];

fn find_key(name: &str) -> Option<&'static KeyDef> {
    if let Some(k) = KEYS.iter().find(|k| k.name == name) {
        return Some(k);
    }
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == name)
        .and_then(|(_, canonical)| KEYS.iter().find(|k| k.name == *canonical))
}

fn key_name(code: Code) -> &'static str {
    KEYS.iter()
        .find(|k| k.code == code)
        .map(|k| k.name)
        .unwrap_or("?")
}

fn parse_modifier(token: &str) -> Option<Modifiers> {
    match token {
        "ctrl" | "control" => Some(Modifiers::CONTROL),
        "shift" => Some(Modifiers::SHIFT),
        "alt" | "option" | "opt" => Some(Modifiers::ALT),
        // cmd / command / super / win / meta：macOS 上是 ⌘，Windows 是 Win 键，Linux 是 Super。
        // 插件内部统一用 SUPER 表示这一位（会把 META 归一成 SUPER），这里直接用 SUPER 保证 Hash 相等。
        "cmd" | "command" | "super" | "win" | "meta" => Some(Modifiers::SUPER),
        _ => None,
    }
}

impl HotkeySpec {
    /// 解析热键字符串（规则见 doc/02 §4）。
    pub fn parse(text: &str) -> Result<Self, HotkeyError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(HotkeyError::Empty);
        }
        let mut mods = Modifiers::empty();
        let mut code: Option<Code> = None;
        for raw in text.split('+') {
            // 不区分大小写
            let token = raw.trim().to_lowercase();
            if token.is_empty() {
                // 形如 "ctrl+" 或 "ctrl++x"
                if code.is_some() {
                    return Err(HotkeyError::MultipleMainKeys);
                }
                return Err(HotkeyError::NoMainKey);
            }
            if let Some(m) = parse_modifier(&token) {
                mods |= m;
                continue;
            }
            if code.is_some() {
                return Err(HotkeyError::MultipleMainKeys);
            }
            match find_key(&token) {
                Some(k) => code = Some(k.code),
                None if token.is_ascii() => return Err(HotkeyError::UnknownKey(token.to_string())),
                None => return Err(HotkeyError::NonAscii(token.to_string())),
            }
        }
        let code = code.ok_or(HotkeyError::NoMainKey)?;
        if mods.is_empty() {
            return Err(HotkeyError::NoModifier);
        }
        Ok(Self { mods, code })
    }

    /// 归一化展示：修饰键固定按 ctrl、shift、alt、cmd 排序，小写。
    pub fn display(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.mods.contains(Modifiers::CONTROL) {
            parts.push("ctrl");
        }
        if self.mods.contains(Modifiers::SHIFT) {
            parts.push("shift");
        }
        if self.mods.contains(Modifiers::ALT) {
            parts.push("alt");
        }
        if self.mods.contains(Modifiers::SUPER) {
            parts.push("cmd");
        }
        parts.push(key_name(self.code));
        parts.join("+")
    }

    /// 稳定的排序键（`Code` 本身没有实现 `Ord`）。
    fn sort_key(&self) -> (u32, u32) {
        (self.mods.bits(), self.code as u32)
    }

    /// 转成全局快捷键插件的 `Shortcut`。
    pub fn to_shortcut(self) -> Shortcut {
        Shortcut::new(Some(self.mods), self.code)
    }

    /// 从插件回调给出的 `Shortcut` 还原（只取四个修饰位）。
    pub fn from_shortcut(shortcut: &Shortcut) -> Self {
        Self {
            mods: shortcut.mods,
            code: shortcut.key,
        }
    }
}

impl fmt::Display for HotkeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

/// 按编号给出公共信息的默认热键：1~9 → `ctrl+shift+alt+N`，10 → `ctrl+shift+alt+0`。
pub fn default_hotkey_for(number: u32) -> Option<&'static str> {
    Some(match number {
        1 => "ctrl+shift+alt+1",
        2 => "ctrl+shift+alt+2",
        3 => "ctrl+shift+alt+3",
        4 => "ctrl+shift+alt+4",
        5 => "ctrl+shift+alt+5",
        6 => "ctrl+shift+alt+6",
        7 => "ctrl+shift+alt+7",
        8 => "ctrl+shift+alt+8",
        9 => "ctrl+shift+alt+9",
        10 => "ctrl+shift+alt+0",
        _ => return None,
    })
}

/// 期望登记的热键集合：导航热键先占，公共信息按编号顺序登记；被占用 / 非法的进入 `errors`。
pub fn build_desired<'a>(
    nav: &[(NavAction, &'a str)],
    infos: &[(String, &'a str)],
) -> (Vec<(HotkeySpec, Action)>, BTreeMap<String, String>) {
    let mut desired = Vec::new();
    let mut errors = BTreeMap::new();
    let mut taken: HashMap<HotkeySpec, String> = HashMap::new();

    for (action, hotkey) in nav {
        let action = Action::Nav(*action);
        match HotkeySpec::parse(hotkey) {
            Ok(spec) => match taken.get(&spec) {
                Some(owner) => {
                    errors.insert(action.id(), format!("与「{owner}」的热键重复"));
                }
                None => {
                    taken.insert(spec, action.label());
                    desired.push((spec, action));
                }
            },
            Err(e) => {
                errors.insert(action.id(), format!("热键无效：{e}"));
            }
        }
    }

    for (key, hotkey) in infos {
        if hotkey.trim().is_empty() {
            continue; // 未设置
        }
        let action = Action::Info(key.clone());
        match HotkeySpec::parse(hotkey) {
            Ok(spec) => match taken.get(&spec) {
                Some(owner) => {
                    errors.insert(action.id(), format!("与「{owner}」的热键重复"));
                }
                None => {
                    taken.insert(spec, action.label());
                    desired.push((spec, action));
                }
            },
            Err(e) => {
                errors.insert(action.id(), format!("热键无效：{e}"));
            }
        }
    }
    (desired, errors)
}

/// 一次差量登记计划。
///
/// 执行时必须**先完成全部 `unregister`，再开始 `register`**：换了动作的热键同时出现在两边，
/// 注销之后才轮到它重新登记；系统不接受重复登记同一个热键。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub register: Vec<(HotkeySpec, Action)>,
    pub unregister: Vec<HotkeySpec>,
}

/// 比较期望集合与已登记表。登记表记录的是「热键 → 动作」，所以**热键和动作都要比**：
///
/// - 热键与动作都没变：保持登记，不产生任何操作；
/// - 新出现的热键：登记；
/// - 不再使用（不在期望集合里）的热键：注销；
/// - **热键相同、动作变了**：先注销，再按新动作重新登记。切换文件后同一个热键给了另一条公共信息、
///   两个导航动作互换热键都是这种情况——只比较热键的话，它会继续指向旧文件 / 旧动作。
pub fn plan(desired: &[(HotkeySpec, Action)], registered: &HashMap<HotkeySpec, Action>) -> Plan {
    let mut register: Vec<(HotkeySpec, Action)> = Vec::new();
    let mut unregister: Vec<HotkeySpec> = Vec::new();
    for (spec, action) in desired {
        match registered.get(spec) {
            // 没变：保持登记
            Some(old) if old == action => continue,
            // 换了动作：先注销
            Some(_) => unregister.push(*spec),
            None => {}
        }
        // 新增的热键，或注销之后按新动作重新登记
        register.push((*spec, action.clone()));
    }
    // 不再使用的热键
    unregister.extend(
        registered
            .keys()
            .filter(|spec| !desired.iter().any(|(s, _)| s == *spec))
            .copied(),
    );
    register.sort_by_key(|a| a.0.sort_key());
    unregister.sort_by_key(HotkeySpec::sort_key);
    Plan {
        register,
        unregister,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(text: &str) -> HotkeySpec {
        HotkeySpec::parse(text).unwrap()
    }

    /// H-1 大小写与顺序归一化；展示格式修饰键在前。
    #[test]
    fn h1_normalize_case_and_order() {
        let s = spec("ALT+Ctrl+Shift+A");
        assert_eq!(s.display(), "ctrl+shift+alt+a");
        assert_eq!(spec("cmd+z").display(), "cmd+z");
        assert_eq!(
            spec("cmd+alt+ctrl+shift+9").display(),
            "ctrl+shift+alt+cmd+9"
        );
    }

    /// H-2 全部修饰键别名。
    #[test]
    fn h2_modifier_aliases() {
        for text in [
            "ctrl+a",
            "control+a",
            "shift+a",
            "alt+a",
            "option+a",
            "opt+a",
            "cmd+a",
            "command+a",
            "super+a",
            "win+a",
            "meta+a",
        ] {
            assert!(HotkeySpec::parse(text).is_ok(), "{text} 应合法");
        }
        assert_eq!(spec("option+a").mods, Modifiers::ALT);
        assert_eq!(spec("meta+a").mods, Modifiers::SUPER);
    }

    /// H-3 缺主键 / 缺修饰键 / 多个主键 / 未知键名 / 非 ASCII / 空串 / `+` 作主键判错。
    #[test]
    fn h3_invalid() {
        assert_eq!(HotkeySpec::parse(""), Err(HotkeyError::Empty));
        assert_eq!(HotkeySpec::parse("   "), Err(HotkeyError::Empty));
        assert_eq!(HotkeySpec::parse("ctrl+shift"), Err(HotkeyError::NoMainKey));
        assert_eq!(HotkeySpec::parse("ctrl+"), Err(HotkeyError::NoMainKey));
        assert_eq!(HotkeySpec::parse("a"), Err(HotkeyError::NoModifier));
        assert_eq!(
            HotkeySpec::parse("ctrl+a+b"),
            Err(HotkeyError::MultipleMainKeys)
        );
        // 修饰键出现在主键之后也算合法（与顺序无关）
        assert_eq!(spec("ctrl+a+shift"), spec("ctrl+shift+a"));
        assert_eq!(
            HotkeySpec::parse("ctrl+no_such_key"),
            Err(HotkeyError::UnknownKey("no_such_key".into()))
        );
        assert_eq!(
            HotkeySpec::parse("ctrl+å"),
            Err(HotkeyError::NonAscii("å".into()))
        );
        assert_eq!(
            HotkeySpec::parse("ctrl+中"),
            Err(HotkeyError::NonAscii("中".into()))
        );
        // `+` 是分隔符，不能作主键
        assert_eq!(HotkeySpec::parse("ctrl++"), Err(HotkeyError::NoMainKey));
    }

    /// H-4 标点与数字主键；键名别名。
    #[test]
    fn h4_punctuation_and_aliases() {
        for (text, code) in [
            ("ctrl+1", Code::Digit1),
            ("ctrl+/", Code::Slash),
            ("ctrl+;", Code::Semicolon),
            ("ctrl+\\", Code::Backslash),
            ("ctrl+`", Code::Backquote),
            ("ctrl+'", Code::Quote),
            ("ctrl+=", Code::Equal),
            ("ctrl+enter", Code::Enter),
            ("ctrl+return", Code::Enter),
            ("ctrl+esc", Code::Escape),
            ("ctrl+escape", Code::Escape),
            ("ctrl+delete", Code::Delete),
            ("ctrl+del", Code::Delete),
            ("ctrl+pageup", Code::PageUp),
            ("ctrl+numpadadd", Code::NumpadAdd),
            ("ctrl+f24", Code::F24),
        ] {
            assert_eq!(spec(text).code, code, "{text}");
        }
        assert_eq!(spec("ctrl+return").display(), "ctrl+enter");
    }

    /// H-5 键名 → Code 映射覆盖 doc/02 §4 整张表，且每个键都能往返（parse → display → parse）。
    #[test]
    fn h5_key_table_roundtrip() {
        for key in KEYS {
            let spec = HotkeySpec::parse(&format!("ctrl+{}", key.name)).unwrap();
            assert_eq!(spec.code, key.code);
            let again = HotkeySpec::parse(&spec.display()).unwrap();
            assert_eq!(spec, again, "{}", key.name);
        }
        // 表里没有的键名报错
        assert!(HotkeySpec::parse("ctrl+audiovolumup").is_err());
    }

    /// H-6 与插件 Shortcut 的互转。
    #[test]
    fn h6_shortcut_roundtrip() {
        let s = spec("ctrl+shift+alt+z");
        let sc = s.to_shortcut();
        assert_eq!(HotkeySpec::from_shortcut(&sc), s);
    }

    fn nav(hotkeys: [&str; 4]) -> Vec<(NavAction, &str)> {
        vec![
            (NavAction::PrevItem, hotkeys[0]),
            (NavAction::NextItem, hotkeys[1]),
            (NavAction::PrevFile, hotkeys[2]),
            (NavAction::NextFile, hotkeys[3]),
        ]
    }

    /// K-1 导航热键先占；公共信息按编号登记；重复 / 非法 / 空 的处理。
    #[test]
    fn k1_build_desired() {
        let (desired, errors) = build_desired(
            &nav([
                "ctrl+shift+alt+z",
                "ctrl+shift+alt+x",
                "ctrl+shift+alt+q",
                "ctrl+shift+alt+w",
            ]),
            &[
                ("1".to_string(), "ctrl+shift+alt+1"),
                ("2".to_string(), "ctrl+shift+alt+x"), // 与「下一个 item」重复
                ("3".to_string(), "ctrl+bad key"),     // 非法
                ("4".to_string(), ""),                 // 未设置
                ("5".to_string(), "ctrl+shift+alt+1"), // 与信息 1 重复
            ],
        );
        assert_eq!(desired.len(), 5);
        assert_eq!(
            errors.keys().cloned().collect::<Vec<_>>(),
            vec![
                "info:2".to_string(),
                "info:3".to_string(),
                "info:5".to_string()
            ]
        );
        assert!(errors["info:2"].contains("下一个 item"));
        assert!(errors["info:3"].contains("热键无效"));
        assert!(errors["info:5"].contains("粘贴信息 1"));
    }

    /// K-2 差量：只登记新增、只注销移除、集合不变不产生操作。
    #[test]
    fn k2_plan_diff() {
        let a = spec("ctrl+shift+alt+a");
        let b = spec("ctrl+shift+alt+b");
        let c = spec("ctrl+shift+alt+c");
        let d = spec("ctrl+shift+alt+d");
        let act = |k: &str| Action::Info(k.to_string());
        let registered: HashMap<HotkeySpec, Action> =
            [(a, act("1")), (b, act("2"))].into_iter().collect();
        // 不变
        assert_eq!(
            plan(&[(b, act("2")), (a, act("1"))], &registered),
            Plan::default()
        );
        // a 换成 c：注销 a，登记 c
        let p = plan(&[(c, act("1")), (b, act("2"))], &registered);
        assert_eq!(p.unregister, vec![a]);
        assert_eq!(p.register, vec![(c, act("1"))]);
        // 期望为空：全部注销
        let p = plan(&[], &registered);
        assert_eq!(p.unregister, vec![a, b]);
        assert!(p.register.is_empty());
        // 新增 d
        let p = plan(&[(a, act("1")), (b, act("2")), (d, act("3"))], &registered);
        assert!(p.unregister.is_empty());
        assert_eq!(p.register, vec![(d, act("3"))]);
    }

    /// K-3 默认热键按编号。
    #[test]
    fn k3_default_hotkeys() {
        assert_eq!(default_hotkey_for(1), Some("ctrl+shift+alt+1"));
        assert_eq!(default_hotkey_for(10), Some("ctrl+shift+alt+0"));
        assert_eq!(default_hotkey_for(11), None);
        assert_eq!(default_hotkey_for(0), None);
        // 默认导航热键与默认的公共信息热键互不冲突
        let (desired, errors) = build_desired(
            &nav([
                "ctrl+shift+alt+z",
                "ctrl+shift+alt+x",
                "ctrl+shift+alt+q",
                "ctrl+shift+alt+w",
            ]),
            &(1..=10)
                .map(|n| (n.to_string(), default_hotkey_for(n).unwrap()))
                .collect::<Vec<_>>(),
        );
        assert!(errors.is_empty());
        assert_eq!(desired.len(), 14);
    }

    /// K-4 热键换了对动作：切换文件后同一个热键给了另一条公共信息、两个导航动作互换热键。
    /// 这类热键**先注销、再按新动作重新登记**（不能沿用旧登记，否则仍指向旧的动作）；
    /// 热键与动作都没变的保持登记。
    #[test]
    fn k4_plan_rebinds_when_action_changes() {
        let a = spec("ctrl+shift+alt+a");
        let b = spec("ctrl+shift+alt+b");
        let c = spec("ctrl+shift+alt+c");
        let info = |k: &str| Action::Info(k.to_string());
        // 文件 1：a → 信息 1，b → 信息 2
        let file1: HashMap<HotkeySpec, Action> =
            [(a, info("1")), (b, info("2"))].into_iter().collect();
        // 两个文件把同一个热键给了同一条公共信息：保持登记
        assert_eq!(
            plan(&[(b, info("2")), (a, info("1"))], &file1),
            Plan::default()
        );
        // 文件 2：a 换成信息 5，b 不再使用，c 是新增
        let p = plan(&[(a, info("5")), (c, info("6"))], &file1);
        assert_eq!(p.unregister, vec![a, b], "换了动作的 a 也要先注销");
        assert_eq!(p.register, vec![(a, info("5")), (c, info("6"))]);
        // 两个导航动作互换热键：两个都先注销、再登记
        let swapped: HashMap<HotkeySpec, Action> = [
            (a, Action::Nav(NavAction::NextItem)),
            (b, Action::Nav(NavAction::PrevItem)),
        ]
        .into_iter()
        .collect();
        let p = plan(
            &[
                (a, Action::Nav(NavAction::PrevItem)),
                (b, Action::Nav(NavAction::NextItem)),
            ],
            &swapped,
        );
        assert_eq!(p.unregister, vec![a, b]);
        assert_eq!(
            p.register,
            vec![
                (a, Action::Nav(NavAction::PrevItem)),
                (b, Action::Nav(NavAction::NextItem)),
            ]
        );
    }
}
