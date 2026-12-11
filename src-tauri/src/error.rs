//! 统一的命令错误类型：序列化成可读的中文说明，前端 `invoke` 以该字符串 reject。

use serde::{Serialize, Serializer};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 参数 / 校验失败（等价于原 REST 的 400）
    #[error("{0}")]
    Invalid(String),
    /// 文件读写失败
    #[error("{0}")]
    Io(String),
    /// 系统能力（热键登记、开机自启等）失败
    #[error("{0}")]
    Platform(String),
}

impl AppError {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }

    pub fn platform(msg: impl Into<String>) -> Self {
        Self::Platform(msg.into())
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(format!("文件操作失败：{e}"))
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        Self::Io(format!("JSON 处理失败：{e}"))
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E-1 错误序列化为可读字符串（前端拿到的就是它）。
    #[test]
    fn e1_serializes_to_string() {
        let e = AppError::invalid("热键无效");
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            serde_json::json!("热键无效")
        );
    }
}
