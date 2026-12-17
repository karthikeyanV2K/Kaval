//! AFOT protocol: the typed boundary between engine (core) and frontends.
//! Frontends depend on this crate only and never import `core`.

use serde::{Deserialize, Serialize};

/// Protocol version, bumped on breaking wire changes.
pub const PROTOCOL_VERSION: u16 = 1;

/// Agent interaction mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    /// Plan-only: propose steps, do not write files.
    Plan,
    /// Edit: apply changes with approval gates.
    Edit,
    /// Auto: autonomous execution without approval prompts.
    Auto,
}

/// Operations a frontend may send to the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Submit a user message; starts or continues a turn.
    SendUserMessage { text: String },
    /// Cancel the current turn tree.
    Cancel,
    /// Approve or deny a pending request.
    Approve { id: String, allow: bool },
    /// Approve a pending request and remember `tool` for the rest of the session.
    ApproveAlways { id: String, tool: String },
    /// Set an API key for a provider.
    SetApiKey { provider: String, api_key: String },
    /// Start a browser (device code) login for a provider.
    StartBrowserLogin { provider: String },
    /// Switch the model the agent talks to.
    SetModel { model: String },
    /// Switch the agent interaction mode (`plan`, `edit`, `auto`).
    SetMode { mode: AgentMode },
    /// Compact the context window immediately, evicting oldest unpinned items.
    CompactContext,
    /// Fork the session tree at `event_id` (or the latest event when `None`).
    ForkSession { event_id: Option<u64> },
    /// Switch the active head branch in the session tree.
    CheckoutBranch { branch_id: u64 },
    /// Force-wake/resume a background job, bypassing the rate limiter.
    WakeJob { job_id: String },
    /// Terminate a running background job.
    KillJob { job_id: String },
    /// Re-fetch the provider's model list (may fall back to the stale cache).
    RefreshModels,
    /// Probe a model's capabilities (tool use, vision, reasoning, ...).
    ProbeModel { model: String },
}

/// Events the engine streams back to frontends.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// A streamed assistant text delta.
    TextDelta { text: String },
    /// A tool call started.
    ToolStarted { id: String, name: String },
    /// A tool call finished.
    ToolFinished { id: String, output: String },
    /// Approval required before a tool may run.
    ApprovalNeeded { id: String, tool: String, summary: String },
    /// Turn completed.
    TurnComplete { stop: StopReason },
    /// Background job changed state.
    JobUpdated { id: String, state: JobState },
    /// A background job was started (announced once, with its command line).
    JobStarted { id: String, command: String },
    /// Live session statistics for the header/statusline.
    Stats { model: String, ctx_pct: u8, cost_usd: f64, tokens: u64, running_jobs: u32 },
    /// An event produced by a sub-agent, tagged with the sub-agent's id.
    Agent { agent: String, #[serde(rename = "payload")] event: Box<Event> },
    /// Snapshot of the context inspector.
    Context { items: Vec<ContextItemInfo>, total_tokens: u64, budget_tokens: u64 },
    /// Snapshot of the session tree.
    SessionTree { branches: Vec<BranchInfo> },
    /// Available providers and whether each has a key configured.
    Providers { providers: Vec<ProviderInfo> },
    /// Models offered by the active provider.
    Models { models: Vec<ModelSummary>, stale: bool },
    /// A short message for the user.
    Notice { text: String },
    /// The active provider and model changed.
    ProviderChanged { provider: String, model: String },
    /// Browser login is waiting: open `url` (or enter `code` at the page).
    LoginPrompt { provider: String, url: String, code: String },
    /// Browser login finished (or failed) for `provider`.
    LoginResult { provider: String, ok: bool, message: String },
}

/// A model as shown in the picker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSummary { pub id: String, pub provider: String, pub context_window: Option<u32>, pub tools: bool, pub parallel: bool, pub vision: bool, pub reasoning: bool, pub cost: String }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason { EndTurn, MaxIterations, Cancelled, Error(String) }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState { Running, Completed { exit_code: i32 }, Failed { exit_code: i32 } }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextItemInfo { pub label: String, pub count: u32, pub tokens: u64, pub pinned: bool }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchInfo { pub id: u64, pub parent: Option<u64>, pub fork_at: Option<u64>, pub events: u64, pub head: bool, pub last_stop: Option<StopReason> }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo { pub id: String, pub label: String, pub has_key: bool }

/// Static description of a tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec { pub name: String, pub description: String, pub schema: serde_json::Value, pub read_only: bool, pub concurrency_safe: bool, pub idempotent: bool }

/// A resource a tool touches; the scheduler locks on these.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResKey { Read(String), Write(String), Exclusive }
