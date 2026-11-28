//! Agent loop: manages turn execution, tool calls, and provider interaction.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use futures::future::BoxFuture;
use kaval_context::{Budget, Compactor, ContextKind, Inspector};
use kaval_core::scheduler::{CancellationToken, LockTable, ToolCx, ToolOut, run_turn, Call};
use kaval_hooks::{HookEngine, HookEvent};
use kaval_protocol::{Event, StopReason};
use kaval_providers::{
    failover::{RetryPolicy, failover},
    provider::Provider,
    types::{ChatRequest, ChatResponse, Message, Role as ProviderRole, ToolCall},
};
use kaval_sandbox::Sandbox;
use kaval_session::EventLog;
use kaval_subagents::{PlanGate, Swarm};
use kaval_tools::Registry as ToolsRegistry;
use tracing::info;

/// Handle to the agent loop for external control.
#[derive(Clone)]
pub struct AgentLoopHandle {
    cancel_token: Arc<CancellationToken>,
}

impl AgentLoopHandle {
    /// Cancel the current turn.
    pub fn cancel(&self) {
        self.cancel_token.cancel();
    }
}

/// Result of a single turn.
#[derive(Debug, Clone)]
pub struct TurnResult {
    pub events: Vec<Event>,
    pub stop_reason: StopReason,
}

/// Main agent loop that orchestrates the LLM, tools, and state.
pub struct AgentLoop {
    /// Tool registry
    tool_registry: ToolsRegistry,
    /// Provider chain with failover
    providers: Vec<Arc<dyn Provider>>,
    /// Retry policy for provider calls
    retry_policy: RetryPolicy,
    /// Session event log
    event_log: EventLog,
    /// Context inspector
    inspector: Inspector,
    /// Token budget
    budget: Budget,
    /// Sandbox for tool execution
    sandbox: Box<dyn Sandbox>,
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
    /// Conversation history
    messages: Vec<Message>,
    /// System prompt
    system_prompt: String,
    /// Target model
    model: String,
    /// Maximum tokens per request
    max_tokens: u32,
}

impl AgentLoop {
    /// Create a new agent loop.
    pub fn new(
        tool_registry: ToolsRegistry,
        providers: Vec<Arc<dyn Provider>>,
        event_log: EventLog,
        inspector: Inspector,
        budget: Budget,
        sandbox: Box<dyn Sandbox>,
        swarm: Swarm,
        plan_gate: PlanGate,
        hook_engine: HookEngine,
        workspace: PathBuf,
    ) -> Self {
        let system_prompt = build_system_prompt();

        Self {
            tool_registry,
            providers,
            retry_policy: RetryPolicy::default(),
            event_log,
            inspector,
            budget,
            sandbox,
            swarm,
            plan_gate,
            hook_engine,
            workspace,
            turn_cancel: CancellationToken::new(),
            sink: None,
            lock_table: LockTable::new(),
            messages: Vec::new(),
            system_prompt,
            model: String::new(),
            max_tokens: 4096,
        }
    }

    /// Get a handle to control the agent loop.
    pub fn handle(&self) -> AgentLoopHandle {
        AgentLoopHandle {
            cancel_token: Arc::new(self.turn_cancel.clone()),
        }
    }

    /// Stream every event to `tx` as it is produced.
    pub fn set_sink(&mut self, tx: tokio::sync::broadcast::Sender<Event>) {
        self.sink = Some(tx);
    }

    fn emit(&self, event: &Event) {
        if let Some(tx) = &self.sink {
            let _ = tx.send(event.clone());
        }
    }

    /// Record an event: stream it live and keep it for the return value.
    fn push_ev(&self, v: &mut Vec<Event>, event: Event) {
        self.emit(&event);
        v.push(event);
    }

    /// Arm a fresh cancellation token and return a handle to it. Call before
    /// `turn_inner` so the handle stays valid while the turn runs.
    pub fn begin_turn(&mut self) -> AgentLoopHandle {
        self.turn_cancel = CancellationToken::new();
        self.handle()
    }

    /// Cancel the current turn.
    pub fn cancel_turn(&self) {
        self.turn_cancel.cancel();
    }

    /// Execute a single turn with the given user input.
    pub async fn turn(&mut self, user_text: String) -> Result<Vec<Event>> {
        self.begin_turn();
        self.turn_inner(user_text).await
    }

    /// Like `turn` but keeps the cancellation token armed by `begin_turn`.
    pub async fn turn_inner(&mut self, user_text: String) -> Result<Vec<Event>> {

        // Add user message to conversation
        self.messages.push(Message::user(user_text.clone()));

        // Add to context inspector
        let user_tokens = estimate_tokens(&user_text) as u64;
        let _user_id = self.inspector.add(ContextKind::Transcript, user_tokens);
        self.budget.record(user_tokens);

        // Record event
        let event = Event::TextDelta { text: user_text };
        self.event_log.append(event.clone());

        // Run the turn loop
        let mut all_events = Vec::new();
        let mut iteration = 0;
        const MAX_ITERATIONS: u32 = 10;

        loop {
            if self.turn_cancel.is_cancelled() {
                self.push_ev(&mut all_events, Event::TurnComplete { stop: StopReason::Cancelled });
                break;
            }

            if iteration >= MAX_ITERATIONS {
                self.push_ev(&mut all_events, Event::TurnComplete { stop: StopReason::MaxIterations });
                break;
            }

            iteration += 1;

            // Build chat request
            let request = self.build_request().await?;

            // Call provider with failover
            let response = match self.call_provider(&request).await {
                Ok(r) => r,
                Err(e) => {
                    let err_event = Event::TurnComplete {
                        stop: StopReason::Error(e.to_string()),
                    };
                    self.push_ev(&mut all_events, err_event.clone());
                    self.event_log.append(err_event);
                    return Ok(all_events);
                }
            };

            // Process response
            let assistant_msg = response.message.clone();
            self.messages.push(assistant_msg.clone());

            // Add assistant message to context
            let assistant_tokens = estimate_tokens(&assistant_msg.content) as u64;
            let _assistant_id = self.inspector.add(ContextKind::Transcript, assistant_tokens);
            self.budget.record(assistant_tokens);

            // Record text delta
            if !assistant_msg.content.is_empty() {
                let event = Event::TextDelta { text: assistant_msg.content.clone() };
                self.push_ev(&mut all_events, event.clone());
                self.event_log.append(event);
            }

            // Handle tool calls
            if let Some(tool_calls) = &assistant_msg.tool_calls {
                if !tool_calls.is_empty() {
                    let tool_events = self.execute_tool_calls(tool_calls).await?;
                    all_events.extend(tool_events);

                    // Check if turn should continue
                    let has_tool_calls = assistant_msg.tool_calls.as_ref().map(|c| !c.is_empty()).unwrap_or(false);
                    if !has_tool_calls {
                        self.push_ev(&mut all_events, Event::TurnComplete { stop: StopReason::EndTurn });
                        break;
                    }
                } else {
                    // No tool calls, turn ends
                    self.push_ev(&mut all_events, Event::TurnComplete { stop: StopReason::EndTurn });
                    break;
                }
            } else {
                // No tool calls, turn ends
                self.push_ev(&mut all_events, Event::TurnComplete { stop: StopReason::EndTurn });
                break;
            }

            // Compact context if over budget
            self.compact_context().await?;
        }

        Ok(all_events)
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

    /// Call the provider with failover.
    async fn call_provider(&self, request: &ChatRequest) -> Result<ChatResponse> {
        let response = failover(&self.providers, request, &self.retry_policy).await?;
        Ok(response)
    }

    /// Execute tool calls from the assistant.
    async fn execute_tool_calls(&mut self, tool_calls: &[ToolCall]) -> Result<Vec<Event>> {
        let mut events = Vec::new();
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
        let call_infos: Vec<(String, String, serde_json::Value)> = calls.iter().map(|c| (c.id.clone(), c.name.clone(), c.args.clone())).collect();

        // Run pre-tool-use hooks
        for call in &calls {
            let payload = serde_json::json!({
                "tool": call.name,
                "args": call.args,
            });
            let result = self.hook_engine.run(HookEvent::PreToolUse, &payload).await;
            if !result.allow {
                let error = result.reason.unwrap_or_else(|| "blocked by hook".to_string());
                self.push_ev(&mut events, Event::ToolFinished {
                    id: call.id.clone(),
                    output: format!("Blocked: {}", error),
                });
                return Ok(events);
            }
        }

        // Execute tools via scheduler - need to convert ToolsRegistry to kaval_core::Registry
        for (id, name, _) in &call_infos {
            let ev = Event::ToolStarted { id: id.clone(), name: name.clone() };
            self.emit(&ev);
        }
        let core_registry = self.convert_tool_registry();
        let tool_outs = run_turn(calls, &core_registry, &self.lock_table, self.turn_cancel.clone()).await?;

        // Process results
        for (i, call_out) in tool_outs.iter().enumerate() {
            let (call_id, call_name, call_args) = &call_infos[i];

            // Return value only: ToolStarted was already streamed live before the run.
            events.push(Event::ToolStarted {
                id: call_id.clone(),
                name: call_name.clone(),
            });

            // Add tool output to conversation
            let tool_msg = Message {
                role: ProviderRole::Tool,
                content: call_out.output.clone(),
                tool_calls: None,
            };
            self.messages.push(tool_msg);

            // Add to context
            let tool_tokens = estimate_tokens(&call_out.output) as u64;
            let _tool_id = self.inspector.add(ContextKind::ToolOutput, tool_tokens);
            self.budget.record(tool_tokens);

            // Record tool finished
            self.push_ev(&mut events, Event::ToolFinished {
                id: call_id.clone(),
                output: call_out.output.clone(),
            });

            // Run post-tool-use hooks
            let payload = serde_json::json!({
                "tool": call_name,
                "args": call_args,
                "output": call_out.output,
                "error": call_out.error,
            });
            let _ = self.hook_engine.run(HookEvent::PostToolUse, &payload).await;
        }

        Ok(events)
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

    fn run<'a>(&'a self, args: serde_json::Value, _cx: &'a ToolCx, _cancel: CancellationToken) -> BoxFuture<'a, ToolOut> {
        let inner = self.inner.clone();
        Box::pin(async move {
            // Create fresh context and cancel token inside the async block
            let tools_cx = kaval_tools::ToolCx::new();
            let tools_cancel = kaval_tools::CancellationToken::new();
            
            let out = inner.run(args, &tools_cx, tools_cancel).await;
            ToolOut {
                output: out.output,
                error: out.error,
            }
        })
    }
}

/// Build the system prompt.
fn build_system_prompt() -> String {
    r#"You are Kaval, an AI coding agent. You have access to tools for reading, writing, and executing code.

Available tools:
- read_file: Read a file with optional offset/limit
- edit_file: Edit a file using old_string/new_string or unified diff
- shell: Run shell commands (with sandbox confinement)
- grep: Search for patterns in files

Always prefer reading files before editing. Run tests after making changes.
Use the sandbox for all shell commands - it restricts writes to the workspace.

Think step by step. Be concise and precise."#.to_string()
}

/// Estimate token count for a string (rough approximation: 1 token ~= 4 chars).
fn estimate_tokens(text: &str) -> usize {
    (text.len() + 3) / 4
}
