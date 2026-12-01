//! Stdio MCP server for testing Kaval's TUI.

use kaval_tui_mcp::{tools, TuiSession};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let session = TuiSession::default();
    kaval_mcp::serve_tools(
        tools(session),
        tokio::io::stdin(),
        tokio::io::stdout(),
    )
    .await?;
    Ok(())
}
