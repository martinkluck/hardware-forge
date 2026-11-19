//! Persistent user configuration for HardwareForge.
//!
//! Stores the selected performance profile and optional fine-grained GitHub PAT
//! used to query and download updates from the private repository.

use crate::profiles::{CustomProfileSettings, ProfileKind};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// User preferences persisted as JSON in the OS config directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub active_profile: ProfileKind,
    /// Optional GitHub Fine-Grained PAT (read-only `Contents`) for private Releases.
    pub github_token: Option<String>,
    pub auto_check_updates: bool,
    /// Editable custom profile settings (persisted and exportable as JSON).
    #[serde(default)]
    pub custom_profile: CustomProfileSettings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_profile: ProfileKind::HeavyOffice,
            github_token: None,
            auto_check_updates: true,
            custom_profile: CustomProfileSettings::default(),
        }
    }
}

impl AppConfig {
    /// Returns the platform-appropriate config file path.
    pub fn config_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("HardwareForge")
            .join("config.json")
    }

    /// Loads config from disk or returns sensible defaults if absent.
    pub fn load() -> Self {
        let path = Self::config_path();
        fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// Saves config to disk, creating parent directories if needed.
    pub fn save(&self) -> Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Resolves the effective GitHub token: user config overrides build-time token.
    pub fn effective_update_token(&self) -> Option<String> {
        self.github_token
            .clone()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                option_env!("HARDWAREFORGE_UPDATE_TOKEN")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
    }
}
