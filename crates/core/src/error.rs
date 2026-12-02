//! Typed MCP error model with LLM-readable remediation guidance.

use rmcp::handler::server::tool::IntoCallToolResult;
use rmcp::model::{CallToolResponse, CallToolResult, ContentBlock, ErrorCode, ErrorData};

pub type GnomeMcpResult<T> = Result<T, GnomeMcpError>;

/// Domain error type across all `gnome-mcp-server` crates.
///
/// Converts into `CallToolResult::error` when returned from tools so MCP clients
/// (`boxxy-terminal`, `opencode`, Goose, Claude Code) display actionable error text
/// directly to the model instead of swallowing it behind an opaque `-32603` RPC error.
#[derive(Debug, thiserror::Error)]
pub enum GnomeMcpError {
    #[error("invalid arguments: {0}")]
    InvalidParams(String),

    #[error("policy denied: {0}")]
    PolicyDenied(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error(
        "GNOME Shell Bridge extension ('gnome-mcp-bridge@boxxy.dev') is not active for '{operation}'. \
         Install and enable it with: `gnome-mcp-server +extension install && gnome-mcp-server +extension enable` \
         (on Wayland, log out/in once if GNOME Shell has not discovered the new extension yet)."
    )]
    ShellBridgeMissing { operation: &'static str },

    #[error("desktop service '{service}' is unavailable: {detail}")]
    ServiceUnavailable {
        service: &'static str,
        detail: String,
    },

    #[error("operation '{operation}' timed out after {seconds}s")]
    Timeout {
        operation: &'static str,
        seconds: u64,
    },

    #[error("D-Bus error: {0}")]
    Dbus(#[from] zbus::Error),

    #[error("{0}")]
    Internal(String),
}

impl From<zbus::fdo::Error> for GnomeMcpError {
    fn from(err: zbus::fdo::Error) -> Self {
        Self::Dbus(zbus::Error::from(err))
    }
}

impl From<GnomeMcpError> for ErrorData {
    fn from(err: GnomeMcpError) -> Self {
        match err {
            GnomeMcpError::InvalidParams(msg) => Self::new(ErrorCode::INVALID_PARAMS, msg, None),
            other => Self::new(ErrorCode::INTERNAL_ERROR, other.to_string(), None),
        }
    }
}

impl IntoCallToolResult for GnomeMcpError {
    fn into_call_tool_result(self) -> Result<CallToolResponse, ErrorData> {
        match self {
            Self::InvalidParams(msg) => Err(ErrorData::invalid_params(msg, None)),
            other => Ok(CallToolResult::error(vec![ContentBlock::text(other.to_string())]).into()),
        }
    }
}
