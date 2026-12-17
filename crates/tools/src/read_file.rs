//! The `read_file` tool: read a file, optionally a line range.

use std::sync::Arc;

use kaval_protocol::{ResKey, ToolSpec};
use kaval_sandbox::Sandbox;
use serde_json::{json, Value};

use crate::{BoxFuture, CancellationToken, Tool, ToolCx, ToolOut};

/// Reads a UTF-8 file, with optional 1-based `offset` and `limit`.
pub struct ReadFileTool {
    sandbox: Option<Arc<dyn Sandbox>>,
}

impl ReadFileTool {
    /// Create the tool.
    pub fn new() -> Self {
        Self { sandbox: None }
    }

    /// Confine reads to `sandbox`'s workspace.
    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }
}

impl Default for ReadFileTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for ReadFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description: "Read a UTF-8 file, optionally a line range.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path." },
                    "offset": { "type": "integer", "description": "1-based first line." },
                    "limit": { "type": "integer", "description": "Number of lines." }
                },
                "required": ["path"]
            }),
            read_only: true,
            concurrency_safe: true,
            idempotent: true,
        }
    }

    fn keys(&self, args: &Value) -> Vec<ResKey> {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        vec![ResKey::Read(path)]
    }

    fn run<'a>(
        &'a self,
        args: Value,
        _cx: &'a ToolCx,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOut> {
        Box::pin(async move {
            let path = match args.get("path").and_then(Value::as_str) {
                Some(p) if !p.is_empty() => p,
                _ => return ToolOut::err("missing 'path' string argument"),
            };
            let resolved = match crate::resolve_read_path(self.sandbox.as_ref(), path).await {
                Ok(p) => p,
                Err(e) => return ToolOut::err(e),
            };
            let content = match tokio::fs::read_to_string(&resolved).await {
                Ok(c) => c,
                Err(e) => return ToolOut::err(format!("read failed: {e}")),
            };

            let offset = args
                .get("offset")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1) as usize;
            let limit = args.get("limit").and_then(Value::as_u64).map(|v| v as usize);

            let lines: Vec<&str> = content.lines().collect();
            let start = offset - 1;
            if start >= lines.len() {
                return ToolOut::ok(String::new());
            }
            let end = match limit {
                Some(l) => (start + l).min(lines.len()),
                None => lines.len(),
            };
            ToolOut::ok(lines[start..end].join("\n"))
        })
    }
}
