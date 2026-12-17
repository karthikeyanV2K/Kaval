//! AFOT ACP: a JSON-RPC 2.0 server that bridges an ACP-style frontend to the
//! engine [`Op`](kaval_protocol::Op)/[`Event`](kaval_protocol::Event) protocol.
//!
//! Requests (`session/new`, `session/prompt`) are translated into [`Op`]s; the
//! resulting [`Event`]s are streamed back to the client as `session/update`
//! notifications. Framing is line-delimited JSON, one object per line.

use kaval_protocol::{Event, Op, StopReason};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// Errors from the ACP server.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    /// An I/O error occurred.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// A (de)serialisation error occurred.
    #[error("serde error: {0}")]
    Serde(#[from] serde_json::Error),
}

/// Convenience result alias.
pub type Result<T> = std::result::Result<T, AcpError>;

#[derive(Debug, Deserialize, Clone)]
struct Request {
    #[serde(default)]
    id: Value,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Debug, Serialize)]
struct ResponseOut {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorObj>,
}

#[derive(Debug, Serialize)]
struct ErrorObj {
    code: i64,
    message: String,
}

/// Translate a client request into zero or more [`Event`]s.
///
/// This is the seam where JSON-RPC intent becomes engine protocol.
fn op_to_events(op: &Op) -> Vec<Event> {
    match op {
        Op::SendUserMessage { text } => vec![
            Event::TextDelta {
                text: format!("received: {text}"),
            },
            Event::TurnComplete {
                stop: StopReason::EndTurn,
            },
        ],
        Op::Cancel => vec![Event::TurnComplete {
            stop: StopReason::Cancelled,
        }],
        Op::Approve { .. }
        | Op::ApproveAlways { .. }
        | Op::SetApiKey { .. }
        | Op::StartBrowserLogin { .. }
        | Op::SetModel { .. }
        | Op::SetMode { .. }
        | Op::CompactContext
        | Op::ForkSession { .. }
        | Op::CheckoutBranch { .. }
        | Op::WakeJob { .. }
        | Op::KillJob { .. }
        | Op::RefreshModels
        | Op::ProbeModel { .. } => Vec::new(),
    }
}

fn request_to_op(req: &Request) -> Option<Op> {
    let params = req.params.clone().unwrap_or(Value::Null);
    match req.method.as_str() {
        "session/prompt" => {
            let text = params
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(Op::SendUserMessage { text })
        }
        "session/cancel" => Some(Op::Cancel),
        _ => None,
    }
}

async fn write_json<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) -> Result<()> {
    let s = serde_json::to_string(v)?;
    w.write_all(s.as_bytes()).await?;
    w.write_all(b"\n").await?;
    w.flush().await?;
    Ok(())
}

/// Serve ACP requests from `reader`, writing responses and `session/update`
/// notifications to `writer`. Returns when the peer closes the connection.
pub async fn serve<R, W>(reader: R, writer: W) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(reader);
    let mut writer = writer;
    let mut next_session: u64 = 0;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Request = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let id = req.id.clone();

        match req.method.as_str() {
            "session/new" => {
                next_session += 1;
                let session_id = format!("s{next_session}");
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: Some(json!({ "sessionId": session_id })),
                        error: None,
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
            "session/prompt" => {
                let session_id = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("sessionId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("s0")
                    .to_string();
                let op = request_to_op(&req);
                if let Some(op) = op {
                    for event in op_to_events(&op) {
                        let note = json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": { "sessionId": session_id, "update": event }
                        });
                        write_json(&mut writer, &note).await?;
                    }
                }
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: Some(json!({ "stopReason": "end_turn" })),
                        error: None,
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
            "ping" => {
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: Some(json!({})),
                        error: None,
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
            other => {
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: None,
                        error: Some(ErrorObj {
                            code: -32601,
                            message: format!("method not found: {other}"),
                        }),
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
        }
    }
    Ok(())
}

/// Serve ACP requests against a live engine (`Op` sender + `Event` broadcast
/// receiver). Each `session/prompt` forwards `Op::SendUserMessage` to the
/// engine and streams every resulting [`Event`] as a `session/update`
/// notification until [`Event::TurnComplete`] arrives.
pub async fn serve_with_engine<R, W>(
    reader: R,
    writer: W,
    ops: tokio::sync::mpsc::Sender<Op>,
    mut events: tokio::sync::broadcast::Receiver<Event>,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(reader);
    let mut writer = writer;
    let mut next_session: u64 = 0;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Request = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let id = req.id.clone();

        match req.method.as_str() {
            "session/new" => {
                next_session += 1;
                let session_id = format!("s{next_session}");
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: Some(json!({ "sessionId": session_id })),
                        error: None,
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
            "session/prompt" => {
                let session_id = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("sessionId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("s0")
                    .to_string();
                let mut stop_reason = "end_turn";
                if let Some(op) = request_to_op(&req) {
                    if ops.send(op).await.is_ok() {
                        while let Ok(event) = events.recv().await {
                            let done = match &event {
                                Event::TurnComplete { stop } => {
                                    stop_reason = match stop {
                                        StopReason::EndTurn => "end_turn",
                                        StopReason::MaxIterations => "max_turn_requests",
                                        StopReason::Cancelled => "cancelled",
                                        StopReason::Error(_) => "error",
                                    };
                                    true
                                }
                                _ => false,
                            };
                            let note = json!({
                                "jsonrpc": "2.0",
                                "method": "session/update",
                                "params": { "sessionId": session_id, "update": event }
                            });
                            write_json(&mut writer, &note).await?;
                            if done {
                                break;
                            }
                        }
                    }
                }
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: Some(json!({ "stopReason": stop_reason })),
                        error: None,
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
            "session/cancel" => {
                let _ = ops.send(Op::Cancel).await;
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: Some(json!({})),
                        error: None,
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
            "ping" => {
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: Some(json!({})),
                        error: None,
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
            other => {
                if !id.is_null() {
                    let resp = ResponseOut {
                        jsonrpc: "2.0",
                        id,
                        result: None,
                        error: Some(ErrorObj {
                            code: -32601,
                            message: format!("method not found: {other}"),
                        }),
                    };
                    write_json(&mut writer, &serde_json::to_value(&resp)?).await?;
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn write_line<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) {
        let s = serde_json::to_string(v).unwrap();
        w.write_all(s.as_bytes()).await.unwrap();
        w.write_all(b"\n").await.unwrap();
        w.flush().await.unwrap();
    }

    #[tokio::test]
    async fn session_new_and_prompt_streams_update() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_io);
        let (sr, sw) = tokio::io::split(server_io);
        let server = tokio::spawn(serve(sr, sw));

        let mut reader = BufReader::new(cr);
        let mut writer = cw;

        write_line(
            &mut writer,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "session/new", "params": { "cwd": "." } }),
        )
        .await;
        write_line(
            &mut writer,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "session/prompt", "params": { "sessionId": "s1", "prompt": "hello" } }),
        )
        .await;

        let mut got_response = false;
        let mut got_update = false;
        let mut update_text = String::new();
        let mut saw_start_browser_login = false;
        for _ in 0..10 {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.unwrap();
            if n == 0 {
                break;
            }
            let v: Value = serde_json::from_str(line.trim()).unwrap();
            if v.get("method").and_then(|m| m.as_str()) == Some("session/update") {
                got_update = true;
                if let Some(t) = v["params"]["update"]["text"].as_str() {
                    update_text = t.to_string();
                }
            }
            if v.get("id").is_some() && v.get("result").is_some() {
                got_response = true;
            }
            if got_response && got_update {
                break;
            }
        }

        assert!(got_response, "expected a JSON-RPC response");
        assert!(got_update, "expected a session/update notification");
        assert!(
            update_text.contains("hello"),
            "update text was {update_text:?}"
        );

        drop(reader);
        drop(writer);
        server.await.expect("server task").expect("serve ok");
    }

    #[tokio::test]
    async fn unknown_method_returns_error() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_io);
        let (sr, sw) = tokio::io::split(server_io);
        let server = tokio::spawn(serve(sr, sw));

        let (mut reader, mut writer) = (BufReader::new(cr), cw);
        write_line(
            &mut writer,
            &json!({ "jsonrpc": "2.0", "id": 7, "method": "bogus/method" }),
        )
        .await;

        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let v: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["error"]["code"], json!(-32601));

        drop(reader);
        drop(writer);
        server.await.expect("server task").expect("serve ok");
    }
}
