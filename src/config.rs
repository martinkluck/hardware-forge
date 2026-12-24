//! Persistent user configuration for HardwareForge.
//!
//! Stores the selected performance profile and custom profile settings in
//! `config.json` (with `0600` permissions on Unix) and stores the optional
//! fine-grained GitHub PAT in the OS credential store (macOS Keychain /
//! Windows Credential Manager) via `keyring`.

use crate::i18n::Locale;
use crate::profiles::{CustomProfileSettings, ProfileKind};
use crate::ui::theme::ThemeMode;
use anyhow::{Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const KEYRING_SERVICE: &str = "HardwareForge";
const KEYRING_USER: &str = "github_update_token";
const PORTABLE_CONFIG_PREFIX: &str = "HardwareForge-Config-";
const PORTABLE_CONFIG_FALLBACK: &str = "HardwareForge-Config.json";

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
    /// Visual theme mode (`Dark` by default, or `Light`).
    #[serde(default)]
    pub theme: ThemeMode,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_profile: ProfileKind::HeavyOffice,
            github_token: None,
            auto_check_updates: true,
            custom_profile: CustomProfileSettings::default(),
            language: None,
            theme: ThemeMode::default(),
        }
    }
}

/// Sanitized portable snapshot of [`AppConfig`] for JSON export/import.
/// Structurally omits `github_token` so credentials can never leak into exported files.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PortableConfig {
    active_profile: ProfileKind,
    #[serde(default)]
    language: Option<Locale>,
    #[serde(default)]
    theme: ThemeMode,
    #[serde(default = "default_auto_check_updates")]
    auto_check_updates: bool,
    #[serde(default)]
    custom_profile: CustomProfileSettings,
}

fn default_auto_check_updates() -> bool {
    true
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

    /// Preferred directory for portable configuration exports (Desktop -> Documents -> temp).
    fn portable_export_dir() -> PathBuf {
        dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .unwrap_or_else(std::env::temp_dir)
    }

    /// Exports non-secret user preferences (`active_profile`, `language`, `theme`,
    /// `auto_check_updates`, `custom_profile`) to `HardwareForge-Config-YYYYMMDD-HHMMSS.json`
    /// on the user's Desktop/Documents folder. Never exports `github_token`.
    pub fn export_portable_json(&self) -> Result<PathBuf> {
        self.export_portable_json_to_dir(&Self::portable_export_dir())
    }

    /// Exports a sanitized portable JSON configuration file into `dir`.
    pub fn export_portable_json_to_dir(&self, dir: &Path) -> Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        let path = dir.join(format!("{PORTABLE_CONFIG_PREFIX}{stamp}.json"));
        let portable = PortableConfig {
            active_profile: self.active_profile,
            language: self.language,
            theme: self.theme,
            auto_check_updates: self.auto_check_updates,
            custom_profile: self.custom_profile.clone(),
        };
        let payload = serde_json::to_string_pretty(&portable)?;
        fs::write(&path, payload)?;
        Ok(path)
    }

    /// Imports user preferences from a portable JSON file, validating `custom_profile`
    /// and preserving any `github_token` currently stored in the OS keyring.
    pub fn import_portable_json_from(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("No se pudo leer '{}'", path.display()))?;
        let portable: PortableConfig = serde_json::from_str(&raw)
            .with_context(|| format!("JSON inválido en '{}'", path.display()))?;
        portable.custom_profile.validate()?;
        Ok(Self {
            active_profile: portable.active_profile,
            github_token: read_keyring_token(),
            auto_check_updates: portable.auto_check_updates,
            custom_profile: portable.custom_profile,
            language: portable.language,
            theme: portable.theme,
        })
    }

    /// Imports user preferences from `path` while preserving `self.github_token` in memory
    /// (falling back to the OS keyring if `self.github_token` is `None`).
    pub fn import_portable_json_preserving_token(&self, path: &Path) -> Result<Self> {
        let mut imported = Self::import_portable_json_from(path)?;
        if self
            .github_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
        {
            imported.github_token = self.github_token.clone();
        }
        Ok(imported)
    }

    /// Finds the most recent `HardwareForge-Config-*.json` (or `HardwareForge-Config.json`)
    /// in Desktop or Documents.
    pub fn find_latest_portable_config() -> Option<PathBuf> {
        let mut dirs_to_check = Vec::new();
        if let Some(desktop) = dirs::desktop_dir() {
            dirs_to_check.push(desktop);
        }
        if let Some(docs) = dirs::document_dir()
            && !dirs_to_check.contains(&docs)
        {
            dirs_to_check.push(docs);
        }
        if dirs_to_check.is_empty() {
            dirs_to_check.push(std::env::temp_dir());
        }
        for dir in dirs_to_check {
            if let Some(found) = Self::find_latest_portable_config_in(&dir) {
                return Some(found);
            }
        }
        None
    }

    /// Finds the newest portable config JSON inside a specific directory.
    pub fn find_latest_portable_config_in(dir: &Path) -> Option<PathBuf> {
        let mut timestamped: Vec<PathBuf> = fs::read_dir(dir)
            .ok()?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| {
                            name.starts_with(PORTABLE_CONFIG_PREFIX) && name.ends_with(".json")
                        })
            })
            .collect();
        timestamped.sort();
        if let Some(latest) = timestamped.pop() {
            return Some(latest);
        }
        let fallback = dir.join(PORTABLE_CONFIG_FALLBACK);
        fallback.is_file().then_some(fallback)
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
            theme: ThemeMode::Light,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("github_pat_secret_test"));
        assert!(!json.contains("github_token"));
    }

    #[test]
    fn portable_export_import_round_trip_and_never_exports_token() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let custom = CustomProfileSettings {
            power_mode: "balanced".into(),
            ac_sleep_minutes: 60,
            dns_servers: "8.8.8.8, 8.8.4.4".into(),
            ..CustomProfileSettings::default()
        };

        let original = AppConfig {
            active_profile: ProfileKind::Gamer,
            github_token: Some("ghp_super_secret_token_12345".into()),
            auto_check_updates: false,
            custom_profile: custom.clone(),
            language: Some(Locale::PtBr),
            theme: ThemeMode::Light,
        };

        let exported_path = original
            .export_portable_json_to_dir(tmp.path())
            .expect("export portable config");
        assert!(exported_path.exists());
        let file_name = exported_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        assert!(file_name.starts_with(PORTABLE_CONFIG_PREFIX));
        assert!(file_name.ends_with(".json"));

        // Verify exported JSON never contains the secret token or its field name.
        let raw = fs::read_to_string(&exported_path).expect("read exported json");
        assert!(!raw.contains("ghp_super_secret_token_12345"));
        assert!(!raw.contains("github_token"));

        // Round-trip import preserving in-memory token.
        let current_with_token = AppConfig {
            github_token: Some("ghp_existing_in_memory_token".into()),
            ..AppConfig::default()
        };
        let imported = current_with_token
            .import_portable_json_preserving_token(&exported_path)
            .expect("import portable config");

        assert_eq!(imported.active_profile, ProfileKind::Gamer);
        assert_eq!(imported.language, Some(Locale::PtBr));
        assert_eq!(imported.theme, ThemeMode::Light);
        assert!(!imported.auto_check_updates);
        assert_eq!(imported.custom_profile, custom);
        assert_eq!(
            imported.github_token.as_deref(),
            Some("ghp_existing_in_memory_token")
        );
    }

    #[test]
    fn portable_import_rejects_invalid_custom_profile() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("HardwareForge-Config.json");
        let invalid_json = r#"{
            "active_profile": "Custom",
            "language": "en",
            "theme": "light",
            "auto_check_updates": true,
            "custom_profile": {
                "power_mode": "invalid_turbo_mode",
                "ac_sleep_minutes": 30,
                "dns_servers": "1.1.1.1",
                "network_power_saving": "disabled",
                "network_low_latency": "optimized",
                "game_mode": "disabled",
                "foreground_priority": "balanced"
            }
        }"#;
        fs::write(&path, invalid_json).expect("write invalid json");
        let err = AppConfig::import_portable_json_from(&path).unwrap_err();
        assert!(err.to_string().contains("power_mode"));
    }

    #[test]
    fn find_latest_portable_config_prefers_newest_timestamp_and_fallback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert!(AppConfig::find_latest_portable_config_in(tmp.path()).is_none());

        let fallback = tmp.path().join(PORTABLE_CONFIG_FALLBACK);
        fs::write(&fallback, "{}").unwrap();
        assert_eq!(
            AppConfig::find_latest_portable_config_in(tmp.path()),
            Some(fallback)
        );

        let older = tmp.path().join("HardwareForge-Config-20260101-100000.json");
        let newer = tmp.path().join("HardwareForge-Config-20261224-153000.json");
        fs::write(&older, "{}").unwrap();
        fs::write(&newer, "{}").unwrap();
        assert_eq!(
            AppConfig::find_latest_portable_config_in(tmp.path()),
            Some(newer)
        );
    }
}
