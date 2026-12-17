//! Google Gemini `generateContent` adapter.

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::adapters::{sse_events, split_system};
use crate::error::{ProviderError, Result};
use crate::provider::{EventStream, Provider};
use crate::types::{ChatRequest, ChatResponse, Message, Role, StreamEvent, ToolCall, Usage};

/// Adapter for the Google Gemini `generateContent` API.
#[derive(Debug, Clone)]
pub struct Gemini {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl Gemini {
    /// Create an adapter with the given API key.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_string(),
            api_key: api_key.into(),
        }
    }

    /// Override the base URL.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    fn url(&self, model: &str, stream: bool) -> String {
        let method = if stream {
            "streamGenerateContent?alt=sse&"
        } else {
            "generateContent?"
        };
        format!(
            "{}/models/{}:{}key={}",
            self.base_url, model, method, self.api_key
        )
    }
}

#[async_trait]
impl Provider for Gemini {
    fn id(&self) -> &str {
        "gemini"
    }

    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse> {
        let body = build_body(req);
        let response = self
            .client
            .post(self.url(&req.model, false))
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::Api {
                provider: "gemini".into(),
                status: status.as_u16(),
                body: truncate(&text),
            });
        }
        let value: Value = response.json().await?;
        parse_response(&value)
    }

    async fn stream(&self, req: &ChatRequest) -> Result<EventStream> {
        let body = build_body(req);
        let response = self
            .client
            .post(self.url(&req.model, true))
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::Api {
                provider: "gemini".into(),
                status: status.as_u16(),
                body: truncate(&text),
            });
        }
        Ok(sse_events(response, parse_delta))
    }
}

fn build_body(req: &ChatRequest) -> Value {
    let (system, messages) = split_system(req);
    // Gemini matches a `functionResponse` to its `functionCall` by name, so
    // resolve call ids back to tool names before encoding tool results.
    let mut names: Vec<(&str, &str)> = Vec::new();
    for message in messages {
        if let Some(calls) = &message.tool_calls {
            for call in calls {
                names.push((call.id.as_str(), call.name.as_str()));
            }
        }
    }
    let mut body = json!({
        "contents": messages
            .iter()
            .map(|m| wire_message(m, &names))
            .collect::<Vec<_>>(),
    });
    if let Some(system) = system {
        body["systemInstruction"] = json!({ "parts": [{ "text": system }] });
    }
    if !req.tools.is_empty() {
        let declarations: Vec<Value> = req
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.schema,
                })
            })
            .collect();
        body["tools"] = json!([{ "functionDeclarations": declarations }]);
    }
    body
}

fn wire_message(message: &Message, names: &[(&str, &str)]) -> Value {
    if message.role == Role::Tool {
        let name = message
            .tool_call_id
            .as_deref()
            .and_then(|id| names.iter().find(|(call_id, _)| *call_id == id))
            .map(|(_, name)| *name)
            .unwrap_or_default();
        return json!({
            "role": "user",
            "parts": [{
                "functionResponse": {
                    "name": name,
                    "response": { "result": message.content },
                }
            }]
        });
    }
    let role = match message.role {
        Role::Assistant => "model",
        _ => "user",
    };
    let mut parts = vec![json!({ "text": message.content })];
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            parts.push(json!({
                "functionCall": {
                    "name": call.name,
                    "args": serde_json::from_str::<Value>(&call.arguments)
                        .unwrap_or(serde_json::Value::Null),
                }
            }));
        }
    }
    json!({ "role": role, "parts": parts })
}

fn parse_response(value: &Value) -> Result<ChatResponse> {
    let candidate = value
        .get("candidates")
        .and_then(|c| c.as_array())
        .and_then(|c| c.first())
        .ok_or_else(|| ProviderError::Unsupported("response had no candidates".into()))?;

    let mut text = String::new();
    let mut tool_calls = Vec::new();
    if let Some(parts) = candidate
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
    {
        for part in parts {
            if let Some(chunk) = part.get("text").and_then(|t| t.as_str()) {
                text.push_str(chunk);
            }
            if let Some(call) = part.get("functionCall") {
                tool_calls.push(ToolCall {
                    id: call
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{}", tool_calls.len())),
                    name: call
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    arguments: call
                        .get("args")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "{}".into()),
                });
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
    let finish_reason = candidate
        .get("finishReason")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let usage = value.get("usageMetadata").map(|u| Usage {
        prompt: u
            .get("promptTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        completion: u
            .get("candidatesTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        total: u.get("totalTokenCount").and_then(|v| v.as_u64()).unwrap_or(0),
    });
    Ok(ChatResponse {
        message,
        finish_reason,
        usage,
    })
}

fn parse_delta(value: &Value) -> Option<StreamEvent> {
    let candidate = value.get("candidates")?.as_array()?.first()?;
    let parts = candidate.get("content")?.get("parts")?.as_array()?;
    for part in parts {
        if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
            if !text.is_empty() {
                return Some(StreamEvent::TextDelta(text.to_string()));
            }
        }
        if let Some(call) = part.get("functionCall") {
            return Some(StreamEvent::ToolCallDelta {
                id: call
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_default(),
                name: call
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                args_fragment: call
                    .get("args")
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            });
        }
    }
    None
}

fn truncate(text: &str) -> String {
    text.chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_message_serializes_function_response_id() {
        let message = Message::tool("call_42", "result text");
        let value = wire_message(&message, &[("call_42", "read_file")]);
        assert_eq!(value["role"], "user");
        assert_eq!(value["parts"][0]["functionResponse"]["name"], "read_file");
        assert_eq!(value["parts"][0]["functionResponse"]["response"]["result"], "result text");
    }

    #[test]
    fn non_stream_url_starts_query_with_question_mark() {
        let gemini = Gemini::new("secret");
        assert_eq!(
            gemini.url("gemini-1.5-flash", false),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-1.5-flash:generateContent?key=secret"
        );
        assert_eq!(
            gemini.url("gemini-1.5-flash", true),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-1.5-flash:streamGenerateContent?alt=sse&key=secret"
        );
    }

    #[test]
    fn parses_function_call_part() {
        let value = json!({
            "candidates": [{
                "content": { "parts": [{ "functionCall": { "name": "f", "args": { "x": 1 } } }] },
                "finishReason": "STOP"
            }],
            "usageMetadata": { "promptTokenCount": 2, "candidatesTokenCount": 3, "totalTokenCount": 5 }
        });
        let response = parse_response(&value).unwrap();
        let calls = response.message.tool_calls.unwrap();
        assert_eq!(calls[0].name, "f");
        assert_eq!(response.usage.unwrap().total, 5);
    }
}
