//! Configuration loading from TOML and environment variables.

use std::path::PathBuf;

use anyhow::Result;
use dirs;
use serde::{Deserialize, Serialize};

/// Provider configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderConfig {
    #[serde(alias = "openai", alias = "openai_chat")]
    OpenAiChat,
    Anthropic,
    Gemini,
    Mock,
}

impl ProviderConfig {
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
    pub approval_timeout_secs: Option<u64>,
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
}
