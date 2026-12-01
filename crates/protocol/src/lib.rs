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
    /// Set an API key for a provider.
    SetApiKey { provider: String, api_key: String },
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
    ///
    /// Emitted by the engine whenever the model, context usage, token/cost
    /// totals, or running-job count change. Frontends fold this into their
    /// header and statusline; it is not persisted to the session log.
    Stats {
        /// Active model name.
        model: String,
        /// Context-window usage as a percentage (0-100).
        ctx_pct: u8,
        /// Accumulated cost in USD.
        cost_usd: f64,
        /// Total tokens used.
        tokens: u64,
        /// Number of jobs currently running.
        running_jobs: u32,
    },
    /// An event produced by a sub-agent, tagged with the sub-agent's id.
    ///
    /// The engine wraps each sub-agent's events in this variant so a frontend
    /// can route them to the correct grid pane. The wrapped event is boxed to
    /// keep the enum small. The inner field is serialized as `payload` so it
    /// does not collide with the enum's `event` tag.
    Agent {
        /// The sub-agent name/id that produced the wrapped event.
        agent: String,
        /// The wrapped sub-agent event.
        #[serde(rename = "payload")]
        event: Box<Event>,
    },
    /// Snapshot of the context inspector: what is in the window and what it
    /// costs.
    ///
    /// Emitted with the engine's refresh and again when a turn ends, so an
    /// inspector opened at any point shows the live window rather than a stale
    /// list. Rows are aggregated by kind; `count` is how many items the row
    /// stands for.
    Context {
        /// Rows in display order (system prompt first).
        items: Vec<ContextItemInfo>,
        /// Token total across every item.
        total_tokens: u64,
        /// Token budget the window is measured against.
        budget_tokens: u64,
    },
    /// Snapshot of the session tree: the branches of this session's event log.
    ///
    /// Replaced wholesale on every refresh; the branch flagged `head` receives
    /// new events.
    SessionTree {
        /// Every branch, ordered by id.
        branches: Vec<BranchInfo>,
    },
    /// Available providers and whether each has a key configured.
    Providers { providers: Vec<ProviderInfo> },
    /// Models offered by the active provider. `stale` is true when the list
    /// is the bundled fallback or a stale cache rather than a live fetch.
    Models { models: Vec<ModelSummary>, stale: bool },
    /// A short message for the user that is not part of the assistant stream
    /// (e.g. "stored the anthropic key", "fell back to the mock provider").
    Notice { text: String },
    /// The active provider and model changed (a key was stored, or a model
    /// was picked from the model list).
    ProviderChanged { provider: String, model: String },
}

/// A model as shown in the picker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSummary {
    pub id: String,
    pub provider: String,
    /// Context window in tokens, if known.
    pub context_window: Option<u32>,
    pub tools: bool,
    pub parallel: bool,
    pub vision: bool,
    pub reasoning: bool,
    /// Price band label: `free`, `$`, `$$`, `$$$`.
    pub cost: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    MaxIterations,
    Cancelled,
    Error(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Completed { exit_code: i32 },
    Failed { exit_code: i32 },
}

/// One row of the context inspector: the items of one kind, summed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextItemInfo {
    /// Short human label, e.g. `transcript`.
    pub label: String,
    /// How many context items this row aggregates.
    pub count: u32,
    /// Token total across those items.
    pub tokens: u64,
    /// Whether any aggregated item is pinned (never evicted).
    pub pinned: bool,
}

/// One branch of the session tree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchInfo {
    /// Branch id, dense from 1.
    pub id: u64,
    /// Parent branch id, `None` for the root branch.
    pub parent: Option<u64>,
    /// Event the branch forked at, `None` for the root branch.
    pub fork_at: Option<u64>,
    /// Events on the branch, including the history inherited at its fork.
    pub events: u64,
    /// Whether this branch receives new events.
    pub head: bool,
    /// How the branch's most recent turn ended, if a turn has finished on it.
    pub last_stop: Option<StopReason>,
}

/// Static description of a tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON schema for the arguments.
    pub schema: serde_json::Value,
    pub read_only: bool,
    pub concurrency_safe: bool,
    pub idempotent: bool,
}

/// Static description of a provider and its key status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub id: String,
    pub label: String,
    pub has_key: bool,
}

/// A resource a tool touches; the scheduler locks on these.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResKey {
    Read(String),
    Write(String),
    Exclusive,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_event_serde_round_trip() {
        let ev = Event::Stats {
            model: "claude-sonnet".to_string(),
            ctx_pct: 42,
            cost_usd: 0.1234,
            tokens: 14_000,
            running_jobs: 3,
        };
        let json = serde_json::to_string(&ev).expect("serialize");
        // Internally tagged with the snake_case variant name.
        assert!(json.contains(r#""event":"stats""#), "json was {json}");
        assert!(json.contains(r#""model":"claude-sonnet""#), "json was {json}");
        assert!(json.contains(r#""ctx_pct":42"#), "json was {json}");
        assert!(json.contains(r#""running_jobs":3"#), "json was {json}");

        let back: Event = serde_json::from_str(&json).expect("deserialize");
        match back {
            Event::Stats {
                model,
                ctx_pct,
                cost_usd,
                tokens,
                running_jobs,
            } => {
                assert_eq!(model, "claude-sonnet");
                assert_eq!(ctx_pct, 42);
                assert!((cost_usd - 0.1234).abs() < 1e-9);
                assert_eq!(tokens, 14_000);
                assert_eq!(running_jobs, 3);
            }
            other => panic!("expected Stats, got {other:?}"),
        }
    }

    #[test]
    fn context_event_serde_round_trip() {
        let ev = Event::Context {
            items: vec![
                ContextItemInfo {
                    label: "system prompt".to_string(),
                    count: 1,
                    tokens: 820,
                    pinned: true,
                },
                ContextItemInfo {
                    label: "transcript".to_string(),
                    count: 6,
                    tokens: 1_240,
                    pinned: false,
                },
            ],
            total_tokens: 2_060,
            budget_tokens: 200_000,
        };
        let json = serde_json::to_string(&ev).expect("serialize");
        assert!(json.contains(r#""event":"context""#), "json was {json}");
        assert!(json.contains(r#""budget_tokens":200000"#), "json was {json}");

        let back: Event = serde_json::from_str(&json).expect("deserialize");
        match back {
            Event::Context { items, total_tokens, budget_tokens } => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[1].label, "transcript");
                assert_eq!(items[1].count, 6);
                assert_eq!(items[1].tokens, 1_240);
                assert_eq!(total_tokens, 2_060);
                assert_eq!(budget_tokens, 200_000);
            }
            other => panic!("expected Context, got {other:?}"),
        }
    }

    #[test]
    fn session_tree_event_serde_round_trip() {
        let ev = Event::SessionTree {
            branches: vec![
                BranchInfo {
                    id: 1,
                    parent: None,
                    fork_at: None,
                    events: 12,
                    head: false,
                    last_stop: Some(StopReason::EndTurn),
                },
                BranchInfo {
                    id: 2,
                    parent: Some(1),
                    fork_at: Some(9),
                    events: 4,
                    head: true,
                    last_stop: None,
                },
            ],
        };
        let json = serde_json::to_string(&ev).expect("serialize");
        assert!(json.contains(r#""event":"session_tree""#), "json was {json}");

        let back: Event = serde_json::from_str(&json).expect("deserialize");
        match back {
            Event::SessionTree { branches } => {
                assert_eq!(branches.len(), 2);
                assert_eq!(branches[0].events, 12);
                assert_eq!(branches[1].fork_at, Some(9));
                assert!(branches[1].head);
                assert!(matches!(branches[0].last_stop, Some(StopReason::EndTurn)));
            }
            other => panic!("expected SessionTree, got {other:?}"),
        }
    }

    #[test]
    fn agent_event_serde_round_trip() {
        let ev = Event::Agent {
            agent: "builder-1".to_string(),
            event: Box::new(Event::TextDelta { text: "hi".to_string() }),
        };
        let json = serde_json::to_string(&ev).expect("serialize");
        // Internally tagged as `agent`; the inner event is under `payload`.
        assert!(json.contains(r#""event":"agent""#), "json was {json}");
        assert!(json.contains(r#""agent":"builder-1""#), "json was {json}");
        assert!(json.contains(r#""payload""#), "json was {json}");
        assert!(json.contains(r#""event":"text_delta""#), "json was {json}");

        let back: Event = serde_json::from_str(&json).expect("deserialize");
        match back {
            Event::Agent { agent, event } => {
                assert_eq!(agent, "builder-1");
                match *event {
                    Event::TextDelta { text } => assert_eq!(text, "hi"),
                    other => panic!("expected inner TextDelta, got {other:?}"),
                }
            }
            other => panic!("expected Agent, got {other:?}"),
        }
    }
}
