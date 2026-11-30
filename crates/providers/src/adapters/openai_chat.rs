//! OpenAI Chat Completions adapter (`POST /v1/chat/completions`).

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::adapters::{role_str, sse_events_multi, split_system};
use crate::error::{ProviderError, Result};
use crate::provider::{EventStream, Provider};
use crate::types::{ChatRequest, ChatResponse, Message, Role, StreamEvent, ToolCall, Usage};

/// Adapter for the OpenAI Chat Completions API and compatible servers.
#[derive(Debug, Clone)]
pub struct OpenAiChat {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
}

impl OpenAiChat {
    /// Create an adapter with the given API key.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: Some(api_key.into()),
        }
    }

    /// Create an adapter with no auth (for local/compatible servers).
    pub fn unauthenticated() -> Self {
        Self {
            client: reqwest::Client::new(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: None,
        }
    }

    /// Override the base URL, e.g. `"http://127.0.0.1:8791/v1"`.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }

    fn prepare(&self, body: &Value) -> reqwest::RequestBuilder {
        let mut builder = self.client.post(self.endpoint()).json(body);
        if let Some(key) = &self.api_key {
            builder = builder.bearer_auth(key);
        }
        builder
    }
}

#[async_trait]
impl Provider for OpenAiChat {
    fn id(&self) -> &str {
        "openai"
    }

    async fn complete(&self, req: &ChatRequest) -> Result<ChatResponse> {
        let body = build_body(req, false);
        let response = self.prepare(&body).send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::Api {
                provider: "openai".into(),
                status: status.as_u16(),
                body: truncate(&text),
            });
        }
        let value: Value = response.json().await?;
        parse_completion(&value)
    }

    async fn stream(&self, req: &ChatRequest) -> Result<EventStream> {
        let body = build_body(req, true);
        let response = self.prepare(&body).send().await?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(ProviderError::Api {
                provider: "openai".into(),
                status: status.as_u16(),
                body: truncate(&text),
            });
        }
        let mut ids: std::collections::HashMap<u64, String> = std::collections::HashMap::new();
        Ok(sse_events_multi(response, move |v| parse_delta_multi(v, &mut ids)))
    }
}

fn build_body(req: &ChatRequest, stream: bool) -> Value {
    let (system, messages) = split_system(req);
    let mut wire_messages = Vec::with_capacity(messages.len() + 1);
    if let Some(system) = system {
        wire_messages.push(json!({ "role": "system", "content": system }));
    }
    for message in messages {
        wire_messages.push(wire_message(message));
    }

    let mut body = json!({
        "model": req.model,
        "messages": wire_messages,
        "stream": stream,
    });
    if !req.tools.is_empty() {
        body["tools"] = json!(
            req.tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.schema,
                        }
                    })
                })
                .collect::<Vec<_>>()
        );
    }
    if stream {
        body["stream_options"] = json!({ "include_usage": true });
    }
    body
}

fn wire_message(message: &Message) -> Value {
    let mut value = json!({ "role": role_str(message.role), "content": message.content });
    if message.role == Role::Tool {
        // Tool results must name the call they answer or the API rejects them.
        if let Some(id) = &message.tool_call_id {
            value["tool_call_id"] = json!(id);
        }
    }
    if let Some(calls) = &message.tool_calls {
        if !calls.is_empty() {
            value["tool_calls"] = json!(
                calls
                    .iter()
                    .map(|call| {
                        json!({
                            "id": call.id,
                            "type": "function",
                            "function": { "name": call.name, "arguments": call.arguments },
                        })
                    })
                    .collect::<Vec<_>>()
            );
        }
    }
    if message.role == Role::Tool {
        if let Some(id) = &message.tool_call_id {
            value["tool_call_id"] = json!(id);
        }
    }
    value
}

fn parse_completion(value: &Value) -> Result<ChatResponse> {
    let choice = value
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|c| c.first())
        .ok_or_else(|| ProviderError::Unsupported("response had no choices".into()))?;

    let message = choice.get("message").cloned().unwrap_or_else(|| json!({}));
    let content = message
        .get("content")
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_string();

    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(|c| c.as_array()) {
        for call in calls {
            let function = call.get("function");
            tool_calls.push(ToolCall {
                id: call
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                name: function
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                arguments: function
                    .and_then(|f| f.get("arguments"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            });
        }
    }

    let message = Message {
        role: Role::Assistant,
        content,
        tool_calls: if tool_calls.is_empty() {
            None
        } else {
            Some(tool_calls)
        },
        tool_call_id: None,
    };

    let finish_reason = choice
        .get("finish_reason")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let usage = value.get("usage").map(parse_usage);

    Ok(ChatResponse {
        message,
        finish_reason,
        usage,
    })
}

fn parse_usage(value: &Value) -> Usage {
    Usage {
        prompt: value.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        completion: value
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        total: value.get("total_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
    }
}

/// Parse one streamed chunk into events. Handles several tool calls per chunk
/// and continuation chunks that carry only an `index` (real APIs send the id
/// once, on the first fragment of each call).
fn parse_delta_multi(
    value: &Value,
    ids: &mut std::collections::HashMap<u64, String>,
) -> Vec<StreamEvent> {
    let mut out = Vec::new();
    let Some(choice) = value.get("choices").and_then(|c| c.as_array()).and_then(|a| a.first()) else {
        // usage-only chunk (stream_options.include_usage)
        if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
            out.push(StreamEvent::Done(parse_usage(usage)));
        }
        return out;
    };

    if let Some(delta) = choice.get("delta") {
        if let Some(text) = delta.get("content").and_then(|v| v.as_str()) {
            if !text.is_empty() {
                out.push(StreamEvent::TextDelta(text.to_string()));
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            for call in calls {
                let index = call.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                let given = call
                    .get("id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let id = match given {
                    Some(id) => {
                        ids.insert(index, id.clone());
                        id
                    }
                    None => ids
                        .get(&index)
                        .cloned()
                        .unwrap_or_else(|| format!("call_{index}")),
                };
                let function = call.get("function");
                let name = function
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let args_fragment = function
                    .and_then(|f| f.get("arguments"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                out.push(StreamEvent::ToolCallDelta { id, name, args_fragment });
            }
        }
    }

    if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
        out.push(StreamEvent::Done(parse_usage(usage)));
    }
    out
}

fn truncate(text: &str) -> String {
    text.chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_messages_with_system_and_tools() {
        let tool = crate::types::ToolSpec {
            name: "search".into(),
            description: "find".into(),
            schema: json!({ "type": "object" }),
            read_only: true,
            concurrency_safe: true,
            idempotent: true,
        };
        let req = ChatRequest::new("gpt-4o")
            .with_system("be nice")
            .with_message(Message::user("hi"))
            .with_tool(tool);
        let body = build_body(&req, false);
        assert_eq!(body["model"], "gpt-4o");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "hi");
        assert_eq!(body["tools"][0]["function"]["name"], "search");
    }

    #[test]
    fn tool_results_carry_the_call_id() {
        let req = ChatRequest::new("gpt-4o")
            .with_message(Message::user("hi"))
            .with_message(Message::tool("call_7", "file contents"));
        let body = build_body(&req, false);
        let wire = &body["messages"][1];
        assert_eq!(wire["role"], "tool");
        assert_eq!(wire["tool_call_id"], "call_7");
        assert_eq!(wire["content"], "file contents");
    }

    #[test]
    fn parses_completion_with_tool_calls() {
        let value = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "id": "call_9",
                        "type": "function",
                        "function": { "name": "search", "arguments": "{\"q\":\"x\"}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8 }
        });
        let response = parse_completion(&value).unwrap();
        let calls = response.message.tool_calls.unwrap();
        assert_eq!(calls[0].id, "call_9");
        assert_eq!(calls[0].name, "search");
        assert_eq!(response.usage.unwrap().total, 8);
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parallel_calls_in_one_chunk_are_all_emitted() {
        let mut ids = Default::default();
        let v = json!({"choices":[{"delta":{"tool_calls":[
            {"index":0,"id":"a","type":"function","function":{"name":"read_file","arguments":"{}"}},
            {"index":1,"id":"b","type":"function","function":{"name":"grep","arguments":"{}"}}]}}]});
        let ev = parse_delta_multi(&v, &mut ids);
        assert_eq!(ev.len(), 2);
    }

    #[test]
    fn continuation_chunks_without_id_attach_to_the_first_calls_id() {
        let mut ids = Default::default();
        let first = json!({"choices":[{"delta":{"tool_calls":[
            {"index":0,"id":"call_xyz","function":{"name":"shell","arguments":"{\"comm"}}]}}]});
        let cont = json!({"choices":[{"delta":{"tool_calls":[
            {"index":0,"function":{"arguments":"and\":\"ls\"}"}}]}}]});
        let mut all = parse_delta_multi(&first, &mut ids);
        all.extend(parse_delta_multi(&cont, &mut ids));
        let merged = crate::quirks::merge_stream_events(&all);
        assert_eq!(merged.len(), 1, "one call, not two: {merged:?}");
        match &merged[0] {
            StreamEvent::ToolCallDelta { id, name, args_fragment } => {
                assert_eq!(id, "call_xyz");
                assert_eq!(name, "shell");
                assert_eq!(args_fragment, "{\"command\":\"ls\"}");
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn usage_only_chunk_yields_done() {
        let mut ids = Default::default();
        let v = json!({"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}});
        assert!(matches!(parse_delta_multi(&v, &mut ids)[..], [StreamEvent::Done(_)]));
    }
}

