//! The `grep` tool: ripgrep-style search with a std fallback.

use std::path::Path;
use std::sync::Arc;

use kaval_protocol::{ResKey, ToolSpec};
use kaval_sandbox::Sandbox;
use serde_json::{json, Value};

use crate::{BoxFuture, CancellationToken, Tool, ToolCx, ToolOut};

const DEFAULT_MAX_RESULTS: usize = 200;

/// Searches files for a literal or regex pattern.
///
/// Prefers the `rg` binary when available, otherwise falls back to a small
/// std-only recursive walker.
pub struct GrepTool {
    sandbox: Option<Arc<dyn Sandbox>>,
}

impl GrepTool {
    /// Create the tool.
    pub fn new() -> Self {
        Self { sandbox: None }
    }

    /// Confine searches to `sandbox`'s workspace.
    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }
}

impl Default for GrepTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for GrepTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep".into(),
            description: "Search files for a literal or regex pattern.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Pattern to search for." },
                    "root": { "type": "string", "description": "File or directory to search." },
                    "regex": { "type": "boolean", "description": "Treat pattern as regex." },
                    "max_results": { "type": "integer", "description": "Cap on returned lines." }
                },
                "required": ["pattern"]
            }),
            read_only: true,
            concurrency_safe: true,
            idempotent: true,
        }
    }

    fn keys(&self, args: &Value) -> Vec<ResKey> {
        let root = args
            .get("root")
            .and_then(Value::as_str)
            .unwrap_or(".")
            .to_string();
        vec![ResKey::Read(root)]
    }

    fn run<'a>(
        &'a self,
        args: Value,
        _cx: &'a ToolCx,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOut> {
        Box::pin(async move {
            let pattern = match args.get("pattern").and_then(Value::as_str) {
                Some(p) if !p.is_empty() => p.to_string(),
                _ => return ToolOut::err("missing 'pattern' string argument"),
            };
            let root = args
                .get("root")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_string();
            let root = match crate::resolve_read_path(self.sandbox.as_ref(), &root).await {
                Ok(p) => p.to_string_lossy().to_string(),
                Err(e) => return ToolOut::err(e),
            };
            let regex = args
                .get("regex")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let max = args
                .get("max_results")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_MAX_RESULTS as u64) as usize;

            if let Some(text) = try_rg(&pattern, &root, regex, max).await {
                return ToolOut::ok(text);
            }

            let mut hits = Vec::new();
            walk(Path::new(&root), &pattern, regex, max, &mut hits);
            ToolOut::ok(hits.join("\n"))
        })
    }
}

/// Try the `rg` binary. Returns `None` when it is unavailable or errors.
async fn try_rg(pattern: &str, root: &str, regex: bool, max: usize) -> Option<String> {
    let mut cmd = tokio::process::Command::new("rg");
    cmd.arg("--no-heading").arg("-n");
    if !regex {
        cmd.arg("-F");
    }
    cmd.arg("--").arg(pattern).arg(root);
    let out = cmd.output().await.ok()?;
    let code = out.status.code();
    if out.status.success() || code == Some(1) {
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        return Some(truncate_lines(&text, max));
    }
    None
}

fn truncate_lines(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    text.lines().take(max).collect::<Vec<_>>().join("\n")
}

fn walk(dir: &Path, pattern: &str, regex: bool, max: usize, out: &mut Vec<String>) {
    if out.len() >= max {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        if out.len() >= max {
            return;
        }
        let kind = match entry.file_type() {
            Ok(k) => k,
            Err(_) => continue,
        };
        // Do not follow links: a link inside the workspace must not expose
        // files outside it.
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            walk(&path, pattern, regex, max, out);
        } else if kind.is_file() {
            if let Ok(content) = std::fs::read_to_string(&path) {
            for (n, line) in content.lines().enumerate() {
                let hit = if regex {
                    simple_regex_search(pattern, line)
                } else {
                    line.contains(pattern)
                };
                if hit {
                    out.push(format!("{}:{}:{}", path.display(), n + 1, line));
                    if out.len() >= max {
                        return;
                    }
                }
            }
            }
        }
    }
}

/// Minimal regex supporting `.`, `*`, `?`, `^` and `$` (substring by default).
fn simple_regex_search(pattern: &str, text: &str) -> bool {
    let (anchored_start, pat) = match pattern.strip_prefix('^') {
        Some(rest) => (true, rest),
        None => (false, pattern),
    };
    let (anchored_end, pat) = match pat.strip_suffix('$') {
        Some(rest) => (true, rest),
        None => (false, pat),
    };
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();

    if anchored_start {
        glob_match(&p, 0, &t, 0, anchored_end)
    } else {
        (0..=t.len()).any(|start| glob_match(&p, 0, &t, start, anchored_end))
    }
}

fn glob_match(p: &[char], pi: usize, t: &[char], ti: usize, require_end: bool) -> bool {
    if pi == p.len() {
        return !require_end || ti == t.len();
    }
    if p[pi] == '*' {
        let mut np = pi;
        while np < p.len() && p[np] == '*' {
            np += 1;
        }
        if np == p.len() {
            return true;
        }
        let mut k = ti;
        loop {
            if glob_match(p, np, t, k, require_end) {
                return true;
            }
            if k >= t.len() {
                return false;
            }
            k += 1;
        }
    }
    if ti < t.len() && (p[pi] == t[ti] || p[pi] == '?' || p[pi] == '.') {
        return glob_match(p, pi + 1, t, ti + 1, require_end);
    }
    false
}
