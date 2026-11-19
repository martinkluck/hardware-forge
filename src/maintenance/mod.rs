//! Safe system maintenance: Startup Apps auditor and Temporary Cache cleaner.
//!
//! - **Startup Apps**: lists user-level login/startup entries (`~/Library/LaunchAgents`
//!   on macOS, `HKCU\...\Run` on Windows) and toggles them reversibly without
//!   deleting user files or requiring root privileges.
//! - **Temp Cleaner**: scans strictly safe temporary folders and computes exact
//!   reclaimable size before removing anything (never touches Documents, Desktop,
//!   or personal data).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// A user-level startup/login program discovered on the host.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartupItem {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub enabled: bool,
}

/// A safe temporary cache directory scanned for reclaimable space.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TempCacheTarget {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub file_count: usize,
}

impl TempCacheTarget {
    /// Human-readable size in MB.
    pub fn size_mb(&self) -> f64 {
        self.size_bytes as f64 / (1024.0 * 1024.0)
    }
}

/// Result of cleaning a temporary cache directory.
#[derive(Debug, Clone)]
pub struct CleanReport {
    pub freed_bytes: u64,
    pub removed_files: usize,
    pub skipped_locked: usize,
}

/// Lists user-level startup entries for the current OS.
pub fn list_startup_items() -> Vec<StartupItem> {
    #[cfg(target_os = "macos")]
    {
        list_macos_launch_agents(&macos_agents_dir(), &macos_disabled_agents_dir())
    }
    #[cfg(target_os = "windows")]
    {
        list_windows_startup_items()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}

/// Reversibly enables or disables a startup item by its `id`.
pub fn set_startup_item_enabled(id: &str, enabled: bool) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        toggle_macos_launch_agent(
            id,
            enabled,
            &macos_agents_dir(),
            &macos_disabled_agents_dir(),
        )
    }
    #[cfg(target_os = "windows")]
    {
        toggle_windows_startup_item(id, enabled)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (id, enabled);
        Ok(())
    }
}

/// Scans safe temporary directories and reports exact reclaimable space.
pub fn scan_temp_caches() -> Vec<TempCacheTarget> {
    let mut targets = Vec::new();

    // 1. OS user temp directory (always safe, locked files are skipped).
    let sys_tmp = std::env::temp_dir();
    let (bytes, count) = measure_dir_shallow(&sys_tmp, 2);
    targets.push(TempCacheTarget {
        id: "os-temp".into(),
        label: "Archivos temporales del usuario (TEMP)".into(),
        path: sys_tmp,
        size_bytes: bytes,
        file_count: count,
    });

    // 2. macOS DiagnosticReports / Crash logs (safe diagnostic logs).
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        let diag = home.join("Library/Logs/DiagnosticReports");
        if diag.exists() {
            let (b, c) = measure_dir_shallow(&diag, 2);
            targets.push(TempCacheTarget {
                id: "macos-diag-logs".into(),
                label: "Reportes de diagnóstico y crash logs (macOS)".into(),
                path: diag,
                size_bytes: b,
                file_count: c,
            });
        }
    }

    targets
}

/// Safely removes regular files inside `dir`, skipping any locked/in-use files.
pub fn clean_temp_dir(dir: &Path) -> Result<CleanReport> {
    if !dir.exists() {
        return Ok(CleanReport {
            freed_bytes: 0,
            removed_files: 0,
            skipped_locked: 0,
        });
    }

    let mut freed_bytes = 0u64;
    let mut removed_files = 0usize;
    let mut skipped_locked = 0usize;

    for entry in fs::read_dir(dir)
        .with_context(|| format!("No se pudo leer {}", dir.display()))?
        .flatten()
    {
        let path = entry.path();
        if path.is_file() {
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            match fs::remove_file(&path) {
                Ok(()) => {
                    freed_bytes += len;
                    removed_files += 1;
                }
                Err(_) => skipped_locked += 1,
            }
        }
    }

    Ok(CleanReport {
        freed_bytes,
        removed_files,
        skipped_locked,
    })
}

fn measure_dir_shallow(dir: &Path, max_depth: usize) -> (u64, usize) {
    if max_depth == 0 || !dir.exists() {
        return (0, 0);
    }
    let mut bytes = 0u64;
    let mut count = 0usize;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    bytes += meta.len();
                    count += 1;
                } else if meta.is_dir() && max_depth > 1 {
                    let (sub_b, sub_c) = measure_dir_shallow(&path, max_depth - 1);
                    bytes += sub_b;
                    count += sub_c;
                }
            }
        }
    }
    (bytes, count)
}

#[cfg(target_os = "macos")]
fn macos_agents_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Library/LaunchAgents")
}

#[cfg(target_os = "macos")]
fn macos_disabled_agents_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Library/LaunchAgents.disabled")
}

/// Lists LaunchAgents from `enabled_dir` and `disabled_dir` (also used in tests).
pub fn list_macos_launch_agents(enabled_dir: &Path, disabled_dir: &Path) -> Vec<StartupItem> {
    let mut items = Vec::new();
    for (dir, enabled) in [(enabled_dir, true), (disabled_dir, false)] {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("plist")
                    && let Some(fname) = path.file_name().and_then(|n| n.to_str())
                {
                    let display = fname.trim_end_matches(".plist").to_string();
                    items.push(StartupItem {
                        id: fname.to_string(),
                        name: display,
                        detail: path.display().to_string(),
                        enabled,
                    });
                }
            }
        }
    }
    items.sort_by(|a, b| a.name.cmp(&b.name));
    items
}

/// Reversibly moves a `.plist` between `enabled_dir` and `disabled_dir`.
pub fn toggle_macos_launch_agent(
    id: &str,
    enable: bool,
    enabled_dir: &Path,
    disabled_dir: &Path,
) -> Result<()> {
    let (src_dir, dst_dir) = if enable {
        (disabled_dir, enabled_dir)
    } else {
        (enabled_dir, disabled_dir)
    };
    fs::create_dir_all(dst_dir)?;
    let src = src_dir.join(id);
    let dst = dst_dir.join(id);
    if src.exists() {
        fs::rename(&src, &dst)
            .with_context(|| format!("No se pudo mover {} a {}", src.display(), dst.display()))?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn list_windows_startup_items() -> Vec<StartupItem> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = r#"
$res = @()
foreach ($entry in @(
  @{ Path = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'; Enabled = $true },
  @{ Path = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\HardwareForgeDisabledRun'; Enabled = $false }
)) {
  if (Test-Path $entry.Path) {
    $props = Get-ItemProperty -Path $entry.Path
    foreach ($p in $props.PSObject.Properties) {
      if ($p.Name -notlike 'PS*') {
        $res += @{ id = "$($p.Name)"; name = "$($p.Name)"; detail = "$($p.Value)"; enabled = $entry.Enabled }
      }
    }
  }
}
$res | ConvertTo-Json -Compress
"#;

    let out = Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output();

    let Ok(out) = out else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Vec::new();
    }
    if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<StartupItem>>(trimmed).unwrap_or_default()
    } else {
        serde_json::from_str::<StartupItem>(trimmed)
            .map(|item| vec![item])
            .unwrap_or_default()
    }
}

#[cfg(target_os = "windows")]
fn toggle_windows_startup_item(id: &str, enable: bool) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let escaped = id.replace('\'', "''");
    let (src, dst) = if enable {
        (
            "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\HardwareForgeDisabledRun",
            "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        )
    } else {
        (
            "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
            "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\HardwareForgeDisabledRun",
        )
    };
    let script = format!(
        "if (-not (Test-Path '{dst}')) {{ New-Item -Path '{dst}' -Force | Out-Null }}; \
         $val = (Get-ItemProperty -Path '{src}' -Name '{escaped}' -ErrorAction Stop).'{escaped}'; \
         Set-ItemProperty -Path '{dst}' -Name '{escaped}' -Value $val; \
         Remove-ItemProperty -Path '{src}' -Name '{escaped}'"
    );
    let status = Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .context("No se pudo actualizar la entrada de inicio en Windows")?;
    if !status.success() {
        anyhow::bail!("PowerShell devolvió error al cambiar el estado de '{id}'");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn macos_launch_agent_toggle_is_reversible() {
        let dir = TempDir::new().unwrap();
        let enabled = dir.path().join("enabled");
        let disabled = dir.path().join("disabled");
        fs::create_dir_all(&enabled).unwrap();
        fs::write(enabled.join("com.example.helper.plist"), "<plist/>").unwrap();

        let items = list_macos_launch_agents(&enabled, &disabled);
        assert_eq!(items.len(), 1);
        assert!(items[0].enabled);

        toggle_macos_launch_agent("com.example.helper.plist", false, &enabled, &disabled).unwrap();
        let items = list_macos_launch_agents(&enabled, &disabled);
        assert_eq!(items.len(), 1);
        assert!(!items[0].enabled);

        toggle_macos_launch_agent("com.example.helper.plist", true, &enabled, &disabled).unwrap();
        let items = list_macos_launch_agents(&enabled, &disabled);
        assert!(items[0].enabled);
    }

    #[test]
    fn clean_temp_dir_removes_files_and_reports_freed_bytes() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.tmp"), vec![1u8; 4096]).unwrap();
        fs::write(dir.path().join("b.tmp"), vec![2u8; 2048]).unwrap();

        let report = clean_temp_dir(dir.path()).unwrap();
        assert_eq!(report.removed_files, 2);
        assert_eq!(report.freed_bytes, 6144);
    }
}
