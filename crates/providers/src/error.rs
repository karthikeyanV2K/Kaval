//! Error type shared by every provider adapter and helper.

use thiserror::Error;

/// Result alias used throughout this crate.
pub type Result<T> = std::result::Result<T, ProviderError>;

/// Errors produced while talking to a provider or normalising its output.
#[derive(Debug, Error)]
pub enum ProviderError {
    /// The underlying HTTP request failed (DNS, TLS, connection, timeout).
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    /// A payload could not be (de)serialised.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// The provider answered with a non-success HTTP status.
    #[error("provider `{provider}` returned status {status}: {body}")]
    Api {
        /// Provider identifier, e.g. `"openai"`.
        provider: String,
        /// HTTP status code.
        status: u16,
        /// Raw response body (truncated by the adapter).
        body: String,
    },

    /// A streaming response could not be decoded.
    #[error("stream error: {0}")]
    Stream(String),

    /// The request or response used a feature this adapter does not support.
    #[error("unsupported: {0}")]
    Unsupported(String),
}

impl ProviderError {
    /// The provider identifier attached to an [`ProviderError::Api`], if any.
    pub fn provider(&self) -> Option<&str> {
        match self {
            ProviderError::Api { provider, .. } => Some(provider),
            _ => None,
        }
    }

    /// The HTTP status attached to an [`ProviderError::Api`], if any.
    pub fn status(&self) -> Option<u16> {
        match self {
            ProviderError::Api { status, .. } => Some(*status),
            _ => None,
        }
    }
}
