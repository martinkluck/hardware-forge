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
    /// Returns the platform-appropriate config file path inside the user's
    /// private config directory (never falling back to shared `/tmp`).
    pub fn config_path() -> Option<PathBuf> {
        dirs::config_dir()
            .or_else(dirs::data_local_dir)
            .or_else(|| dirs::home_dir().map(|h| h.join(".config")))
            .map(|dir| dir.join("HardwareForge").join("config.json"))
    }

    /// Loads config from disk or returns sensible defaults if absent.
    /// Logs corruption instead of silently swallowing parse errors.
    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        if !path.exists() {
            return Self::default();
        }
        match fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|raw| serde_json::from_str::<Self>(&raw).map_err(anyhow::Error::from))
        {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!(
                    "[HardwareForge] config.json corrupto o ilegible ({}): {err}",
                    path.display()
                );
                Self::default()
            }
        }
    }

    /// Saves config to disk with owner-only permissions (`0600` on Unix).
    pub fn save(&self) -> Result<()> {
        let path = Self::config_path().ok_or_else(|| {
            anyhow::anyhow!("No se pudo resolver el directorio de configuración del usuario")
        })?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let payload = serde_json::to_string_pretty(self)?;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut file = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)?;
            file.write_all(payload.as_bytes())?;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        #[cfg(not(unix))]
        {
            fs::write(&path, payload)?;
        }
        Ok(())
    }

    /// Resolves the effective GitHub token:
    /// 1. User `config.json` (`github_token`)
    /// 2. Runtime `HARDWAREFORGE_UPDATE_TOKEN` environment variable
    /// 3. Compile-time `HARDWAREFORGE_UPDATE_TOKEN` injected by private CI release builds
    pub fn effective_update_token(&self) -> Option<String> {
        self.github_token
            .clone()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                std::env::var("HARDWAREFORGE_UPDATE_TOKEN")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                option_env!("HARDWAREFORGE_UPDATE_TOKEN")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
    }
}
