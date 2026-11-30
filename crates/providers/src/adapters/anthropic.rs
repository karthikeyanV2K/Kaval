//! Anthropic Messages adapter (`POST /v1/messages`).

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::adapters::{role_str, sse_events, split_system};
use crate::error::{ProviderError, Result};
use crate::provider::{EventStream, Provider};
use crate::types::{ChatRequest, ChatResponse, Message, Role, StreamEvent, ToolCall, Usage};

const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Adapter for the Anthropic Messages API.
#[derive(Debug, Clone)]
pub struct Anthropic {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    max_tokens: u32,
}

impl Anthropic {
    /// Create an adapter with the given API key.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: "https://api.anthropic.com/v1".to_string(),
            api_key: api_key.into(),
            max_tokens: 1024,
        }
    }

    /// Override the base URL.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Set the `max_tokens` sent with every request.
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    fn prepare(&self, body: &Value) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .json(body)
    }

    fn check(&self, response: reqwest::Response) -> reqwest::Response {
        response
    }
}

#[async_trait]
impl Provider for Anthropic {
    fn id(&self) -> &str {
        "anthropic"
    }

    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse> {
        let body = build_body(req, self.max_tokens, false);
        let response = self.prepare(&body).send().await?;
        let response = self.check(response);
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::Api {
                provider: "anthropic".into(),
                status: status.as_u16(),
                body: truncate(&text),
            });
        }
        let value: Value = response.json().await?;
        parse_message(&value)
    }

    async fn stream(&self, req: &ChatRequest) -> Result<EventStream> {
        let body = build_body(req, self.max_tokens, true);
        let response = self.prepare(&body).send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::Api {
                provider: "anthropic".into(),
                status: status.as_u16(),
                body: truncate(&text),
            });
        }
        Ok(sse_events(response, parse_delta))
    }
}

fn build_body(req: &ChatRequest, max_tokens: u32, stream: bool) -> Value {
    let (system, messages) = split_system(req);
    let mut body = json!({
        "model": req.model,
        "max_tokens": max_tokens,
        "messages": messages.iter().map(wire_message).collect::<Vec<_>>(),
        "stream": stream,
    });
    if let Some(system) = system {
        body["system"] = json!(system);
    }
    if !req.tools.is_empty() {
        body["tools"] = json!(
            req.tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "input_schema": tool.schema,
                    })
                })
                .collect::<Vec<_>>()
        );
    }
    body
}

fn wire_message(message: &Message) -> Value {
    // Anthropic carries tool results as `tool_result` blocks in a user turn;
    // `tool_use_id` must match the originating `tool_use` block.
    if message.role == Role::Tool {
        if let Some(id) = &message.tool_call_id {
            return json!({
                "role": "user",
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": message.content,
                }]
            });
        }
        return json!({ "role": "user", "content": message.content });
    }
    let role = match message.role {
        Role::Assistant => "assistant",
        _ => "user",
    };
    let mut content = json!(message.content);
    if let Some(calls) = &message.tool_calls {
        if !calls.is_empty() {
            let blocks: Vec<Value> = calls
                .iter()
                .map(|call| {
                    json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": serde_json::from_str::<Value>(&call.arguments)
                            .unwrap_or(serde_json::Value::Null),
                    })
                })
                .collect();
            content = json!(blocks);
        }
    }
    json!({ "role": role, "content": content })
}

fn parse_message(value: &Value) -> Result<ChatResponse> {
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    if let Some(blocks) = value.get("content").and_then(|c| c.as_array()) {
        for block in blocks {
            match block.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    if let Some(chunk) = block.get("text").and_then(|t| t.as_str()) {
                        text.push_str(chunk);
                    }
                }
                Some("tool_use") => {
                    tool_calls.push(ToolCall {
                        id: block
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        name: block
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        arguments: block
                            .get("input")
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "{}".into()),
                    });
                }
                _ => {}
            }
        }
    }

    let message = Message {
        role: Role::Assistant,
        content: text,
        tool_calls: if tool_calls.is_empty() {
            None
        } else {
            Some(tool_calls)
        },
        tool_call_id: None,
    };
    let finish_reason = value
        .get("stop_reason")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let usage = value.get("usage").map(|u| Usage {
        prompt: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        completion: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        total: u
            .get("input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            + u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
    });
    Ok(ChatResponse {
        message,
        finish_reason,
        usage,
    })
}

fn parse_delta(value: &Value) -> Option<StreamEvent> {
    match value.get("type").and_then(|t| t.as_str()) {
        Some("content_block_start") => {
            let block = value.get("content_block")?;
            if block.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                return Some(StreamEvent::ToolCallDelta {
                    id: block
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    name: block
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    args_fragment: String::new(),
                });
            }
            None
        }
        Some("content_block_delta") => {
            let delta = value.get("delta")?;
            match delta.get("type").and_then(|t| t.as_str()) {
                Some("text_delta") => delta
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(|t| StreamEvent::TextDelta(t.to_string())),
                Some("input_json_delta") => delta
                    .get("partial_json")
                    .and_then(|v| v.as_str())
                    .map(|fragment| StreamEvent::ToolCallDelta {
                        id: String::new(),
                        name: String::new(),
                        args_fragment: fragment.to_string(),
                    }),
                _ => None,
            }
        }
        _ => None,
    }
}

fn truncate(text: &str) -> String {
    text.chars().take(500).collect()
}

#[allow(dead_code)]
fn _role_marker(role: Role) -> &'static str {
    role_str(role)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_message_serializes_tool_use_id() {
        let message = Message::tool("toolu_42", "result text");
        let value = wire_message(&message);
        assert_eq!(value["role"], "user");
        assert_eq!(value["content"][0]["type"], "tool_result");
        assert_eq!(value["content"][0]["tool_use_id"], "toolu_42");
        assert_eq!(value["content"][0]["content"], "result text");
    }
}
