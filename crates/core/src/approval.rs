//! Tool-approval gating.
//!
//! Before a non-`read_only` call runs under a restricted sandbox, the
//! scheduler asks an [`ApprovalGate`]. The gate consults an
//! [`ApprovalPolicy`], registers a per-call oneshot keyed by the call id in a
//! shared [`ApprovalRegistry`], notifies the frontend through an
//! [`ApprovalNotify`] callback, and waits (bounded by a timeout) for the
//! decision that the host routes back via [`ApprovalRegistry::resolve`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use kaval_protocol::ToolSpec;
use serde_json::Value;
use tokio::sync::{Mutex, oneshot};
use tokio::time::timeout;

/// Callback invoked when a call needs approval: `(id, tool, summary)`.
///
/// The host wires this to the engine's event channel so the frontend can open
/// the approval modal.
pub type ApprovalNotify = Arc<dyn Fn(String, String, String) + Send + Sync>;

/// Decides whether a tool call requires approval.
pub trait ApprovalPolicy: Send + Sync {
    /// Returns `Some(summary)` when the call must be approved, or `None` when
    /// it may run immediately.
    fn summary(&self, spec: &ToolSpec, args: &Value) -> Option<String>;
}

/// Policy that requires approval for non-`read_only` tools unless the sandbox
/// grants full access.
#[derive(Debug, Clone, Copy, Default)]
pub struct SandboxApprovalPolicy {
    /// Whether the sandbox is `FullAccess`, which skips all approvals.
    full_access: bool,
}

impl SandboxApprovalPolicy {
    /// Build a policy; `full_access` mirrors `SandboxMode::FullAccess`.
    pub fn new(full_access: bool) -> Self {
        Self { full_access }
    }
}

impl ApprovalPolicy for SandboxApprovalPolicy {
    fn summary(&self, spec: &ToolSpec, args: &Value) -> Option<String> {
        if self.full_access || spec.read_only {
            return None;
        }
        Some(format!("{} {}", spec.name, args))
    }
}

/// Shared registry of pending approvals keyed by call id.
///
/// The scheduler inserts a sender before notifying the frontend; the host
/// resolves it when an `Op::Approve` arrives. Cloning is cheap (shared `Arc`).
#[derive(Clone, Default)]
pub struct ApprovalRegistry {
    inner: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    always_tools: Arc<Mutex<HashSet<String>>>,
}

impl ApprovalRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Remember `tool` as always-approved for the rest of this session.
    pub async fn allow_always(&self, tool: &str) {
        self.always_tools.lock().await.insert(tool.to_string());
    }

    /// Whether `tool` has been marked always-approved for this session.
    pub async fn is_always_allowed(&self, tool: &str) -> bool {
        self.always_tools.lock().await.contains(tool)
    }

    /// Register a pending approval and return the receiver to await.
    async fn register(&self, id: String) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        self.inner.lock().await.insert(id, tx);
        rx
    }

    /// Drop any pending sender for `id` (used after a timeout).
    async fn remove(&self, id: &str) {
        self.inner.lock().await.remove(id);
    }

    /// Resolve a pending approval, returning whether a waiter was present.
    ///
    /// A missing id (already resolved or timed out) yields `false` and is not
    /// an error.
    pub async fn resolve(&self, id: &str, allow: bool) -> bool {
        let sender = self.inner.lock().await.remove(id);
        match sender {
            Some(tx) => tx.send(allow).is_ok(),
            None => false,
        }
    }

    /// Number of approvals currently awaiting a decision.
    pub async fn len(&self) -> usize {
        self.inner.lock().await.len()
    }

    /// Whether no approvals are currently pending.
    pub async fn is_empty(&self) -> bool {
        self.inner.lock().await.is_empty()
    }
}

/// Per-turn approval gate shared by the scheduler and the frontend router.
#[derive(Clone)]
pub struct ApprovalGate {
    policy: Arc<dyn ApprovalPolicy>,
    registry: ApprovalRegistry,
    notify: ApprovalNotify,
    timeout: Duration,
}

impl ApprovalGate {
    /// Build a gate from a policy, the shared registry, a notify callback, and
    /// the maximum time to wait for a decision.
    pub fn new(
        policy: Arc<dyn ApprovalPolicy>,
        registry: ApprovalRegistry,
        notify: ApprovalNotify,
        timeout: Duration,
    ) -> Self {
        Self {
            policy,
            registry,
            notify,
            timeout,
        }
    }

    /// The approval summary for a call, or `None` when it may run directly.
    pub fn required(&self, spec: &ToolSpec, args: &Value) -> Option<String> {
        self.policy.summary(spec, args)
    }

    /// Register the call, notify the frontend, and await a decision.
    ///
    /// Returns `true` only on an explicit allow; a deny, timeout, or a dropped
    /// response channel all resolve to `false`.
    pub async fn await_decision(&self, id: &str, tool: &str, summary: &str) -> bool {
        if self.registry.is_always_allowed(tool).await {
            return true;
        }
        let rx = self.registry.register(id.to_string()).await;
        (self.notify)(id.to_string(), tool.to_string(), summary.to_string());
        match timeout(self.timeout, rx).await {
            Ok(Ok(allow)) => allow,
            _ => {
                self.registry.remove(id).await;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};

    use kaval_protocol::{Event, ResKey};
    use serde_json::json;
    use tokio::sync::mpsc;

    use crate::scheduler::{
        run_turn_streaming_gated, Call, CancellationToken, Completion, LockTable, Registry, Tool,
        ToolCx, ToolOut,
    };

    /// A non-`read_only` tool that flips a flag when it actually runs.
    struct FlagWrite {
        ran: Arc<AtomicBool>,
    }

    impl Tool for FlagWrite {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "w".into(),
                description: "write".into(),
                schema: json!({}),
                read_only: false,
                concurrency_safe: false,
                idempotent: false,
            }
        }
        fn keys(&self, _args: &Value) -> Vec<ResKey> {
            vec![ResKey::Write("mem".into())]
        }
        fn run<'a>(
            &'a self,
            _args: Value,
            _cx: &'a ToolCx,
            _c: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = ToolOut> + Send + 'a>> {
            Box::pin(async move {
                self.ran.store(true, Ordering::SeqCst);
                ToolOut::ok("done")
            })
        }
    }

    /// Build a registry with one write tool plus the approval plumbing.
    #[allow(clippy::type_complexity)]
    fn harness() -> (
        Registry,
        ApprovalRegistry,
        mpsc::Receiver<Event>,
        ApprovalNotify,
        Arc<AtomicBool>,
    ) {
        let ran = Arc::new(AtomicBool::new(false));
        let mut reg = Registry::new();
        reg.register(Arc::new(FlagWrite { ran: ran.clone() }));
        let registry = ApprovalRegistry::new();
        let (evt_tx, evt_rx) = mpsc::channel(4);
        let notify: ApprovalNotify = Arc::new(move |id, tool, summary| {
            let _ = evt_tx.try_send(Event::ApprovalNeeded { id, tool, summary });
        });
        (reg, registry, evt_rx, notify, ran)
    }

    fn gate(registry: &ApprovalRegistry, notify: ApprovalNotify) -> ApprovalGate {
        let policy: Arc<dyn ApprovalPolicy> = Arc::new(SandboxApprovalPolicy::new(false));
        ApprovalGate::new(policy, registry.clone(), notify, Duration::from_secs(5))
    }

    fn one_call() -> Vec<Call> {
        vec![Call {
            id: "c1".into(),
            name: "w".into(),
            args: json!({}),
        }]
    }

    #[tokio::test]
    async fn non_read_only_waits_for_approval_before_running() {
        let (reg, registry, mut evt_rx, notify, ran) = harness();
        let gate = gate(&registry, notify);
        let (done_tx, mut done_rx) = mpsc::channel::<Completion>(4);
        let reg2 = reg.clone();
        let locks = LockTable::new();
        let handle = tokio::spawn(async move {
            run_turn_streaming_gated(
                one_call(),
                &reg2,
                &locks,
                CancellationToken::new(),
                done_tx,
                Some(gate),
            )
            .await
        });

        // The engine emits ApprovalNeeded and parks the call.
        let ev = evt_rx.recv().await.expect("approval event");
        match ev {
            Event::ApprovalNeeded { id, tool, .. } => {
                assert_eq!(id, "c1");
                assert_eq!(tool, "w");
            }
            other => panic!("expected ApprovalNeeded, got {other:?}"),
        }
        assert!(!ran.load(Ordering::SeqCst), "tool must not run before approval");

        // Approve; the call then runs and completes.
        assert!(registry.resolve("c1", true).await, "approval should be pending");
        let completion = done_rx.recv().await.expect("completion");
        assert_eq!(completion.id, "c1");
        assert!(completion.out.error.is_none());
        assert!(ran.load(Ordering::SeqCst), "tool must run after approval");
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn denied_call_yields_denied_tool_out() {
        let (reg, registry, _evt_rx, notify, ran) = harness();
        let gate = gate(&registry, notify);
        let (done_tx, mut done_rx) = mpsc::channel::<Completion>(4);
        let reg2 = reg.clone();
        let locks = LockTable::new();
        let handle = tokio::spawn(async move {
            run_turn_streaming_gated(
                one_call(),
                &reg2,
                &locks,
                CancellationToken::new(),
                done_tx,
                Some(gate),
            )
            .await
        });

        // Wait until the call is parked, then deny it.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!ran.load(Ordering::SeqCst));
        assert!(registry.resolve("c1", false).await);

        let completion = done_rx.recv().await.expect("completion");
        assert_eq!(completion.id, "c1");
        assert_eq!(completion.out.error.as_deref(), Some("denied"));
        assert!(!ran.load(Ordering::SeqCst), "denied tool must not run");
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn full_access_skips_approval() {
        let ran = Arc::new(AtomicBool::new(false));
        let mut reg = Registry::new();
        reg.register(Arc::new(FlagWrite { ran: ran.clone() }));
        // Full-access policy skips approval entirely.
        let registry = ApprovalRegistry::new();
        let policy: Arc<dyn ApprovalPolicy> = Arc::new(SandboxApprovalPolicy::new(true));
        let gate = ApprovalGate::new(policy, registry, Arc::new(|_, _, _| {}), Duration::from_secs(5));
        let (done_tx, mut done_rx) = mpsc::channel::<Completion>(4);
        let locks = LockTable::new();
        let handle = tokio::spawn(async move {
            run_turn_streaming_gated(
                one_call(),
                &reg,
                &locks,
                CancellationToken::new(),
                done_tx,
                Some(gate),
            )
            .await
        });
        let completion = done_rx.recv().await.expect("completion");
        assert!(ran.load(Ordering::SeqCst));
        assert!(completion.out.error.is_none());
        handle.await.unwrap().unwrap();
    }
}
