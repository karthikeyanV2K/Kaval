//! The `shell` tool: run a command, optionally in the background.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use kaval_jobs::{JobCommand, JobManager};
use kaval_protocol::{ResKey, ToolSpec};
use kaval_sandbox::Sandbox;
use serde_json::{json, Value};

use crate::{BoxFuture, CancellationToken, Tool, ToolCx, ToolOut};

/// Runs a shell command, capturing stdout/stderr with a timeout.
///
/// When `background` is `true` the command is handed to the [`JobManager`] and
/// a job handle is returned immediately instead of blocking.
pub struct ShellTool {
    manager: Arc<JobManager>,
    default_timeout: Duration,
    sandbox: Option<Arc<dyn Sandbox>>,
}

impl ShellTool {
    /// Create a shell tool wired to `manager` for background jobs.
    pub fn new(manager: Arc<JobManager>) -> Self {
        Self {
            manager,
            default_timeout: Duration::from_secs(30),
            sandbox: None,
        }
    }

    /// Override the default foreground timeout.
    pub fn with_default_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = timeout
    }

    /// Confine spawned foreground commands with `sandbox`.
    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }
}

impl Tool for ShellTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "shell".into(),
            description: "Run a shell command and capture its output.".into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Command line to run." },
                    "timeout_ms": { "type": "integer", "description": "Timeout in milliseconds." },
                    "cwd": { "type": "string", "description": "Working directory." },
                    "background": { "type": "boolean", "description": "Run as a background job." }
                },
                "required": ["command"]
            }),
            read_only: false,
            concurrency_safe: false,
            idempotent: false,
        }
    }

    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        vec![ResKey::Exclusive]
    }

    fn run<'a>(
        &'a self,
        args: Value,
        cx: &'a ToolCx,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOut> {
        Box::pin(async move { self.run_inner(args, cx, cancel).await })
    }
}

impl ShellTool {
    async fn run_inner(&self, args: Value, cx: &ToolCx, cancel: CancellationToken) -> ToolOut {
        let command = match args.get("command").and_then(Value::as_str) {
            Some(c) if !c.trim().is_empty() => c.to_string(),
            _ => return ToolOut::err("missing non-empty 'command' string argument"),
        };
        let timeout_ms = args
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(self.default_timeout.as_millis() as u64);
        let timeout = Duration::from_millis(timeout_ms.max(1));
        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut spec = JobCommand::shell(command);
        if let Some(cwd) = args.get("cwd").and_then(Value::as_str) {
            spec = spec.with_cwd(cwd.to_string());
        }

        if background {
            let id = match &self.sandbox {
                Some(sb) => self.manager.spawn_sandboxed(spec, sb.clone()),
                None => self.manager.spawn(spec),
            };
            let log = self
                .manager
                .list()
                .into_iter()
                .find(|j| j.id == id)
                .map(|j| j.log_path.display().to_string())
                .unwrap_or_default();
            return ToolOut::ok(format!("started background job {id} (log: {log})"));
        }

        if cx.cancel.is_cancelled() {
            return ToolOut::err("cancelled before start");
        }

        let mut tok = tokio::process::Command::new(&spec.program);
        tok.args(&spec.args);
        if let Some(dir) = &spec.cwd {
            tok.current_dir(dir);
        }
        if let Some(sb) = &self.sandbox {
            if let Err(e) = sb.wrap(tok.as_std_mut()) {
                return ToolOut::err(format!("sandbox setup failed: {e}"));
            }
        }
        tok.kill_on_drop(true);
        tok.stdout(Stdio::piped()).stderr(Stdio::piped());

        let child = match tok.spawn() {
            Ok(c) => c,
            Err(e) => return ToolOut::err(format!("failed to spawn: {e}")),
        };

        let result = tokio::select! {
            r = tokio::time::timeout(timeout, child.wait_with_output()) => r,
            _ = cancel.cancelled() => return ToolOut::err("cancelled"),
        };

        match result {
            Err(_) => ToolOut::err(format!("timed out after {timeout_ms}ms")),
            Ok(Err(e)) => ToolOut::err(format!("failed to wait: {e}")),
            Ok(Ok(out)) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                let code = out.status.code().unwrap_or(-1);
                let mut text = format!("exit_code: {code}\n");
                if !stdout.is_empty() {
                    text.push_str("stdout:\n");
                    text.push_str(&stdout);
                    if !stdout.ends_with('\n') {
                        text.push('\n');
                    }
                }
                if !stderr.is_empty() {
                    text.push_str("stderr:\n");
                    text.push_str(&stderr);
                    if !stderr.ends_with('\n') {
                        text.push('\n');
                    }
                }
                ToolOut::ok(text)
            }
        }
    }
}
