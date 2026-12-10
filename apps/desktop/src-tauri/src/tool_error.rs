//! 审查决定随工具错误一起传递，前端展示文案和脱敏不会改变错误类型。

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("{0}")]
    Rejected(String),
    #[error("{0}")]
    Failure(String),
}

pub type ToolResult<T> = Result<T, ToolError>;

impl ToolError {
    pub fn rejected(message: impl Into<String>) -> Self {
        Self::Rejected(message.into())
    }

    pub fn status(&self, sent: bool) -> &'static str {
        match self {
            _ if sent => "unknown",
            Self::Rejected(_) => "rejected",
            Self::Failure(_) => "not_dispatched",
        }
    }

    pub fn message(&self) -> &str {
        match self { Self::Rejected(s) | Self::Failure(s) => s }
    }
}

impl From<String> for ToolError {
    fn from(value: String) -> Self { Self::Failure(value) }
}

impl From<&str> for ToolError {
    fn from(value: &str) -> Self { Self::Failure(value.into()) }
}

impl From<ToolError> for String {
    fn from(value: ToolError) -> Self {
        match value { ToolError::Rejected(s) | ToolError::Failure(s) => s }
    }
}
