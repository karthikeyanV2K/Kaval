//! Provider abstraction layer for AFOT.
//!
//! This crate defines a provider-neutral [`ChatRequest`] / [`ChatResponse`]
//! model, the [`Provider`] trait, concrete adapters for the major LLM HTTP
//! APIs, dynamic model discovery with a TTL cache, capability probing, a
//! quirks/normalisation layer, and a failover helper with retry classification.
//!
//! Everything is built on top of the typed [`kaval_protocol`] boundary; the
//! unified [`ToolSpec`] is re-exported from that crate so adapters and the
//! engine agree on a single tool description type.

pub mod adapters;
pub mod error;
pub mod failover;
pub mod models;
pub mod probe;
pub mod provider;
pub mod quirks;
pub mod types;

pub use error::{ProviderError, Result};
pub use failover::{failover, failover_stream, ErrorClass, RetryPolicy};
pub use models::{Capabilities, ModelInfo, ModelLister, PriceTier, ProviderKind};
pub use probe::CapabilityProbe;
pub use provider::Provider;
pub use quirks::{
    extract_reasoning, extract_tool_calls_from_text, merge_stream_events, ReasoningParts,
};
pub use types::{
    ChatRequest, ChatResponse, Message, Role, StreamEvent, ToolCall, ToolSpec, Usage,
};
