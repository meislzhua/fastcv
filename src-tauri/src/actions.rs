//! 热键动作：4 个导航动作 + 「粘贴某条公共信息」。

use serde::{Deserialize, Serialize};

/// 导航动作。数组顺序即设置区的显示顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NavAction {
    PrevItem,
    NextItem,
    PrevFile,
    NextFile,
}

impl NavAction {
    pub const ALL: [NavAction; 4] = [
        NavAction::PrevItem,
        NavAction::NextItem,
        NavAction::PrevFile,
        NavAction::NextFile,
    ];

    pub fn id(self) -> &'static str {
        match self {
            NavAction::PrevItem => "prev_item",
            NavAction::NextItem => "next_item",
            NavAction::PrevFile => "prev_file",
            NavAction::NextFile => "next_file",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            NavAction::PrevItem => "上一个 item",
            NavAction::NextItem => "下一个 item",
            NavAction::PrevFile => "上一个信息 JSON",
            NavAction::NextFile => "下一个信息 JSON",
        }
    }

    pub fn default_hotkey(self) -> &'static str {
        match self {
            NavAction::PrevItem => "ctrl+shift+alt+z",
            NavAction::NextItem => "ctrl+shift+alt+x",
            NavAction::PrevFile => "ctrl+shift+alt+q",
            NavAction::NextFile => "ctrl+shift+alt+w",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|a| a.id() == id)
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|a| *a == self).unwrap_or(0)
    }
}

/// 全部动作：导航，或粘贴当前文件里编号为 `key` 的公共信息。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    Nav(NavAction),
    Info(String),
}

impl Action {
    /// 动作标识：`prev_item` 或 `info:1`。
    pub fn id(&self) -> String {
        match self {
            Action::Nav(a) => a.id().to_string(),
            Action::Info(key) => format!("info:{key}"),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Action::Nav(a) => a.label().to_string(),
            Action::Info(key) => format!("粘贴信息 {key}"),
        }
    }

    pub fn from_id(id: &str) -> Option<Action> {
        if let Some(a) = NavAction::from_id(id) {
            return Some(Action::Nav(a));
        }
        id.strip_prefix("info:")
            .filter(|k| !k.is_empty())
            .map(|k| Action::Info(k.to_string()))
    }
}

impl Serialize for Action {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.id())
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Action::from_id(&s).ok_or_else(|| serde::de::Error::custom(format!("无法识别的动作：{s}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A-1 动作标识与显示名互转。
    #[test]
    fn a1_action_ids() {
        assert_eq!(Action::Nav(NavAction::NextItem).id(), "next_item");
        assert_eq!(Action::Info("3".into()).id(), "info:3");
        assert_eq!(Action::from_id("info:3"), Some(Action::Info("3".into())));
        assert_eq!(Action::from_id("info:"), None);
        assert_eq!(Action::from_id("jump"), None);
        assert_eq!(Action::Nav(NavAction::PrevFile).label(), "上一个信息 JSON");
        assert_eq!(Action::Info("2".into()).label(), "粘贴信息 2");
        assert_eq!(
            serde_json::to_value(Action::Nav(NavAction::NextFile)).unwrap(),
            serde_json::json!("next_file")
        );
    }
}
