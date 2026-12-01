//! AFOT protocol: the typed boundary between engine (core) and frontends.
//! Frontends depend on this crate only and never import `core`.

use serde::{Deserialize, Serialize};

/// Protocol version, bumped on breaking wire changes.
pub const PROTOCOL_VERSION: u16 = 1;

/// Operations a frontend may send to the engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Submit a user message; starts or continues a turn.
    SendUserMessage { text: String },
    /// Cancel the current turn tree.
    Cancel,
    /// Approve or deny a pending request.
    Approve { id: String, allow: bool },
    /// Re-fetch the model catalogue from providers.
    RefreshModels,
    /// Probe a model's capabilities with a cheap test call.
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

/// A resource a tool touches; the scheduler locks on these.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResKey {
    Read(String),
    Write(String),
    Exclusive,
}