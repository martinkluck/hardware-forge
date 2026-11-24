//! Private GitHub Releases auto-updater with SHA-256 verification.
//!
//! Queries `martinkluck/hardware-forge` releases via the GitHub API using a
//! read-only Fine-Grained PAT (either configured by the user in Settings or
//! injected at build time via `HARDWAREFORGE_UPDATE_TOKEN`), verifies the
//! downloaded binary against `SHA256SUMS.txt`, and atomically replaces the
//! running executable using `self-replace`.

use anyhow::{Context, Result, anyhow, bail};
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Write;

/// Repository slug hosting HardwareForge releases.
pub const REPO_SLUG: &str = "martinkluck/hardware-forge";
/// Current application version embedded from `Cargo.toml`.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Metadata describing an available update from GitHub Releases.
#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub latest_version: String,
    pub release_notes: String,
    pub binary_asset_name: String,
    pub binary_api_url: String,
    pub checksums_api_url: Option<String>,
    pub html_url: String,
}

/// Outcome of checking GitHub Releases for a newer version.
#[derive(Debug, Clone)]
pub enum UpdateCheckOutcome {
    UpToDate { current: String },
    UpdateAvailable(UpdateInfo),
    MissingToken,
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    body: Option<String>,
    html_url: String,
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    url: String,
}

/// Returns the expected raw binary asset name for the current OS + CPU arch.
pub fn platform_binary_asset_name() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "hardware-forge-macos-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "hardware-forge-macos-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "hardware-forge-windows-x86_64.exe"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
    )))]
    {
        "hardware-forge-unsupported"
    }
}

/// Checks GitHub Releases for a newer version than [`CURRENT_VERSION`].
pub fn check_for_updates(token: Option<&str>) -> Result<UpdateCheckOutcome> {
    let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(UpdateCheckOutcome::MissingToken);
    };

    let client = build_client()?;
    let api_url = format!("https://api.github.com/repos/{REPO_SLUG}/releases/latest");
    let response = client
        .get(&api_url)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .context("No se pudo conectar con la API de GitHub Releases")?;

    if response.status().as_u16() == 404 {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: CURRENT_VERSION.to_string(),
        });
    }
    if !response.status().is_success() {
        bail!(
            "GitHub API devolvió estado {} (verificá que el token tenga permiso Contents: Read)",
            response.status()
        );
    }

    let release: GitHubRelease = response
        .json()
        .context("Respuesta inválida de GitHub Releases")?;

    if !is_newer_version(CURRENT_VERSION, &release.tag_name)? {
        return Ok(UpdateCheckOutcome::UpToDate {
            current: CURRENT_VERSION.to_string(),
        });
    }

    let wanted = platform_binary_asset_name();
    let binary_asset = release
        .assets
        .iter()
        .find(|a| a.name == wanted)
        .ok_or_else(|| {
            anyhow!(
                "El release {} no contiene el binario '{}'",
                release.tag_name,
                wanted
            )
        })?;

    let checksums_api_url = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .map(|a| a.url.clone());

    Ok(UpdateCheckOutcome::UpdateAvailable(UpdateInfo {
        latest_version: release.tag_name.trim_start_matches('v').to_string(),
        release_notes: release.body.unwrap_or_default(),
        binary_asset_name: binary_asset.name.clone(),
        binary_api_url: binary_asset.url.clone(),
        checksums_api_url,
        html_url: release.html_url,
    }))
}

/// Downloads the release binary, verifies its SHA-256 checksum, and atomically
/// replaces the currently running executable.
pub fn download_and_install(info: &UpdateInfo, token: &str) -> Result<()> {
    let client = build_client()?;

    // 1. Download expected SHA-256 manifest (mandatory for integrity).
    let checksums_url = info.checksums_api_url.as_deref().ok_or_else(|| {
        anyhow!("El release no incluye SHA256SUMS.txt; actualización abortada por seguridad.")
    })?;

    let checksums_text = client
        .get(checksums_url)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(ACCEPT, "application/octet-stream")
        .send()
        .context("Error descargando SHA256SUMS.txt")?
        .error_for_status()?
        .text()?;

    let expected_hash =
        extract_checksum(&checksums_text, &info.binary_asset_name).ok_or_else(|| {
            anyhow!(
                "No se encontró hash SHA-256 para '{}'",
                info.binary_asset_name
            )
        })?;

    // 2. Download the binary asset bytes.
    let bytes = client
        .get(&info.binary_api_url)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(ACCEPT, "application/octet-stream")
        .send()
        .context("Error descargando el binario de actualización")?
        .error_for_status()?
        .bytes()?;

    // 3. Verify SHA-256 before touching the filesystem.
    verify_sha256(&bytes, &expected_hash)?;

    // 4. Write to a unique temp file and atomically replace current executable.
    let mut temp_bin = tempfile::Builder::new()
        .prefix("hardware-forge-update-")
        .suffix(".bin")
        .tempfile()
        .context("No se pudo crear archivo temporal para actualización")?;
    temp_bin.write_all(&bytes)?;
    temp_bin.flush()?;
    let temp_path = temp_bin.into_temp_path();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temp_path, std::fs::Permissions::from_mode(0o755))?;
    }

    self_replace::self_replace(&temp_path).context("No se pudo reemplazar el ejecutable actual")?;
    drop(temp_path);

    // 5. On macOS, re-sign the `.app` bundle ad-hoc so `_CodeSignature` stays valid
    //    for Apple Silicon AMFI/Gatekeeper when relaunching with `open -n`.
    #[cfg(target_os = "macos")]
    resign_macos_app_bundle_if_applicable();

    Ok(())
}

#[cfg(target_os = "macos")]
fn resign_macos_app_bundle_if_applicable() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Some(bundle) = exe
        .ancestors()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
    {
        let _ = std::process::Command::new("codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(bundle)
            .status();
    }
}

/// Returns `true` when `candidate_tag` (with or without leading `v`) is strictly
/// greater than `current_version`.
pub fn is_newer_version(current_version: &str, candidate_tag: &str) -> Result<bool> {
    let cur = Version::parse(current_version.trim_start_matches('v'))?;
    let cand = Version::parse(candidate_tag.trim_start_matches('v'))?;
    Ok(cand > cur)
}

/// Extracts the hex SHA-256 digest for `filename` from a `SHA256SUMS.txt` file.
/// Ignores blank lines and `#` comments, and supports filenames containing spaces.
pub fn extract_checksum(manifest: &str, filename: &str) -> Option<String> {
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((hash, rest)) = trimmed.split_once(char::is_whitespace) else {
            continue;
        };
        let name = rest.trim_start().trim_start_matches('*');
        if name == filename {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Verifies that `data` matches `expected_hex` (case-insensitive SHA-256).
pub fn verify_sha256(data: &[u8], expected_hex: &str) -> Result<()> {
    let actual = hex::encode(Sha256::digest(data));
    if actual != expected_hex.trim().to_ascii_lowercase() {
        bail!(
            "Verificación SHA-256 fallida: esperado {}, obtenido {}",
            expected_hex,
            actual
        );
    }
    Ok(())
}

fn build_client() -> Result<Client> {
    Client::builder()
        .user_agent(format!("HardwareForge/{CURRENT_VERSION}"))
        .build()
        .context("No se pudo inicializar cliente HTTP")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix() {
        assert!(is_newer_version("0.1.0", "v0.2.0").unwrap());
        assert!(!is_newer_version("0.2.0", "v0.2.0").unwrap());
        assert!(!is_newer_version("0.2.0", "v0.1.9").unwrap());
    }

    #[test]
    fn extracts_and_verifies_sha256() {
        let payload = b"hardware-forge-binary";
        let digest = hex::encode(Sha256::digest(payload));
        let manifest = format!(
            "\n# Release checksums\n\n{digest}  *hardware-forge-macos-arm64\n0000  other file with spaces.exe\n"
        );
        let found = extract_checksum(&manifest, "hardware-forge-macos-arm64").unwrap();
        assert_eq!(found, digest);
        assert_eq!(
            extract_checksum(&manifest, "other file with spaces.exe").as_deref(),
            Some("0000")
        );
        assert!(verify_sha256(payload, &found).is_ok());
        assert!(verify_sha256(b"tampered", &found).is_err());
    }
}
