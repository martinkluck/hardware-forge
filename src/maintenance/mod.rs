//! Safe system maintenance: Startup Apps auditor and Temporary Cache cleaner.
//!
//! - **Startup Apps**: lists user-level login/startup entries (`~/Library/LaunchAgents`
//!   on macOS, `HKCU\...\Run` on Windows) and toggles them reversibly without
//!   deleting user files or requiring root privileges.
//! - **Temp Cleaner**: scans strictly safe temporary folders and computes exact
//!   reclaimable size before removing anything (never touches Documents, Desktop,
//!   or personal data).

use crate::i18n::Locale;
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
        let plist_enabled = enabled_dir.join(id);
        let uid = std::process::Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty());

        if !enabled
            && let Some(ref u) = uid
            && plist_enabled.exists()
        {
            let _ = std::process::Command::new("launchctl")
                .args([
                    "bootout",
                    &format!("gui/{u}"),
                    &plist_enabled.to_string_lossy(),
                ])
                .status();
        }
        toggle_macos_launch_agent(id, enabled, &enabled_dir, &disabled_dir)?;
        if enabled
            && let Some(ref u) = uid
            && plist_enabled.exists()
        {
            let _ = std::process::Command::new("launchctl")
                .args([
                    "bootstrap",
                    &format!("gui/{u}"),
                    &plist_enabled.to_string_lossy(),
                ])
                .status();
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

    // 2. Windows safe user crash dumps & DirectX shader cache.
    #[cfg(target_os = "windows")]
    if let Some(local_app) = dirs::data_local_dir() {
        for (id, label, sub) in [
            (
                "win-crash-dumps",
                "Volcados de errores de aplicaciones (CrashDumps)",
                "CrashDumps",
            ),
            (
                "win-d3ds-cache",
                "Caché de shaders DirectX (D3DSCache)",
                "D3DSCache",
            ),
        ] {
            let dir = local_app.join(sub);
            if dir.exists() {
                let (b, c) = measure_dir_shallow(&dir, 2);
                targets.push(TempCacheTarget {
                    id: id.into(),
                    label: label.into(),
                    path: dir,
                    size_bytes: b,
                    file_count: c,
                });
            }
        }
    }

    // 3. macOS DiagnosticReports / Crash logs and Homebrew download cache.
    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        for (id, label, rel) in [
            (
                "macos-diag-logs",
                "Reportes de diagnóstico y crash logs (macOS)",
                "Library/Logs/DiagnosticReports",
            ),
            (
                "macos-brew-cache",
                "Caché de descargas de Homebrew",
                "Library/Caches/Homebrew",
            ),
        ] {
            let dir = home.join(rel);
            if dir.exists() {
                let (b, c) = measure_dir_shallow(&dir, 2);
                targets.push(TempCacheTarget {
                    id: id.into(),
                    label: label.into(),
                    path: dir,
                    size_bytes: b,
                    file_count: c,
                });
            }
        }
    }

    targets
}

/// Safely removes regular files inside `dir` (and immediate subdirectories up to
/// the same safe depth scanned by [`scan_temp_caches`]), never following symlinks
/// and skipping any locked/in-use files.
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
    clean_dir_shallow(dir, 2, &mut report)?;
    Ok(report)
}

fn clean_dir_shallow(dir: &Path, max_depth: usize, report: &mut CleanReport) -> Result<()> {
    if max_depth == 0 {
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
            // Remove subdirectory only if it is now empty.
            let _ = fs::remove_dir(&path);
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
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$approvedPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$approved = if (Test-Path $approvedPath) { Get-ItemProperty -Path $approvedPath -ErrorAction SilentlyContinue } else { $null }
$res = @()
foreach ($entry in @(
  @{ Path = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'; Enabled = $true },
  @{ Path = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\HardwareForgeDisabledRun'; Enabled = $false }
)) {
  if (Test-Path $entry.Path) {
    $props = Get-ItemProperty -Path $entry.Path
    foreach ($p in $props.PSObject.Properties) {
      if ($p.Name -notlike 'PS*') {
        $isEnabled = $entry.Enabled
        $detail = "$($p.Value)"
        if ($isEnabled -and $approved -and ($approved.PSObject.Properties.Name -contains $p.Name)) {
          $bytes = $approved.($p.Name)
          if ($bytes -and $bytes.Length -gt 0 -and (($bytes[0] -band 1) -eq 1)) {
            $isEnabled = $false
            $detail = "[Desactivado en Administrador de Tareas] $detail"
          }
        }
        $res += @{ id = "$($p.Name)"; name = "$($p.Name.Trim())"; detail = $detail; enabled = $isEnabled }
      }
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
                        detail: format!("[shell:Startup] {}", path.display()),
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
            fs::rename(&src, &dst).with_context(|| {
                format!("No se pudo mover {} a {}", src.display(), dst.display())
            })?;
        }
        return Ok(());
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let escaped = id.replace('\'', "''");
    let run_path = "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    let dis_path = "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\HardwareForgeDisabledRun";
    let app_path =
        "HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";

    // Handles both HardwareForgeDisabledRun and Task Manager's StartupApproved\Run overrides.
    let script = if enable {
        format!(
            "if (Test-Path '{dis_path}') {{ \
               $p = Get-ItemProperty -Path '{dis_path}' -Name '{escaped}' -ErrorAction SilentlyContinue; \
               if ($p) {{ \
                 if (-not (Test-Path '{run_path}')) {{ New-Item -Path '{run_path}' -Force | Out-Null }}; \
                 Set-ItemProperty -Path '{run_path}' -Name '{escaped}' -Value $p.'{escaped}'; \
                 Remove-ItemProperty -Path '{dis_path}' -Name '{escaped}' -ErrorAction SilentlyContinue \
               }} \
             }}; \
             if (Test-Path '{app_path}') {{ \
               $ap = Get-ItemProperty -Path '{app_path}' -Name '{escaped}' -ErrorAction SilentlyContinue; \
               if ($ap) {{ Set-ItemProperty -Path '{app_path}' -Name '{escaped}' -Value ([byte[]](2,0,0,0,0,0,0,0,0,0,0,0)) }} \
             }}"
        )
    } else {
        format!(
            "if (-not (Test-Path '{dis_path}')) {{ New-Item -Path '{dis_path}' -Force | Out-Null }}; \
             $val = (Get-ItemProperty -Path '{run_path}' -Name '{escaped}' -ErrorAction Stop).'{escaped}'; \
             Set-ItemProperty -Path '{dis_path}' -Name '{escaped}' -Value $val; \
             Remove-ItemProperty -Path '{run_path}' -Name '{escaped}'"
        )
    };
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

/// One-click system repair & recovery operations inspired by WinUtil Fixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SystemRepairAction {
    /// Creates an OS-native restore point (`Checkpoint-Computer` on Windows / `tmutil` on macOS).
    CreateRestorePoint,
    /// Scans and repairs corrupted Windows system files (`DISM /RestoreHealth` + `sfc /scannow`).
    DismAndSfc,
    /// Flushes DNS and resets Winsock + TCP/IP stack (`ipconfig /flushdns` + `netsh`).
    NetworkReset,
    /// Resets Windows Update services and clears `SoftwareDistribution\Download` cache.
    WindowsUpdateReset,
}

impl SystemRepairAction {
    /// All repair actions in display order.
    pub const ALL: [SystemRepairAction; 4] = [
        Self::CreateRestorePoint,
        Self::DismAndSfc,
        Self::NetworkReset,
        Self::WindowsUpdateReset,
    ];

    /// Short display title localized for `locale`.
    pub fn title_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::CreateRestorePoint, Locale::Es) => "Crear Punto de Restauración del SO",
            (Self::CreateRestorePoint, Locale::En) => "Create OS Restore Point",
            (Self::CreateRestorePoint, Locale::PtBr) => "Criar Ponto de Restauração do SO",
            (Self::DismAndSfc, Locale::Es) => "Integridad de Windows (DISM + SFC)",
            (Self::DismAndSfc, Locale::En) => "Windows System Integrity (DISM + SFC)",
            (Self::DismAndSfc, Locale::PtBr) => "Integridade do Windows (DISM + SFC)",
            (Self::NetworkReset, Locale::Es) => "Reset Completo de Pila de Red",
            (Self::NetworkReset, Locale::En) => "Full Network Stack Reset",
            (Self::NetworkReset, Locale::PtBr) => "Reset Completo da Pilha de Rede",
            (Self::WindowsUpdateReset, Locale::Es) => "Limpieza y Reset de Windows Update",
            (Self::WindowsUpdateReset, Locale::En) => "Windows Update Cache & Service Reset",
            (Self::WindowsUpdateReset, Locale::PtBr) => "Limpeza e Reset do Windows Update",
        }
    }

    /// Short display title in Spanish.
    pub fn title(self) -> &'static str {
        self.title_for(Locale::Es)
    }

    /// Plain-language explanation localized for `locale`.
    pub fn description_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::CreateRestorePoint, Locale::Es) => {
                "Genera un punto de restauración nativo de Windows (o snapshot local Time Machine en macOS) como respaldo extra."
            }
            (Self::CreateRestorePoint, Locale::En) => {
                "Creates a native Windows restore point (or local Time Machine snapshot on macOS) as an extra safety net."
            }
            (Self::CreateRestorePoint, Locale::PtBr) => {
                "Cria um ponto de restauração nativo do Windows (ou snapshot local do Time Machine no macOS) como backup extra."
            }
            (Self::DismAndSfc, Locale::Es) => {
                "Ejecuta DISM /RestoreHealth y sfc /scannow para detectar y reparar archivos dañados de Windows (puede demorar varios minutos)."
            }
            (Self::DismAndSfc, Locale::En) => {
                "Runs DISM /RestoreHealth and sfc /scannow to detect and repair corrupted Windows system files (may take several minutes)."
            }
            (Self::DismAndSfc, Locale::PtBr) => {
                "Executa DISM /RestoreHealth e sfc /scannow para detectar e reparar arquivos corrompidos do Windows (pode levar alguns minutos)."
            }
            (Self::NetworkReset, Locale::Es) => {
                "Limpia caché DNS y reinicia Winsock + pila TCP/IP (resuelve problemas de latencia, VPN o WSL; requiere reiniciar para efecto total)."
            }
            (Self::NetworkReset, Locale::En) => {
                "Flushes DNS cache and resets Winsock + TCP/IP stack (fixes latency, VPN, or WSL issues; reboot recommended for full effect)."
            }
            (Self::NetworkReset, Locale::PtBr) => {
                "Limpa o cache DNS e reinicia Winsock + pilha TCP/IP (corrige problemas de latência, VPN ou WSL; reinicie para efeito total)."
            }
            (Self::WindowsUpdateReset, Locale::Es) => {
                "Detiene wuauserv/bits, vacía SoftwareDistribution\\Download (recupera gigabytes de caché) y reinicia Windows Update."
            }
            (Self::WindowsUpdateReset, Locale::En) => {
                "Stops wuauserv/bits, clears SoftwareDistribution\\Download (reclaims gigabytes of cache), and restarts Windows Update."
            }
            (Self::WindowsUpdateReset, Locale::PtBr) => {
                "Para wuauserv/bits, limpa SoftwareDistribution\\Download (libera gigabytes de cache) e reinicia o Windows Update."
            }
        }
    }

    /// Plain-language explanation of what the repair does.
    pub fn description(self) -> &'static str {
        self.description_for(Locale::Es)
    }

    /// Whether this repair is supported on the current operating system.
    pub fn supported_on_current_os(self) -> bool {
        #[cfg(target_os = "windows")]
        {
            true
        }
        #[cfg(target_os = "macos")]
        {
            matches!(self, Self::CreateRestorePoint | Self::NetworkReset)
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            false
        }
    }
}

/// Structured output returned after running a [`SystemRepairAction`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemRepairResult {
    pub action: SystemRepairAction,
    pub succeeded: bool,
    pub summary: String,
    pub output_log: String,
    pub duration_ms: u128,
}

/// Returns the auditable Windows PowerShell body executed for `action`.
pub fn windows_repair_script(action: SystemRepairAction) -> &'static str {
    match action {
        SystemRepairAction::CreateRestorePoint => {
            r#"
$drive = "$env:SystemDrive\"
Write-Output "Habilitando Protección del Sistema en $drive..."
Enable-ComputerRestore -Drive $drive -ErrorAction SilentlyContinue
# Allow creating a restore point even if one was created in the last 24h (WinUtil pattern).
$srPath = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore'
if (Test-Path $srPath) {
  Set-ItemProperty -Path $srPath -Name 'SystemRestorePointCreationFrequency' -Type DWord -Value 0 -ErrorAction SilentlyContinue
}
$label = "HardwareForge Backup $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
Write-Output "Creando Punto de Restauración: $label..."
Checkpoint-Computer -Description $label -RestorePointType 'MODIFY_SETTINGS' -ErrorAction Stop
Write-Output "Punto de Restauración creado correctamente."
"#
        }
        SystemRepairAction::DismAndSfc => {
            r#"
Write-Output "=== Paso 1/2: DISM /Online /Cleanup-Image /RestoreHealth ==="
$global:LASTEXITCODE = 0
DISM.exe /Online /Cleanup-Image /RestoreHealth
if ($LASTEXITCODE -ne 0) { throw "DISM devolvió código de salida $LASTEXITCODE" }
Write-Output ""
Write-Output "=== Paso 2/2: sfc /scannow ==="
$global:LASTEXITCODE = 0
sfc.exe /scannow
if ($LASTEXITCODE -ne 0) { throw "SFC devolvió código de salida $LASTEXITCODE" }
Write-Output "Escaneo DISM + SFC completado sin errores críticos."
"#
        }
        SystemRepairAction::NetworkReset => {
            r#"
Write-Output "=== 1/3: ipconfig /flushdns ==="
$global:LASTEXITCODE = 0
ipconfig.exe /flushdns
if ($LASTEXITCODE -ne 0) { throw "ipconfig /flushdns falló ($LASTEXITCODE)" }
Write-Output "=== 2/3: netsh winsock reset ==="
$global:LASTEXITCODE = 0
netsh.exe winsock reset
if ($LASTEXITCODE -ne 0) { throw "netsh winsock reset falló ($LASTEXITCODE)" }
Write-Output "=== 3/3: netsh int ip reset ==="
$global:LASTEXITCODE = 0
netsh.exe int ip reset
Write-Output "Pila de red restablecida. Se recomienda reiniciar Windows para aplicar cambios completos."
"#
        }
        SystemRepairAction::WindowsUpdateReset => {
            r#"
Write-Output "Deteniendo servicios de Windows Update (wuauserv, bits, cryptsvc)..."
foreach ($svc in @('wuauserv', 'bits', 'cryptsvc')) {
  Stop-Service -Name $svc -Force -ErrorAction SilentlyContinue
}
$dl = Join-Path $env:SystemRoot 'SoftwareDistribution\Download'
$freed = 0L
if (Test-Path $dl) {
  Get-ChildItem -Path $dl -Recurse -Force -ErrorAction SilentlyContinue | ForEach-Object {
    if (-not $_.PSIsContainer) { $freed += $_.Length }
  }
  Get-ChildItem -Path $dl -Force -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
}
$mb = [math]::Round($freed / 1MB, 1)
Write-Output "Caché limpiada en SoftwareDistribution\Download (~$mb MB liberados)."
Write-Output "Reiniciando servicios de Windows Update..."
foreach ($svc in @('cryptsvc', 'bits', 'wuauserv')) {
  Start-Service -Name $svc -ErrorAction SilentlyContinue
}
Write-Output "Servicios de Windows Update reiniciados correctamente."
"#
        }
    }
}

/// Runs a [`SystemRepairAction`] on the current OS, prompting for admin privileges once.
pub fn run_system_repair(action: SystemRepairAction) -> SystemRepairResult {
    let start = std::time::Instant::now();
    #[cfg(target_os = "windows")]
    {
        run_windows_repair(action, start)
    }
    #[cfg(target_os = "macos")]
    {
        run_macos_repair(action, start)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        SystemRepairResult {
            action,
            succeeded: false,
            summary: "Operación no soportada en este sistema operativo.".into(),
            output_log: String::new(),
            duration_ms: start.elapsed().as_millis(),
        }
    }
}

#[cfg(target_os = "windows")]
fn run_windows_repair(action: SystemRepairAction, start: std::time::Instant) -> SystemRepairResult {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let fail = |msg: String| SystemRepairResult {
        action,
        succeeded: false,
        summary: msg.clone(),
        output_log: msg,
        duration_ms: start.elapsed().as_millis(),
    };

    let Ok(mut script_file) = tempfile::Builder::new()
        .prefix("hardware-forge-repair-")
        .suffix(".ps1")
        .tempfile()
    else {
        return fail("No se pudo crear el script temporal de reparación.".into());
    };
    let Ok(log_tmp) = tempfile::Builder::new()
        .prefix("hardware-forge-repair-log-")
        .suffix(".txt")
        .tempfile()
    else {
        return fail("No se pudo crear archivo temporal de salida.".into());
    };
    let log_path = log_tmp.into_temp_path();
    let log_esc = log_path.to_string_lossy().replace('\'', "''");
    let body = windows_repair_script(action);
    let full_script = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n\
         $ErrorActionPreference = 'Stop'\n\
         $logPath = '{log_esc}'\n\
         try {{\n\
           $out = (& {{\n{body}\n}} *>&1 | Out-String)\n\
           $out | Set-Content -Path $logPath -Encoding UTF8\n\
           exit 0\n\
         }} catch {{\n\
           $err = ($_ | Out-String)\n\
           $err | Add-Content -Path $logPath -Encoding UTF8\n\
           exit 1\n\
         }}\n"
    );

    if script_file
        .write_all(full_script.as_bytes())
        .and_then(|_| script_file.flush())
        .is_err()
    {
        return fail("No se pudo escribir el script temporal de reparación.".into());
    }
    let script_path = script_file.into_temp_path();
    let script_esc = script_path.to_string_lossy().replace('\'', "''");

    let output = match Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &format!(
                "try {{ $p = Start-Process powershell -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '{script_esc}'); exit $p.ExitCode }} catch {{ exit 1223 }}"
            ),
        ])
        .output()
    {
        Ok(o) => o,
        Err(err) => return fail(format!("No se pudo iniciar la reparación elevada: {err}")),
    };

    if output.status.code() == Some(1223) {
        return fail("Autorización de administrador (UAC) cancelada por el usuario.".into());
    }

    let log_text = fs::read_to_string(&log_path)
        .unwrap_or_default()
        .trim_start_matches('\u{feff}')
        .trim()
        .to_string();
    let succeeded = output.status.success();
    let summary = if succeeded {
        format!("{} completado correctamente.", action.title())
    } else {
        let first_err = log_text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("El comando devolvió un código de error");
        format!(
            "{} finalizó con error: {}",
            action.title(),
            first_err.trim()
        )
    };

    SystemRepairResult {
        action,
        succeeded,
        summary,
        output_log: log_text,
        duration_ms: start.elapsed().as_millis(),
    }
}

#[cfg(target_os = "macos")]
fn run_macos_repair(action: SystemRepairAction, start: std::time::Instant) -> SystemRepairResult {
    use std::process::Command;

    match action {
        SystemRepairAction::CreateRestorePoint => {
            match Command::new("tmutil").arg("localsnapshot").output() {
                Ok(out) if out.status.success() => SystemRepairResult {
                    action,
                    succeeded: true,
                    summary: "Snapshot local de Time Machine creado correctamente.".into(),
                    output_log: String::from_utf8_lossy(&out.stdout).trim().to_string(),
                    duration_ms: start.elapsed().as_millis(),
                },
                Ok(out) => SystemRepairResult {
                    action,
                    succeeded: false,
                    summary: "tmutil localsnapshot devolvió error.".into(),
                    output_log: String::from_utf8_lossy(&out.stderr).trim().to_string(),
                    duration_ms: start.elapsed().as_millis(),
                },
                Err(err) => SystemRepairResult {
                    action,
                    succeeded: false,
                    summary: format!("No se pudo ejecutar tmutil: {err}"),
                    output_log: String::new(),
                    duration_ms: start.elapsed().as_millis(),
                },
            }
        }
        SystemRepairAction::NetworkReset => {
            let script = "do shell script \"dscacheutil -flushcache && killall -HUP mDNSResponder\" with administrator privileges";
            match Command::new("osascript").args(["-e", script]).output() {
                Ok(out) if out.status.success() => SystemRepairResult {
                    action,
                    succeeded: true,
                    summary: "Caché DNS y mDNSResponder reiniciados en macOS.".into(),
                    output_log: "dscacheutil -flushcache && killall -HUP mDNSResponder: OK".into(),
                    duration_ms: start.elapsed().as_millis(),
                },
                Ok(out) => SystemRepairResult {
                    action,
                    succeeded: false,
                    summary: "Reset de red cancelado o con error.".into(),
                    output_log: String::from_utf8_lossy(&out.stderr).trim().to_string(),
                    duration_ms: start.elapsed().as_millis(),
                },
                Err(err) => SystemRepairResult {
                    action,
                    succeeded: false,
                    summary: format!("No se pudo solicitar elevación en macOS: {err}"),
                    output_log: String::new(),
                    duration_ms: start.elapsed().as_millis(),
                },
            }
        }
        SystemRepairAction::DismAndSfc | SystemRepairAction::WindowsUpdateReset => {
            SystemRepairResult {
                action,
                succeeded: false,
                summary: "Esta herramienta de reparación es exclusiva de Windows.".into(),
                output_log: String::new(),
                duration_ms: start.elapsed().as_millis(),
            }
        }
    }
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
        let sub = dir.path().join("nested");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("c.tmp"), vec![3u8; 1024]).unwrap();

        let report = clean_temp_dir(dir.path()).unwrap();
        assert_eq!(report.removed_files, 3);
        assert_eq!(report.freed_bytes, 7168);
        assert!(!sub.exists());
    }

    #[test]
    fn system_repair_scripts_cover_all_actions_and_check_exit_codes() {
        let rp = windows_repair_script(SystemRepairAction::CreateRestorePoint);
        assert!(rp.contains("Checkpoint-Computer"));
        assert!(rp.contains("Enable-ComputerRestore"));

        let dism = windows_repair_script(SystemRepairAction::DismAndSfc);
        assert!(dism.contains("DISM.exe /Online /Cleanup-Image /RestoreHealth"));
        assert!(dism.contains("sfc.exe /scannow"));
        assert!(dism.contains("$LASTEXITCODE"));

        let net = windows_repair_script(SystemRepairAction::NetworkReset);
        assert!(net.contains("ipconfig.exe /flushdns"));
        assert!(net.contains("netsh.exe winsock reset"));
        assert!(net.contains("netsh.exe int ip reset"));

        let wu = windows_repair_script(SystemRepairAction::WindowsUpdateReset);
        assert!(wu.contains("wuauserv"));
        assert!(wu.contains("SoftwareDistribution\\Download"));
    }
}
