//! Agent loop: manages turn execution, tool calls, and provider interaction.
//!
//! The loop consumes the provider's [`Provider::stream`] and forwards every
//! [`Event`] to the engine channel the moment it is produced: assistant text
//! is emitted as incremental [`Event::TextDelta`]s and each tool completion is
//! emitted as an [`Event::ToolFinished`] as soon as that call finishes.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use futures::future::BoxFuture;
use futures::StreamExt;
use kaval_context::{Budget, Compactor, ContextKind, Inspector};
use kaval_core::scheduler::{
    run_turn_streaming_gated, CancellationToken, Completion, LockTable, ToolCx, ToolOut, Call,
};
use kaval_core::approval::{
    ApprovalGate, ApprovalNotify, ApprovalPolicy, ApprovalRegistry, SandboxApprovalPolicy,
};
use kaval_hooks::{HookEngine, HookEvent};
use kaval_jobs::JobManager;
use kaval_protocol::{AgentMode, BranchInfo, ContextItemInfo, Event, JobState, StopReason};
use kaval_providers::{
    provider::Provider,
    types::{ChatRequest, ChatResponse, Message, Role as ProviderRole, StreamEvent, ToolCall},
};
use kaval_sandbox::Sandbox;
use kaval_session::{EventLog, SessionId, SessionTree};
use kaval_subagents::{PlanGate, Role, SubAgent, Swarm};
use kaval_tools::Registry as ToolsRegistry;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tracing::info;

/// Handle to the agent loop for external control.
#[derive(Clone)]
#[allow(dead_code)]
pub struct AgentLoopHandle {
    cancel_token: Arc<CancellationToken>,
}

impl AgentLoopHandle {
    /// Cancel the current turn.
    #[allow(dead_code)]
    pub fn cancel(&self) {
        self.cancel_token.cancel();
    }
}

/// Result of a single turn.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct TurnResult {
    pub events: Vec<Event>,
    pub stop_reason: StopReason,
}

/// Main agent loop that orchestrates the LLM, tools, and state.
#[allow(dead_code)]
pub struct AgentLoop {
    /// Tool registry
    tool_registry: ToolsRegistry,
    /// Provider chain with failover
    providers: Vec<Arc<dyn Provider>>,
    /// Session event log and the branch tree layered over it.
    ///
    /// The tree is behind a mutex because events are logged from `&self`
    /// helpers (a turn appends while it streams), while branching itself is
    /// driven from the engine's own mutable path.
    session: std::sync::Mutex<SessionTree>,
    /// Context inspector
    inspector: Inspector,
    /// Token budget
    budget: Budget,
    /// Background job manager (source of the running-job count).
    job_manager: JobManager,
    /// Sandbox for tool execution
    sandbox: Arc<dyn Sandbox>,
    /// Subagent swarm
    swarm: Swarm,
    /// Plan approval gate
    plan_gate: PlanGate,
    /// Hook engine
    hook_engine: HookEngine,
    /// Workspace root
    workspace: PathBuf,
    /// Cancellation token for current turn
    turn_cancel: CancellationToken,
    /// Live event sink (engine mode). Events are also returned from `turn`.
    sink: Option<tokio::sync::broadcast::Sender<Event>>,
    /// Lock table for tool scheduling
    lock_table: LockTable,
    /// Shared registry of pending tool approvals.
    approval_registry: ApprovalRegistry,
    /// Maximum time to wait for an approval decision.
    approval_timeout: Duration,
    /// Conversation history
    messages: Vec<Message>,
    /// System prompt
    system_prompt: String,
    /// Target model, sent with every provider request.
    model: String,
    /// Maximum tokens per request
    max_tokens: u32,
    /// Interaction mode (`plan`, `edit`, `auto`).
    mode: AgentMode,
}

impl AgentLoop {
    /// Create a new agent loop.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tool_registry: ToolsRegistry,
        providers: Vec<Arc<dyn Provider>>,
        event_log: EventLog,
        inspector: Inspector,
        budget: Budget,
        job_manager: JobManager,
        sandbox: Arc<dyn Sandbox>,
        swarm: Swarm,
        plan_gate: PlanGate,
        hook_engine: HookEngine,
        workspace: PathBuf,
        model: String,
    ) -> Self {
        let system_prompt = build_system_prompt();

        Self {
            tool_registry,
            providers,
            session: std::sync::Mutex::new(SessionTree::with_session_and_log(
                SessionId(1),
                event_log,
            )),
            inspector,
            budget,
            job_manager,
            sandbox,
            swarm,
            plan_gate,
            hook_engine,
            workspace,
            turn_cancel: CancellationToken::new(),
            sink: None,
            lock_table: LockTable::new(),
            approval_registry: ApprovalRegistry::new(),
            approval_timeout: Duration::from_secs(60),
            messages: Vec::new(),
            system_prompt,
            model,
            max_tokens: 4096,
            mode: AgentMode::Edit,
        }
    }

    /// Clone of the shared approval registry used to route `Op::Approve`.
    pub fn approval_registry(&self) -> ApprovalRegistry {
        self.approval_registry.clone()
    }

    /// Override the approval wait timeout (in seconds).
    pub fn with_approval_timeout(mut self, secs: u64) -> Self {
        self.approval_timeout = Duration::from_secs(secs);
        self
    }

    /// Get a handle to control the agent loop.
    #[allow(dead_code)]
    pub fn handle(&self) -> AgentLoopHandle {
        AgentLoopHandle {
            cancel_token: Arc::new(self.turn_cancel.clone()),
        }
    }

    /// Cancel the current turn.
    pub fn cancel_turn(&self) {
        self.turn_cancel.cancel();
    }

    /// Stream every event to `tx` as it is produced (engine mode).
    pub fn set_sink(&mut self, tx: tokio::sync::broadcast::Sender<Event>) {
        self.sink = Some(tx);
    }

    /// Arm a fresh cancellation token and return a handle to it. Call before
    /// [`AgentLoop::turn_inner`] so the handle stays valid while the turn runs.
    pub fn begin_turn(&mut self) -> AgentLoopHandle {
        self.turn_cancel = CancellationToken::new();
        self.handle()
    }

    /// Stream a fresh stats snapshot to the live sink (header/statusline).
    pub fn emit_stats(&self) {
        if let Some(tx) = &self.sink {
            let _ = tx.send(self.stats_event());
        }
    }

    /// Replace the provider chain (used when the user stores a new API key).
    pub fn set_providers(&mut self, providers: Vec<Arc<dyn Provider>>) {
        self.providers = providers;
    }

    /// Switch the model the agent talks to.
    pub fn set_model(&mut self, model: String) {
        self.model = model;
    }

    /// Switch the agent interaction mode (`plan`, `edit`, `auto`).
    pub fn set_mode(&mut self, mode: AgentMode) {
        self.mode = mode;
    }

    /// Run a lifecycle hook on the configured [`HookEngine`].
    pub async fn run_hook(&self, event: HookEvent, payload: &serde_json::Value) -> bool {
        self.hook_engine.run(event, payload).await.allow
    }

    /// Compact the context window now, evicting oldest unpinned items down to
    /// half the current usage (or the configured budget, whichever is smaller).
    pub fn compact_now(&mut self) -> usize {
        let target = (self.inspector.total_tokens() / 2).min(self.budget.limit);
        let compactor = Compactor::new(target);
        compactor.compact(&mut self.inspector).len()
    }

    /// Fork the session tree at `event_id` (or the head branch's latest event)
    /// and check out the new branch.
    pub fn fork_session(&self, event_id: Option<u64>) -> Result<u64> {
        let mut session = self.session.lock().unwrap();
        let target = match event_id {
            Some(id) => kaval_session::EventId(id),
            None => {
                let head = session.head();
                session
                    .branch(head)
                    .and_then(|b| b.events.last().copied())
                    .ok_or_else(|| anyhow::anyhow!("no events on current branch to fork from"))?
            }
        };
        let branch_id = session.fork(target)?;
        session.checkout(branch_id)?;
        Ok(branch_id.0)
    }

    /// Switch the active head branch in the session tree.
    pub fn checkout_branch(&self, branch_id: u64) -> Result<()> {
        let mut session = self.session.lock().unwrap();
        session.checkout(kaval_session::BranchId(branch_id))?;
        Ok(())
    }

    /// The model the agent currently talks to.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The provider chain the agent talks to.
    #[cfg(test)]
    pub fn providers(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }

    /// Builds an [`Event::Stats`] snapshot from the live engine state.
    ///
    /// The model name comes from the active target model, the context
    /// percentage and token/cost totals from the [`Budget`]/[`Inspector`], and
    /// the running-job count from the [`JobManager`].
    fn stats_event(&self) -> Event {
        let ctx_pct = self.budget.pct_used();
        let running_jobs = self
            .job_manager
            .list()
            .iter()
            .filter(|j| matches!(j.state, JobState::Running))
            .count() as u32;
        Event::Stats {
            model: self.model.clone(),
            ctx_pct,
            cost_usd: self.budget.cost_usd,
            tokens: self.budget.used,
            running_jobs,
        }
    }


    /// Stream a context-inspector snapshot to the live sink.
    pub fn emit_context(&self) {
        if let Some(tx) = &self.sink {
            let _ = tx.send(self.context_event());
        }
    }

    /// Stream a session-tree snapshot to the live sink.
    pub fn emit_session_tree(&self) {
        if let Some(tx) = &self.sink {
            let _ = tx.send(self.session_tree_event());
        }
    }

    /// Builds an [`Event::Context`] snapshot from the live inspector.
    fn context_event(&self) -> Event {
        Event::Context {
            items: aggregate_context(self.inspector.all()),
            total_tokens: self.inspector.total_tokens(),
            budget_tokens: self.budget.limit,
        }
    }

    /// Builds an [`Event::SessionTree`] snapshot from the live branch tree.
    ///
    /// Each branch reports its own event count and the stop reason of its most
    /// recent completed turn, so the tree component can show real progress
    /// instead of placeholder labels.
    fn session_tree_event(&self) -> Event {
        let session = self.session.lock().unwrap();
        let head = session.head();
        let branches = session
            .branches()
            .into_iter()
            .map(|branch| BranchInfo {
                id: branch.id.0,
                parent: branch.parent.map(|p| p.0),
                fork_at: branch.fork_at.map(|e| e.0),
                events: branch.events.len() as u64,
                head: branch.id == head,
                last_stop: branch.events.iter().rev().find_map(|id| {
                    match session.log().event(*id).map(|entry| entry.event) {
                        Some(Event::TurnComplete { stop }) => Some(stop),
                        _ => None,
                    }
                }),
            })
            .collect();
        Event::SessionTree { branches }
    }

    /// The swarm roster as TUI pane entries (lead first, then the rest).
    ///
    /// The frontend builds one grid pane per entry; tagged [`Event::Agent`]
    /// values are routed to the pane whose name matches the agent.
    pub fn roster(&self) -> Vec<kaval_tui::RosterEntry> {
        self.swarm
            .agents()
            .into_iter()
            .map(|a| {
                let worktree = a
                    .spec
                    .worktree
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "main".to_string());
                kaval_tui::RosterEntry::new(
                    a.spec.name,
                    worktree,
                    a.spec.token_budget,
                    self.swarm.limits().max_iterations,
                )
            })
            .collect()
    }

    /// Spawn one tagged turn per non-lead swarm agent.
    ///
    /// Each builder/reviewer/explorer runs concurrently against the primary
    /// provider; every event it produces is wrapped in [`Event::Agent`] tagged
    /// with the agent's name and forwarded on `tx`. The returned handle
    /// resolves once every sub-agent turn has finished. The lead's own events
    /// are emitted untagged by [`AgentLoop::turn_streaming`] (pane 1).
    pub fn spawn_swarm_tasks(
        &self,
        tx: mpsc::Sender<Event>,
        prompt: String,
    ) -> tokio::task::JoinHandle<()> {
        let providers = self.providers.clone();
        let model = self.model.clone();
        let workspace = self.workspace.clone();
        let job_manager = Arc::new(self.job_manager.clone());
        let sandbox_mode = self.sandbox.mode();
        let max_iterations = self.swarm.limits().max_iterations.min(4).max(1);
        let agents: Vec<SubAgent> = self
            .swarm
            .agents()
            .into_iter()
            .filter(|a| a.spec.role != Role::Lead)
            .collect();
        tokio::spawn(async move {
            let mut set = JoinSet::new();
            for agent in agents {
                let Some(provider) = providers.first().cloned() else {
                    continue;
                };
                let name = agent.spec.name.clone();
                let worktree = agent.spec.worktree.clone();
                let root = worktree.clone().unwrap_or_else(|| workspace.clone());
                let role_mode = if agent.spec.role.can_write() {
                    sandbox_mode
                } else {
                    kaval_sandbox::SandboxMode::ReadOnly
                };
                let sub_sandbox: Arc<dyn Sandbox> =
                    Arc::from(kaval_sandbox::create(role_mode, &root));
                let sub_registry =
                    ToolsRegistry::with_job_manager_and_sandbox(job_manager.clone(), sub_sandbox);
                let sub_prompt = build_subagent_prompt(&prompt, &name, worktree.as_deref());
                let tx = tx.clone();
                let model = model.clone();
                set.spawn(async move {
                    if let Err(e) = run_subagent_turn(
                        provider,
                        model,
                        name,
                        sub_prompt,
                        sub_registry,
                        max_iterations,
                        tx,
                    )
                    .await
                    {
                        info!("subagent turn error: {e}");
                    }
                });
            }
            while set.join_next().await.is_some() {}
        })
    }

    /// Execute a single turn with the given user input, returning every event.
    ///
    /// Arms a fresh cancellation token via [`AgentLoop::begin_turn`] and drives
    /// the turn through [`AgentLoop::turn_inner`], collecting every event.
    #[allow(dead_code)]
    pub async fn turn(&mut self, user_text: String) -> Result<Vec<Event>> {
        self.begin_turn();
        self.turn_inner(user_text).await
    }

    /// Drive one turn, streaming every [`Event`] to the engine sink (when set)
    /// and returning the collected events.
    ///
    /// This is the entry point the engine task calls after
    /// [`AgentLoop::begin_turn`] has armed the cancellation token. Events are
    /// forwarded from an internal channel to the broadcast sink so a frontend
    /// that only holds the sink still observes the full stream.
    pub async fn turn_inner(&mut self, user_text: String) -> Result<Vec<Event>> {
        let (tx, mut rx) = mpsc::channel::<Event>(64);
        let sink = self.sink.clone();
        let collector = tokio::spawn(async move {
            let mut events = Vec::new();
            while let Some(ev) = rx.recv().await {
                if let Some(sink) = &sink {
                    let _ = sink.send(ev.clone());
                }
                events.push(ev);
            }
            events
        });
        self.turn_streaming(user_text, tx).await?;
        Ok(collector.await.unwrap_or_default())
    }

    /// Execute a single turn, streaming each [`Event`] to `tx` as it is produced.
    ///
    /// Assistant text is emitted as incremental [`Event::TextDelta`]s straight
    /// from the provider stream, and each tool call's completion is emitted as
    /// an [`Event::ToolFinished`] the instant that call finishes (not after the
    /// whole batch). The channel is closed when the turn ends.
    pub async fn turn_streaming(&mut self, user_text: String, tx: mpsc::Sender<Event>) -> Result<()> {
        // Add user message to conversation
        self.messages.push(Message::user(user_text.clone()));

        // Add to context inspector
        let user_tokens = estimate_tokens(&user_text) as u64;
        let _user_id = self.inspector.add(ContextKind::Transcript, user_tokens);
        self.budget.record(user_tokens);

        // Emit an initial stats snapshot so the header shows the model at once.
        self.emit_to(&tx, self.stats_event()).await;

        // Record the user's message in the session log.
        self.session.lock().unwrap()
            .append(Event::TextDelta { text: user_text });

        // Run the turn loop
        let mut iteration = 0;
        const MAX_ITERATIONS: u32 = 10;

        loop {
            if self.turn_cancel.is_cancelled() {
                self.emit_to(&tx, Event::TurnComplete { stop: StopReason::Cancelled })
                    .await;
                break;
            }

            if iteration >= MAX_ITERATIONS {
                self.emit_to(&tx, Event::TurnComplete { stop: StopReason::MaxIterations })
                    .await;
                break;
            }

            iteration += 1;

            // Build chat request
            let request = self.build_request().await?;

            // Stream the provider response, emitting text deltas as they arrive.
            let response = match self.stream_provider(&request, &tx).await {
                Ok(r) => r,
                Err(e) => {
                    let err_event = Event::TurnComplete {
                        stop: StopReason::Error(e.to_string()),
                    };
                    self.session.lock().unwrap().append(err_event.clone());
                    let _ = tx.send(err_event).await;
                    return Ok(());
                }
            };

            // Process response
            let assistant_msg = response.message.clone();
            self.messages.push(assistant_msg.clone());

            // Add assistant message to context
            let assistant_tokens = estimate_tokens(&assistant_msg.content) as u64;
            let _assistant_id = self.inspector.add(ContextKind::Transcript, assistant_tokens);
            self.budget.record(assistant_tokens);

            // Account real provider-reported usage/cost when available.
            if let Some(usage) = response.usage {
                self.budget.record_cost(estimate_cost_usd(usage.total));
                let ev = self.stats_event();
                self.session.lock().unwrap().append(ev.clone());
                let _ = tx.send(ev).await;
            }

            // Handle tool calls
            if let Some(tool_calls) = &assistant_msg.tool_calls {
                if !tool_calls.is_empty() {
                    self.execute_tool_calls(tool_calls, &tx).await?;

                    // Check if turn should continue
                    let has_tool_calls = assistant_msg
                        .tool_calls
                        .as_ref()
                        .map(|c| !c.is_empty())
                        .unwrap_or(false);
                    if !has_tool_calls {
                        self.emit_to(&tx, Event::TurnComplete { stop: StopReason::EndTurn })
                            .await;
                        break;
                    }
                } else {
                    // No tool calls, turn ends
                    self.emit_to(&tx, Event::TurnComplete { stop: StopReason::EndTurn })
                        .await;
                    break;
                }
            } else {
                // No tool calls, turn ends
                self.emit_to(&tx, Event::TurnComplete { stop: StopReason::EndTurn })
                    .await;
                break;
            }

            // Compact context if over budget
            self.compact_context().await?;
        }

        Ok(())
    }

    /// Append `ev` to the session log and forward it on `tx`.
    async fn emit_to(&self, tx: &mpsc::Sender<Event>, ev: Event) {
        self.session.lock().unwrap().append(ev.clone());
        let _ = tx.send(ev).await;
    }

    /// Append `ev` to the session log without forwarding it.
    ///
    /// The engine fans events out on its own broadcast channel, so it needs a
    /// way to record a turn's outcome after the turn future has finished.
    pub(crate) fn log_event(&self, ev: Event) {
        self.session.lock().unwrap().append(ev);
    }

    /// Build the chat request for the provider.
    async fn build_request(&self) -> Result<ChatRequest> {
        let mut request = ChatRequest::new(self.model.clone())
            .with_system(self.system_prompt.clone());

        // Add conversation messages (apply context window)
        let messages = self.apply_context_window(&self.messages);
        for msg in messages {
            request = request.with_message(msg);
        }

        // Add tool specifications
        for tool_name in self.tool_registry.names() {
            if let Some(tool) = self.tool_registry.resolve(&tool_name) {
                request = request.with_tool(tool.spec());
            }
        }

        Ok(request)
    }

    /// Apply context window budget to messages.
    fn apply_context_window(&self, messages: &[Message]) -> Vec<Message> {
        // Simple strategy: keep system + last N messages that fit in budget
        let budget = self.budget.remaining() as usize;
        let mut result = Vec::new();
        let mut tokens_used = 0;

        // Always include system
        if let Some(sys) = messages.iter().find(|m| m.role == ProviderRole::System) {
            tokens_used += estimate_tokens(&sys.content);
            result.push(sys.clone());
        }

        // Add recent messages in reverse until budget exhausted
        for msg in messages.iter().rev() {
            if msg.role == ProviderRole::System {
                continue;
            }
            let msg_tokens = estimate_tokens(&msg.content);
            if tokens_used + msg_tokens > budget && !result.is_empty() {
                break;
            }
            tokens_used += msg_tokens;
            result.insert(0, msg.clone());
        }

        result
    }

    /// Stream a provider completion, forwarding text deltas on `tx` as they
    /// arrive and returning the assembled [`ChatResponse`].
    ///
    /// Providers are tried in order with [`kaval_providers::RetryPolicy`]
    /// backoff on retryable errors; the first stream that opens wins.
    /// Tool-call fragments are accumulated per id and attached to the returned
    /// message.
    async fn stream_provider(
        &self,
        request: &ChatRequest,
        tx: &mpsc::Sender<Event>,
    ) -> Result<ChatResponse> {
        let mut notices = Vec::new();
        let policy = kaval_providers::RetryPolicy::default();
        let stream = kaval_providers::failover_stream(
            &self.providers,
            request,
            &policy,
            |failed_id, err, next_id| {
                notices.push(format!("{failed_id} failed ({err}); trying {next_id}"));
            },
        )
        .await;
        for text in notices {
            let _ = tx.send(Event::Notice { text }).await;
        }
        let stream = stream?;
        self.consume_stream(stream, tx).await
    }

    /// Consume a provider stream, emitting [`Event::TextDelta`] per fragment.
    async fn consume_stream(
        &self,
        stream: kaval_providers::provider::EventStream,
        tx: &mpsc::Sender<Event>,
    ) -> Result<ChatResponse> {
        let mut content = String::new();
        // Tool-call fragments keyed by id, preserving first-seen order.
        let mut tool_order: Vec<String> = Vec::new();
        let mut tool_fragments: std::collections::HashMap<String, (String, String)> =
            std::collections::HashMap::new();
        let mut usage = None;
        let finish_reason = None;

        let mut stream = stream;
        while let Some(item) = stream.next().await {
            match item? {
                StreamEvent::TextDelta(delta) => {
                    content.push_str(&delta);
                    let ev = Event::TextDelta { text: delta };
                    self.session.lock().unwrap().append(ev.clone());
                    let _ = tx.send(ev).await;
                }
                StreamEvent::ToolCallDelta {
                    id,
                    name,
                    args_fragment,
                } => {
                    if !tool_fragments.contains_key(&id) {
                        tool_order.push(id.clone());
                        tool_fragments.insert(id.clone(), (String::new(), String::new()));
                    }
                    let entry = tool_fragments.get_mut(&id).expect("just inserted");
                    if !name.is_empty() {
                        entry.0 = name;
                    }
                    entry.1.push_str(&args_fragment);
                }
                StreamEvent::Done(u) => {
                    usage = Some(u);
                }
            }
        }

        let tool_calls = if tool_order.is_empty() {
            None
        } else {
            Some(
                tool_order
                    .into_iter()
                    .map(|id| {
                        let (name, args) = tool_fragments.remove(&id).expect("present");
                        ToolCall {
                            id,
                            name,
                            arguments: args,
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        };

        let message = Message {
            role: ProviderRole::Assistant,
            content,
            tool_calls,
            tool_call_id: None,
        };

        Ok(ChatResponse {
            message,
            finish_reason,
            usage,
        })
    }

    /// Execute tool calls from the assistant, streaming each completion.
    async fn execute_tool_calls(
        &mut self,
        tool_calls: &[ToolCall],
        tx: &mpsc::Sender<Event>,
    ) -> Result<()> {
        let mut calls = Vec::new();

        // Build calls
        for call in tool_calls {
            let args: serde_json::Value = serde_json::from_str(&call.arguments)
                .unwrap_or_else(|_| serde_json::json!({}));

            calls.push(Call {
                id: call.id.clone(),
                name: call.name.clone(),
                args,
            });
        }

        // Store call info for later use (since calls will be moved)
        let call_infos: Vec<(String, String, serde_json::Value)> = calls
            .iter()
            .map(|c| (c.id.clone(), c.name.clone(), c.args.clone()))
            .collect();

        // Run pre-tool-use hooks
        for call in &calls {
            let payload = serde_json::json!({
                "tool": call.name,
                "args": call.args,
            });
            let result = self.hook_engine.run(HookEvent::PreToolUse, &payload).await;
            if !result.allow {
                let error = result.reason.unwrap_or_else(|| "blocked by hook".to_string());
                self.emit_to(
                    tx,
                    Event::ToolFinished {
                        id: call.id.clone(),
                        output: format!("Blocked: {}", error),
                    },
                )
                .await;
                return Ok(());
            }
        }

        // Announce every call up front so the frontend can pair rows by id.
        for (call_id, call_name, _) in &call_infos {
            self.emit_to(
                tx,
                Event::ToolStarted {
                    id: call_id.clone(),
                    name: call_name.clone(),
                },
            )
            .await;
        }

        // In Plan mode, block non-read-only tools before scheduling.
        if self.mode == AgentMode::Plan {
            let mut blocked_any = false;
            for call in &calls {
                let is_read_only = self
                    .tool_registry
                    .resolve(&call.name)
                    .map(|t| t.spec().read_only)
                    .unwrap_or(false);
                if !is_read_only {
                    blocked_any = true;
                    let msg = format!("Blocked: `{}` is disabled in plan mode", call.name);
                    self.messages.push(Message::tool(msg.clone(), call.id.clone()));
                    self.emit_to(
                        tx,
                        Event::ToolFinished {
                            id: call.id.clone(),
                            output: msg,
                        },
                    )
                    .await;
                }
            }
            if blocked_any {
                return Ok(());
            }
        }

        // Execute tools via the streaming scheduler.
        let core_registry = self.convert_tool_registry();
        let locks = self.lock_table.clone();
        let cancel = self.turn_cancel.clone();
        let (done_tx, mut done_rx) = mpsc::channel::<Completion>(calls.len().max(1));
        // Gate non-read-only calls behind approval unless the sandbox is full access
        // or the agent is in Auto mode.
        let full_access = self.sandbox.mode() == kaval_sandbox::SandboxMode::FullAccess
            || self.mode == AgentMode::Auto;
        let policy: Arc<dyn ApprovalPolicy> = Arc::new(SandboxApprovalPolicy::new(full_access));
        let notify_tx = tx.clone();
        let notify: ApprovalNotify = Arc::new(move |id, tool, summary| {
            let _ = notify_tx.try_send(Event::ApprovalNeeded { id, tool, summary });
        });
        let gate = ApprovalGate::new(
            policy,
            self.approval_registry.clone(),
            notify,
            self.approval_timeout,
        );
        let handle = tokio::spawn(async move {
            run_turn_streaming_gated(calls, &core_registry, &locks, cancel, done_tx, Some(gate)).await
        });

        // Forward each completion the moment it arrives.
        while let Some(completion) = done_rx.recv().await {
            self.record_completion(completion, &call_infos, tx).await;
        }
        // Surface any scheduler error (all completions already forwarded).
        handle.await.map_err(|e| anyhow::anyhow!(e.to_string()))??;

        Ok(())
    }

    /// Record one tool completion: conversation, context, stats, event, hooks.
    async fn record_completion(
        &mut self,
        completion: Completion,
        call_infos: &[(String, String, serde_json::Value)],
        tx: &mpsc::Sender<Event>,
    ) {
        let call_id = completion.id;
        let call_out = completion.out;

        let call_info = call_infos
            .iter()
            .find(|(id, _, _)| *id == call_id)
            .cloned()
            .unwrap_or_else(|| (call_id.clone(), "tool".to_string(), serde_json::json!({})));
        let (_id, call_name, call_args) = call_info;

        // Add tool output to conversation
        let tool_msg = Message::tool(call_out.output.clone(), call_id.clone());
        self.messages.push(tool_msg);

        // Add to context
        let tool_tokens = estimate_tokens(&call_out.output) as u64;
        let _tool_id = self.inspector.add(ContextKind::ToolOutput, tool_tokens);
        self.budget.record(tool_tokens);
        let ev = self.stats_event();
        self.session.lock().unwrap().append(ev.clone());
        let _ = tx.send(ev).await;

        // Record tool finished
        self.emit_to(
            tx,
            Event::ToolFinished {
                id: call_id.clone(),
                output: call_out.output.clone(),
            },
        )
        .await;

        // Run post-tool-use hooks
        let payload = serde_json::json!({
            "tool": call_name,
            "args": call_args,
            "output": call_out.output,
            "error": call_out.error,
        });
        let _ = self.hook_engine.run(HookEvent::PostToolUse, &payload).await;
    }

    /// Convert kaval_tools::Registry to kaval_core::scheduler::Registry
    fn convert_tool_registry(&self) -> kaval_core::scheduler::Registry {
        let mut core_reg = kaval_core::scheduler::Registry::new();
        for tool_name in self.tool_registry.names() {
            if let Some(tool) = self.tool_registry.resolve(&tool_name) {
                core_reg.register(Arc::new(ToolAdapter::new(tool)));
            }
        }
        core_reg
    }

    /// Compact context if over budget.
    async fn compact_context(&mut self) -> Result<()> {
        let compactor = Compactor::new(self.budget.limit);
        if compactor.over_budget(&self.inspector) {
            let evicted = compactor.compact(&mut self.inspector);
            for id in evicted {
                info!("Evicted context item: {}", id);
            }
        }
        Ok(())
    }

    /// Graceful shutdown.
    pub async fn shutdown(&mut self) -> Result<()> {
        self.cancel_turn();
        // Save any pending state
        info!("Agent loop shutdown complete");
        Ok(())
    }
}

/// Adapter to make kaval_tools::Tool compatible with kaval_core::Tool
struct ToolAdapter {
    inner: Arc<dyn kaval_tools::Tool>,
}

impl ToolAdapter {
    fn new(inner: Arc<dyn kaval_tools::Tool>) -> Self {
        Self { inner }
    }
}

impl kaval_core::Tool for ToolAdapter {
    fn spec(&self) -> kaval_protocol::ToolSpec {
        self.inner.spec()
    }

    fn keys(&self, args: &serde_json::Value) -> Vec<kaval_protocol::ResKey> {
        self.inner.keys(args)
    }

    fn run<'a>(&'a self, args: serde_json::Value, _cx: &'a ToolCx, cancel: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let tools_cancel = kaval_tools::CancellationToken::new();
            if cancel.is_cancelled() {
                tools_cancel.cancel();
            }
            let tools_cx = kaval_tools::ToolCx {
                cancel: tools_cancel.clone(),
            };
            let forward_cancel = tools_cancel.clone();
            let watcher = tokio::spawn(async move {
                cancel.cancelled().await;
                forward_cancel.cancel();
            });

            let out = inner.run(args, &tools_cx, tools_cancel).await;
            watcher.abort();
            ToolOut {
                output: out.output,
                error: out.error,
            }
        })
    }
}

/// Build the system prompt.
fn build_system_prompt() -> String {
    let os = std::env::consts::OS;
    let shell_hint = if cfg!(windows) {
        "cmd /C (Windows — do NOT run `ls`, `cat`, or POSIX-only commands; use `dir` or prefer `grep`/`read_file`)"
    } else {
        "sh -c"
    };
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| ".".to_string());
    format!(
        r#"You are Kaval, an AI coding agent. You have access to tools for reading, writing, and executing code.

Environment:
- OS: {os}
- Shell: {shell_hint}
- Workspace: {cwd}

Available tools:
- read_file: Read a file with optional offset/limit
- edit_file: Edit a file using old_string/new_string or unified diff
- grep: Search for patterns in files (preferred for finding files/symbols)
- shell: Run shell commands (with sandbox confinement)

Always prefer `grep` and `read_file` over `shell` for exploring the codebase. Run tests after making changes.
Think step by step. Be concise and precise."#
    )
}

/// Estimate token count for a string (rough approximation: 1 token ~= 4 chars).
fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

/// Rough cost estimate in USD for `tokens` billed tokens.
///
/// Uses a flat $0.30 per 1M tokens placeholder until per-model pricing is
/// wired in; kept deliberately simple so the statusline shows a real,
/// non-zero figure that grows with usage.
fn estimate_cost_usd(tokens: u64) -> f64 {
    tokens as f64 * 0.30 / 1_000_000.0
}

/// Run a multi-iteration sub-agent turn with sandboxed tools against `provider`,
/// tagging every event with `agent` before forwarding it on `tx`.
async fn run_subagent_turn(
    provider: Arc<dyn Provider>,
    model: String,
    agent: String,
    prompt: String,
    tools: ToolsRegistry,
    max_iterations: u32,
    tx: mpsc::Sender<Event>,
) -> Result<()> {
    let mut messages = vec![Message::user(prompt)];
    let mut stop = StopReason::EndTurn;

    for iter in 0..max_iterations {
        let mut request = ChatRequest::new(model.clone());
        for m in &messages {
            request = request.with_message(m.clone());
        }
        for name in tools.names() {
            if let Some(t) = tools.resolve(&name) {
                request = request.with_tool(t.spec());
            }
        }

        let mut content = String::new();
        let mut tool_order: Vec<String> = Vec::new();
        let mut tool_fragments: std::collections::HashMap<String, (String, String)> =
            std::collections::HashMap::new();

        let mut stream = provider.stream(&request).await?;
        while let Some(item) = stream.next().await {
            match item? {
                StreamEvent::TextDelta(delta) => {
                    content.push_str(&delta);
                    tag_agent_event(&tx, &agent, Event::TextDelta { text: delta });
                }
                StreamEvent::ToolCallDelta {
                    id,
                    name,
                    args_fragment,
                } => {
                    if !tool_fragments.contains_key(&id) {
                        tool_order.push(id.clone());
                        tool_fragments.insert(id.clone(), (String::new(), String::new()));
                    }
                    let entry = tool_fragments.get_mut(&id).expect("just inserted");
                    if !name.is_empty() {
                        entry.0 = name;
                    }
                    entry.1.push_str(&args_fragment);
                }
                StreamEvent::Done(_) => {}
            }
        }

        if tool_order.is_empty() {
            break;
        }

        let tool_calls: Vec<ToolCall> = tool_order
            .into_iter()
            .map(|id| {
                let (name, arguments) = tool_fragments.remove(&id).expect("present");
                ToolCall {
                    id,
                    name,
                    arguments,
                }
            })
            .collect();

        messages.push(Message {
            role: ProviderRole::Assistant,
            content,
            tool_calls: Some(tool_calls.clone()),
            tool_call_id: None,
        });

        for call in tool_calls {
            tag_agent_event(
                &tx,
                &agent,
                Event::ToolStarted {
                    id: call.id.clone(),
                    name: call.name.clone(),
                },
            );
            let output = match tools.resolve(&call.name) {
                Some(t) => {
                    let args: serde_json::Value = serde_json::from_str(&call.arguments)
                        .unwrap_or_else(|_| serde_json::json!({}));
                    let cx = kaval_tools::ToolCx::new();
                    let out = t.run(args, &cx, kaval_tools::CancellationToken::new()).await;
                    out.error.unwrap_or(out.output)
                }
                None => format!("unknown tool: {}", call.name),
            };
            tag_agent_event(
                &tx,
                &agent,
                Event::ToolFinished {
                    id: call.id.clone(),
                    output: output.clone(),
                },
            );
            messages.push(Message::tool(output, call.id));
        }

        if iter + 1 == max_iterations {
            stop = StopReason::MaxIterations;
        }
    }

    tag_agent_event(&tx, &agent, Event::TurnComplete { stop });
    Ok(())
}

/// Wrap `event` in [`Event::Agent`] tagged with `agent` and forward on `tx`.
fn tag_agent_event(tx: &mpsc::Sender<Event>, agent: &str, event: Event) {
    let _ = tx.try_send(Event::Agent {
        agent: agent.to_string(),
        event: Box::new(event),
    });
}

/// Build the per-sub-agent prompt, naming the agent and (when present) its
/// worktree so the sub-agent knows where it is working.
fn build_subagent_prompt(base: &str, agent: &str, worktree: Option<&std::path::Path>) -> String {
    match worktree {
        Some(wt) => format!(
            "You are sub-agent `{agent}`, working in worktree {}.\n\nTask: {base}",
            wt.display()
        ),
        None => format!("You are sub-agent `{agent}`.\n\nTask: {base}"),
    }
}
/// Aggregates inspector items into one row per kind, in a stable display
/// order (system prompt, transcript, tool output, file reads, summaries,
/// plan). A session can log hundreds of transcript and tool items; the
/// inspector shows their total per kind rather than an unreadable list.
fn aggregate_context(items: Vec<&kaval_context::ContextItem>) -> Vec<ContextItemInfo> {
    let mut rows: Vec<(u8, ContextItemInfo)> = Vec::new();
    for item in items {
        let (order, label) = match &item.kind {
            ContextKind::System => (0, "system prompt"),
            ContextKind::Transcript => (1, "transcript"),
            ContextKind::ToolOutput => (2, "tool output"),
            ContextKind::FileRead { .. } => (3, "file reads"),
            ContextKind::Summary { .. } => (4, "summaries"),
            ContextKind::Plan => (5, "plan"),
        };
        match rows.iter_mut().find(|(o, _)| *o == order) {
            Some((_, row)) => {
                row.count += 1;
                row.tokens = row.tokens.saturating_add(item.tokens);
                row.pinned |= item.pinned;
            }
            None => rows.push((
                order,
                ContextItemInfo {
                    label: label.to_string(),
                    count: 1,
                    tokens: item.tokens,
                    pinned: item.pinned,
                },
            )),
        }
    }
    rows.sort_by_key(|(order, _)| *order);
    rows.into_iter().map(|(_, row)| row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use kaval_providers::provider::EventStream;
    use kaval_providers::types::Usage;
    use kaval_providers::Result as ProviderResult;
    use kaval_subagents::{AgentSpec, Limits};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A provider that streams a fixed script of deltas, one per `stream()` call.
    struct ScriptedProvider {
        deltas: Vec<&'static str>,
        streams: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Provider for ScriptedProvider {
        fn id(&self) -> &str {
            "scripted"
        }

        async fn complete(&self, _req: &ChatRequest) -> ProviderResult<ChatResponse> {
            Ok(ChatResponse {
                message: Message::assistant(self.deltas.concat()),
                finish_reason: Some("stop".into()),
                usage: None,
            })
        }

        async fn stream(&self, _req: &ChatRequest) -> ProviderResult<EventStream> {
            self.streams.fetch_add(1, Ordering::SeqCst);
            let items: Vec<ProviderResult<StreamEvent>> = self
                .deltas
                .iter()
                .map(|d| Ok(StreamEvent::TextDelta((*d).to_string())))
                .chain(std::iter::once(Ok(StreamEvent::Done(Usage {
                    prompt: 1,
                    completion: 1,
                    total: 2,
                }))))
                .collect();
            Ok(Box::pin(futures::stream::iter(items)))
        }
    }

    fn test_loop(provider: Arc<dyn Provider>) -> AgentLoop {
        let job_manager = JobManager::new(std::env::temp_dir().join("kaval-test-jobs"));
        let registry = ToolsRegistry::with_job_manager(Arc::new(job_manager.clone()));
        let sandbox: Arc<dyn Sandbox> = Arc::from(kaval_sandbox::create(
            kaval_sandbox::SandboxMode::WorkspaceWrite,
            std::env::temp_dir(),
        ));
        AgentLoop::new(
            registry,
            vec![provider],
            EventLog::new(),
            Inspector::new(),
            Budget::new(100_000),
            job_manager,
            sandbox,
            Swarm::new(Limits::default()),
            PlanGate::new(),
            HookEngine::new(),
            std::env::temp_dir(),
            "test-model".to_string(),
        )
    }

    #[tokio::test]
    async fn streamed_reply_emits_multiple_text_deltas() {
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider {
            deltas: vec!["Hello", ", ", "world", "!"],
            streams: Arc::new(AtomicUsize::new(0)),
        });
        let mut agent = test_loop(provider);

        let (tx, mut rx) = mpsc::channel(64);
        agent.turn_streaming("hi".to_string(), tx).await.unwrap();

        let mut deltas = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let Event::TextDelta { text } = ev {
                deltas.push(text);
            }
        }

        assert_eq!(deltas, vec!["Hello", ", ", "world", "!"]);
        assert!(deltas.len() > 1, "stream must yield multiple deltas");
    }

    #[tokio::test]
    async fn turn_collects_streamed_deltas() {
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider {
            deltas: vec!["a", "b", "c"],
            streams: Arc::new(AtomicUsize::new(0)),
        });
        let mut agent = test_loop(provider);
        let events = agent.turn("go".to_string()).await.unwrap();
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                Event::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "abc");
    }

    #[tokio::test]
    async fn spawn_swarm_emits_per_agent_tagged_events() {
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider {
            deltas: vec!["work ", "done"],
            streams: Arc::new(AtomicUsize::new(0)),
        });
        let job_manager = JobManager::new(std::env::temp_dir().join("kaval-test-jobs-swarm"));
        let registry = ToolsRegistry::with_job_manager(Arc::new(job_manager.clone()));
        let sandbox: Arc<dyn Sandbox> = Arc::from(kaval_sandbox::create(
            kaval_sandbox::SandboxMode::WorkspaceWrite,
            std::env::temp_dir(),
        ));
        let swarm = Swarm::new(Limits::default());
        swarm
            .spawn(AgentSpec::new("lead", Role::Lead, "test-model", 100_000))
            .unwrap();
        swarm
            .spawn(AgentSpec::new("builder-1", Role::Builder, "test-model", 100_000))
            .unwrap();
        swarm
            .spawn(AgentSpec::new("builder-2", Role::Builder, "test-model", 100_000))
            .unwrap();
        let agent = AgentLoop::new(
            registry,
            vec![provider],
            EventLog::new(),
            Inspector::new(),
            Budget::new(100_000),
            job_manager,
            sandbox,
            swarm,
            PlanGate::new(),
            HookEngine::new(),
            std::env::temp_dir(),
            "test-model".to_string(),
        );

        let (tx, mut rx) = mpsc::channel(256);
        let handle = agent.spawn_swarm_tasks(tx, "build the feature".to_string());
        handle.await.unwrap();

        let mut seen: std::collections::HashSet<String> = Default::default();
        let mut tagged = 0;
        while let Ok(ev) = rx.try_recv() {
            if let Event::Agent { agent, event } = ev {
                tagged += 1;
                seen.insert(agent);
                // Inner events are real sub-agent events (text or turn end).
                assert!(matches!(*event, Event::TextDelta { .. } | Event::TurnComplete { .. }));
            }
        }
        assert!(tagged > 0, "expected tagged sub-agent events");
        assert!(seen.contains("builder-1"), "builder-1 events missing: {seen:?}");
        assert!(seen.contains("builder-2"), "builder-2 events missing: {seen:?}");
        assert!(!seen.contains("lead"), "the lead must not run as a sub-agent");
    }

    #[test]
    fn context_rows_aggregate_by_kind_in_display_order() {
        let mut inspector = Inspector::new();
        // Tool output arrives before the second transcript item, so insertion
        // order differs from display order.
        let system = inspector.add(ContextKind::System, 800);
        inspector.pin(system).unwrap();
        inspector.add(ContextKind::ToolOutput, 900);
        inspector.add(ContextKind::Transcript, 100);
        inspector.add(ContextKind::Transcript, 140);

        let rows = aggregate_context(inspector.all());
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, vec!["system prompt", "transcript", "tool output"]);
        assert!(rows[0].pinned, "the pinned system prompt keeps its pin");
        assert_eq!(rows[1].count, 2);
        assert_eq!(rows[1].tokens, 240);
        assert_eq!(rows[2].count, 1);
        assert_eq!(rows[2].tokens, 900);
    }

    #[test]
    fn context_snapshot_reports_live_totals() {
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider {
            deltas: vec!["x"],
            streams: Arc::new(AtomicUsize::new(0)),
        });
        let mut agent = test_loop(provider);
        agent.inspector.add(ContextKind::System, 500);
        agent.inspector.add(ContextKind::Transcript, 250);

        match agent.context_event() {
            Event::Context { items, total_tokens, budget_tokens } => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].label, "system prompt");
                assert_eq!(items[1].count, 1);
                assert_eq!(total_tokens, 750);
                assert_eq!(budget_tokens, 100_000);
            }
            other => panic!("expected Context, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn session_tree_snapshot_reports_the_root_branch() {
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider {
            deltas: vec!["ok"],
            streams: Arc::new(AtomicUsize::new(0)),
        });
        let mut agent = test_loop(provider);
        agent.turn("go".to_string()).await.unwrap();

        match agent.session_tree_event() {
            Event::SessionTree { branches } => {
                assert_eq!(branches.len(), 1, "one root branch before any fork");
                let root = &branches[0];
                assert_eq!(root.id, 1);
                assert!(root.parent.is_none() && root.fork_at.is_none());
                assert!(root.head, "the root is the head until a fork is checked out");
                assert!(root.events > 0, "the turn logged events: {root:?}");
                assert!(
                    matches!(root.last_stop, Some(StopReason::EndTurn)),
                    "the completed turn is reflected: {root:?}"
                );
            }
            other => panic!("expected SessionTree, got {other:?}"),
        }
    }

    struct SlowCancellableTool;
    impl kaval_tools::Tool for SlowCancellableTool {
        fn spec(&self) -> kaval_protocol::ToolSpec {
            kaval_protocol::ToolSpec {
                name: "slow_cancellable".into(),
                description: "waits for cancel".into(),
                schema: serde_json::json!({}),
                read_only: true,
                concurrency_safe: true,
                idempotent: true,
            }
        }
        fn keys(&self, _args: &serde_json::Value) -> Vec<kaval_protocol::ResKey> {
            Vec::new()
        }
        fn run<'a>(
            &'a self,
            _args: serde_json::Value,
            _cx: &'a kaval_tools::ToolCx,
            cancel: kaval_tools::CancellationToken,
        ) -> kaval_tools::BoxFuture<'a, kaval_tools::ToolOut> {
            Box::pin(async move {
                cancel.cancelled().await;
                kaval_tools::ToolOut::err("cancelled")
            })
        }
    }

    #[tokio::test]
    async fn tool_adapter_propagates_cancellation() {
        let adapter = ToolAdapter::new(Arc::new(SlowCancellableTool));
        let core_cancel = CancellationToken::new();
        let core_cx = ToolCx {
            cancel: core_cancel.clone(),
        };
        let trigger = core_cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            trigger.cancel();
        });
        let out = tokio::time::timeout(
            Duration::from_secs(2),
            kaval_core::Tool::run(&adapter, serde_json::json!({}), &core_cx, core_cancel),
        )
        .await
        .expect("cancellation must propagate to kaval_tools::Tool");
        assert_eq!(out.error.as_deref(), Some("cancelled"));
    }
}
