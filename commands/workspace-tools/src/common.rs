//! Shared MCP response and parameter error helpers.

use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::ErrorData as McpError;
use serde_json::Value;

/// Wrap a JSON value as a successful MCP tool result (single JSON text block),
/// matching FastMCP's default serialisation of a Python `dict` return value.
pub fn json_result(value: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![ContentBlock::json(&value)?]))
}

/// Build an `invalid_params` protocol error, matching a pydantic
/// `ValidationError` raised before a tool body executes.
pub fn invalid_params(message: impl Into<String>) -> McpError {
    McpError::invalid_params(message.into(), None)
}
