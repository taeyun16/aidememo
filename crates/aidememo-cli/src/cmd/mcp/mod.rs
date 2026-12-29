//! MCP server, stdio transport, client installation, and tool dispatcher.

pub mod mcp_install;
pub mod mcp_serve;
pub mod mcp_stdio;
pub mod mcp_tools;
#[cfg(unix)]
pub(crate) mod shared;
