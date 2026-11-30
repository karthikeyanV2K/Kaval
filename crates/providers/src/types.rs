//! Provider-neutral request/response types shared by every adapter.

use serde::{Deserialize, Serialize};

pub use kaval_protocol::ToolSpec;

/// The author of a [`Message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// System instructions.
    System,
    /// A user turn.
    User,
    /// An assistant turn (possibly with tool calls).
    Assistant,
    /// The result of a tool invocation.
    Tool,
}

/// A single conversation message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Who produced the message.
    pub role: Role,
    /// Text content of the message.
    pub content: String,
    /// Tool calls requested by the assistant, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    /// For [`Role::Tool`] messages: the id of the [`ToolCall`] this answers.
    ///
    /// Providers reject tool results that are not correlated with the call
    /// that produced them, so this must survive the round trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl Message {
    /// Construct a message with no tool calls.
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// Construct a tool-result message answering `call_id`.
    pub fn tool(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(call_id.into()),
        }
    }

    /// Construct a user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(Role::User, content)
    }

    /// Construct an assistant message.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(Role::Assistant, content)
    }
}

/// A tool invocation requested by the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Provider-assigned identifier used to correlate the result.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Raw JSON arguments as a string.
    pub arguments: String,
}

/// Token accounting for a completed request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Tokens in the prompt.
    pub prompt: u64,
    /// Tokens in the completion.
    pub completion: u64,
    /// Total tokens billed.
    pub total: u64,
}

/// A unified request handed to any [`crate::Provider`].
#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    /// Optional system prompt, applied before `messages`.
    pub system: Option<String>,
    /// Conversation messages in order.
    pub messages: Vec<Message>,
    /// Tools the model may call.
    pub tools: Vec<ToolSpec>,
    /// Target model identifier.
    pub model: String,
}

impl ChatRequest {
    /// Start a request for `model` with no messages or tools.
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }

    /// Set the system prompt.
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    /// Append a message.
    pub fn with_message(mut self, message: Message) -> Self {
        self.messages.push(message);
        self
    }

    /// Append a tool specification.
    pub fn with_tool(mut self, tool: ToolSpec) -> Self {
        self.tools.push(tool);
        self
    }
}

/// A completed, non-streamed response.
#[derive(Debug, Clone)]
pub struct ChatResponse {
    /// The assistant message.
    pub message: Message,
    /// Provider finish reason, if reported.
    pub finish_reason: Option<String>,
    /// Token usage, if reported.
    pub usage: Option<Usage>,
}

/// A single incremental event produced while streaming.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// A fragment of assistant text.
    TextDelta(String),
    /// A fragment of a tool call. Fragments for the same `id` are concatenated.
    ToolCallDelta {
        /// Tool call identifier.
        id: String,
        /// Tool name (may be empty on continuation fragments).
        name: String,
        /// Raw JSON argument fragment.
        args_fragment: String,
    },
    /// The stream finished with final token usage.
    Done(Usage),
}
