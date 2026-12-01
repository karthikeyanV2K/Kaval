//! Configuration loading from TOML and environment variables.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Provider configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderConfig {
    #[serde(alias = "openai", alias = "openai_chat")]
    OpenAiChat,
    Anthropic,
    Gemini,
    /// Groq's OpenAI-compatible endpoint.
    Groq,
    /// A generic OpenAI-compatible endpoint (defaults to Groq's base URL).
    OpenAiCompatible,
    Mock,
}

impl ProviderConfig {
    /// Short label used in the UI and in log lines.
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Groq => "groq",
            Self::OpenAiCompatible => "openai-compatible",
            Self::Mock => "mock",
        }
    }

    /// The discovery family for listing this provider's models, if it has one.
    ///
    /// Providers without a public catalogue (generic compatible endpoints, the
    /// mock) return `None`; the picker then shows just the configured model.
    pub fn model_kind(self) -> Option<kaval_providers::ProviderKind> {
        use kaval_providers::ProviderKind as K;
        match self {
            Self::OpenAiChat => Some(K::OpenAi),
            Self::Anthropic => Some(K::Anthropic),
            Self::Gemini => Some(K::Gemini),
            Self::Groq => Some(K::Groq),
            Self::OpenAiCompatible | Self::Mock => None,
        }
    }

    /// Parse provider from string.
    pub fn from_str(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "openai_chat" | "openai" => Ok(Self::OpenAiChat),
            "anthropic" => Ok(Self::Anthropic),
            "gemini" => Ok(Self::Gemini),
            "groq" => Ok(Self::Groq),
            "openai_compatible" | "openai-compatible" => Ok(Self::OpenAiCompatible),
            "mock" => Ok(Self::Mock),
            _ => Err(anyhow::anyhow!("unknown provider: {}", s)),
        }
    }

    /// Stable provider identifier used for vault and environment lookups.
    pub fn id(&self) -> &'static str {
        match self {
            ProviderConfig::OpenAiChat => "openai",
            ProviderConfig::Anthropic => "anthropic",
            ProviderConfig::Gemini => "gemini",
            ProviderConfig::Groq => "groq",
            ProviderConfig::OpenAiCompatible => "openai_compatible",
            ProviderConfig::Mock => "mock",
        }
    }

    /// Default environment variable holding the provider's API key, if any.
    pub fn api_key_env(&self) -> Option<&'static str> {
        match self {
            ProviderConfig::OpenAiChat => Some("OPENAI_API_KEY"),
            ProviderConfig::Anthropic => Some("ANTHROPIC_API_KEY"),
            ProviderConfig::Gemini => Some("GEMINI_API_KEY"),
            ProviderConfig::Groq => Some("GROQ_API_KEY"),
            ProviderConfig::OpenAiCompatible => Some("OPENAI_API_KEY"),
            ProviderConfig::Mock => None,
        }
    }

    /// The model used when the provider is chosen but no model is configured.
    ///
    /// The names match the bundled fallback catalogue in `kaval-providers`, so
    /// a freshly connected provider has a model that is known to exist.
    pub fn default_model(self) -> &'static str {
        match self {
            ProviderConfig::OpenAiChat | ProviderConfig::OpenAiCompatible => "gpt-4o-mini",
            ProviderConfig::Anthropic => "claude-3-5-sonnet",
            ProviderConfig::Gemini => "gemini-1.5-flash",
            ProviderConfig::Groq => "llama-3.3-70b-versatile",
            ProviderConfig::Mock => "mock-model",
        }
    }
}

/// Picks the model the agent should use when the user did not name one.
///
/// A bundled default can be unusable: a model may have been retired, or the
/// account may not have access to it. So the provider's own model list is the
/// better source, and the best chat model in it wins. Discovery is best
/// effort: when it fails, the bundled default is kept.
pub async fn pick_model(
    provider: ProviderConfig,
    api_key: &str,
    fallback_model: String,
) -> String {
    let Some(kind) = provider.model_kind() else {
        return fallback_model;
    };
    let lister = kaval_providers::ModelLister::new();
    let (models, fresh) = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        lister.list_with_key(kind, api_key),
    )
    .await
    .unwrap_or((Vec::new(), false));
    if !fresh {
        return fallback_model;
    }
    models
        .iter()
        .filter(|m| is_chat_model(&m.id))
        .max_by_key(|m| model_score(&m.id))
        .map(|m| m.id.clone())
        .unwrap_or(fallback_model)
}

/// `true` when the model is a chat model (not an embedder, guard or audio
/// model).
fn is_chat_model(id: &str) -> bool {
    let lower = id.to_lowercase();
    ![
        "guard", "whisper", "embed", "moderation", "tts", "rerank", "bge-", "all-minilm",
    ]
    .iter()
    .any(|bad| lower.contains(bad))
}

/// Scores a model id so the best chat model can be picked automatically.
///
/// Bigger models win, then known families, then a mild preference for the
/// mid tier (sonnet, flash) over the top tier (opus).
fn model_score(id: &str) -> i32 {
    let lower = id.to_lowercase();
    let mut score = 0i32;

    // The size in the name, e.g. "gpt-oss-120b" -> 120.
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'b' {
                if let Ok(size) = lower[start..i].parse::<i32>() {
                    score += size.min(1000);
                }
            }
        } else {
            i += 1;
        }
    }

    if ["gpt", "claude", "llama", "qwen", "gemma", "mistral"]
        .iter()
        .any(|family| lower.contains(family))
    {
        score += 20;
    }
    if lower.contains("sonnet") || lower.contains("flash") {
        score += 5;
    }
    if lower.contains("opus") {
        score -= 2;
    }
    if lower.contains("preview") || lower.contains("experimental") {
        score -= 10;
    }
    score
}

/// Sandbox mode configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxModeConfig {
    #[serde(alias = "readonly")]
    ReadOnly,
    #[serde(alias = "workspace")]
    WorkspaceWrite,
    #[serde(alias = "full")]
    FullAccess,
}

impl From<SandboxModeConfig> for kaval_sandbox::SandboxMode {
    fn from(config: SandboxModeConfig) -> Self {
        match config {
            SandboxModeConfig::ReadOnly => kaval_sandbox::SandboxMode::ReadOnly,
            SandboxModeConfig::WorkspaceWrite => kaval_sandbox::SandboxMode::WorkspaceWrite,
            SandboxModeConfig::FullAccess => kaval_sandbox::SandboxMode::FullAccess,
        }
    }
}

impl std::str::FromStr for SandboxModeConfig {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "read_only" | "readonly" => Ok(Self::ReadOnly),
            "workspace_write" | "workspace" => Ok(Self::WorkspaceWrite),
            "full_access" | "full" => Ok(Self::FullAccess),
            _ => Err(anyhow::anyhow!("unknown sandbox mode: {}", s)),
        }
    }
}

/// An external MCP server to spawn and expose as tools.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Application configuration.
///
/// Secrets are never read from or written to this file: the API key lives in
/// the OS keyring / encrypted vault (see `kaval_vault`) or the environment.
/// [`Config::api_key_env`] only names the environment variable to consult.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    pub provider: Option<ProviderConfig>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    /// Override the provider base URL (e.g. a Groq or compatible endpoint).
    pub base_url: Option<String>,
    /// Override the environment variable consulted for the provider API key.
    pub api_key_env: Option<String>,
    pub sandbox_mode: Option<SandboxModeConfig>,
    pub max_agents: Option<usize>,
    pub token_budget: Option<u64>,
    pub approval_timeout_secs: Option<u64>,
    /// Extra directories shell commands may write to under `workspace_write`
    /// (e.g. `["/tmp"]`). Linux only for now.
    pub writable_paths: Option<Vec<std::path::PathBuf>>,
    /// External MCP servers to connect at startup.
    pub mcp_servers: Option<Vec<McpServerConfig>>,
}

impl Config {
    /// Load configuration from default location (~/.config/kaval/config.toml).
    pub fn load_default() -> Result<Self> {
        let config_dir = dirs::config_dir()
            .ok_or_anyhow("could not determine config directory")?
            .join("kaval");
        let config_path = config_dir.join("config.toml");
        Self::load(&config_path)
    }

    /// Load configuration from a specific path.
    pub fn load(path: &PathBuf) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(path)?;
        let config: Config = toml::from_str(&content)?;
        Ok(config)
    }

    /// Save configuration to default location.
    #[allow(dead_code)]
    pub fn save(&self) -> Result<()> {
        let config_dir = dirs::config_dir()
            .ok_or_anyhow("could not determine config directory")?
            .join("kaval");
        std::fs::create_dir_all(&config_dir)?;
        let config_path = config_dir.join("config.toml");
        let content = toml::to_string_pretty(self)?;
        std::fs::write(config_path, content)?;
        Ok(())
    }
}

/// Extension trait for anyhow error construction.
trait AnyhowExt<T> {
    fn ok_or_anyhow<E: std::fmt::Display>(self, msg: E) -> anyhow::Result<T>;
}

impl<T> AnyhowExt<T> for Option<T> {
    fn ok_or_anyhow<E: std::fmt::Display>(self, msg: E) -> anyhow::Result<T> {
        self.ok_or_else(|| anyhow::anyhow!(msg.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_accepts_the_same_aliases_as_the_cli_flags() {
        let c: Config = toml::from_str("provider = \"openai\"\nsandbox_mode = \"workspace\"").unwrap();
        assert_eq!(c.provider, Some(ProviderConfig::OpenAiChat));
        assert_eq!(c.sandbox_mode, Some(SandboxModeConfig::WorkspaceWrite));
        let c: Config = toml::from_str("provider = \"open_ai_chat\"").unwrap();
        assert_eq!(c.provider, Some(ProviderConfig::OpenAiChat));
    }

    #[test]
    fn toml_accepts_groq_and_base_url_and_api_key_env() {
        let c: Config = toml::from_str(
            "provider = \"groq\"\nbase_url = \"https://api.groq.com/openai/v1\"\napi_key_env = \"GROQ_API_KEY\"",
        )
        .unwrap();
        assert_eq!(c.provider, Some(ProviderConfig::Groq));
        assert_eq!(c.base_url.as_deref(), Some("https://api.groq.com/openai/v1"));
        assert_eq!(c.api_key_env.as_deref(), Some("GROQ_API_KEY"));
    }

    #[test]
    fn groq_maps_to_the_groq_key_and_openai_chat_id() {
        assert_eq!(ProviderConfig::from_str("groq").unwrap(), ProviderConfig::Groq);
        assert_eq!(ProviderConfig::Groq.id(), "groq");
        assert_eq!(ProviderConfig::Groq.api_key_env(), Some("GROQ_API_KEY"));
        assert_eq!(
            ProviderConfig::from_str("openai_compatible").unwrap(),
            ProviderConfig::OpenAiCompatible
        );
    }

    #[test]
    fn model_picking_prefers_the_biggest_chat_model() {
        // Bigger models win.
        assert!(
            model_score("openai/gpt-oss-120b") > model_score("qwen/qwen3.8-27b"),
            "the 120b model must win"
        );
        // Guard and audio models are not chat models.
        assert!(!is_chat_model("meta-llama/llama-prompt-guard-2-22m"));
        assert!(!is_chat_model("whisper-large-v3"));
        assert!(is_chat_model("openai/gpt-oss-120b"));
        // A mid-tier family beats the top tier.
        assert!(model_score("claude-3-5-sonnet") > model_score("claude-3-opus"));
    }
}
