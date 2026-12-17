//! The `edit_file` tool: search/replace or apply a unified diff.

use std::path::Path;
use std::sync::Arc;

use kaval_protocol::{ResKey, ToolSpec};
use kaval_sandbox::Sandbox;
use serde_json::{json, Value};

use crate::{BoxFuture, CancellationToken, Tool, ToolCx, ToolOut};

/// Edits a file via `old_string`/`new_string` replacement or a unified diff.
pub struct EditFileTool {
    sandbox: Option<Arc<dyn Sandbox>>,
}

impl EditFileTool {
    /// Create the tool.
    pub fn new() -> Self {
        Self { sandbox: None }
    }

    /// Enforce `sandbox` path checks before reading or writing a file.
    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }
}

impl Default for EditFileTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for EditFileTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit_file".into(),
            description: "Edit a file by search/replace or a unified diff.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path." },
                    "old_string": { "type": "string", "description": "Text to replace." },
                    "new_string": { "type": "string", "description": "Replacement text." },
                    "unified_diff": { "type": "string", "description": "A unified diff to apply." }
                },
                "required": ["path"]
            }),
            read_only: false,
            concurrency_safe: false,
            idempotent: false,
        }
    }

    fn keys(&self, args: &Value) -> Vec<ResKey> {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        vec![ResKey::Write(path)]
    }

    fn run<'a>(
        &'a self,
        args: Value,
        _cx: &'a ToolCx,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOut> {
        Box::pin(async move {
            let path = match args.get("path").and_then(Value::as_str) {
                Some(p) if !p.is_empty() => p.to_string(),
                _ => return ToolOut::err("missing 'path' string argument"),
            };

            let io_path = if let Some(sb) = &self.sandbox {
                let target = Path::new(&path);
                let resolved = if target.is_relative() {
                    sb.workspace().join(target)
                } else {
                    target.to_path_buf()
                };
                // Resolve symlinks before the check, so a link inside the
                // workspace cannot reach a file outside it.
                let canonical = match tokio::fs::canonicalize(&resolved).await {
                    Ok(p) => p,
                    Err(e) => return ToolOut::err(format!("read failed: {e}")),
                };
                let workspace = tokio::fs::canonicalize(sb.workspace())
                    .await
                    .unwrap_or_else(|_| sb.workspace().to_path_buf());
                if let Err(e) = kaval_sandbox::check_path_with(
                    sb.mode(),
                    &workspace,
                    sb.extra_writable(),
                    &canonical,
                ) {
                    return ToolOut::err(e.to_string());
                }
                canonical
            } else {
                Path::new(&path).to_path_buf()
            };

            let original = match tokio::fs::read_to_string(&io_path).await {
                Ok(c) => c,
                Err(e) => return ToolOut::err(format!("read failed: {e}")),
            };

            let updated = if let Some(diff) = args.get("unified_diff").and_then(Value::as_str) {
                match apply_unified_diff(&original, diff) {
                    Ok(s) => s,
                    Err(e) => return ToolOut::err(format!("diff failed: {e}")),
                }
            } else {
                let old = match args.get("old_string").and_then(Value::as_str) {
                    Some(s) if !s.is_empty() => s,
                    _ => return ToolOut::err("provide 'old_string' or 'unified_diff'"),
                };
                let new = args
                    .get("new_string")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !original.contains(old) {
                    return ToolOut::err("old_string not found in file");
                }
                original.replace(old, new)
            };

            if let Err(e) = tokio::fs::write(&io_path, updated).await {
                return ToolOut::err(format!("write failed: {e}"));
            }
            ToolOut::ok("file updated")
        })
    }
}

/// Parse a hunk header such as `@@ -12,7 +12,9 @@` into `(old_start, old_count)`.
fn parse_hunk_header(line: &str) -> Result<(usize, usize), String> {
    let old_tok = line
        .split_whitespace()
        .find(|t| t.starts_with('-'))
        .ok_or_else(|| "missing old range in hunk header".to_string())?;
    let spec = &old_tok[1..];
    let mut parts = spec.split(',');
    let start: usize = parts
        .next()
        .unwrap_or("1")
        .parse()
        .map_err(|_| "invalid old start".to_string())?;
    let count: usize = parts
        .next()
        .unwrap_or("1")
        .parse()
        .map_err(|_| "invalid old count".to_string())?;
    Ok((start, count))
}

/// Apply a unified diff to `original`, returning the patched text.
fn apply_unified_diff(original: &str, diff: &str) -> Result<String, String> {
    let orig: Vec<&str> = original.lines().collect();
    let dl: Vec<&str> = diff.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let mut idx = 0usize;
    let mut i = 0usize;

    while i < dl.len() {
        if !dl[i].starts_with("@@") {
            i += 1;
            continue;
        }
        let (old_start, _old_count) = parse_hunk_header(dl[i])?;
        let copy_to = old_start.saturating_sub(1);
        while idx < copy_to && idx < orig.len() {
            out.push(orig[idx].to_string());
            idx += 1;
        }
        i += 1;
        while i < dl.len() && !dl[i].starts_with("@@") {
            let line = dl[i];
            match line.chars().next() {
                Some(' ') => {
                    let text = &line[1..];
                    if idx >= orig.len() || orig[idx] != text {
                        return Err(format!("context mismatch at line {}", idx + 1));
                    }
                    out.push(text.to_string());
                    idx += 1;
                }
                Some('-') => {
                    let text = &line[1..];
                    if idx >= orig.len() || orig[idx] != text {
                        return Err(format!("deletion mismatch at line {}", idx + 1));
                    }
                    idx += 1;
                }
                Some('+') => out.push(line[1..].to_string()),
                _ => {}
            }
            i += 1;
        }
    }

    while idx < orig.len() {
        out.push(orig[idx].to_string());
        idx += 1;
    }
    Ok(out.join("\n"))
}
