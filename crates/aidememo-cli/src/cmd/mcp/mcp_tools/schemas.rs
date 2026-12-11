use std::sync::OnceLock;

use super::Tool;

const SCHEMAS_JSON: &str = include_str!("schemas.json");

pub fn list_tools() -> &'static [Tool] {
    static TOOLS: OnceLock<Vec<Tool>> = OnceLock::new();
    TOOLS
        .get_or_init(|| match serde_json::from_str(SCHEMAS_JSON) {
            Ok(tools) => tools,
            Err(err) => {
                tracing::error!(error = %err, "failed to parse embedded MCP tool schemas");
                Vec::new()
            }
        })
        .as_slice()
}
