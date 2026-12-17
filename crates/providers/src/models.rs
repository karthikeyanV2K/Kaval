//! Dynamic model discovery with a TTL cache and a bundled fallback registry.
//!
//! [`ModelLister`] queries each provider's list endpoint. Successful results
//! are cached for five minutes; on any failure the cached entry (if present)
//! or the hardcoded fallback registry is returned and marked stale so callers
//! can tell the data is not fresh.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::{ProviderError, Result};

/// How long a successful model-list fetch stays fresh.
pub const CACHE_TTL: Duration = Duration::from_secs(300);

/// Coarse price band for a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriceTier {
    /// Free / self-hosted.
    Free,
    /// Cheap tier.
    Low,
    /// Mid tier.
    Medium,
    /// Premium tier.
    High,
}

/// Capability flags advertised by a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Supports tool/function calling.
    pub tools: bool,
    /// Supports multiple tool calls in one turn.
    pub parallel_tool_calls: bool,
    /// Accepts image inputs.
    pub vision: bool,
    /// Emits reasoning / chain-of-thought.
    pub reasoning: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            tools: true,
            parallel_tool_calls: true,
            vision: false,
            reasoning: false,
        }
    }
}

impl Capabilities {
    /// Capabilities guessed from a model id when no probe data is available.
    pub fn infer(model: &str) -> Self {
        let lower = model.to_ascii_lowercase();
        Self {
            tools: true,
            parallel_tool_calls: true,
            vision: lower.contains("vision") || lower.contains("vl") || lower.contains("gpt-4o"),
            reasoning: lower.contains("reason")
                || lower.contains("think")
                || lower.contains("o1")
                || lower.contains("o3"),
        }
    }
}

/// A model advertised by a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// Provider-native model identifier.
    pub id: String,
    /// Provider name, e.g. `"openai"`.
    pub provider: String,
    /// Context window in tokens, if known.
    pub context_window: Option<u32>,
    /// Capability flags.
    pub capabilities: Capabilities,
    /// Coarse price band.
    pub price_tier: PriceTier,
}

impl ModelInfo {
    fn new(id: impl Into<String>, provider: impl Into<String>) -> Self {
        let id = id.into();
        let provider = provider.into();
        let capabilities = Capabilities::infer(&id);
        Self {
            id,
            provider,
            context_window: None,
            capabilities,
            price_tier: PriceTier::Medium,
        }
    }
}

/// The provider families the lister knows how to query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    /// OpenAI-compatible `/v1/models`.
    OpenAi,
    /// Groq's OpenAI-compatible `/openai/v1/models`.
    Groq,
    /// Anthropic `/v1/models`.
    Anthropic,
    /// Google Gemini `models.list`.
    Gemini,
    /// Ollama `/api/tags`.
    Ollama,
    /// OpenRouter `/models`.
    OpenRouter,
    /// OpenCode Console / Zen OpenAI-compatible `/models`.
    OpenCode,
}

impl ProviderKind {
    /// Stable provider name used in [`ModelInfo::provider`].
    pub fn name(self) -> &'static str {
        match self {
            ProviderKind::OpenAi => "openai",
            ProviderKind::Groq => "groq",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Gemini => "gemini",
            ProviderKind::Ollama => "ollama",
            ProviderKind::OpenRouter => "openrouter",
            ProviderKind::OpenCode => "opencode",
        }
    }

    fn default_base(self) -> &'static str {
        match self {
            ProviderKind::OpenAi => "https://api.openai.com/v1",
            ProviderKind::Groq => "https://api.groq.com/openai/v1",
            ProviderKind::Anthropic => "https://api.anthropic.com/v1",
            ProviderKind::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            ProviderKind::Ollama => "http://localhost:11434",
            ProviderKind::OpenRouter => "https://openrouter.ai/api/v1",
            ProviderKind::OpenCode => "https://opencode.ai/inference/openai/v1",
        }
    }
}

#[derive(Debug)]
struct CacheEntry {
    fetched_at: Instant,
    models: Vec<ModelInfo>,
}

/// Discovers models per provider, caching results with a TTL.
#[derive(Debug)]
pub struct ModelLister {
    client: reqwest::Client,
    cache: Mutex<HashMap<ProviderKind, CacheEntry>>,
    base_override: Option<String>,
    headers: Vec<(String, String)>,
}

impl Default for ModelLister {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelLister {
    /// Create a lister with a fresh HTTP client.
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
            cache: Mutex::new(HashMap::new()),
            base_override: None,
            headers: Vec::new(),
        }
    }

    /// Use `base_url` instead of each provider's built-in endpoint.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_override = Some(base_url.into().trim_end_matches('/').to_string());
        self
    }

    /// Add an extra request header (for example a workspace id).
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// List models for `kind`, using the cache when fresh.
    ///
    /// Returns `(models, fresh)` where `fresh` is `false` when the data came
    /// from a stale cache or the bundled fallback registry.
    pub async fn list(&self, kind: ProviderKind) -> (Vec<ModelInfo>, bool) {
        self.list_with_key(kind, "").await
    }

    /// List models for `kind`, authenticating with `api_key`.
    ///
    /// The model endpoints of the hosted providers need the account's key, so
    /// without one the request is rejected and the bundled fallback list is
    /// used instead.
    pub async fn list_with_key(&self, kind: ProviderKind, api_key: &str) -> (Vec<ModelInfo>, bool) {
        if let Some(entry) = self.cached(kind) {
            return (entry.models, true);
        }
        match self.fetch(kind, api_key).await {
            Ok(models) => {
                let models = if models.is_empty() {
                    fallback(kind)
                } else {
                    models
                };
                if let Ok(mut cache) = self.cache.lock() {
                    cache.insert(
                        kind,
                        CacheEntry {
                            fetched_at: Instant::now(),
                            models: models.clone(),
                        },
                    );
                }
                (models, true)
            }
            Err(_) => {
                let models = self
                    .cached(kind)
                    .map(|e| e.models)
                    .unwrap_or_else(|| fallback(kind));
                (models, false)
            }
        }
    }

    fn cached(&self, kind: ProviderKind) -> Option<CacheEntry> {
        let cache = self.cache.lock().ok()?;
        let entry = cache.get(&kind)?;
        if entry.fetched_at.elapsed() < CACHE_TTL {
            Some(CacheEntry {
                fetched_at: entry.fetched_at,
                models: entry.models.clone(),
            })
        } else {
            None
        }
    }

    async fn fetch(&self, kind: ProviderKind, api_key: &str) -> Result<Vec<ModelInfo>> {
        let base = self.base_override.as_deref().unwrap_or(kind.default_base());
        match kind {
            ProviderKind::OpenAi
            | ProviderKind::Groq
            | ProviderKind::OpenRouter
            | ProviderKind::OpenCode => {
                let url = format!("{base}/models");
                let mut req = self.client.get(url);
                if !api_key.is_empty() {
                    req = req.bearer_auth(api_key);
                }
                for (name, value) in &self.headers {
                    req = req.header(name, value);
                }
                let resp = ensure_ok(req.send().await?, kind.name()).await?;
                let value: ListResponse = resp.json().await?;
                Ok(value
                    .data
                    .into_iter()
                    .map(|m| ModelInfo::new(m.id, kind.name()))
                    .collect())
            }
            ProviderKind::Anthropic => {
                let url = format!("{base}/models");
                let mut req = self.client.get(url).header("anthropic-version", "2023-06-01");
                if !api_key.is_empty() {
                    req = req.header("x-api-key", api_key);
                }
                let resp = ensure_ok(req.send().await?, kind.name()).await?;
                let value: ListResponse = resp.json().await?;
                Ok(value
                    .data
                    .into_iter()
                    .map(|m| ModelInfo::new(m.id, kind.name()))
                    .collect())
            }
            ProviderKind::Gemini => {
                let url = format!("{base}/models");
                let mut req = self.client.get(url);
                if !api_key.is_empty() {
                    req = req.header("x-goog-api-key", api_key);
                }
                let resp = ensure_ok(req.send().await?, kind.name()).await?;
                let value: GeminiList = resp.json().await?;
                Ok(value
                    .models
                    .into_iter()
                    .map(|m| {
                        let id = m.name.strip_prefix("models/").unwrap_or(&m.name).to_string();
                        ModelInfo::new(id, kind.name())
                    })
                    .collect())
            }
            ProviderKind::Ollama => {
                let url = format!("{base}/api/tags");
                let resp = ensure_ok(self.client.get(url).send().await?, kind.name()).await?;
                let value: OllamaList = resp.json().await?;
                Ok(value
                    .models
                    .into_iter()
                    .map(|m| ModelInfo::new(m.name, kind.name()))
                    .collect())
            }
        }
    }
}

/// Turn a non-success HTTP response into a provider error.
///
/// A rejected key usually returns a JSON error object. Parsing that as a list
/// with an empty `data` field would look like a fresh, empty catalogue, so the
/// status is checked before the body is parsed.
async fn ensure_ok(
    resp: reqwest::Response,
    provider: &str,
) -> Result<reqwest::Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let body: String = body.chars().take(200).collect();
    Err(ProviderError::Api {
        provider: provider.to_string(),
        status: status.as_u16(),
        body,
    })
}

/// The bundled fallback registry returned when discovery fails.
pub fn fallback(kind: ProviderKind) -> Vec<ModelInfo> {
    let ids: &[&str] = match kind {
        ProviderKind::OpenAi => &["gpt-4o", "gpt-4o-mini", "gpt-4-turbo"],
        ProviderKind::Groq => &["llama-3.3-70b-versatile", "llama-3.1-8b-instant"],
        ProviderKind::Anthropic => &["claude-3-5-sonnet", "claude-3-opus", "claude-3-haiku"],
        ProviderKind::Gemini => &["gemini-1.5-pro", "gemini-1.5-flash"],
        ProviderKind::Ollama => &["llama3", "mistral", "qwen2.5"],
        ProviderKind::OpenRouter => &["openai/gpt-4o", "anthropic/claude-3.5-sonnet"],
        ProviderKind::OpenCode => &["big-pickle", "gpt-5.4", "claude-sonnet-4-6"],
    };
    ids.iter()
        .map(|id| ModelInfo::new(*id, kind.name()))
        .collect()
}

/// `GET .../models` shape used by OpenAI, Anthropic and OpenRouter.
#[derive(Debug, Deserialize)]
struct ListResponse {
    #[serde(default)]
    data: Vec<IdOnly>,
}

#[derive(Debug, Deserialize)]
struct IdOnly {
    id: String,
}

#[derive(Debug, Deserialize)]
struct GeminiList {
    #[serde(default)]
    models: Vec<GeminiModel>,
}

#[derive(Debug, Deserialize)]
struct GeminiModel {
    name: String,
}

#[derive(Debug, Deserialize)]
struct OllamaList {
    #[serde(default)]
    models: Vec<OllamaModel>,
}

#[derive(Debug, Deserialize)]
struct OllamaModel {
    name: String,
}

// Keep the error import meaningful for downstream rustdoc links.
#[allow(dead_code)]
fn _assert_error(_: ProviderError) {}
