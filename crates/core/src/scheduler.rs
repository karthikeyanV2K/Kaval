//! Parallel tool-call scheduler.
//!
//! One turn's calls are split into waves: read-only calls run in parallel,
//! writes serialize per resource key, and a global semaphore caps total
//! concurrency. Results are returned in the original call order.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use kaval_protocol::{ResKey, ToolSpec};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::{Mutex, Notify, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, Semaphore};
use tokio::task::JoinSet;
use tokio::time::timeout;

/// Global concurrency cap across all tool classes.
pub static SEM_GLOBAL: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(8));

const LOCK_TIMEOUT: Duration = Duration::from_secs(30);

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("tool not found: {0}")]
    UnknownTool(String),
    #[error("lock acquisition timed out")]
    LockTimeout,
    #[error("semaphore closed")]
    Closed,
    #[error("task join failed: {0}")]
    Join(String),
}

/// Cancellation token propagated turn -> call -> subagent.
#[derive(Clone)]
pub struct CancellationToken {
    inner: Arc<TokenInner>,
}

struct TokenInner {
    cancelled: AtomicBool,
    notify: Notify,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(TokenInner {
                cancelled: AtomicBool::new(false),
                notify: Notify::new(),
            }),
        }
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
        self.inner.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    /// A child token that shares the parent's cancelled state (skeleton:
    /// cancelling either cancels both).
    pub fn child(&self) -> Self {
        self.clone()
    }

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
    pub cancel: CancellationToken,
}

impl ToolCx {
    pub fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
        }
    }
}

/// Tool output. Errors are carried as text so one failure does not abort a turn.
#[derive(Debug, Clone)]
pub struct ToolOut {
    pub output: String,
    pub error: Option<String>,
}

impl ToolOut {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            error: None,
        }
    }
    pub fn err(error: impl Into<String>) -> Self {
        Self {
            output: String::new(),
            error: Some(error.into()),
        }
    }
}

/// A tool the scheduler can run.
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    /// Resources this call touches; the scheduler locks on these.
    fn keys(&self, args: &Value) -> Vec<ResKey>;
    fn run<'a>(&'a self, args: Value, cx: &'a ToolCx, cancel: CancellationToken) -> BoxFuture<'a, ToolOut>;
}

/// Resolves tool names to trait objects.
#[derive(Default, Clone)]
pub struct Registry {
    tools: HashMap<String, Arc<dyn Tool>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.tools.insert(tool.spec().name, tool);
    }
    fn resolve(&self, name: &str) -> Result<Arc<dyn Tool>, SchedulerError> {
        self.tools
            .get(name)
            .cloned()
            .ok_or_else(|| SchedulerError::UnknownTool(name.to_string()))
    }
}

/// One lock held during a call: shared for reads, exclusive for writes.
#[allow(dead_code)]
pub(crate) enum Guard {
    R(OwnedRwLockReadGuard<()>),
    W(OwnedRwLockWriteGuard<()>),
}

/// Per-resource-key async lock table. Keys are acquired in sorted order.
#[derive(Clone, Default)]
pub struct LockTable {
    inner: Arc<Mutex<HashMap<ResKey, Arc<RwLock<()>>>>>,
}

impl LockTable {
    pub fn new() -> Self {
        Self::default()
    }

    async fn lock_for(&self, key: &ResKey) -> Arc<RwLock<()>> {
        let mut map = self.inner.lock().await;
        map.entry(key.clone())
            .or_insert_with(|| Arc::new(RwLock::new(())))
            .clone()
    }

    /// Acquire all keys (deduped, sorted). `write` selects exclusive locks.
    pub(crate) async fn acquire_sorted(&self, keys: &[ResKey], write: bool) -> Result<Vec<Guard>, SchedulerError> {
        let mut sorted: Vec<ResKey> = keys.to_vec();
        sorted.sort();
        sorted.dedup();

        let mut guards = Vec::with_capacity(sorted.len());
        for key in sorted {
            let lock = self.lock_for(&key).await;
            let g = if write {
                Guard::W(timeout(LOCK_TIMEOUT, lock.clone().write_owned()).await.map_err(|_| SchedulerError::LockTimeout)?)
            } else {
                Guard::R(timeout(LOCK_TIMEOUT, lock.clone().read_owned()).await.map_err(|_| SchedulerError::LockTimeout)?)
            };
            guards.push(g);
        }
        Ok(guards)
    }
}

/// A single tool invocation.
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: Value,
}

/// Run one turn's calls in parallel waves, preserving original order.
pub async fn run_turn(
    calls: Vec<Call>,
    reg: &Registry,
    locks: &LockTable,
    turn_cancel: CancellationToken,
) -> Result<Vec<ToolOut>, SchedulerError> {
    let n = calls.len();
    let mut set = JoinSet::new();

    for (i, c) in calls.into_iter().enumerate() {
        let tool = reg.resolve(&c.name)?;
        let locks = locks.clone();
        let cancel = turn_cancel.child();
        set.spawn(async move {
            let keys = tool.keys(&c.args);
            let write = keys
                .iter()
                .any(|k| matches!(k, ResKey::Write(_) | ResKey::Exclusive));
            let _g = locks.acquire_sorted(&keys, write).await?;
            let _p = SEM_GLOBAL.acquire().await.map_err(|_| SchedulerError::Closed)?;
            let cx = ToolCx { cancel: cancel.clone() };
            let out = tool.run(c.args, &cx, cancel).await;
            Ok::<_, SchedulerError>((i, out))
        });
    }

    let mut out: Vec<Option<ToolOut>> = (0..n).map(|_| None).collect();
    while let Some(res) = set.join_next().await {
        let (i, v) = res.map_err(|e| SchedulerError::Join(e.to_string()))??;
        out[i] = Some(v);
    }
    Ok(out.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Echo;
    impl Tool for Echo {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "echo".into(),
                description: "echo".into(),
                schema: serde_json::json!({}),
                read_only: true,
                concurrency_safe: true,
                idempotent: true,
            }
        }
        fn keys(&self, _args: &Value) -> Vec<ResKey> {
            vec![ResKey::Read("mem".into())]
        }
        fn run<'a>(&'a self, args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
            Box::pin(async move { ToolOut::ok(args.to_string()) })
        }
    }

    struct CountingWrite {
        active: Arc<AtomicUsize>,
        max: Arc<AtomicUsize>,
    }
    impl Tool for CountingWrite {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "w".into(),
                description: "w".into(),
                schema: serde_json::json!({}),
                read_only: false,
                concurrency_safe: false,
                idempotent: false,
            }
        }
        fn keys(&self, args: &Value) -> Vec<ResKey> {
            vec![ResKey::Write(args["p"].as_str().unwrap().into())]
        }
        fn run<'a>(&'a self, _args: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
            Box::pin(async move {
                let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                ToolOut::ok("done")
            })
        }
    }

    #[tokio::test]
    async fn results_preserve_order() {
        let mut reg = Registry::new();
        reg.register(Arc::new(Echo));
        let calls = vec![
            Call { id: "a".into(), name: "echo".into(), args: serde_json::json!(1) },
            Call { id: "b".into(), name: "echo".into(), args: serde_json::json!(2) },
            Call { id: "c".into(), name: "echo".into(), args: serde_json::json!(3) },
        ];
        let out = run_turn(calls, &reg, &LockTable::new(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].output, "1");
        assert_eq!(out[2].output, "3");
    }

    #[tokio::test]
    async fn writes_serialize_on_same_key() {
        let active = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let mut reg = Registry::new();
        reg.register(Arc::new(CountingWrite { active: active.clone(), max: max.clone() }));
        let calls: Vec<Call> = (0..4)
            .map(|i| Call {
                id: i.to_string(),
                name: "w".into(),
                args: serde_json::json!({ "p": "same" }),
            })
            .collect();
        run_turn(calls, &reg, &LockTable::new(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(max.load(Ordering::SeqCst), 1, "writes on one key must not overlap");
    }

    struct SlowRead {
        active: Arc<AtomicUsize>,
        max: Arc<AtomicUsize>,
    }
    impl Tool for SlowRead {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "r".into(),
                description: "r".into(),
                schema: serde_json::json!({}),
                read_only: true,
                concurrency_safe: true,
                idempotent: true,
            }
        }
        fn keys(&self, args: &Value) -> Vec<ResKey> {
            vec![ResKey::Read(args["p"].as_str().unwrap().into())]
        }
        fn run<'a>(&'a self, _a: Value, _cx: &'a ToolCx, _c: CancellationToken) -> BoxFuture<'a, ToolOut> {
            Box::pin(async move {
                let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(100)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                ToolOut::ok("ok")
            })
        }
    }

    fn slow_calls(n: usize, same: bool) -> Vec<Call> {
        (0..n)
            .map(|i| Call {
                id: i.to_string(),
                name: "r".into(),
                args: serde_json::json!({ "p": if same { "k".to_string() } else { format!("k{i}") } }),
            })
            .collect()
    }

    /// Proves real parallelism: 6 x 100ms reads finish in ~100ms, not ~600ms.
    #[tokio::test]
    async fn reads_run_in_parallel_wall_clock() {
        for same_key in [true, false] {
            let active = Arc::new(AtomicUsize::new(0));
            let max = Arc::new(AtomicUsize::new(0));
            let mut reg = Registry::new();
            reg.register(Arc::new(SlowRead { active, max: max.clone() }));
            let t = std::time::Instant::now();
            let out = run_turn(slow_calls(6, same_key), &reg, &LockTable::new(), CancellationToken::new())
                .await
                .unwrap();
            let el = t.elapsed();
            assert_eq!(out.len(), 6);
            assert!(max.load(Ordering::SeqCst) >= 4, "max in flight {}", max.load(Ordering::SeqCst));
            assert!(el < Duration::from_millis(350), "took {el:?}, expected ~100ms");
        }
    }

    /// Writes to different keys must not block each other.
    #[tokio::test]
    async fn writes_on_distinct_keys_overlap() {
        let active = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let mut reg = Registry::new();
        reg.register(Arc::new(CountingWrite { active, max: max.clone() }));
        let calls: Vec<Call> = (0..4)
            .map(|i| Call { id: i.to_string(), name: "w".into(), args: serde_json::json!({ "p": format!("f{i}") }) })
            .collect();
        run_turn(calls, &reg, &LockTable::new(), CancellationToken::new()).await.unwrap();
        assert!(max.load(Ordering::SeqCst) >= 2);
    }
}
