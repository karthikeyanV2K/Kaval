//! Retry classification and failover across an ordered list of providers.

use std::sync::Arc;
use std::time::Duration;

use crate::error::{ProviderError, Result};
use crate::provider::{EventStream, Provider};
use crate::types::{ChatRequest, ChatResponse};

/// How an error should be treated by the retry loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// Transient; safe to retry, possibly on another provider.
    Retryable,
    /// Permanent for this request; do not retry.
    Terminal,
    /// The request/prompt is too large for this provider; fail fast.
    TooLarge,
}

/// Backoff and retry configuration.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    /// Maximum retries per provider before moving on.
    pub max_retries: u32,
    /// Base delay; doubled on each retry.
    pub base_delay: Duration,
    /// Upper bound on any single backoff.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 2,
            base_delay: Duration::from_millis(200),
            max_delay: Duration::from_secs(4),
        }
    }
}

impl RetryPolicy {
    /// Classify `err` to decide whether it is worth retrying.
    pub fn classify(&self, err: &ProviderError) -> ErrorClass {
        match err {
            ProviderError::Api { status, .. } => match *status {
                408 | 409 | 425 | 429 | 500 | 502 | 503 | 504 => ErrorClass::Retryable,
                413 => ErrorClass::TooLarge,
                _ => ErrorClass::Terminal,
            },
            ProviderError::Http(_) => ErrorClass::Retryable,
            ProviderError::Stream(_) => ErrorClass::Retryable,
            ProviderError::Json(_) => ErrorClass::Terminal,
            ProviderError::Unsupported(_) => ErrorClass::Terminal,
        }
    }

    /// Exponential backoff for a zero-based `attempt`, capped at `max_delay`.
    pub fn backoff(&self, attempt: u32) -> Duration {
        let factor = 2u32.saturating_pow(attempt);
        self.base_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }
}

/// Try each provider in order, retrying retryable failures per the policy.
///
/// Returns the first successful [`ChatResponse`]. Terminal and too-large
/// errors abort immediately; if every provider is exhausted an
/// [`ProviderError::Unsupported`] is returned.
pub async fn failover(
    providers: &[Arc<dyn Provider>],
    req: &ChatRequest,
    policy: &RetryPolicy,
) -> Result<ChatResponse> {
    let mut last_err = None;
    for provider in providers {
        let mut attempt = 0u32;
        loop {
            match provider.complete(req).await {
                Ok(response) => return Ok(response),
                Err(err) => match policy.classify(&err) {
                    ErrorClass::Terminal | ErrorClass::TooLarge => return Err(err),
                    ErrorClass::Retryable => {
                        if attempt >= policy.max_retries {
                            last_err = Some(err);
                            break;
                        }
                        let delay = policy.backoff(attempt);
                        attempt += 1;
                        tokio::time::sleep(delay).await;
                    }
                },
            }
        }
    }
    Err(last_err.unwrap_or_else(|| ProviderError::Unsupported("all providers failed".into())))
}

/// Try each provider's [`Provider::stream`] in order, retrying retryable
/// failures per `policy` with exponential backoff before falling over.
///
/// `Terminal` and `TooLarge` errors skip retrying the failing provider and move
/// straight to the next provider in the chain (returning the error if none
/// remain). `on_failover` is called whenever execution moves to a subsequent
/// provider: `(failed_id, error, next_id)`.
pub async fn failover_stream<F>(
    providers: &[Arc<dyn Provider>],
    req: &ChatRequest,
    policy: &RetryPolicy,
    mut on_failover: F,
) -> Result<EventStream>
where
    F: FnMut(&str, &ProviderError, &str) + Send,
{
    let mut last_err = None;
    for (i, provider) in providers.iter().enumerate() {
        let mut attempt = 0u32;
        loop {
            match provider.stream(req).await {
                Ok(stream) => return Ok(stream),
                Err(err) => {
                    let retry = matches!(policy.classify(&err), ErrorClass::Retryable)
                        && attempt < policy.max_retries;
                    if retry {
                        let delay = policy.backoff(attempt);
                        attempt += 1;
                        tokio::time::sleep(delay).await;
                    } else {
                        if let Some(next) = providers.get(i + 1) {
                            on_failover(provider.id(), &err, next.id());
                        }
                        last_err = Some(err);
                        break;
                    }
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| ProviderError::Unsupported("all providers failed".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_status_codes() {
        let policy = RetryPolicy::default();
        let api = |status: u16| ProviderError::Api {
            provider: "x".into(),
            status,
            body: String::new(),
        };
        assert_eq!(policy.classify(&api(429)), ErrorClass::Retryable);
        assert_eq!(policy.classify(&api(503)), ErrorClass::Retryable);
        assert_eq!(policy.classify(&api(413)), ErrorClass::TooLarge);
        assert_eq!(policy.classify(&api(400)), ErrorClass::Terminal);
        assert_eq!(policy.classify(&api(401)), ErrorClass::Terminal);
    }

    #[test]
    fn backoff_is_capped() {
        let policy = RetryPolicy {
            max_retries: 5,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_millis(250),
        };
        assert_eq!(policy.backoff(0), Duration::from_millis(100));
        assert_eq!(policy.backoff(1), Duration::from_millis(200));
        assert_eq!(policy.backoff(2), Duration::from_millis(250));
        assert_eq!(policy.backoff(9), Duration::from_millis(250));
    }

    struct FlakyStreamProvider {
        id: &'static str,
        failures_left: std::sync::atomic::AtomicUsize,
        status: u16,
    }

    #[async_trait::async_trait]
    impl Provider for FlakyStreamProvider {
        fn id(&self) -> &str {
            self.id
        }

        async fn complete(&self, _req: &ChatRequest) -> Result<ChatResponse> {
            unreachable!()
        }

        async fn stream(&self, _req: &ChatRequest) -> Result<EventStream> {
            if self.failures_left.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                self.failures_left.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                return Err(ProviderError::Api {
                    provider: self.id.into(),
                    status: self.status,
                    body: "rate limited".into(),
                });
            }
            Ok(Box::pin(futures::stream::iter(vec![Ok(
                crate::types::StreamEvent::TextDelta("ok".into()),
            )])))
        }
    }

    #[tokio::test]
    async fn failover_stream_retries_429_then_succeeds() {
        use futures::StreamExt;
        let primary: Arc<dyn Provider> = Arc::new(FlakyStreamProvider {
            id: "primary",
            failures_left: std::sync::atomic::AtomicUsize::new(2),
            status: 429,
        });
        let policy = RetryPolicy {
            max_retries: 2,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
        };
        let req = ChatRequest::new("m");
        let mut notices = Vec::new();
        let mut stream = failover_stream(&[primary], &req, &policy, |a, _, b| {
            notices.push((a.to_string(), b.to_string()));
        })
        .await
        .expect("should succeed after 2 retries");
        assert!(notices.is_empty());
        let first = stream.next().await.unwrap().unwrap();
        assert!(matches!(first, crate::types::StreamEvent::TextDelta(t) if t == "ok"));
    }

    #[tokio::test]
    async fn failover_stream_falls_over_when_retries_exhausted() {
        use futures::StreamExt;
        let primary: Arc<dyn Provider> = Arc::new(FlakyStreamProvider {
            id: "primary",
            failures_left: std::sync::atomic::AtomicUsize::new(5),
            status: 429,
        });
        let backup: Arc<dyn Provider> = Arc::new(FlakyStreamProvider {
            id: "backup",
            failures_left: std::sync::atomic::AtomicUsize::new(0),
            status: 200,
        });
        let policy = RetryPolicy {
            max_retries: 1,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
        };
        let req = ChatRequest::new("m");
        let mut notices = Vec::new();
        let mut stream = failover_stream(&[primary, backup], &req, &policy, |a, _, b| {
            notices.push((a.to_string(), b.to_string()));
        })
        .await
        .expect("backup should succeed");
        assert_eq!(notices, vec![("primary".to_string(), "backup".to_string())]);
        let first = stream.next().await.unwrap().unwrap();
        assert!(matches!(first, crate::types::StreamEvent::TextDelta(t) if t == "ok"));
    }
}
