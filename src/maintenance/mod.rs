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
        let enabled_dir = macos_agents_dir();
        let disabled_dir = macos_disabled_agents_dir();
        if !enabled {
            sync_macos_launchctl(&enabled_dir.join(id), false);
        }
        toggle_macos_launch_agent(id, enabled, &enabled_dir, &disabled_dir)?;
        if enabled {
            sync_macos_launchctl(&enabled_dir.join(id), true);
        }
        Ok(())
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

/// Maximum directory recursion depth shared by both scanner and cleaner.
const TEMP_SCAN_DEPTH: usize = 2;

/// Scans safe temporary directories and reports exact reclaimable space.
pub fn scan_temp_caches() -> Vec<TempCacheTarget> {
    let mut targets = Vec::new();

    // 1. OS user temp directory (always safe, locked files are skipped).
    let sys_tmp = std::env::temp_dir();
    let (bytes, count) = measure_dir_shallow(&sys_tmp, TEMP_SCAN_DEPTH);
    targets.push(TempCacheTarget {
        id: "os-temp".into(),
        label: "Archivos temporales del usuario (TEMP)".into(),
        path: sys_tmp,
        size_bytes: bytes,
        file_count: count,
    });

    // 2. macOS DiagnosticReports / Crash logs and Homebrew cache.
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        let diag = home.join("Library/Logs/DiagnosticReports");
        if diag.exists() {
            let (b, c) = measure_dir_shallow(&diag, TEMP_SCAN_DEPTH);
            targets.push(TempCacheTarget {
                id: "macos-diag-logs".into(),
                label: "Reportes de diagnóstico y crash logs (macOS)".into(),
                path: diag,
                size_bytes: b,
                file_count: c,
            });
        }
        let brew_cache = home.join("Library/Caches/Homebrew");
        if brew_cache.exists() {
            let (b, c) = measure_dir_shallow(&brew_cache, TEMP_SCAN_DEPTH);
            targets.push(TempCacheTarget {
                id: "macos-brew-cache".into(),
                label: "Caché de descargas de Homebrew".into(),
                path: brew_cache,
                size_bytes: b,
                file_count: c,
            });
        }
    }

    // 3. Windows DirectX shader cache and user CrashDumps.
    #[cfg(target_os = "windows")]
    if let Some(local_app_data) = dirs::data_local_dir() {
        let d3d = local_app_data.join("D3DSCache");
        if d3d.exists() {
            let (b, c) = measure_dir_shallow(&d3d, TEMP_SCAN_DEPTH);
            targets.push(TempCacheTarget {
                id: "win-d3d-cache".into(),
                label: "Caché de shaders DirectX (D3DSCache)".into(),
                path: d3d,
                size_bytes: b,
                file_count: c,
            });
        }
        let dumps = local_app_data.join("CrashDumps");
        if dumps.exists() {
            let (b, c) = measure_dir_shallow(&dumps, TEMP_SCAN_DEPTH);
            targets.push(TempCacheTarget {
                id: "win-crash-dumps".into(),
                label: "Volcados de errores locales (CrashDumps)".into(),
                path: dumps,
                size_bytes: b,
                file_count: c,
            });
        }
    }

    targets
}

/// Safely removes regular files inside `dir` up to `TEMP_SCAN_DEPTH`, skipping
/// symlinks and locked/in-use files, and pruning now-empty subdirectories.
pub fn clean_temp_dir(dir: &Path) -> Result<CleanReport> {
    if !dir.exists() {
        return Ok(CleanReport {
            freed_bytes: 0,
            removed_files: 0,
            skipped_locked: 0,
        });
    }

    let mut report = CleanReport {
        freed_bytes: 0,
        removed_files: 0,
        skipped_locked: 0,
    };
    clean_dir_shallow(dir, TEMP_SCAN_DEPTH, &mut report)?;
    Ok(report)
}

fn clean_dir_shallow(dir: &Path, max_depth: usize, report: &mut CleanReport) -> Result<()> {
    if max_depth == 0 || !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)
        .with_context(|| format!("No se pudo leer {}", dir.display()))?
        .flatten()
    {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            let len = meta.len();
            match fs::remove_file(&path) {
                Ok(()) => {
                    report.freed_bytes += len;
                    report.removed_files += 1;
                }
                Err(_) => report.skipped_locked += 1,
            }
        } else if meta.is_dir() && max_depth > 1 {
            let _ = clean_dir_shallow(&path, max_depth - 1, report);
            let _ = fs::remove_dir(&path); // Only succeeds if empty.
        }
    }
    Ok(())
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
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() {
                    continue;
                }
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

/// Best-effort `launchctl bootout`/`bootstrap` so toggling a LaunchAgent takes
/// effect immediately in the current macOS GUI session.
#[cfg(target_os = "macos")]
fn sync_macos_launchctl(plist_path: &Path, enable: bool) {
    use std::process::Command;
    if !plist_path.exists() {
        return;
    }
    let uid_out = Command::new("id").arg("-u").output().ok();
    let Some(uid) = uid_out
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let domain = format!("gui/{uid}");
    let action = if enable { "bootstrap" } else { "bootout" };
    let _ = Command::new("launchctl")
        .args([action, &domain])
        .arg(plist_path)
        .output();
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
fn windows_startup_folder() -> Option<PathBuf> {
    dirs::config_dir()
        .map(|roaming| roaming.join("Microsoft\\Windows\\Start Menu\\Programs\\Startup"))
}

#[cfg(target_os = "windows")]
fn windows_disabled_startup_folder() -> Option<PathBuf> {
    dirs::config_dir()
        .map(|roaming| roaming.join("Microsoft\\Windows\\Start Menu\\Programs\\Startup.disabled"))
}

#[cfg(target_os = "windows")]
fn list_windows_startup_items() -> Vec<StartupItem> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = r#"
$res = @()
$approvedPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$approvedProps = if (Test-Path $approvedPath) { Get-ItemProperty -Path $approvedPath -ErrorAction SilentlyContinue } else { $null }

$runPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if (Test-Path $runPath) {
  $props = Get-ItemProperty -Path $runPath
  foreach ($p in $props.PSObject.Properties) {
    if ($p.Name -notlike 'PS*') {
      $isEnabled = $true
      if ($approvedProps -and ($approvedProps.PSObject.Properties.Name -contains $p.Name)) {
        $bytes = $approvedProps.($p.Name)
        if ($bytes -is [byte[]] -and $bytes.Length -gt 0 -and ($bytes[0] -eq 3 -or $bytes[0] -eq 1)) {
          $isEnabled = $false
        }
      }
      $res += @{ id = "$($p.Name)"; name = "$($p.Name)"; detail = "$($p.Value)"; enabled = $isEnabled }
    }
  }
}

$legacyDisabled = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\HardwareForgeDisabledRun'
if (Test-Path $legacyDisabled) {
  $props = Get-ItemProperty -Path $legacyDisabled
  foreach ($p in $props.PSObject.Properties) {
    if ($p.Name -notlike 'PS*') {
      $res += @{ id = "legacy:$($p.Name)"; name = "$($p.Name)"; detail = "$($p.Value)"; enabled = $false }
    }
  }
}
$res | ConvertTo-Json -Compress
"#;

    let mut items = Vec::new();
    if let Ok(out) = Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        && out.status.success()
    {
        let raw = String::from_utf8_lossy(&out.stdout);
        let trimmed = raw.trim();
        if !trimmed.is_empty() && trimmed != "null" {
            if trimmed.starts_with('[') {
                items.extend(serde_json::from_str::<Vec<StartupItem>>(trimmed).unwrap_or_default());
            } else if let Ok(item) = serde_json::from_str::<StartupItem>(trimmed) {
                items.push(item);
            }
        }
    }

    // Also include shell:Startup folder shortcuts/scripts.
    for (dir_opt, enabled) in [
        (windows_startup_folder(), true),
        (windows_disabled_startup_folder(), false),
    ] {
        if let Some(dir) = dir_opt
            && let Ok(entries) = fs::read_dir(&dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file()
                    && let Some(fname) = path.file_name().and_then(|n| n.to_str())
                    && !fname.eq_ignore_ascii_case("desktop.ini")
                {
                    items.push(StartupItem {
                        id: format!("folder:{fname}"),
                        name: fname.to_string(),
                        detail: path.display().to_string(),
                        enabled,
                    });
                }
            }
        }
    }

    items.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    items
}

#[cfg(target_os = "windows")]
fn toggle_windows_startup_item(id: &str, enable: bool) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    if let Some(fname) = id.strip_prefix("folder:") {
        let enabled_dir = windows_startup_folder()
            .context("No se pudo localizar la carpeta shell:Startup de Windows")?;
        let disabled_dir = windows_disabled_startup_folder()
            .context("No se pudo localizar la carpeta Startup.disabled de Windows")?;
        let (src_dir, dst_dir) = if enable {
            (disabled_dir, enabled_dir)
        } else {
            (enabled_dir, disabled_dir)
        };
        fs::create_dir_all(&dst_dir)?;
        let src = src_dir.join(fname);
        let dst = dst_dir.join(fname);
        if src.exists() {
            fs::rename(&src, &dst)?;
        }
        return Ok(());
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if let Some(legacy_name) = id.strip_prefix("legacy:") {
        let escaped = legacy_name.replace('\'', "''");
        let script = format!(
            "$src = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\HardwareForgeDisabledRun'; \
             $dst = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run'; \
             $val = (Get-ItemProperty -Path $src -Name '{escaped}' -ErrorAction Stop).'{escaped}'; \
             Set-ItemProperty -Path $dst -Name '{escaped}' -Value $val; \
             Remove-ItemProperty -Path $src -Name '{escaped}'"
        );
        let status = Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .context("No se pudo restaurar la entrada de inicio heredada en Windows")?;
        if !status.success() {
            anyhow::bail!("PowerShell devolvió error al restaurar '{legacy_name}'");
        }
        return Ok(());
    }

    // Standard Windows Task Manager StartupApproved\Run binary toggle (0x02 enabled, 0x03 disabled).
    let escaped = id.replace('\'', "''");
    let flag_byte = if enable { 2 } else { 3 };
    let script = format!(
        "$ap = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run'; \
         if (-not (Test-Path $ap)) {{ New-Item -Path $ap -Force | Out-Null }}; \
         $bytes = [byte[]]({flag_byte},0,0,0,0,0,0,0,0,0,0,0); \
         Set-ItemProperty -Path $ap -Name '{escaped}' -Type Binary -Value $bytes"
    );
    let status = Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .context("No se pudo actualizar StartupApproved en Windows")?;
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
    fn clean_temp_dir_matches_measured_depth_and_removes_empty_subdirs() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("nested");
        fs::create_dir_all(&sub).unwrap();
        fs::write(dir.path().join("a.tmp"), vec![1u8; 4096]).unwrap();
        fs::write(sub.join("b.tmp"), vec![2u8; 2048]).unwrap();

        let (measured_bytes, measured_count) = measure_dir_shallow(dir.path(), TEMP_SCAN_DEPTH);
        assert_eq!(measured_count, 2);
        assert_eq!(measured_bytes, 6144);

        let report = clean_temp_dir(dir.path()).unwrap();
        assert_eq!(report.removed_files, measured_count);
        assert_eq!(report.freed_bytes, measured_bytes);
        assert!(!sub.exists());
    }
}
