//! AFOT hooks: run user-configured shell commands on lifecycle events.
//!
//! A [`HookEngine`] holds registered [`Hook`]s keyed by [`HookEvent`]. When an
//! event fires, [`HookEngine::run`] serialises the payload to JSON, feeds it to
//! each matching hook command on stdin, and interprets the exit code: `0` means
//! *allow*, anything else *blocks* with the command's stderr as the reason.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Lifecycle points a hook can subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// Fired before a tool runs; a block prevents the call.
    PreToolUse,
    /// Fired after a tool finishes.
    PostToolUse,
    /// Fired when the user submits a prompt.
    UserPromptSubmit,
    /// Fired when the agent is about to stop.
    Stop,
    /// Fired when a session starts.
    SessionStart,
}

impl HookEvent {
    /// Stable lowercase name for logs and matchers.
    pub fn as_str(&self) -> &'static str {
        match self {
            HookEvent::PreToolUse => "pre_tool_use",
            HookEvent::PostToolUse => "post_tool_use",
            HookEvent::UserPromptSubmit => "user_prompt_submit",
            HookEvent::Stop => "stop",
            HookEvent::SessionStart => "session_start",
        }
    }
}

/// The outcome of running the hooks for one event.
#[derive(Debug, Clone)]
pub struct HookResult {
    /// Whether the action may proceed.
    pub allow: bool,
    /// Reason a hook blocked, if any.
    pub reason: Option<String>,
    /// Combined stdout from all hooks that ran.
    pub output: String,
}

impl HookResult {
    /// An allow result with no output.
    pub fn allow() -> Self {
        Self {
            allow: true,
            reason: None,
            output: String::new(),
        }
    }
}

/// A single registered hook.
#[derive(Debug, Clone)]
pub struct Hook {
    event: HookEvent,
    matcher: Option<String>,
    command: String,
}

impl Hook {
    /// The event this hook fires on.
    pub fn event(&self) -> HookEvent {
        self.event
    }
    /// The optional substring matcher applied to the JSON payload.
    pub fn matcher(&self) -> Option<&str> {
        self.matcher.as_deref()
    }
    /// The shell command to execute.
    pub fn command(&self) -> &str {
        &self.command
    }
}

/// Registry and runner for lifecycle hooks.
#[derive(Debug, Clone, Default)]
pub struct HookEngine {
    hooks: Vec<Hook>,
}

impl HookEngine {
    /// An engine with no hooks.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a hook. `matcher`, when `Some`, only fires when the serialised
    /// payload contains the substring.
    pub fn register(
        &mut self,
        event: HookEvent,
        matcher: Option<String>,
        command: impl Into<String>,
    ) {
        self.hooks.push(Hook {
            event,
            matcher,
            command: command.into(),
        });
    }

    /// Number of registered hooks.
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// Whether no hooks are registered.
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// Run every hook matching `event` and `payload`, in registration order.
    ///
    /// The first blocking hook decides the result; later hooks still run and
    /// their output is appended.
    pub async fn run(&self, event: HookEvent, payload: &Value) -> HookResult {
        let mut result = HookResult::allow();
        for hook in &self.hooks {
            if hook.event != event {
                continue;
            }
            if let Some(m) = &hook.matcher {
                if !payload.to_string().contains(m.as_str()) {
                    continue;
                }
            }
            let r = run_one(&hook.command, payload).await;
            if !result.output.is_empty() && !r.output.is_empty() {
                result.output.push('\n');
            }
            result.output.push_str(&r.output);
            if !r.allow && result.allow {
                result.allow = false;
                result.reason = r.reason;
            }
        }
        result
    }
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(command);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    }
}

async fn run_one(command: &str, payload: &Value) -> HookResult {
    let mut cmd = shell_command(command);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return HookResult {
                allow: false,
                reason: Some(format!("failed to spawn hook: {e}")),
                output: String::new(),
            }
        }
    };
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let data = serde_json::to_vec(payload).unwrap_or_default();
    let _ = stdin.write_all(&data).await;
    drop(stdin);

    let out = match child.wait_with_output().await {
        Ok(o) => o,
        Err(e) => {
            return HookResult {
                allow: false,
                reason: Some(format!("failed to await hook: {e}")),
                output: String::new(),
            }
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if out.status.success() {
        HookResult {
            allow: true,
            reason: None,
            output: stdout,
        }
    } else {
        let reason = if stderr.trim().is_empty() {
            format!("hook exited with {}", out.status)
        } else {
            stderr.trim().to_string()
        };
        HookResult {
            allow: false,
            reason: Some(reason),
            output: stdout,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn allow_on_exit_zero() {
        let mut engine = HookEngine::new();
        engine.register(HookEvent::PreToolUse, None, "exit 0");
        let r = engine.run(HookEvent::PreToolUse, &json!({ "tool": "shell" })).await;
        assert!(r.allow, "expected allow, got {:?}", r.reason);
        assert!(r.reason.is_none());
    }

    #[tokio::test]
    async fn block_on_nonzero() {
        let mut engine = HookEngine::new();
        engine.register(HookEvent::PreToolUse, None, "exit 1");
        let r = engine.run(HookEvent::PreToolUse, &json!({ "tool": "shell" })).await;
        assert!(!r.allow, "expected block");
        assert!(r.reason.is_some(), "expected a reason");
    }

    #[tokio::test]
    async fn matcher_filters() {
        let mut engine = HookEngine::new();
        engine.register(HookEvent::PreToolUse, Some("write".to_string()), "echo ran");

        let read = engine.run(HookEvent::PreToolUse, &json!({ "tool": "read_file" })).await;
        assert!(read.allow);
        assert!(read.output.trim().is_empty(), "hook should not have run");

        let write = engine.run(HookEvent::PreToolUse, &json!({ "tool": "write_file" })).await;
        assert!(write.output.contains("ran"), "output was {:?}", write.output);
    }

    #[tokio::test]
    async fn event_mismatch_skips() {
        let mut engine = HookEngine::new();
        engine.register(HookEvent::Stop, None, "echo ran");
        let r = engine.run(HookEvent::SessionStart, &json!({})).await;
        assert!(r.output.trim().is_empty());
    }

    #[tokio::test]
    async fn stderr_becomes_reason() {
        let mut engine = HookEngine::new();
        engine.register(HookEvent::Stop, None, "echo denied >&2 & exit 3");
        let r = engine.run(HookEvent::Stop, &json!({})).await;
        assert!(!r.allow);
        assert_eq!(r.reason.as_deref(), Some("denied"));
    }
}
