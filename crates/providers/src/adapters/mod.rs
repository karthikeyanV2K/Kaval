//! Concrete provider adapters and the wire helpers they share.
//!
//! Each submodule implements [`crate::Provider`] for one HTTP API:
//!
//! * [`openai_chat`] - OpenAI Chat Completions (`/v1/chat/completions`).
//! * [`openai_responses`] - OpenAI Responses API (`/v1/responses`).
//! * [`anthropic`] - Anthropic Messages API (`/v1/messages`).
//! * [`gemini`] - Google Gemini `generateContent`.

pub mod anthropic;
pub mod gemini;
pub mod openai_chat;
pub mod openai_responses;

pub use anthropic::Anthropic;
pub use gemini::Gemini;
pub use openai_chat::OpenAiChat;
pub use openai_responses::OpenAiResponses;

use std::pin::Pin;

use futures::Stream;
use futures::StreamExt;

use crate::error::{ProviderError, Result};
use crate::types::{Message, Role};

/// Convert unified messages into a role/content pair list for wire formats.
pub(crate) fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Split a unified request into an optional system prompt and the rest.
pub(crate) fn split_system(req: &crate::types::ChatRequest) -> (Option<&str>, &[Message]) {
    (req.system.as_deref(), req.messages.as_slice())
}

/// A byte stream decoded into newline-delimited lines for SSE parsing.
pub(crate) struct LineBuffer {
    inner: Pin<Box<dyn Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>,
    buf: Vec<u8>,
    finished: bool,
}

impl LineBuffer {
    /// Wrap a response body.
    pub(crate) fn new(response: reqwest::Response) -> Self {
        Self {
            inner: Box::pin(response.bytes_stream()),
            buf: Vec::new(),
            finished: false,
        }
    }

    /// Pull the next line (without its terminator), or `None` at end.
    pub(crate) async fn next_line(&mut self) -> Option<Result<String>> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Some(Ok(String::from_utf8_lossy(&line).into_owned()));
            }
            if self.finished {
                if self.buf.is_empty() {
                    return None;
                }
                let line = std::mem::take(&mut self.buf);
                return Some(Ok(String::from_utf8_lossy(&line).into_owned()));
            }
            match self.inner.next().await {
                Some(Ok(chunk)) => self.buf.extend_from_slice(&chunk),
                Some(Err(err)) => {
                    self.finished = true;
                    return Some(Err(ProviderError::Http(err)));
                }
                None => self.finished = true,
            }
        }
    }
}

/// Parse a Server-Sent-Events stream into unified [`crate::StreamEvent`]s.
///
/// `extract` turns one decoded JSON `data:` payload into an optional event;
/// returning `None` skips the payload. A `[DONE]` sentinel ends the stream.
pub(crate) fn sse_events<F>(
    response: reqwest::Response,
    extract: F,
) -> crate::provider::EventStream
where
    F: Fn(&serde_json::Value) -> Option<crate::types::StreamEvent> + Send + 'static,
{
    sse_events_multi(response, move |v| extract(v).into_iter().collect())
}

/// Like [`sse_events`] but one payload may yield several events (for example
/// parallel tool calls in one chunk) and the extractor may keep state across
/// chunks (for example the index -> id map of streamed tool calls).
pub(crate) fn sse_events_multi<F>(
    response: reqwest::Response,
    extract: F,
) -> crate::provider::EventStream
where
    F: FnMut(&serde_json::Value) -> Vec<crate::types::StreamEvent> + Send + 'static,
{
    let lines = LineBuffer::new(response);
    let pending: std::collections::VecDeque<crate::types::StreamEvent> = Default::default();
    let stream = futures::stream::unfold(
        (lines, extract, pending),
        |(mut lines, mut extract, mut pending)| async move {
            loop {
                if let Some(event) = pending.pop_front() {
                    return Some((Ok(event), (lines, extract, pending)));
                }
                match lines.next_line().await {
                    Some(Ok(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let payload = trimmed
                            .strip_prefix("data:")
                            .map(str::trim)
                            .unwrap_or(trimmed);
                        if payload == "[DONE]" {
                            return None;
                        }
                        if payload.is_empty() {
                            continue;
                        }
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) {
                            pending.extend(extract(&value));
                        }
                    }
                    Some(Err(err)) => return Some((Err(err), (lines, extract, pending))),
                    None => return None,
                }
            }
        },
    );
    Box::pin(stream)
}
