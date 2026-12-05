use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AnacondaCfg {
    /// OpenAI-compatible endpoint, e.g. Anaconda AI Navigator's local server.
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

impl Default for AnacondaCfg {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: String::new(),
            api_key: None,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Default backend id: claude | kilo | opencode | copilot | anaconda
    pub backend: Option<String>,
    /// Override a CLI backend's command template, e.g. `kilo = "kilocode --auto {task}"`.
    pub commands: HashMap<String, String>,
    pub anaconda: AnacondaCfg,
    /// Override an account's login command, e.g. `claude = "claude auth login"`.
    pub logins: HashMap<String, String>,
}

impl Config {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(toml::from_str(s)?)
    }

    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("servo-ai").join("config.toml"))
    }

    pub fn load() -> Result<Self> {
        match Self::path() {
            Some(p) if p.exists() => {
                Self::parse(&std::fs::read_to_string(&p).with_context(|| p.display().to_string())?)
                    .with_context(|| format!("parsing {}", p.display()))
            }
            _ => Ok(Self::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        let d = Config::parse("").unwrap();
        assert!(d.commands.is_empty());
        assert!(d.anaconda.base_url.contains("8080"));
        let c = Config::parse("backend = \"kilo\"\n[commands]\nkilo = \"kilocode --auto {task}\"\n[anaconda]\nmodel = \"m\"").unwrap();
        assert_eq!(c.backend.as_deref(), Some("kilo"));
        assert_eq!(c.commands["kilo"], "kilocode --auto {task}");
        assert_eq!(c.anaconda.model, "m");
    }
}
