//! Hermetic integration tests: an in-process TCP stub stands in for a remote
//! provider so the adapters can be exercised without any network access.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kaval_providers::adapters::OpenAiChat;
use kaval_providers::{
    failover, Capabilities, ChatRequest, Message, ModelInfo, Provider, ProviderError, ProviderKind,
    RetryPolicy,
};
use async_trait::async_trait;
use futures::Stream;
use std::pin::Pin;

/// Serve exactly one HTTP request with `body`, returning the bound port.
fn spawn_stub(body: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    port
}

const CHAT_BODY: &str = r#"{"id":"cmpl-1","object":"chat.completion","model":"stub","choices":[{"index":0,"message":{"role":"assistant","content":"hello from stub"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":3,"total_tokens":5}}"#;

#[tokio::test]
async fn openai_chat_complete_against_stub() {
    let port = spawn_stub(CHAT_BODY);
    let provider = OpenAiChat::unauthenticated().with_base_url(format!("http://127.0.0.1:{port}/v1"));

    let req = ChatRequest::new("stub").with_message(Message::user("hi"));
    let response = provider.complete(&req).await.expect("complete");

    assert_eq!(response.message.content, "hello from stub");
    assert_eq!(response.finish_reason.as_deref(), Some("stop"));
    let usage = response.usage.expect("usage");
    assert_eq!(usage.total, 5);
    assert_eq!(usage.prompt, 2);
    assert_eq!(usage.completion, 3);
}

#[test]
fn fallback_registry_is_nonempty() {
    for kind in [
        ProviderKind::OpenAi,
        ProviderKind::Anthropic,
        ProviderKind::Gemini,
        ProviderKind::Ollama,
        ProviderKind::OpenRouter,
        ProviderKind::OpenCode,
    ] {
        let models: Vec<ModelInfo> = kaval_providers::models::fallback(kind);
        assert!(!models.is_empty(), "fallback for {kind:?} is empty");
        assert!(models.iter().all(|m| m.provider == kind.name()));
        assert!(models.iter().all(|m| !m.id.is_empty()));
    }
}

struct FlakyProvider {
    calls: Arc<AtomicU32>,
    fail_times: u32,
}

#[async_trait]
impl Provider for FlakyProvider {
    fn id(&self) -> &str {
        "flaky"
    }

    async fn complete(&self, _req: &ChatRequest) -> kaval_providers::Result<kaval_providers::ChatResponse> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if n < self.fail_times {
            return Err(ProviderError::Api {
                provider: "flaky".into(),
                status: 503,
                body: "try later".into(),
            });
        }
        Ok(kaval_providers::ChatResponse {
            message: Message::assistant("ok"),
            finish_reason: Some("stop".into()),
            usage: None,
        })
    }

    async fn stream(
        &self,
        _req: &ChatRequest,
    ) -> kaval_providers::Result<Pin<Box<dyn Stream<Item = kaval_providers::Result<kaval_providers::StreamEvent>> + Send>>>
    {
        Err(ProviderError::Unsupported("no stream".into()))
    }
}

#[tokio::test]
async fn failover_retries_then_succeeds() {
    let provider: Arc<dyn Provider> = Arc::new(FlakyProvider {
        calls: Arc::new(AtomicU32::new(0)),
        fail_times: 1,
    });
    let policy = RetryPolicy {
        max_retries: 3,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(5),
    };
    let req = ChatRequest::new("stub");
    let response = failover(&[provider], &req, &policy)
        .await
        .expect("failover should succeed");
    assert_eq!(response.message.content, "ok");
}

#[tokio::test]
async fn failover_terminal_error_aborts() {
    struct BadProvider;
    #[async_trait]
    impl Provider for BadProvider {
        fn id(&self) -> &str {
            "bad"
        }
        async fn complete(
            &self,
            _req: &ChatRequest,
        ) -> kaval_providers::Result<kaval_providers::ChatResponse> {
            Err(ProviderError::Api {
                provider: "bad".into(),
                status: 400,
                body: "nope".into(),
            })
        }
        async fn stream(
            &self,
            _req: &ChatRequest,
        ) -> kaval_providers::Result<
            Pin<Box<dyn Stream<Item = kaval_providers::Result<kaval_providers::StreamEvent>> + Send>>,
        > {
            Err(ProviderError::Unsupported("no stream".into()))
        }
    }

    let provider: Arc<dyn Provider> = Arc::new(BadProvider);
    let policy = RetryPolicy::default();
    let req = ChatRequest::new("stub");
    let err = failover(&[provider], &req, &policy).await.unwrap_err();
    assert_eq!(err.status(), Some(400));
}

// Silence unused-import warning for Capabilities in case of future edits.
#[allow(dead_code)]
fn _capabilities_marker() -> Capabilities {
    Capabilities::default()
}
