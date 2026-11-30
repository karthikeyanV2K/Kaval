//! OpenAI Responses API adapter (`POST /v1/responses`).

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::adapters::{role_str, sse_events, split_system};
use crate::error::{ProviderError, Result};
use crate::provider::{EventStream, Provider};
use crate::types::{ChatRequest, ChatResponse, Message, Role, StreamEvent, ToolCall, Usage};

/// Adapter for the OpenAI Responses API.
#[derive(Debug, Clone)]
pub struct OpenAiResponses {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
}

impl OpenAiResponses {
    /// Create an adapter with the given API key.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: Some(api_key.into()),
        }
    }

    /// Override the base URL.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    fn prepare(&self, body: &Value) -> reqwest::RequestBuilder {
        let mut builder = self
            .client
            .post(format!("{}/responses", self.base_url))
            .json(body);
        if let Some(key) = &self.api_key {
            builder = builder.bearer_auth(key);
        }
        builder
    }
}

#[async_trait]
impl Provider for OpenAiResponses {
    fn id(&self) -> &str {
        "openai-responses"
    }

    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse> {
        let body = build_body(req, false);
        let response = self.prepare(&body).send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::Api {
                provider: "openai-responses".into(),
                status: status.as_u16(),
                body: truncate(&text),
            });
        }
        let value: Value = response.json().await?;
        parse_response(&value)
    }

    async fn stream(&self, req: &ChatRequest) -> Result<EventStream> {
        let body = build_body(req, true);
        let response = self.prepare(&body).send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::Api {
                provider: "openai-responses".into(),
                status: status.as_u16(),
                body: truncate(&text),
            });
        }
        Ok(sse_events(response, parse_delta))
    }
}

fn build_body(req: &ChatRequest, stream: bool) -> Value {
    let (system, messages) = split_system(req);
    let mut input = Vec::new();
    if let Some(system) = system {
        input.push(json!({ "role": "system", "content": system }));
    }
    for message in messages {
        if message.role == Role::Tool {
            // The Responses API wants tool results as their own item type,
            // correlated with the `function_call`'s `call_id`.
            input.push(json!({
                "type": "function_call_output",
                "call_id": message.tool_call_id.clone().unwrap_or_default(),
                "output": message.content,
            }));
            continue;
        }
        input.push(json!({ "role": role_str(message.role), "content": message.content }));
        if let Some(calls) = &message.tool_calls {
            for call in calls {
                input.push(json!({
                    "type": "function_call",
                    "call_id": call.id,
                    "name": call.name,
                    "arguments": call.arguments,
                }));
            }
        }
    }

    let mut body = json!({
        "model": req.model,
        "input": input,
        "stream": stream,
    });
    if !req.tools.is_empty() {
        body["tools"] = json!(
            req.tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.schema,
                    })
                })
                .collect::<Vec<_>>()
        );
    }
    body
}

fn parse_response(value: &Value) -> Result<ChatResponse> {
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    if let Some(output) = value.get("output").and_then(|o| o.as_array()) {
        for item in output {
            match item.get("type").and_then(|t| t.as_str()) {
                Some("message") => {
                    if let Some(parts) = item.get("content").and_then(|c| c.as_array()) {
                        for part in parts {
                            if let Some(chunk) =
                                part.get("text").and_then(|t| t.as_str())
                            {
                                text.push_str(chunk);
                            } else if let Some(chunk) =
                                part.get("output_text").and_then(|t| t.as_str())
                            {
                                text.push_str(chunk);
                            }
                        }
                    }
                }
                Some("function_call") => {
                    tool_calls.push(ToolCall {
                        id: item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        name: item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        arguments: item
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string(),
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
        .get("status")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let usage = value.get("usage").map(|u| Usage {
        prompt: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        completion: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        total: u.get("total_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
    });
    Ok(ChatResponse {
        message,
        finish_reason,
        usage,
    })
}

fn parse_delta(value: &Value) -> Option<StreamEvent> {
    match value.get("type").and_then(|t| t.as_str()) {
        Some("response.output_text.delta") => value
            .get("delta")
            .and_then(|d| d.as_str())
            .map(|t| StreamEvent::TextDelta(t.to_string())),
        Some("response.function_call_arguments.delta") => {
            Some(StreamEvent::ToolCallDelta {
                id: value
                    .get("item_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                name: String::new(),
                args_fragment: value
                    .get("delta")
                    .and_then(|d| d.as_str())
                    .unwrap_or_default()
                    .to_string(),
            })
        }
        Some("response.completed") => value
            .get("response")
            .and_then(|r| r.get("usage"))
            .map(|u| {
                StreamEvent::Done(Usage {
                    prompt: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                    completion: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                    total: u.get("total_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                })
            }),
        _ => None,
    }
}

fn truncate(text: &str) -> String {
    text.chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_message_serializes_call_id() {
        let message = Message::tool("call_42", "result text");
        let req = ChatRequest::new("gpt-4o").with_message(message);
        let body = build_body(&req, false);
        assert_eq!(body["input"][0]["type"], "function_call_output");
        assert_eq!(body["input"][0]["call_id"], "call_42");
        assert_eq!(body["input"][0]["output"], "result text");
    }
}
