//! Persistent user configuration for HardwareForge.
//!
//! Stores the selected performance profile and custom profile settings in
//! `config.json` (with `0600` permissions on Unix) and stores the optional
//! fine-grained GitHub PAT in the OS credential store (macOS Keychain /
//! Windows Credential Manager) via `keyring`.

use crate::i18n::Locale;
use crate::profiles::{CustomProfileSettings, ProfileKind};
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
    /// Never serialized to plaintext JSON; persisted in the OS credential store instead.
    #[serde(default, skip_serializing)]
    pub github_token: Option<String>,
    pub auto_check_updates: bool,
    /// Editable custom profile settings (persisted and exportable as JSON).
    #[serde(default)]
    pub custom_profile: CustomProfileSettings,
    /// Optional user-selected UI & report language (`None` = detect from OS).
    #[serde(default)]
    pub language: Option<Locale>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_profile: ProfileKind::HeavyOffice,
            github_token: None,
            auto_check_updates: true,
            custom_profile: CustomProfileSettings::default(),
            language: None,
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

    /// Loads config from disk (transparently migrating any legacy plaintext token
    /// into the OS keyring) or returns sensible defaults if absent.
    pub fn load() -> Self {
        let mut cfg = match Self::config_path() {
            Some(path) if path.exists() => match fs::read_to_string(&path)
                .map_err(anyhow::Error::from)
                .and_then(|raw| serde_json::from_str::<Self>(&raw).map_err(anyhow::Error::from))
            {
                Ok(parsed) => parsed,
                Err(err) => {
                    eprintln!(
                        "[HardwareForge] config.json corrupto o ilegible ({}): {err}",
                        path.display()
                    );
                    Self::default()
                }
            },
            _ => Self::default(),
        };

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

    /// Saves config to disk (without plaintext token, `0600` on Unix) and
    /// persists any configured token in the OS credential store.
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

    /// Resolves the active UI/report locale, falling back to OS detection.
    pub fn effective_locale(&self) -> Locale {
        self.language.unwrap_or_else(Locale::detect_system)
    }

    /// Resolves the effective GitHub token:
    /// 1. User OS keyring / in-memory config (`github_token`)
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
            custom_profile: CustomProfileSettings::default(),
            language: None,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("github_pat_secret_test"));
        assert!(!json.contains("github_token"));
    }
}
