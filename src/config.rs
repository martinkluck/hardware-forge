//! Persistent user configuration for HardwareForge.
//!
//! Stores the selected performance profile in `config.json` (with restrictive
//! permissions on Unix) and stores the optional fine-grained GitHub PAT in the
//! OS credential store (macOS Keychain / Windows Credential Manager) via `keyring`.

use crate::profiles::ProfileKind;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

const KEYRING_SERVICE: &str = "HardwareForge";
const KEYRING_USER: &str = "github_update_token";

/// User preferences persisted as JSON in the OS config directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub active_profile: ProfileKind,
    /// Optional GitHub Fine-Grained PAT (read-only `Contents`) for private Releases.
    /// Never serialized to plaintext JSON; persisted in the OS keychain instead.
    #[serde(default, skip_serializing)]
    pub github_token: Option<String>,
    pub auto_check_updates: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_profile: ProfileKind::HeavyOffice,
            github_token: None,
            auto_check_updates: true,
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

    /// Loads config from disk (migrating any legacy plaintext token into the OS
    /// keyring) or returns sensible defaults if absent.
    pub fn load() -> Self {
        let path = Self::config_path();
        let mut cfg: Self = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        // Transparently migrate any legacy plaintext token from config.json into the OS keyring.
        if let Some(legacy_token) = cfg
            .github_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(ToString::to_string)
        {
            if write_keyring_token(&legacy_token).is_ok() {
                let _ = cfg.save_json_only();
            }
            cfg.github_token = Some(legacy_token);
        } else if let Some(stored) = read_keyring_token() {
            cfg.github_token = Some(stored);
        }

        cfg
    }

    /// Saves config to disk (without plaintext token) and persists any token in
    /// the OS credential store.
    pub fn save(&self) -> Result<()> {
        if let Some(token) = self
            .github_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            let _ = write_keyring_token(token);
        } else {
            let _ = delete_keyring_token();
        }
        self.save_json_only()
    }

    fn save_json_only(&self) -> Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, serde_json::to_string_pretty(self)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Resolves the effective GitHub token: user config / OS keyring overrides build-time token.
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

fn read_keyring_token() -> Option<String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).ok()?;
    entry
        .get_password()
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn write_keyring_token(token: &str) -> Result<()> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)?;
    entry.set_password(token)?;
    Ok(())
}

fn delete_keyring_token() -> Result<()> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)?;
    let _ = entry.delete_credential();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_serialization_never_emits_plaintext_token() {
        let cfg = AppConfig {
            active_profile: ProfileKind::Developer,
            github_token: Some("github_pat_secret_test".into()),
            auto_check_updates: true,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("github_pat_secret_test"));
        assert!(!json.contains("github_token"));
    }
}
