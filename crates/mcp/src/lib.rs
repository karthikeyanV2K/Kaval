//! AFOT MCP: a minimal Model Context Protocol client and server over stdio.
//!
//! Framing is line-delimited JSON-RPC 2.0 (one JSON object per line). The
//! [`McpClient`] spawns a child process and drives it; [`McpConnection`] is the
//! transport-agnostic core (usable over any reader/writer pair, e.g. an
//! in-process duplex). [`serve_tool`] exposes a single [`kaval_tools::Tool`] as
//! an MCP server so a client can list and call it.

use std::sync::Arc;

use kaval_protocol::ToolSpec;
use kaval_tools::{CancellationToken, Tool, ToolCx};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use std::process::Stdio;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// Errors from MCP transport and JSON-RPC handling.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// The server returned a JSON-RPC error object.
    #[error("jsonrpc error {code}: {message}")]
    Rpc {
        /// Numeric error code.
        code: i64,
        /// Human-readable message.
        message: String,
    },
    /// An I/O error occurred.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// A (de)serialisation error occurred.
    #[error("serde error: {0}")]
    Serde(#[from] serde_json::Error),
    /// The child process could not be spawned or was missing a pipe.
    #[error("child process error: {0}")]
    Child(String),
}

/// Convenience result alias.
pub type Result<T> = std::result::Result<T, McpError>;

#[derive(Debug, Deserialize, Clone)]
struct Request {
    #[serde(default)]
    id: Value,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct Response {
    id: Value,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<RpcErrorObj>,
}

#[derive(Debug, Deserialize)]
struct RpcErrorObj {
    code: i64,
    message: String,
}

#[derive(Debug, Serialize)]
struct ResponseOut {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcErrorObjOut>,
}

#[derive(Debug, Serialize)]
struct RpcErrorObjOut {
    code: i64,
    message: String,
}

/// A transport-agnostic MCP client speaking JSON-RPC 2.0 over a reader/writer.
pub struct McpConnection<R, W> {
    reader: BufReader<R>,
    writer: W,
    next_id: u64,
}

impl<R, W> McpConnection<R, W>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    /// Wrap a reader/writer pair (for example the two halves of a duplex).
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 1,
        }
    }

    async fn request(&mut self, method: &str, params: Option<Value>) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let line = serde_json::to_string(&req)?;
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.write_all(b"\n").await?;
        self.writer.flush().await?;

        loop {
            let mut buf = String::new();
            let n = self.reader.read_line(&mut buf).await?;
            if n == 0 {
                return Err(McpError::Child("connection closed by peer".into()));
            }
            let trimmed = buf.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp: Response = serde_json::from_str(trimmed)?;
            if resp.id != json!(id) {
                continue;
            }
            if let Some(err) = resp.error {
                return Err(McpError::Rpc {
                    code: err.code,
                    message: err.message,
                });
            }
            return Ok(resp.result.unwrap_or(Value::Null));
        }
    }

    /// List the tools the server exposes.
    ///
    /// Accepts both standard MCP `inputSchema` and legacy `ToolSpec.schema`.
    pub async fn list_tools(&mut self) -> Result<Vec<ToolSpec>> {
        let v = self.request("tools/list", None).await?;
        let arr = v
            .get("tools")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default();
        arr.into_iter()
            .map(|mut t| {
                if let Some(obj) = t.as_object_mut() {
                    if !obj.contains_key("schema") {
                        let input_schema = obj
                            .remove("inputSchema")
                            .unwrap_or_else(|| json!({ "type": "object" }));
                        obj.insert("schema".into(), input_schema);
                    }
                    obj.entry("read_only").or_insert(json!(false));
                    obj.entry("concurrency_safe").or_insert(json!(false));
                    obj.entry("idempotent").or_insert(json!(false));
                }
                serde_json::from_value(t).map_err(McpError::from)
            })
            .collect()
    }

    /// Call a tool by name with JSON arguments.
    pub async fn call_tool(&mut self, name: &str, args: Value) -> Result<Value> {
        self.request("tools/call", Some(json!({ "name": name, "arguments": args })))
            .await
    }

    /// List the resources the server exposes.
    pub async fn list_resources(&mut self) -> Result<Vec<Value>> {
        let v = self.request("resources/list", None).await?;
        Ok(v.get("resources")
            .and_then(|r| r.as_array())
            .cloned()
            .unwrap_or_default())
    }
}

/// An MCP client that owns a spawned child process.
pub struct McpClient {
    conn: McpConnection<BufReader<ChildStdout>, ChildStdin>,
    child: Child,
}

impl McpClient {
    /// Spawn `program` with no arguments as an MCP server.
    pub async fn spawn(program: &str) -> Result<Self> {
        Self::spawn_args(program, Vec::new()).await
    }

    /// Spawn `program` with `args` as an MCP server.
    pub async fn spawn_args(program: &str, args: Vec<String>) -> Result<Self> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| McpError::Child(e.to_string()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| McpError::Child("missing stdin pipe".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| McpError::Child("missing stdout pipe".into()))?;
        Ok(Self {
            conn: McpConnection::new(BufReader::new(stdout), stdin),
            child,
        })
    }

    /// List the tools the server exposes.
    pub async fn list_tools(&mut self) -> Result<Vec<ToolSpec>> {
        self.conn.list_tools().await
    }

    /// Call a tool by name with JSON arguments.
    pub async fn call_tool(&mut self, name: &str, args: Value) -> Result<Value> {
        self.conn.call_tool(name, args).await
    }

    /// List the resources the server exposes.
    pub async fn list_resources(&mut self) -> Result<Vec<Value>> {
        self.conn.list_resources().await
    }

    /// Terminate the child process, consuming the client.
    pub async fn shutdown(mut self) -> Result<()> {
        let _ = self.child.kill().await;
        Ok(())
    }
}

async fn dispatch_many(tools: &[Arc<dyn Tool>], req: &Request) -> std::result::Result<Value, RpcErrorObjOut> {
    match req.method.as_str() {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "kaval-mcp", "version": env!("CARGO_PKG_VERSION") }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let specs: Vec<Value> = tools
                .iter()
                .map(|t| {
                    let s = t.spec();
                    json!({
                        "name": s.name,
                        "description": s.description,
                        "inputSchema": s.schema,
                    })
                })
                .collect();
            Ok(json!({ "tools": specs }))
        }
        "tools/call" => {
            let params = req.params.clone().unwrap_or(Value::Null);
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let tool = tools
                .iter()
                .find(|t| t.spec().name == name)
                .or_else(|| (tools.len() == 1 && name.is_empty()).then(|| &tools[0]))
                .ok_or_else(|| RpcErrorObjOut {
                    code: -32602,
                    message: format!("unknown tool: {name}"),
                })?;
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let cx = ToolCx::new();
            let out = tool.run(args, &cx, CancellationToken::new()).await;
            let is_error = out.error.is_some();
            let text = out.error.unwrap_or(out.output);
            Ok(json!({
                "content": [ { "type": "text", "text": text } ],
                "isError": is_error
            }))
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        other => Err(RpcErrorObjOut {
            code: -32601,
            message: format!("method not found: {other}"),
        }),
    }
}

/// Serve a single [`Tool`] as an MCP server over `reader`/`writer`.
///
/// Returns when the peer closes the connection.
pub async fn serve_tool<R, W>(tool: Arc<dyn Tool>, reader: R, writer: W) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    serve_tools(vec![tool], reader, writer).await
}

/// Serve multiple [`Tool`]s as an MCP server over `reader`/`writer`.
///
/// Returns when the peer closes the connection.
pub async fn serve_tools<R, W>(tools: Vec<Arc<dyn Tool>>, reader: R, writer: W) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(reader);
    let mut writer = writer;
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
        let (result, error) = match dispatch_many(&tools, &req).await {
            Ok(v) => (Some(v), None),
            Err(e) => (None, Some(e)),
        };
        if id.is_null() {
            // A notification: no response is emitted.
            continue;
        }
        let resp = ResponseOut {
            jsonrpc: "2.0",
            id,
            result,
            error,
        };
        let s = serde_json::to_string(&resp)?;
        writer.write_all(s.as_bytes()).await?;
        writer.write_all(b"\n").await?;
        writer.flush().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaval_protocol::ResKey;
    use kaval_tools::{BoxFuture, ToolOut};
    use serde_json::json;

    struct EchoTool;

    impl Tool for EchoTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "echo".into(),
                description: "echo the arguments back".into(),
                schema: json!({ "type": "object" }),
                read_only: true,
                concurrency_safe: true,
                idempotent: true,
            }
        }
        fn keys(&self, _args: &Value) -> Vec<ResKey> {
            Vec::new()
        }
        fn run<'a>(
            &'a self,
            args: Value,
            _cx: &'a ToolCx,
            _cancel: CancellationToken,
        ) -> BoxFuture<'a, ToolOut> {
            Box::pin(async move { ToolOut::ok(args.to_string()) })
        }
    }

    #[tokio::test]
    async fn list_call_and_resources_over_duplex() {
        let tool: Arc<dyn Tool> = Arc::new(EchoTool);
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_io);
        let (sr, sw) = tokio::io::split(server_io);

        let server = tokio::spawn(serve_tool(tool, sr, sw));
        let mut client = McpConnection::new(cr, cw);

        let tools = client.list_tools().await.expect("list_tools");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");

        let res = client
            .call_tool("echo", json!({ "hi": 1 }))
            .await
            .expect("call_tool");
        let text = res["content"][0]["text"].as_str().expect("text");
        assert_eq!(text, r#"{"hi":1}"#);
        assert_eq!(res["isError"], json!(false));

        let resources = client.list_resources().await.expect("list_resources");
        assert!(resources.is_empty());

        drop(client);
        server.await.expect("server task").expect("serve ok");
    }

    #[tokio::test]
    async fn unknown_method_is_error() {
        let tool: Arc<dyn Tool> = Arc::new(EchoTool);
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (cr, cw) = tokio::io::split(client_io);
        let (sr, sw) = tokio::io::split(server_io);
        let server = tokio::spawn(serve_tool(tool, sr, sw));
        let mut client = McpConnection::new(cr, cw);

        let err = client.request("no/such/method", None).await.unwrap_err();
        assert!(matches!(err, McpError::Rpc { code: -32601, .. }));

        drop(client);
        server.await.expect("server task").expect("serve ok");
    }
}


