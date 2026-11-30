//! Mock LLM server: a tiny std-only HTTP/1.1 server that speaks just enough of
//! the OpenAI-compatible API to exercise the provider layer.
//!
//! Endpoints:
//!   GET  /v1/models           -> model list
//!   POST /v1/chat/completions -> one assistant message, or an SSE stream when
//!                                the request asks for `stream: true`
//!
//! Run standalone: `cargo run -p kaval-mock-llm -- [port]`.
//! The CLI also starts it in-process for the `mock` provider when the port is
//! free, so a bare `kaval` works with no setup.

use std::io::{Read, Write};
use std::net::TcpListener;

/// Port the CLI's `mock` provider points at by default.
pub const DEFAULT_PORT: u16 = 8787;

/// Serve forever on `port`.
pub fn serve(port: u16) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    serve_on(listener)
}

/// Serve on an already-bound listener. Returns only on listener error.
pub fn serve_on(listener: TcpListener) -> std::io::Result<()> {
    if let Ok(addr) = listener.local_addr() {
        eprintln!("mock-llm listening on http://{addr}");
    }
    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let first = req.lines().next().unwrap_or("");
        let (status, content_type, body) = route(first, &req);
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    }
    Ok(())
}

/// Start the server on a background thread when `port` is free.
///
/// Returns `false` when the port is already taken (another instance is
/// serving), so callers can stay silent and use it.
pub fn spawn_if_free(port: u16) -> bool {
    match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => {
            std::thread::spawn(move || {
                let _ = serve_on(listener);
            });
            true
        }
        Err(_) => false,
    }
}

const JSON: &str = "application/json";
const SSE: &str = "text/event-stream";

/// Route one request. Returns `(status, content-type, body)`.
pub fn route(request_line: &str, req: &str) -> (&'static str, &'static str, String) {
    if request_line.contains("/v1/models") {
        return (
            "200 OK",
            JSON,
            r#"{"object":"list","data":[{"id":"mock-model","object":"model","owned_by":"mock"}]}"#.into(),
        );
    }
    if request_line.contains("/v1/chat/completions") {
        if tool_message_missing_id(req) {
            return (
                "400 Bad Request",
                JSON,
                r#"{"error":{"message":"tool message missing tool_call_id","type":"invalid_request_error"}}"#.into(),
            );
        }
        if wants_stream(req) {
            return ("200 OK", SSE, stream_body());
        }
        return (
            "200 OK",
            JSON,
            r#"{"id":"cmpl-mock","object":"chat.completion","model":"mock-model","choices":[{"index":0,"message":{"role":"assistant","content":"hello from mock"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":4,"total_tokens":5}}"#.into(),
        );
    }
    ("404 Not Found", JSON, r#"{"error":"not found"}"#.into())
}

/// The adapters always request SSE, so answer in the same dialect: two text
/// deltas, a stop chunk, a usage-only chunk, then the `[DONE]` sentinel.
fn stream_body() -> String {
    let chunks = [
        r#"{"id":"cmpl-mock","object":"chat.completion.chunk","model":"mock-model","choices":[{"index":0,"delta":{"role":"assistant","content":"hello from "},"finish_reason":null}]}"#,
        r#"{"id":"cmpl-mock","object":"chat.completion.chunk","model":"mock-model","choices":[{"index":0,"delta":{"content":"mock"},"finish_reason":null}]}"#,
        r#"{"id":"cmpl-mock","object":"chat.completion.chunk","model":"mock-model","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"id":"cmpl-mock","object":"chat.completion.chunk","model":"mock-model","choices":[],"usage":{"prompt_tokens":1,"completion_tokens":4,"total_tokens":5}}"#,
    ];
    let mut out = String::new();
    for chunk in chunks {
        out.push_str("data: ");
        out.push_str(chunk);
        out.push_str("\n\n");
    }
    out.push_str("data: [DONE]\n\n");
    out
}

/// True when the request body asks for a streamed response.
fn wants_stream(body: &str) -> bool {
    body.contains(r#""stream":true"#) || body.contains(r#""stream": true"#)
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
        let (status, _, _) = route("POST /v1/chat/completions HTTP/1.1", body);
        assert_eq!(status, "400 Bad Request");
    }

    #[test]
    fn accepts_tool_message_with_tool_call_id() {
        let body = r#"{"messages":[{"role":"tool","content":"x","tool_call_id":"call_1"}]}"#;
        let (status, _, _) = route("POST /v1/chat/completions HTTP/1.1", body);
        assert_eq!(status, "200 OK");
    }

    #[test]
    fn accepts_request_without_tool_messages() {
        let body = r#"{"messages":[{"role":"user","content":"hi"}]}"#;
        let (status, _, _) = route("POST /v1/chat/completions HTTP/1.1", body);
        assert_eq!(status, "200 OK");
    }

    #[test]
    fn streams_sse_when_asked() {
        let body = r#"{"messages":[{"role":"user","content":"hi"}],"stream":true}"#;
        let (status, content_type, body) = route("POST /v1/chat/completions HTTP/1.1", body);
        assert_eq!(status, "200 OK");
        assert_eq!(content_type, SSE);
        assert!(body.contains(r#""content":"hello from ""#));
        assert!(body.trim_end().ends_with("data: [DONE]"));
    }

    #[test]
    fn answers_plain_json_when_not_streaming() {
        let body = r#"{"messages":[{"role":"user","content":"hi"}],"stream":false}"#;
        let (_, content_type, body) = route("POST /v1/chat/completions HTTP/1.1", body);
        assert_eq!(content_type, JSON);
        assert!(body.contains("hello from mock"));
    }

    #[test]
    fn spawn_if_free_reports_a_taken_port() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!spawn_if_free(port), "a bound port must be reported as taken");
    }
}
