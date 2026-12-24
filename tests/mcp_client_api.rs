//! Compile checks for the public `mcp_client` API.

/// `McpClient::tools` is a public field, so a caller can take it out of a client.
#[allow(dead_code)]
fn tools_of(
    client: strands_shell::mcp_client::McpClient,
) -> Vec<strands_shell::mcp_client::McpTool> {
    client.tools
}
