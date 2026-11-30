//! The `web_search` tool: Exa web search with query-relevant highlights.
//!
//! Exa publishes official SDKs for Python and JavaScript only, so this tool
//! calls the same `/search` endpoint those SDKs wrap, using the workspace's
//! `reqwest` client.
//!
//! The key is resolved on every call through a [`KeySource`]. The CLI points
//! that source at the vault entry the TUI's `/connect` flow writes, falling
//! back to `EXA_API_KEY`: a key pasted into the UI therefore works without a
//! restart, and the secret never has to be captured in a tool instance.

use std::sync::Arc;

use kaval_protocol::{ResKey, ToolSpec};
use serde_json::{json, Value};

use crate::{BoxFuture, CancellationToken, Tool, ToolCx, ToolOut};

/// Default Exa API origin.
const DEFAULT_BASE_URL: &str = "https://api.exa.ai";
/// Environment variable holding the Exa API key.
pub const API_KEY_ENV: &str = "EXA_API_KEY";
const DEFAULT_MAX_RESULTS: u64 = 5;
const MAX_RESULTS_CAP: u64 = 10;
const MAX_HIGHLIGHTS: usize = 3;
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Resolves the Exa API key at call time.
///
/// Returning `None` (or an empty string) means "no key configured"; the tool
/// then tells the user how to add one instead of sending an unauthenticated
/// request.
pub type KeySource = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Searches the web with Exa and returns pages plus highlights.
pub struct WebSearchTool {
    base_url: String,
    key_source: KeySource,
    client: reqwest::Client,
}

impl WebSearchTool {
    /// Create the tool pointed at the public Exa API, keyed by `EXA_API_KEY`.
    pub fn new() -> Self {
        Self::with_base_url(DEFAULT_BASE_URL)
    }

    /// Create the tool against an explicit API origin.
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self::with_base_url_and_key(base_url, Arc::new(env_key))
    }

    fn with_base_url_and_key(base_url: impl Into<String>, key_source: KeySource) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            key_source,
            client: reqwest::Client::new(),
        }
    }

    /// Resolve the key through `source` on every call (vault, env, tests).
    pub fn with_key_source<F>(mut self, source: F) -> Self
    where
        F: Fn() -> Option<String> + Send + Sync + 'static,
    {
        self.key_source = Arc::new(source);
        self
    }

    /// Use an explicit key instead of the environment/vault source.
    pub fn with_api_key(self, api_key: impl Into<String>) -> Self {
        let key = api_key.into();
        self.with_key_source(move || Some(key.clone()))
    }

    fn api_key(&self) -> Option<String> {
        let key = (self.key_source)()?;
        let key = key.trim();
        (!key.is_empty()).then(|| key.to_string())
    }
}

impl Default for WebSearchTool {
    fn default() -> Self {
        Self::new()
    }
}

/// The environment fallback used when no vault-backed source is installed.
fn env_key() -> Option<String> {
    std::env::var(API_KEY_ENV).ok()
}

impl Tool for WebSearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "web_search".into(),
            description: "Search the web with Exa and return relevant pages with highlights."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What to search for." },
                    "num_results": { "type": "integer", "description": "Number of pages to return (1-10, default 5)." }
                },
                "required": ["query"]
            }),
            read_only: true,
            concurrency_safe: true,
            idempotent: true,
        }
    }

    fn keys(&self, _args: &Value) -> Vec<ResKey> {
        // Network-only: no local resource for the scheduler to lock.
        Vec::new()
    }

    fn run<'a>(
        &'a self,
        args: Value,
        _cx: &'a ToolCx,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ToolOut> {
        Box::pin(async move {
            let query = match args.get("query").and_then(Value::as_str) {
                Some(q) if !q.trim().is_empty() => q.to_string(),
                _ => return ToolOut::err("missing 'query' string argument"),
            };
            let num_results = args
                .get("num_results")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_MAX_RESULTS)
                .clamp(1, MAX_RESULTS_CAP);

            let api_key = match self.api_key() {
                Some(key) => key,
                None => {
                    return ToolOut::err(format!(
                        "no Exa API key: open /connect and pick Exa, or set {API_KEY_ENV}"
                    ))
                }
            };

            let body = json!({
                "query": query,
                "type": "auto",
                "numResults": num_results,
                "contents": { "highlights": true }
            });

            let request = self
                .client
                .post(format!("{}/search", self.base_url))
                .timeout(REQUEST_TIMEOUT)
                .bearer_auth(api_key)
                .json(&body)
                .send();

            let response = tokio::select! {
                _ = cancel.cancelled() => return ToolOut::err("web_search cancelled"),
                r = request => match r {
                    Ok(r) => r,
                    Err(e) => return ToolOut::err(format!("exa request failed: {e}")),
                },
            };

            let status = response.status();
            let text = match response.text().await {
                Ok(t) => t,
                Err(e) => return ToolOut::err(format!("exa response failed: {e}")),
            };
            if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN
            {
                return ToolOut::err(format!(
                    "exa rejected the API key ({status}): open /connect and re-enter the Exa key"
                ));
            }
            if !status.is_success() {
                return ToolOut::err(format!(
                    "exa returned {status}: {}",
                    text.chars().take(500).collect::<String>()
                ));
            }

            let parsed: Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => return ToolOut::err(format!("invalid exa response: {e}")),
            };
            let results = match parsed.get("results").and_then(Value::as_array) {
                Some(r) => r,
                None => return ToolOut::err("exa response had no 'results' array"),
            };

            ToolOut::ok(format_results(&query, results))
        })
    }
}

/// Render Exa results as compact text for the model.
fn format_results(query: &str, results: &[Value]) -> String {
    if results.is_empty() {
        return format!("No results for \"{query}\".");
    }
    let mut out = String::new();
    for (i, result) in results.iter().enumerate() {
        let title = result
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("(untitled)");
        let url = result.get("url").and_then(Value::as_str).unwrap_or("");
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("{}. {title}\n{url}\n", i + 1));
        if let Some(highlights) = result.get("highlights").and_then(Value::as_array) {
            for hl in highlights
                .iter()
                .filter_map(Value::as_str)
                .take(MAX_HIGHLIGHTS)
            {
                out.push_str(&format!("  - {hl}\n"));
            }
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_results_with_highlights() {
        let results = vec![json!({
            "title": "Exa docs",
            "url": "https://exa.ai/docs",
            "highlights": ["search the web", "highlights keep evidence"]
        })];
        let text = format_results("exa", &results);
        assert!(text.contains("1. Exa docs"));
        assert!(text.contains("https://exa.ai/docs"));
        assert!(text.contains("- search the web"));
        assert!(text.contains("- highlights keep evidence"));
    }

    #[test]
    fn formats_empty_results() {
        assert_eq!(format_results("nothing here", &[]), "No results for \"nothing here\".");
    }

    #[tokio::test]
    async fn missing_key_is_reported() {
        let tool = WebSearchTool::with_base_url("http://127.0.0.1:9").with_api_key("  ");
        let out = tool
            .run(json!({ "query": "kaval" }), &ToolCx::new(), CancellationToken::new())
            .await;
        let err = out.error.unwrap_or_default();
        assert!(err.contains(API_KEY_ENV), "error was {err:?}");
        assert!(err.contains("/connect"), "the error must say how to fix it: {err:?}");
    }

    #[tokio::test]
    async fn the_key_is_read_per_call() {
        // The resolver runs on every call, so a key added while the session is
        // running is used by the next search without rebuilding the tool.
        let key = Arc::new(std::sync::Mutex::new(None::<String>));
        let source = key.clone();
        let tool = WebSearchTool::with_base_url("http://127.0.0.1:9")
            .with_key_source(move || source.lock().unwrap().clone());
        let first = tool
            .run(json!({ "query": "kaval" }), &ToolCx::new(), CancellationToken::new())
            .await;
        assert!(first.error.unwrap_or_default().contains(API_KEY_ENV));

        *key.lock().unwrap() = Some("test-key".to_string());
        let second = tool
            .run(json!({ "query": "kaval" }), &ToolCx::new(), CancellationToken::new())
            .await;
        // The connection now fails at the socket, not at the missing key.
        let err = second.error.unwrap_or_default();
        assert!(!err.contains(API_KEY_ENV), "the stored key must be used: {err:?}");
    }

    #[tokio::test]
    async fn sends_search_request_and_formats_response() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = r#"{"results":[{"title":"Kaval","url":"https://example.com/kaval","highlights":["web search result"]}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
            request
        });

        let tool = WebSearchTool::with_base_url(format!("http://{addr}")).with_api_key("test-key");
        let out = tool
            .run(
                json!({ "query": "kaval agent", "num_results": 3 }),
                &ToolCx::new(),
                CancellationToken::new(),
            )
            .await;
        assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
        assert!(out.output.contains("Kaval"));
        assert!(out.output.contains("https://example.com/kaval"));
        assert!(out.output.contains("- web search result"));

        let request = server.join().unwrap();
        assert!(request.starts_with("POST /search "), "request was {request}");
        assert!(request.contains("authorization: Bearer test-key"));
        assert!(
            request.contains("\"contents\":{\"highlights\":true}")
                || request.contains("\"contents\": {\"highlights\": true}")
        );
        assert!(
            request.contains("\"numResults\":3") || request.contains("\"numResults\": 3")
        );
        assert!(request.contains("kaval agent"));
    }

    /// Live check against Exa; run with `cargo test -p kaval-tools -- --ignored live_search`.
    #[tokio::test]
    #[ignore = "requires EXA_API_KEY and network"]
    async fn live_search() {
        let out = WebSearchTool::new()
            .run(
                json!({ "query": "official Exa search API" }),
                &ToolCx::new(),
                CancellationToken::new(),
            )
            .await;
        assert!(out.error.is_none(), "exa error: {:?}", out.error);
        assert!(!out.output.trim().is_empty());
        eprintln!("{}", out.output);
    }

    #[test]
    fn spec_is_a_read_only_search() {
        let spec = WebSearchTool::new().spec();
        assert_eq!(spec.name, "web_search");
        assert!(spec.read_only);
        assert!(spec.concurrency_safe);
    }
}
