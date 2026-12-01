//! AFOT built-in tools.
//!
//! This crate provides a local, `Send + Sync` copy of the core `Tool` trait
//! (kept byte-for-byte compatible with `kaval_core::Tool` so a later wave can
//! unify them without touching either crate) plus a set of built-in tools and
//! a name-keyed [`Registry`].

pub mod edit_file;
pub mod grep;
pub mod read_file;
pub mod shell;

pub use edit_file::EditFileTool;
pub use grep::GrepTool;
pub use read_file::ReadFileTool;
pub use shell::ShellTool;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use kaval_jobs::JobManager;
use kaval_protocol::{ResKey, ToolSpec};
use kaval_sandbox::Sandbox;
use serde_json::Value;
use tokio::sync::Notify;

/// Boxed, `Send` future, matching `kaval_core`'s internal alias.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

struct TokenInner {
    cancelled: AtomicBool,
    notify: Notify,
}

/// Cancellation token propagated turn -> call -> subagent.
///
/// Local compatible copy of `kaval_core::CancellationToken`.
#[derive(Clone)]
pub struct CancellationToken {
    inner: Arc<TokenInner>,
}

impl CancellationToken {
    /// Create a fresh, un-cancelled token.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(TokenInner {
                cancelled: AtomicBool::new(false),
                notify: Notify::new(),
            }),
        }
    }

    /// Cancel the token, waking anyone awaiting [`CancellationToken::cancelled`].
    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        self.inner.notify.notify_waiters();
    }

    /// Whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// A child token sharing the parent's cancelled state.
    pub fn child(&self) -> Self {
        self.clone()
    }

    /// Resolve once the token is cancelled.
    pub async fn cancelled(&self) {
        loop {
            if self.is_cancelled() {
                return;
            }
            let notified = self.inner.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

/// Per-call context handed to a tool.
pub struct ToolCx {
    /// Cancellation token for this call.
    pub cancel: CancellationToken,
}

impl ToolCx {
    /// Create a context with a fresh cancellation token.
    pub fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
        }
    }
}

impl Default for ToolCx {
    fn default() -> Self {
        Self::new()
    }
}

/// Tool output. Errors are carried as text so one failure does not abort a turn.
#[derive(Debug, Clone)]
pub struct ToolOut {
    /// Textual output.
    pub output: String,
    /// Optional error message.
    pub error: Option<String>,
}

impl ToolOut {
    /// Successful output.
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            error: None,
        }
    }

    /// Failed output carrying an error message.
    pub fn err(error: impl Into<String>) -> Self {
        Self {
            output: String::new(),
            error: Some(error.into()),
        }
    }
}

/// A tool the scheduler can run.
///
/// Signature matches `kaval_core::Tool` exactly.
pub trait Tool: Send + Sync {
    /// Static description of the tool.
    fn spec(&self) -> ToolSpec;
    /// Resources this call touches; the scheduler locks on these.
    fn keys(&self, args: &Value) -> Vec<ResKey>;
    /// Execute the tool.
    fn run<'a>(
        &'a self,
        args: Value,
        cx: &'a ToolCx,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOut>;
}

/// Resolves tool names to trait objects.
#[derive(Clone, Default)]
pub struct Registry {
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool under its [`Tool::spec`] name.
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.spec().name, tool);
    }

    /// Resolve a tool by name.
    pub fn resolve(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Alias for [`Registry::resolve`].
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.resolve(name)
    }

    /// Sorted list of registered tool names.
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.tools.keys().cloned().collect();
        v.sort();
        v
    }

    /// A registry preloaded with every built-in tool and its own job manager.
    pub fn builtin() -> Self {
        Self::with_job_manager(Arc::new(JobManager::new(default_log_dir())))
    }

    /// A registry preloaded with built-ins, wiring `shell` to `manager`.
    pub fn with_job_manager(manager: Arc<JobManager>) -> Self {
        let mut reg = Registry::new();
        reg.register(Arc::new(ShellTool::new(manager)));
        reg.register(Arc::new(ReadFileTool::new()));
        reg.register(Arc::new(EditFileTool::new()));
        reg.register(Arc::new(GrepTool::new()));
        reg
    }

    /// A registry preloaded with built-ins, wiring `shell` to `manager` and
    /// enforcing `sandbox` in `shell` and `edit_file`.
    pub fn with_job_manager_and_sandbox(
        manager: Arc<JobManager>,
        sandbox: Arc<dyn Sandbox>,
    ) -> Self {
        let mut reg = Registry::new();
        reg.register(Arc::new(ShellTool::new(manager).with_sandbox(sandbox.clone())));
        reg.register(Arc::new(ReadFileTool::new()));
        reg.register(Arc::new(EditFileTool::new().with_sandbox(sandbox)));
        reg.register(Arc::new(GrepTool::new()));
        reg
    }
}

fn default_log_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("kaval-jobs")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        p.push(format!("kaval-tools-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn s(v: &std::path::Path) -> String {
        v.to_string_lossy().to_string()
    }

    #[tokio::test]
    async fn shell_echoes() {
        let mgr = Arc::new(JobManager::new(temp_dir("shell")));
        let tool = ShellTool::new(mgr);
        let cx = ToolCx::new();
        let out = tool
            .run(json!({ "command": "echo kaval-shell-ok" }), &cx, CancellationToken::new())
            .await;
        assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
        assert!(
            out.output.contains("kaval-shell-ok"),
            "output was {:?}",
            out.output
        );
    }

    #[tokio::test]
    async fn read_file_reads_with_range() {
        let dir = temp_dir("read");
        let file = dir.join("f.txt");
        std::fs::write(&file, "l1\nl2\nl3\nl4\n").unwrap();
        let tool = ReadFileTool::new();
        let cx = ToolCx::new();
        let out = tool
            .run(
                json!({ "path": s(&file), "offset": 2, "limit": 2 }),
                &cx,
                CancellationToken::new(),
            )
            .await;
        assert!(out.error.is_none());
        assert_eq!(out.output, "l2\nl3");
    }

    #[tokio::test]
    async fn read_edit_roundtrip() {
        let dir = temp_dir("edit");
        let file = dir.join("f.txt");
        std::fs::write(&file, "alpha\nbeta\ngamma\n").unwrap();
        let cx = ToolCx::new();

        let read = ReadFileTool::new();
        let out = read
            .run(json!({ "path": s(&file) }), &cx, CancellationToken::new())
            .await;
        assert!(out.output.contains("beta"));

        let edit = EditFileTool::new();
        let out = edit
            .run(
                json!({ "path": s(&file), "old_string": "beta", "new_string": "BETA" }),
                &cx,
                CancellationToken::new(),
            )
            .await;
        assert!(out.error.is_none(), "edit failed: {:?}", out.error);

        let content = std::fs::read_to_string(&file).unwrap();
        assert!(content.contains("BETA"));
        assert!(!content.contains("beta"));
    }

    #[tokio::test]
    async fn edit_applies_unified_diff() {
        let dir = temp_dir("diff");
        let file = dir.join("d.txt");
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        let cx = ToolCx::new();
        let diff = "@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n";
        let out = EditFileTool::new()
            .run(
                json!({ "path": s(&file), "unified_diff": diff }),
                &cx,
                CancellationToken::new(),
            )
            .await;
        assert!(out.error.is_none(), "diff failed: {:?}", out.error);
        let content = std::fs::read_to_string(&file).unwrap();
        assert_eq!(content, "one\nTWO\nthree");
    }

    #[tokio::test]
    async fn grep_finds_pattern() {
        let dir = temp_dir("grep");
        std::fs::write(dir.join("a.txt"), "hello world\nneedle here\n").unwrap();
        let cx = ToolCx::new();
        let out = GrepTool::new()
            .run(
                json!({ "pattern": "needle", "root": s(&dir) }),
                &cx,
                CancellationToken::new(),
            )
            .await;
        assert!(out.error.is_none());
        assert!(out.output.contains("needle"), "output was {:?}", out.output);
    }

    #[tokio::test]
    async fn registry_resolves_builtins() {
        let reg = Registry::builtin();
        assert_eq!(reg.names(), vec!["edit_file", "grep", "read_file", "shell"]);
        assert!(reg.resolve("shell").is_some());
        assert!(reg.resolve("nope").is_none());
    }

    #[tokio::test]
    async fn edit_file_respects_sandbox_path_check() {
        let ws = temp_dir("sb-ws");
        let outside = temp_dir("sb-out");
        let outside_file = outside.join("secret.txt");
        std::fs::write(&outside_file, "keep me").unwrap();

        let sb: Arc<dyn kaval_sandbox::Sandbox> = Arc::from(kaval_sandbox::create(
            kaval_sandbox::SandboxMode::WorkspaceWrite,
            &ws,
        ));
        let edit = EditFileTool::new().with_sandbox(sb);
        let cx = ToolCx::new();

        let out = edit
            .run(
                json!({ "path": s(&outside_file), "old_string": "keep", "new_string": "pwn" }),
                &cx,
                CancellationToken::new(),
            )
            .await;
        assert!(out.error.is_some(), "expected sandbox rejection, got ok");
        assert_eq!(std::fs::read_to_string(&outside_file).unwrap(), "keep me");

        let inside_file = ws.join("ok.txt");
        std::fs::write(&inside_file, "hello").unwrap();
        let out = edit
            .run(
                json!({ "path": "ok.txt", "old_string": "hello", "new_string": "world" }),
                &cx,
                CancellationToken::new(),
            )
            .await;
        assert!(out.error.is_none(), "in-workspace edit failed: {:?}", out.error);
        assert_eq!(std::fs::read_to_string(&inside_file).unwrap(), "world");
    }
}
