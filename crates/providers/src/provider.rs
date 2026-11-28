//! The [`Provider`] trait implemented by every adapter.

use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;

use crate::error::Result;
use crate::types::{ChatRequest, ChatResponse, StreamEvent};

/// A boxed, sendable stream of [`StreamEvent`]s.
pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>;

/// A source of chat completions.
///
/// Implementations translate the provider-neutral [`ChatRequest`] into a
/// provider-specific wire call and translate the result back into the unified
/// [`ChatResponse`] / [`StreamEvent`] types.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Stable provider identifier, e.g. `"openai"`.
    fn id(&self) -> &str;

    /// Run a single, non-streamed completion.
    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse>;

    /// Run a streamed completion, returning a stream of incremental events.
    async fn stream(&self, req: &ChatRequest) -> Result<EventStream>;
}
