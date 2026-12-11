//! 系统权限自检。目前只有 macOS 的「辅助功能」（模拟 ⌘V）需要检查。
//!
//! 热键登记用的是 Carbon `RegisterEventHotKey`，不受 TCC 管控，不需要「输入监控」或「辅助功能」。

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccessInfo {
    /// 能否模拟按键（注入 ⌘V）。false 时热键照常触发但粘贴无效。
    pub post: bool,
    /// 缺权限时给用户看的处理步骤。
    pub advice: Vec<String>,
}

#[cfg(target_os = "macos")]
mod imp {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        /// macOS 10.15+：当前进程能否向其他应用投递 CGEvent（等价于「辅助功能」已授权）。
        fn CGPreflightPostEventAccess() -> bool;
    }

    pub fn can_post() -> bool {
        unsafe { CGPreflightPostEventAccess() }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn can_post() -> bool {
        true
    }
}

/// 当前进程能否模拟按键。
pub fn can_post() -> bool {
    imp::can_post()
}

/// 按是否缺权限给出提示文字：权限齐全时为空，缺的时候只说受影响的功能。
pub fn advice_for(post: bool) -> Vec<String> {
    if post {
        return Vec::new();
    }
    vec![
        "热键照常触发，但无法把内容粘贴出去：模拟 ⌘V 需要「辅助功能」权限。".to_string(),
        "系统设置 → 隐私与安全性 → 辅助功能 → 给运行 fastcv 的 App 打开开关（开发时是终端 / IDE，打包后是 fastcv.app）；列表里没有就点「+」添加。".to_string(),
        "完全退出该 App（⌘Q）后重新打开，再重新运行 fastcv。".to_string(),
    ]
}

/// 权限状况；非 macOS 返回 `None`（无需检查）。
pub fn access() -> Option<AccessInfo> {
    if cfg!(target_os = "macos") {
        let post = can_post();
        Some(AccessInfo {
            post,
            advice: advice_for(post),
        })
    } else {
        None
    }
}

/// 启动时输出的一行摘要。
pub fn summary(info: Option<&AccessInfo>) -> String {
    match info {
        None => "模拟按键（粘贴） = 可用（本平台无需授权）".to_string(),
        Some(a) if a.post => "模拟按键（粘贴） = 可用".to_string(),
        Some(_) => {
            "模拟按键（粘贴） = 不可用（热键能触发，但粘贴无效；见页面顶部提示）".to_string()
        }
    }
}

/// 按了粘贴热键却没有权限时的提示。
pub fn denied_message() -> &'static str {
    if cfg!(target_os = "macos") {
        "热键已收到，但无法模拟 ⌘V：请在「系统设置 → 隐私与安全性 → 辅助功能」里给运行 fastcv 的 App 打开权限"
    } else {
        "热键已收到，但系统不允许模拟按键"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R-1 提示文字按缺失权限给出：权限齐全时为空；缺失时说明受影响的功能与处理步骤。
    #[test]
    fn r1_advice() {
        assert!(advice_for(true).is_empty());
        let advice = advice_for(false);
        assert_eq!(advice.len(), 3);
        assert!(advice[0].contains("粘贴"));
        assert!(advice.iter().any(|s| s.contains("辅助功能")));
    }

    /// R-2 一行摘要；非 macOS 不检查。
    #[test]
    fn r2_summary() {
        assert!(
            summary(Some(&AccessInfo {
                post: true,
                advice: vec![]
            }))
            .contains("= 可用")
        );
        assert!(
            summary(Some(&AccessInfo {
                post: false,
                advice: vec![]
            }))
            .contains("= 不可用")
        );
        assert!(summary(None).contains("无需授权"));
        if cfg!(target_os = "macos") {
            let info = access().unwrap();
            assert_eq!(info.advice, advice_for(info.post));
        } else {
            assert!(access().is_none());
            assert!(can_post());
        }
    }
}
