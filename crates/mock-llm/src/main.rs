//! Mock LLM server for tests: a tiny std-only HTTP/1.1 server that speaks
//! just enough of the OpenAI-compatible API to exercise the provider layer.
//!
//! Endpoints:
//!   GET  /v1/models           -> model list
//!   POST /v1/chat/completions -> one assistant message (or a tool call)
//!
//! Run: `cargo run -p kaval-mock-llm -- [port]`

use std::io::{Read, Write};
use std::net::TcpListener;

fn main() {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    eprintln!("mock-llm listening on http://127.0.0.1:{port}");

    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let first = req.lines().next().unwrap_or("");
        let (status, body) = route(first, &req);
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    }
}

fn route(request_line: &str, req: &str) -> (&'static str, String) {
    if request_line.contains("/v1/models") {
        return (
            "200 OK",
            r#"{"object":"list","data":[{"id":"mock-model","object":"model","owned_by":"mock"}]}"#.into(),
        );
    }
    if request_line.contains("/v1/chat/completions") {
        if tool_message_missing_id(req) {
            return (
                "400 Bad Request",
                r#"{"error":{"message":"tool message missing tool_call_id","type":"invalid_request_error"}}"#.into(),
            );
        }
        return (
            "200 OK",
            r#"{"id":"cmpl-mock","object":"chat.completion","model":"mock-model","choices":[{"index":0,"message":{"role":"assistant","content":"hello from mock"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":4,"total_tokens":5}}"#.into(),
        );
    }
    ("404 Not Found", r#"{"error":"not found"}"#.into())
}

/// Return true when the request body carries a `tool` role message that has no
/// `tool_call_id`. The mock uses a lightweight textual check rather than a full
/// JSON parse so it stays dependency-free.
fn tool_message_missing_id(body: &str) -> bool {
    let tool_roles = body.matches(r#""role":"tool""#).count()
        + body.matches(r#""role": "tool""#).count();
    let ids = body.matches("tool_call_id").count();
    tool_roles > ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_tool_message_without_tool_call_id() {
        let body = r#"{"messages":[{"role":"tool","content":"x"}]}"#;
        let (status, _) = route("POST /v1/chat/completions HTTP/1.1", body);
        assert_eq!(status, "400 Bad Request");
    }

    #[test]
    fn accepts_tool_message_with_tool_call_id() {
        let body = r#"{"messages":[{"role":"tool","content":"x","tool_call_id":"call_1"}]}"#;
        let (status, _) = route("POST /v1/chat/completions HTTP/1.1", body);
        assert_eq!(status, "200 OK");
    }

    #[test]
    fn accepts_request_without_tool_messages() {
        let body = r#"{"messages":[{"role":"user","content":"hi"}]}"#;
        let (status, _) = route("POST /v1/chat/completions HTTP/1.1", body);
        assert_eq!(status, "200 OK");
    }
}
