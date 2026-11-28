//! Quirks layer: normalise the messy ways providers encode reasoning, tool
//! calls, and streamed deltas into the clean unified types.
//!
//! Providers disagree on how reasoning is surfaced (a `reasoning_content`
//! field, `<think>` tags, a `think` block) and sometimes emit tool calls as
//! JSON embedded in assistant text. Streaming APIs also split a single tool
//! call across many deltas and may repeat an id. These helpers paper over
//! those differences.

use std::collections::HashMap;

use crate::types::{StreamEvent, ToolCall};

/// The result of splitting reasoning from visible assistant text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReasoningParts {
    /// The user-visible content with reasoning removed.
    pub content: String,
    /// Extracted reasoning, if any was present.
    pub reasoning: Option<String>,
}

/// Split `<think>...</think>` reasoning out of `content`.
///
/// Handles multiple blocks, an unterminated final block, and surrounding
/// whitespace. When no reasoning is present, `reasoning` is `None` and
/// `content` is the trimmed input.
pub fn extract_reasoning(content: &str) -> ReasoningParts {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";

    let mut visible = String::new();
    let mut reasoning = String::new();
    let mut rest = content;

    while let Some(start) = rest.find(OPEN) {
        visible.push_str(&rest[..start]);
        let after = &rest[start + OPEN.len()..];
        if let Some(end) = after.find(CLOSE) {
            reasoning.push_str(&after[..end]);
            rest = &after[end + CLOSE.len()..];
        } else {
            reasoning.push_str(after);
            rest = "";
        }
    }
    visible.push_str(rest);

    let reasoning = {
        let trimmed = reasoning.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    ReasoningParts {
        content: visible.trim().to_string(),
        reasoning,
    }
}

/// Extract tool-call objects embedded in assistant text.
///
/// Scans `text` for balanced JSON objects and keeps those that look like a
/// tool call, i.e. contain a `name` plus an `arguments` (or `args` / `input`)
/// field. This tolerates models that ignore the tool-calling API and instead
/// print JSON.
pub fn extract_tool_calls_from_text(text: &str) -> Vec<ToolCall> {
    let bytes = text.as_bytes();
    let mut calls = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if let Some(end) = matching_brace(text, i) {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text[i..=end]) {
                    if let Some(call) = tool_call_from_value(&value) {
                        calls.push(call);
                    }
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    calls
}

/// Merge a slice of stream events into a canonical sequence.
///
/// Consecutive text is concatenated into one [`StreamEvent::TextDelta`], tool
/// call fragments are grouped by `id` so that repeated ids never produce a
/// duplicate row, and a final [`StreamEvent::Done`] is preserved.
pub fn merge_stream_events(events: &[StreamEvent]) -> Vec<StreamEvent> {
    let mut text = String::new();
    let mut order: Vec<String> = Vec::new();
    let mut tools: HashMap<String, ToolCall> = HashMap::new();
    let mut done: Option<crate::types::Usage> = None;

    for event in events {
        match event {
            StreamEvent::TextDelta(fragment) => text.push_str(fragment),
            StreamEvent::ToolCallDelta {
                id,
                name,
                args_fragment,
            } => {
                let entry = tools.entry(id.clone()).or_insert_with(|| {
                    order.push(id.clone());
                    ToolCall {
                        id: id.clone(),
                        name: String::new(),
                        arguments: String::new(),
                    }
                });
                if !name.is_empty() {
                    entry.name = name.clone();
                }
                entry.arguments.push_str(args_fragment);
            }
            StreamEvent::Done(usage) => done = Some(*usage),
        }
    }

    let mut merged = Vec::with_capacity(order.len() + 2);
    if !text.is_empty() {
        merged.push(StreamEvent::TextDelta(text));
    }
    for id in order {
        if let Some(call) = tools.remove(&id) {
            merged.push(StreamEvent::ToolCallDelta {
                id: call.id,
                name: call.name,
                args_fragment: call.arguments,
            });
        }
    }
    if let Some(usage) = done {
        merged.push(StreamEvent::Done(usage));
    }
    merged
}

/// Return the index just past the `}` matching the `{` at `start`.
///
/// String literals and escapes are respected so braces inside strings do not
/// confuse the scan. Returns `None` if the object is unbalanced.
fn matching_brace(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, &b) in bytes.iter().enumerate().skip(start) {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn tool_call_from_value(value: &serde_json::Value) -> Option<ToolCall> {
    let obj = value.as_object()?;
    let name = obj.get("name")?.as_str()?.to_string();
    let arguments = obj
        .get("arguments")
        .or_else(|| obj.get("args"))
        .or_else(|| obj.get("input"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let arguments = match arguments {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    };
    let id = obj
        .get("id")
        .or_else(|| obj.get("call_id"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_default();
    Some(ToolCall {
        id,
        name,
        arguments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Usage;

    #[test]
    fn reasoning_extraction_strips_think_tags() {
        let parts = extract_reasoning("<think>plan the steps</think>Here is the answer.");
        assert_eq!(parts.content, "Here is the answer.");
        assert_eq!(parts.reasoning.as_deref(), Some("plan the steps"));
    }

    #[test]
    fn reasoning_extraction_handles_missing_tags() {
        let parts = extract_reasoning("plain answer");
        assert_eq!(parts.content, "plain answer");
        assert_eq!(parts.reasoning, None);
    }

    #[test]
    fn tool_call_in_text_is_parsed() {
        let text = "Sure, calling now: {\"name\":\"search\",\"arguments\":{\"q\":\"rust\"}} done.";
        let calls = extract_tool_calls_from_text(text);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "search");
        assert_eq!(calls[0].arguments, "{\"q\":\"rust\"}");
    }

    #[test]
    fn duplicate_tool_call_ids_merge_to_one_row() {
        let events = vec![
            StreamEvent::TextDelta("hi".into()),
            StreamEvent::ToolCallDelta {
                id: "call_1".into(),
                name: "search".into(),
                args_fragment: "{\"q\":".into(),
            },
            StreamEvent::ToolCallDelta {
                id: "call_1".into(),
                name: String::new(),
                args_fragment: "\"rust\"}".into(),
            },
            StreamEvent::ToolCallDelta {
                id: "call_2".into(),
                name: "fetch".into(),
                args_fragment: "{\"url\":\"x\"}".into(),
            },
            StreamEvent::Done(Usage {
                prompt: 1,
                completion: 2,
                total: 3,
            }),
        ];

        let merged = merge_stream_events(&events);
        let tool_rows: Vec<&StreamEvent> = merged
            .iter()
            .filter(|e| matches!(e, StreamEvent::ToolCallDelta { .. }))
            .collect();
        assert_eq!(tool_rows.len(), 2, "one row per distinct id");

        match &merged[1] {
            StreamEvent::ToolCallDelta {
                id,
                name,
                args_fragment,
            } => {
                assert_eq!(id, "call_1");
                assert_eq!(name, "search");
                assert_eq!(args_fragment, "{\"q\":\"rust\"}");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(matches!(merged.last(), Some(StreamEvent::Done(_))));
    }
}
