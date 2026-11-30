//! Configuration loading from TOML and environment variables.

use std::path::PathBuf;

use anyhow::Result;
use dirs;
use serde::{Deserialize, Serialize};

/// Provider configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderConfig {
    OpenAiChat,
    Anthropic,
    Gemini,
    Mock,
}

impl ProviderConfig {
    /// Short label used in the UI and in log lines.
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Mock => "mock",
        }
    }

    /// Parse provider from string.
    pub fn from_str(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "openai_chat" | "openai" => Ok(Self::OpenAiChat),
            "anthropic" => Ok(Self::Anthropic),
            "gemini" => Ok(Self::Gemini),
            "mock" => Ok(Self::Mock),
            _ => Err(anyhow::anyhow!("unknown provider: {}", s)),
        }
    }
}

/// Sandbox mode configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxModeConfig {
    ReadOnly,
    WorkspaceWrite,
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

/// Application configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    pub provider: Option<ProviderConfig>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub sandbox_mode: Option<SandboxModeConfig>,
    pub max_agents: Option<usize>,
    pub token_budget: Option<u64>,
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
