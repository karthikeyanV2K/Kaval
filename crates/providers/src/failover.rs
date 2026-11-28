//! Retry classification and failover across an ordered list of providers.

use std::sync::Arc;
use std::time::Duration;

use crate::error::{ProviderError, Result};
use crate::provider::Provider;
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
}
