//! Windows implementation of [`SystemAdapter`].
//!
//! Uses built-in Windows tooling (`powercfg` and a single consolidated
//! PowerShell JSON query with `CREATE_NO_WINDOW`) so inspecting system settings
//! never flashes console windows or stalls the UI thread. Elevation is
//! requested on demand via a single UAC prompt when applying changes.

use crate::platform::{
    ExecutionPlan, ExecutionReport, HardwareExtras, PlannedCommand, PlatformKind, SettingChange,
    SettingKey, SystemAdapter, SystemSettingsState, parse_valid_dns_ips,
};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::process::Command;

/// Prevents hidden child `powershell`/`powercfg` processes from flashing console windows.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Standard Windows Power Plan GUIDs.
const SCHEME_BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
const SCHEME_HIGH_PERFORMANCE: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
const SCHEME_ULTIMATE_PERFORMANCE: &str = "e9a42b02-d5df-448d-aa00-03f14749eb61";
const SCHEME_POWER_SAVER: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";
const SUBGROUP_USB: &str = "2a737441-1930-4402-8d77-b2bebba308a3";
const SETTING_USB_SELECTIVE_SUSPEND: &str = "48e6b7a6-50f5-4782-a5d4-53bb8f07e226";

#[derive(Debug, Default, Deserialize)]
struct WinStateJson {
    #[serde(default)]
    iface: String,
    #[serde(default)]
    dns: String,
    #[serde(default)]
    eee: String,
    #[serde(default)]
    int_mod: String,
    #[serde(default)]
    game_mode: Option<u32>,
    #[serde(default)]
    priority: Option<u32>,
    #[serde(default)]
    hags: Option<u32>,
    #[serde(default)]
    mouse_speed: String,
    #[serde(default)]
    do_mode: Option<u32>,
    #[serde(default)]
    bg_disabled: Option<u32>,
    #[serde(default)]
    telemetry: Option<u32>,
    #[serde(default)]
    has_battery: bool,
    #[serde(default)]
    hibernate_enabled: Option<u32>,
    #[serde(default)]
    long_paths: Option<u32>,
    #[serde(default)]
    end_task: Option<u32>,
    #[serde(default)]
    bing_disabled: Option<u32>,
    #[serde(default)]
    mpo_mode: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct WinExtrasJson {
    #[serde(default)]
    gpu: String,
    #[serde(default)]
    disk_count: u32,
    #[serde(default)]
    disk_bad: String,
    #[serde(default)]
    battery: String,
    #[serde(default)]
    ram_count: u32,
    #[serde(default)]
    ram_mhz: u32,
    #[serde(default)]
    net_name: String,
    #[serde(default)]
    net_speed: String,
}

/// Shared PowerShell snippet selecting the primary physical active adapter
/// (via IPv4 default route + HardwareInterface), avoiding WSL/Hyper-V virtual switches.
const PS_SELECT_PRIMARY_ADAPTER: &str = r#"
$route = Get-NetRoute -DestinationPrefix '0.0.0.0/0' -AddressFamily IPv4 -ErrorAction SilentlyContinue | Sort-Object RouteMetric, InterfaceMetric | Select-Object -First 1
$phys = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Up' -and $_.HardwareInterface -eq $true }
$net = $null
if ($route) { $net = $phys | Where-Object { $_.ifIndex -eq $route.ifIndex } | Select-Object -First 1 }
if (-not $net) { $net = $phys | Select-Object -First 1 }
if (-not $net) { $net = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Up' -and $_.Name -notlike 'vEthernet*' -and $_.Name -notlike '*WSL*' } | Select-Object -First 1 }
if (-not $net) { $net = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object Status -eq 'Up' | Select-Object -First 1 }
"#;

/// Native Windows system adapter.
pub struct WindowsAdapter;

impl SystemAdapter for WindowsAdapter {
    fn platform(&self) -> PlatformKind {
        PlatformKind::Windows
    }

    fn read_system_state(&self) -> Result<SystemSettingsState> {
        let scheme_out = run_stdout("powercfg", &["/getactivescheme"]).unwrap_or_default();
        let power_mode = parse_windows_power_scheme(&scheme_out);

        let standby_out = run_stdout(
            "powercfg",
            &["/query", "SCHEME_CURRENT", "SUB_SLEEP", "STANDBYIDLE"],
        )
        .unwrap_or_default();
        let video_out = run_stdout(
            "powercfg",
            &["/query", "SCHEME_CURRENT", "SUB_VIDEO", "VIDEOIDLE"],
        )
        .unwrap_or_default();
        let ac_sleep_minutes = resolve_windows_ac_sleep_minutes(&standby_out, &video_out);

        let usb_out = run_stdout(
            "powercfg",
            &[
                "/query",
                "SCHEME_CURRENT",
                SUBGROUP_USB,
                SETTING_USB_SELECTIVE_SUSPEND,
            ],
        )
        .unwrap_or_default();
        let usb_selective_suspend = match parse_powercfg_ac_raw(&usb_out) {
            Some(0) => "disabled".to_string(),
            Some(_) => "enabled".to_string(),
            None => "n/a".to_string(),
        };

        // Single consolidated PowerShell call returning JSON (avoids multiple cold-start overheads).
        let ps_script = format!(
            r#"{PS_SELECT_PRIMARY_ADAPTER}
$iface = if ($net) {{ $net.Name }} else {{ 'Ethernet' }}
$dns = ''
if ($net -and $net.InterfaceGuid) {{
  $tcpReg = Get-ItemProperty -Path "HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\$($net.InterfaceGuid)" -ErrorAction SilentlyContinue
  if ($tcpReg -and $tcpReg.NameServer) {{
    $parts = ($tcpReg.NameServer -split '[,\s]+' | Where-Object {{ $_.Trim() -ne '' }})
    if ($parts) {{ $dns = $parts -join ', ' }}
  }}
}}
$eeeProp = Get-NetAdapterAdvancedProperty -Name $iface -RegistryKeyword '*EEE' -ErrorAction SilentlyContinue | Select-Object -First 1
$eee = if ($eeeProp) {{ "$($eeeProp.RegistryValue -join ',')" }} else {{ '' }}
$imProp = Get-NetAdapterAdvancedProperty -Name $iface -RegistryKeyword '*InterruptModeration' -ErrorAction SilentlyContinue | Select-Object -First 1
$intMod = if ($imProp) {{ "$($imProp.RegistryValue -join ',')" }} else {{ '' }}
$gm = (Get-ItemProperty -Path 'HKCU:\Software\Microsoft\GameBar' -Name 'AutoGameModeEnabled' -ErrorAction SilentlyContinue).AutoGameModeEnabled
$pr = (Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\PriorityControl' -Name 'Win32PrioritySeparation' -ErrorAction SilentlyContinue).Win32PrioritySeparation
$hags = (Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' -Name 'HwSchMode' -ErrorAction SilentlyContinue).HwSchMode
$ms = (Get-ItemProperty -Path 'HKCU:\Control Panel\Mouse' -Name 'MouseSpeed' -ErrorAction SilentlyContinue).MouseSpeed
$doMode = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization' -Name 'DODownloadMode' -ErrorAction SilentlyContinue).DODownloadMode
$bgDis = (Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications' -Name 'GlobalUserDisabled' -ErrorAction SilentlyContinue).GlobalUserDisabled
$tel = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\DataCollection' -Name 'AllowTelemetry' -ErrorAction SilentlyContinue).AllowTelemetry
$hasBatt = [bool](Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue)
$hib = (Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\Power' -Name 'HibernateEnabled' -ErrorAction SilentlyContinue).HibernateEnabled
$lp = (Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' -Name 'LongPathsEnabled' -ErrorAction SilentlyContinue).LongPathsEnabled
$et = (Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced\TaskbarDeveloperSettings' -Name 'TaskbarEndTask' -ErrorAction SilentlyContinue).TaskbarEndTask
$bing = (Get-ItemProperty -Path 'HKCU:\Software\Policies\Microsoft\Windows\Explorer' -Name 'DisableSearchBoxSuggestions' -ErrorAction SilentlyContinue).DisableSearchBoxSuggestions
$mpo = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows\Dwm' -Name 'OverlayTestMode' -ErrorAction SilentlyContinue).OverlayTestMode
@{{
  iface = "$iface"; dns = "$dns"; eee = "$eee"; int_mod = "$intMod";
  game_mode = $gm; priority = $pr; hags = $hags;
  mouse_speed = if ($null -ne $ms) {{ "$ms" }} else {{ '' }};
  do_mode = $doMode; bg_disabled = $bgDis; telemetry = $tel;
  has_battery = $hasBatt; hibernate_enabled = $hib;
  long_paths = $lp; end_task = $et; bing_disabled = $bing; mpo_mode = $mpo
}} | ConvertTo-Json -Compress
"#
        );

        let parsed: WinStateJson = run_ps(&ps_script)
            .and_then(|raw| serde_json::from_str(raw.trim()).ok())
            .unwrap_or_default();

        let primary_network_service = non_empty_or(parsed.iface, "Ethernet");
        let dns_servers = non_empty_or(parsed.dns, "system");
        let network_power_saving = parse_nic_toggle(&parsed.eee, "disabled", "enabled");
        let network_low_latency = parse_nic_toggle(&parsed.int_mod, "optimized", "default");
        let game_mode = if parsed.game_mode == Some(1) {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        };
        let foreground_priority = if parsed.priority == Some(38) {
            "foreground".to_string()
        } else {
            "balanced".to_string()
        };
        let gpu_hardware_scheduling = match parsed.hags {
            Some(2) => "enabled".to_string(),
            Some(_) => "disabled".to_string(),
            None => "n/a".to_string(),
        };
        let mouse_acceleration = if parsed.mouse_speed.trim() == "0" {
            "disabled".to_string()
        } else {
            "enabled".to_string()
        };
        let delivery_optimization = if parsed.do_mode == Some(0) {
            "disabled".to_string()
        } else {
            "enabled".to_string()
        };
        let background_apps = if parsed.bg_disabled == Some(1) {
            "disabled".to_string()
        } else {
            "enabled".to_string()
        };
        let windows_telemetry = if parsed.telemetry == Some(0) {
            "disabled".to_string()
        } else {
            "enabled".to_string()
        };
        // Never disable hibernation on laptops (battery present) — expose as `n/a`.
        let hibernation = if parsed.has_battery {
            "n/a".to_string()
        } else if parsed.hibernate_enabled == Some(0) {
            "disabled".to_string()
        } else {
            "enabled".to_string()
        };
        let long_paths_enabled = if parsed.long_paths == Some(1) {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        };
        let end_task_on_taskbar = if parsed.end_task == Some(1) {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        };
        let bing_start_search = if parsed.bing_disabled == Some(1) {
            "disabled".to_string()
        } else {
            "enabled".to_string()
        };
        let multiplane_overlay = if parsed.mpo_mode == Some(5) {
            "disabled".to_string()
        } else {
            "enabled".to_string()
        };

        Ok(SystemSettingsState {
            platform: PlatformKind::Windows,
            primary_network_service,
            power_mode,
            ac_sleep_minutes,
            dns_servers,
            network_power_saving,
            network_low_latency,
            game_mode,
            foreground_priority,
            usb_selective_suspend,
            gpu_hardware_scheduling,
            mouse_acceleration,
            delivery_optimization,
            background_apps,
            windows_telemetry,
            hibernation,
            long_paths_enabled,
            end_task_on_taskbar,
            bing_start_search,
            multiplane_overlay,
        })
    }

    fn read_hardware_extras(&self) -> HardwareExtras {
        let ps_script = format!(
            r#"{PS_SELECT_PRIMARY_ADAPTER}
$gpus = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Where-Object {{ $_.Name }})
$filteredGpus = @($gpus | Where-Object {{ $_.Name -notlike '*Basic Display*' }})
if ($filteredGpus.Count -gt 0) {{ $gpus = $filteredGpus }}
$gpuNames = @($gpus | ForEach-Object {{
  $vram = if ($_.AdapterRAM -and $_.AdapterRAM -gt 0) {{
    $gb = [math]::Round($_.AdapterRAM / 1GB, 1)
    if ($gb -ge 0.5) {{ " ($gb GB)" }} else {{ '' }}
  }} else {{ '' }}
  "$($_.Name)$vram"
}} | Select-Object -Unique)
$gpu = $gpuNames -join ' + '
$disks = @(Get-PhysicalDisk -ErrorAction SilentlyContinue)
$bad = @($disks | Where-Object {{ $_.HealthStatus -ne 'Healthy' }})
$diskBad = ($bad | ForEach-Object {{ "$($_.FriendlyName): $($_.HealthStatus)" }}) -join ', '
$battObj = Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1
$battParts = @()
if ($battObj -and $null -ne $battObj.EstimatedChargeRemaining) {{
  $battParts += "$($battObj.EstimatedChargeRemaining)%"
  $designCap = (Get-CimInstance -Namespace root\wmi -ClassName BatteryStaticData -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty DesignedCapacity)
  $fullCap = (Get-CimInstance -Namespace root\wmi -ClassName BatteryFullChargedCapacity -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullChargedCapacity)
  if ($designCap -and $fullCap -and $designCap -gt 0) {{
    $health = [math]::Min(100, [math]::Round(($fullCap / $designCap) * 100))
    $battParts += "Salud $health%"
  }}
  $cycles = (Get-CimInstance -Namespace root\wmi -ClassName BatteryCycleCount -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty CycleCount)
  if ($cycles -and $cycles -gt 0) {{
    $battParts += "$cycles ciclos"
  }}
}}
$batt = $battParts -join ' · '
$ramSticks = @(Get-CimInstance Win32_PhysicalMemory -ErrorAction SilentlyContinue)
$ramMhz = 0
if ($ramSticks.Count -gt 0) {{
  $spd = $ramSticks[0].ConfiguredClockSpeed
  if (-not $spd) {{ $spd = $ramSticks[0].Speed }}
  if ($spd) {{ $ramMhz = [int]$spd }}
}}
@{{
  gpu = "$gpu"
  disk_count = $disks.Count
  disk_bad = "$diskBad"
  battery = "$batt"
  ram_count = $ramSticks.Count
  ram_mhz = $ramMhz
  net_name = if ($net) {{ "$($net.Name)" }} else {{ '' }}
  net_speed = if ($net) {{ "$($net.LinkSpeed)" }} else {{ '' }}
}} | ConvertTo-Json -Compress
"#
        );

        let parsed: WinExtrasJson = run_ps(&ps_script)
            .and_then(|raw| serde_json::from_str(raw.trim()).ok())
            .unwrap_or_default();

        let disk_health_summary = if !parsed.disk_bad.trim().is_empty() {
            format!("SMART Alerta ({})", parsed.disk_bad.trim())
        } else if parsed.disk_count > 0 {
            format!("SMART Healthy ({} discos)", parsed.disk_count)
        } else {
            "Salud de disco no reportada".to_string()
        };

        let ram_details = if parsed.ram_count > 0 && parsed.ram_mhz > 0 {
            format!("{} módulos · {} MHz", parsed.ram_count, parsed.ram_mhz)
        } else if parsed.ram_mhz > 0 {
            format!("{} MHz", parsed.ram_mhz)
        } else {
            "DDR RAM".to_string()
        };

        let link_speed_summary = if !parsed.net_name.trim().is_empty() {
            if !parsed.net_speed.trim().is_empty() {
                format!("{} · {}", parsed.net_name.trim(), parsed.net_speed.trim())
            } else {
                parsed.net_name.trim().to_string()
            }
        } else {
            "Adaptador de red activo".to_string()
        };

        let has_battery = !parsed.battery.trim().is_empty();
        let mut battery_summary = non_empty_or(parsed.battery, "Desktop / Alimentación AC");
        if has_battery {
            let powercfg_a = run_stdout("powercfg", &["/a"]).unwrap_or_default();
            if detect_windows_modern_standby(&powercfg_a) {
                battery_summary = format!("{battery_summary} · S0ix");
            }
        }

        HardwareExtras {
            gpu_summary: non_empty_or(parsed.gpu, "Adaptador de pantalla Windows"),
            battery_summary,
            disk_health_summary,
            ram_details,
            link_speed_summary,
        }
    }

    fn build_apply_plan(&self, changes: &[SettingChange]) -> ExecutionPlan {
        let commands: Vec<PlannedCommand> = changes.iter().map(command_for_change).collect();
        let requires_elevation = commands.iter().any(|c| c.requires_elevation);
        ExecutionPlan {
            commands,
            requires_elevation,
        }
    }

    fn execute_plan(&self, plan: &ExecutionPlan) -> Result<ExecutionReport> {
        if plan.commands.is_empty() {
            return Ok(ExecutionReport {
                applied_count: 0,
                stdout: String::new(),
                stderr: String::new(),
                succeeded: true,
            });
        }

        // Split user-scoped commands (e.g., HKCU GameBar) from elevated commands so
        // non-admin accounts elevating with another admin's credentials still write
        // HKCU keys to the real interactive user's hive.
        let (user_cmds, elevated_cmds): (Vec<&PlannedCommand>, Vec<&PlannedCommand>) = plan
            .commands
            .iter()
            .partition(|cmd| !cmd.requires_elevation);

        let mut total_applied = 0usize;
        let mut stdout_acc = String::new();
        let mut stderr_acc = String::new();

        if !user_cmds.is_empty() {
            let rep = run_ps_batch(&user_cmds, false)?;
            total_applied += rep.applied_count;
            stdout_acc.push_str(&rep.stdout);
            stderr_acc.push_str(&rep.stderr);
            if !rep.succeeded {
                return Ok(ExecutionReport {
                    applied_count: total_applied,
                    stdout: stdout_acc,
                    stderr: stderr_acc,
                    succeeded: false,
                });
            }
        }

        if !elevated_cmds.is_empty() {
            let rep = run_ps_batch(&elevated_cmds, true)?;
            total_applied += rep.applied_count;
            stdout_acc.push_str(&rep.stdout);
            stderr_acc.push_str(&rep.stderr);
            if !rep.succeeded {
                return Ok(ExecutionReport {
                    applied_count: total_applied,
                    stdout: stdout_acc,
                    stderr: stderr_acc,
                    succeeded: false,
                });
            }
        }

        Ok(ExecutionReport {
            applied_count: total_applied,
            stdout: stdout_acc,
            stderr: stderr_acc,
            succeeded: true,
        })
    }
}

/// Runs a batch of PowerShell commands in a unique `tempfile`, checking `$LASTEXITCODE`
/// after every command (since `$ErrorActionPreference = 'Stop'` ignores native binaries
/// like `powercfg`) and tracking the exact count of applied commands on partial failure.
fn run_ps_batch(commands: &[&PlannedCommand], elevated: bool) -> Result<ExecutionReport> {
    let mut script_file = tempfile::Builder::new()
        .prefix("hardware-forge-apply-")
        .suffix(".ps1")
        .tempfile()
        .with_context(|| "No se pudo crear el script temporal PowerShell")?;
    let err_path = tempfile::Builder::new()
        .prefix("hardware-forge-err-")
        .suffix(".txt")
        .tempfile()
        .with_context(|| "No se pudo crear archivo temporal de errores")?
        .into_temp_path();
    let count_path = tempfile::Builder::new()
        .prefix("hardware-forge-cnt-")
        .suffix(".txt")
        .tempfile()
        .with_context(|| "No se pudo crear archivo temporal de progreso")?
        .into_temp_path();

    let err_escaped = ps_escape(&err_path.to_string_lossy());
    let count_escaped = ps_escape(&count_path.to_string_lossy());

    let mut script = String::from("$ErrorActionPreference = 'Stop'\n$applied = 0\ntry {\n");
    for cmd in commands {
        script.push_str("  $global:LASTEXITCODE = 0\n  ");
        script.push_str(&cmd.command_preview);
        script.push_str("\n  if ($LASTEXITCODE -ne 0) { throw \"Comando falló con código de salida $LASTEXITCODE\" }\n  $applied++\n");
    }
    script.push_str(&format!(
        "}} catch {{\n  ($_ | Out-String) | Set-Content -Path '{err_escaped}' -Encoding UTF8\n  $applied | Set-Content -Path '{count_escaped}' -Encoding UTF8\n  exit 1\n}}\n$applied | Set-Content -Path '{count_escaped}' -Encoding UTF8\n"
    ));

    script_file.write_all(script.as_bytes())?;
    script_file.flush()?;
    let script_path = script_file.into_temp_path();

    let output = if elevated {
        let escaped = ps_escape(&script_path.to_string_lossy());
        Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &format!(
                    "try {{ $p = Start-Process powershell -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '{escaped}'); exit $p.ExitCode }} catch {{ Write-Error $_.Exception.Message; exit 1223 }}"
                ),
            ])
            .output()
            .with_context(|| "No se pudo solicitar elevación UAC en Windows")?
    } else {
        Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script_path.to_string_lossy(),
            ])
            .output()
            .with_context(|| "No se pudo ejecutar PowerShell")?
    };

    let captured_err = fs::read_to_string(&err_path).unwrap_or_default();
    let applied_count = fs::read_to_string(&count_path)
        .ok()
        .and_then(|s| {
            s.trim()
                .trim_start_matches('\u{feff}')
                .parse::<usize>()
                .ok()
        })
        .unwrap_or_else(|| {
            if output.status.success() {
                commands.len()
            } else {
                0
            }
        });

    let stderr = if !captured_err.trim().is_empty() {
        captured_err
    } else if output.status.code() == Some(1223) {
        "Autorización de administrador (UAC) cancelada por el usuario.".to_string()
    } else {
        String::from_utf8_lossy(&output.stderr).to_string()
    };

    Ok(ExecutionReport {
        applied_count,
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr,
        succeeded: output.status.success(),
    })
}

/// Builds the exact PowerShell command for a single Windows setting change.
pub fn command_for_change(change: &SettingChange) -> PlannedCommand {
    let iface = ps_escape(&change.network_service);
    match change.key {
        SettingKey::PowerMode => {
            // On Windows 11 Modern Standby (S0ix) laptops, classic High Performance / Power Saver
            // schemes may be restricted; attempt activation/duplication and fall back cleanly
            // to SCHEME_BALANCED without aborting the rest of the optimization batch.
            let cmd = match change.target_value.as_str() {
                "low_power" => format!(
                    "powercfg /setactive {SCHEME_POWER_SAVER} 2>$null ; if ($LASTEXITCODE -ne 0) {{ $dup = (powercfg /duplicatescheme {SCHEME_POWER_SAVER} 2>$null | Out-String); if ($dup -match '([0-9a-f-]{{36}})') {{ powercfg /setactive $Matches[1] 2>$null }} }}; if ($LASTEXITCODE -ne 0) {{ powercfg /setactive {SCHEME_BALANCED} 2>$null | Out-Null; $global:LASTEXITCODE = 0 }}"
                ),
                "high_performance" => format!(
                    // Desktop PCs (no battery) activate/duplicate Ultimate Performance; laptops use High Performance.
                    "$guid = if (Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue) {{ '{SCHEME_HIGH_PERFORMANCE}' }} else {{ '{SCHEME_ULTIMATE_PERFORMANCE}' }}; powercfg /setactive $guid 2>$null ; if ($LASTEXITCODE -ne 0) {{ $dup = (powercfg /duplicatescheme $guid 2>$null | Out-String); if ($dup -match '([0-9a-f-]{{36}})') {{ powercfg /setactive $Matches[1] 2>$null }} else {{ powercfg /setactive {SCHEME_HIGH_PERFORMANCE} 2>$null }} }}; if ($LASTEXITCODE -ne 0) {{ powercfg /setactive {SCHEME_BALANCED} 2>$null | Out-Null; $global:LASTEXITCODE = 0 }}"
                ),
                _ => format!(
                    "powercfg /setactive {SCHEME_BALANCED} 2>$null ; if ($LASTEXITCODE -ne 0) {{ $dup = (powercfg /duplicatescheme {SCHEME_BALANCED} 2>$null | Out-String); if ($dup -match '([0-9a-f-]{{36}})') {{ powercfg /setactive $Matches[1] 2>$null }} }}; if ($LASTEXITCODE -ne 0) {{ $global:LASTEXITCODE = 0 }}"
                ),
            };
            PlannedCommand {
                key: change.key,
                description: format!("Activar plan de energía '{}'", change.target_value),
                command_preview: cmd,
                requires_elevation: true,
            }
        }
        SettingKey::AcSleepMinutes => {
            let mins: u32 = change.target_value.parse().unwrap_or(15);
            PlannedCommand {
                key: change.key,
                description: format!("Ajustar suspensión AC a {} min", mins),
                command_preview: format!(
                    "powercfg /change monitor-timeout-ac {mins} ; if ($LASTEXITCODE -ne 0) {{ throw 'powercfg monitor-timeout-ac falló' }} ; powercfg /change standby-timeout-ac {mins}"
                ),
                requires_elevation: true,
            }
        }
        SettingKey::DnsServers => {
            let cmd = match parse_valid_dns_ips(&change.target_value) {
                Ok(ips) if ips.is_empty() => format!(
                    "Set-DnsClientServerAddress -InterfaceAlias '{}' -ResetServerAddresses ; ipconfig /flushdns | Out-Null",
                    iface
                ),
                Ok(ips) => {
                    let list: Vec<String> = ips.iter().map(|ip| format!("'{ip}'")).collect();
                    format!(
                        "Set-DnsClientServerAddress -InterfaceAlias '{}' -ServerAddresses ({}) ; ipconfig /flushdns | Out-Null",
                        iface,
                        list.join(", ")
                    )
                }
                Err(_) => "throw 'Dirección IP DNS inválida en el plan de ejecución'".to_string(),
            };
            PlannedCommand {
                key: change.key,
                description: format!(
                    "Configurar DNS en {} -> {}",
                    change.network_service, change.target_value
                ),
                command_preview: cmd,
                requires_elevation: true,
            }
        }
        SettingKey::NetworkPowerSaving => {
            let reg_val = if change.target_value == "disabled" {
                0
            } else {
                1
            };
            PlannedCommand {
                key: change.key,
                description: format!(
                    "Energy-Efficient Ethernet (*EEE) -> {}",
                    change.target_value
                ),
                command_preview: format!(
                    "if (Get-NetAdapterAdvancedProperty -Name '{iface}' -RegistryKeyword '*EEE' -ErrorAction SilentlyContinue) {{ Set-NetAdapterAdvancedProperty -Name '{iface}' -RegistryKeyword '*EEE' -RegistryValue {reg_val} }} elseif (Get-NetAdapterAdvancedProperty -Name '{iface}' -RegistryKeyword 'EEELinkAdvertisement' -ErrorAction SilentlyContinue) {{ Set-NetAdapterAdvancedProperty -Name '{iface}' -RegistryKeyword 'EEELinkAdvertisement' -RegistryValue {reg_val} }}"
                ),
                requires_elevation: true,
            }
        }
        SettingKey::NetworkLowLatency => {
            let reg_val = if change.target_value == "optimized" {
                0
            } else {
                1
            };
            PlannedCommand {
                key: change.key,
                description: format!(
                    "Interrupt Moderation (*InterruptModeration) -> {}",
                    if reg_val == 0 { "Disabled" } else { "Enabled" }
                ),
                command_preview: format!(
                    "if (Get-NetAdapterAdvancedProperty -Name '{iface}' -RegistryKeyword '*InterruptModeration' -ErrorAction SilentlyContinue) {{ Set-NetAdapterAdvancedProperty -Name '{iface}' -RegistryKeyword '*InterruptModeration' -RegistryValue {reg_val} }}"
                ),
                requires_elevation: true,
            }
        }
        SettingKey::GameMode => {
            let val = if change.target_value == "enabled" {
                1
            } else {
                0
            };
            PlannedCommand {
                key: change.key,
                description: format!("Windows Game Mode -> {}", change.target_value),
                command_preview: format!(
                    "if (-not (Test-Path 'HKCU:\\Software\\Microsoft\\GameBar')) {{ New-Item -Path 'HKCU:\\Software\\Microsoft\\GameBar' -Force | Out-Null }}; Set-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\GameBar' -Name 'AutoGameModeEnabled' -Type DWord -Value {}",
                    val
                ),
                requires_elevation: false,
            }
        }
        SettingKey::ForegroundPriority => {
            // 0x26 (38 decimal) boosts short foreground quantums; 0x02 (2) is Windows default.
            let val = if change.target_value == "foreground" {
                38
            } else {
                2
            };
            PlannedCommand {
                key: change.key,
                description: format!("Win32PrioritySeparation -> {}", val),
                command_preview: format!(
                    "Set-ItemProperty -Path 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\PriorityControl' -Name 'Win32PrioritySeparation' -Type DWord -Value {}",
                    val
                ),
                requires_elevation: true,
            }
        }
        SettingKey::UsbSelectiveSuspend => {
            let val = if change.target_value == "disabled" {
                0
            } else {
                1
            };
            PlannedCommand {
                key: change.key,
                description: format!("Suspensión selectiva USB (AC) -> {}", change.target_value),
                command_preview: format!(
                    "powercfg /setacvalueindex SCHEME_CURRENT {SUBGROUP_USB} {SETTING_USB_SELECTIVE_SUSPEND} {val} ; if ($LASTEXITCODE -ne 0) {{ throw 'powercfg setacvalueindex USB falló' }} ; powercfg /setactive SCHEME_CURRENT"
                ),
                requires_elevation: true,
            }
        }
        SettingKey::GpuHardwareScheduling => {
            // Windows HAGS: 2 = Enabled, 1 = Disabled (takes full effect after reboot).
            let val = if change.target_value == "enabled" {
                2
            } else {
                1
            };
            PlannedCommand {
                key: change.key,
                description: format!("HAGS (HwSchMode) -> {}", change.target_value),
                command_preview: format!(
                    "Set-ItemProperty -Path 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers' -Name 'HwSchMode' -Type DWord -Value {val}"
                ),
                requires_elevation: true,
            }
        }
        SettingKey::MouseAcceleration => {
            let (speed, t1, t2) = if change.target_value == "disabled" {
                (0, 0, 0)
            } else {
                (1, 6, 10)
            };
            // Updates HKCU registry and applies live via Win32 SPI_SETMOUSE so it takes effect immediately.
            PlannedCommand {
                key: change.key,
                description: format!("Aceleración del mouse -> {}", change.target_value),
                command_preview: format!(
                    "Set-ItemProperty -Path 'HKCU:\\Control Panel\\Mouse' -Name 'MouseSpeed' -Value '{speed}'; Set-ItemProperty -Path 'HKCU:\\Control Panel\\Mouse' -Name 'MouseThreshold1' -Value '{t1}'; Set-ItemProperty -Path 'HKCU:\\Control Panel\\Mouse' -Name 'MouseThreshold2' -Value '{t2}'; Add-Type -Namespace HFMouse -Name Native -MemberDefinition '[DllImport(\"user32.dll\")] public static extern bool SystemParametersInfo(uint a, uint b, int[] p, uint f);' -ErrorAction SilentlyContinue; [HFMouse.Native]::SystemParametersInfo(4, 0, @({t1},{t2},{speed}), 3) | Out-Null"
                ),
                requires_elevation: false,
            }
        }
        SettingKey::DeliveryOptimization => {
            let cmd = if change.target_value == "disabled" {
                "if (-not (Test-Path 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization')) { New-Item -Path 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization' -Force | Out-Null }; Set-ItemProperty -Path 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization' -Name 'DODownloadMode' -Type DWord -Value 0".to_string()
            } else {
                "Remove-ItemProperty -Path 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization' -Name 'DODownloadMode' -ErrorAction SilentlyContinue".to_string()
            };
            PlannedCommand {
                key: change.key,
                description: format!("Delivery Optimization P2P -> {}", change.target_value),
                command_preview: cmd,
                requires_elevation: true,
            }
        }
        SettingKey::BackgroundApps => {
            let (disabled_val, toggle_val) = if change.target_value == "disabled" {
                (1, 0)
            } else {
                (0, 1)
            };
            PlannedCommand {
                key: change.key,
                description: format!("Apps en segundo plano -> {}", change.target_value),
                command_preview: format!(
                    "if (-not (Test-Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\BackgroundAccessApplications')) {{ New-Item -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\BackgroundAccessApplications' -Force | Out-Null }}; Set-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\BackgroundAccessApplications' -Name 'GlobalUserDisabled' -Type DWord -Value {disabled_val}; if (Test-Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Search') {{ Set-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Search' -Name 'BackgroundAppGlobalToggle' -Type DWord -Value {toggle_val} -ErrorAction SilentlyContinue }}"
                ),
                requires_elevation: false,
            }
        }
        SettingKey::WindowsTelemetry => {
            let cmd = if change.target_value == "disabled" {
                "if (-not (Test-Path 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection')) { New-Item -Path 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection' -Force | Out-Null }; Set-ItemProperty -Path 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection' -Name 'AllowTelemetry' -Type DWord -Value 0; Stop-Service -Name 'DiagTrack' -ErrorAction SilentlyContinue; Set-Service -Name 'DiagTrack' -StartupType Disabled -ErrorAction SilentlyContinue".to_string()
            } else {
                "Remove-ItemProperty -Path 'HKLM:\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection' -Name 'AllowTelemetry' -ErrorAction SilentlyContinue; Set-Service -Name 'DiagTrack' -StartupType Automatic -ErrorAction SilentlyContinue; Start-Service -Name 'DiagTrack' -ErrorAction SilentlyContinue".to_string()
            };
            PlannedCommand {
                key: change.key,
                description: format!("Telemetría de Windows -> {}", change.target_value),
                command_preview: cmd,
                requires_elevation: true,
            }
        }
        SettingKey::Hibernation => {
            let arg = if change.target_value == "disabled" {
                "off"
            } else {
                "on"
            };
            PlannedCommand {
                key: change.key,
                description: format!("Hibernación de Windows -> {arg}"),
                command_preview: format!("powercfg /h {arg}"),
                requires_elevation: true,
            }
        }
        SettingKey::LongPathsEnabled => {
            let val = if change.target_value == "enabled" {
                1
            } else {
                0
            };
            PlannedCommand {
                key: change.key,
                description: format!("Rutas largas Win32 (>260 chars) -> {}", change.target_value),
                command_preview: format!(
                    "Set-ItemProperty -Path 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\FileSystem' -Name 'LongPathsEnabled' -Type DWord -Value {val}"
                ),
                requires_elevation: true,
            }
        }
        SettingKey::EndTaskOnTaskbar => {
            let val = if change.target_value == "enabled" {
                1
            } else {
                0
            };
            PlannedCommand {
                key: change.key,
                description: format!(
                    "Finalizar tarea en barra de tareas -> {}",
                    change.target_value
                ),
                command_preview: format!(
                    "if (-not (Test-Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings')) {{ New-Item -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings' -Force | Out-Null }}; Set-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced\\TaskbarDeveloperSettings' -Name 'TaskbarEndTask' -Type DWord -Value {val}"
                ),
                requires_elevation: false,
            }
        }
        SettingKey::BingStartSearch => {
            let cmd = if change.target_value == "disabled" {
                "if (-not (Test-Path 'HKCU:\\Software\\Policies\\Microsoft\\Windows\\Explorer')) { New-Item -Path 'HKCU:\\Software\\Policies\\Microsoft\\Windows\\Explorer' -Force | Out-Null }; Set-ItemProperty -Path 'HKCU:\\Software\\Policies\\Microsoft\\Windows\\Explorer' -Name 'DisableSearchBoxSuggestions' -Type DWord -Value 1".to_string()
            } else {
                "Remove-ItemProperty -Path 'HKCU:\\Software\\Policies\\Microsoft\\Windows\\Explorer' -Name 'DisableSearchBoxSuggestions' -ErrorAction SilentlyContinue".to_string()
            };
            PlannedCommand {
                key: change.key,
                description: format!("Búsqueda Bing en Menú Inicio -> {}", change.target_value),
                command_preview: cmd,
                requires_elevation: false,
            }
        }
        SettingKey::MultiplaneOverlay => {
            let cmd = if change.target_value == "disabled" {
                "Set-ItemProperty -Path 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\Dwm' -Name 'OverlayTestMode' -Type DWord -Value 5".to_string()
            } else {
                "Remove-ItemProperty -Path 'HKLM:\\SOFTWARE\\Microsoft\\Windows\\Dwm' -Name 'OverlayTestMode' -ErrorAction SilentlyContinue".to_string()
            };
            PlannedCommand {
                key: change.key,
                description: format!("DWM Multiplane Overlay (MPO) -> {}", change.target_value),
                command_preview: cmd,
                requires_elevation: true,
            }
        }
    }
}

fn non_empty_or(value: String, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_nic_toggle(raw: &str, when_zero: &str, when_nonzero: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "n/a".to_string()
    } else if trimmed == "0" || trimmed.eq_ignore_ascii_case("disabled") {
        when_zero.to_string()
    } else {
        when_nonzero.to_string()
    }
}

/// Parses the raw Current AC Power Setting Index from `powercfg /query` in a locale-agnostic way.
fn parse_powercfg_ac_raw(output: &str) -> Option<u32> {
    let mut hex_values: Vec<u32> = Vec::new();
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(hex_token) = line
            .split_whitespace()
            .rev()
            .find(|tok| tok.starts_with("0x") || tok.starts_with("0X"))
            && let Ok(val) = u32::from_str_radix(&hex_token[2..], 16)
        {
            if lower.contains("ac power setting")
                || lower.contains("ca actual")
                || lower.contains("current ac")
            {
                return Some(val);
            }
            hex_values.push(val);
        }
    }
    // In `powercfg /query`, the final two hex indices are always (AC, DC).
    (hex_values.len() >= 2).then(|| hex_values[hex_values.len() - 2])
}

/// Parses the Current AC Power Setting Index (in seconds) as minutes.
fn parse_powercfg_ac_minutes(output: &str) -> Option<u32> {
    parse_powercfg_ac_raw(output).map(|secs| if secs == 0 { 0 } else { (secs / 60).max(1) })
}

fn resolve_windows_ac_sleep_minutes(standby_out: &str, video_out: &str) -> u32 {
    match (
        parse_powercfg_ac_minutes(standby_out),
        parse_powercfg_ac_minutes(video_out),
    ) {
        (Some(s), Some(v)) => {
            if s > 0 {
                s
            } else {
                v
            }
        }
        (Some(s), None) => s,
        (None, Some(v)) => v,
        (None, None) => 15,
    }
}

fn parse_windows_power_scheme(output: &str) -> String {
    let lower = output.to_ascii_lowercase();
    if lower.contains(SCHEME_HIGH_PERFORMANCE)
        || lower.contains(SCHEME_ULTIMATE_PERFORMANCE)
        || lower.contains("high performance")
        || lower.contains("ultimate performance")
        || lower.contains("alto rendimiento")
        || lower.contains("máximo rendimiento")
        || lower.contains("maximo rendimiento")
    {
        "high_performance".to_string()
    } else if lower.contains(SCHEME_POWER_SAVER)
        || lower.contains("power saver")
        || lower.contains("economizador")
    {
        "low_power".to_string()
    } else {
        "balanced".to_string()
    }
}

/// Detects whether Windows Modern Standby (`S0 Low Power Idle` / S0ix) is active
/// from `powercfg /a` output, scanning only the "available sleep states" section
/// so S3-only systems that list S0 under "not available" are not misclassified.
pub fn detect_windows_modern_standby(powercfg_a_output: &str) -> bool {
    let mut seen_header = false;
    let mut seen_available_entry = false;

    for line in powercfg_a_output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if seen_available_entry {
                break;
            }
            continue;
        }

        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        if !is_indented && trimmed.ends_with(':') {
            if seen_header {
                break;
            }
            seen_header = true;
            continue;
        }

        seen_available_entry = true;
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("(s0") || lower.contains("s0 low power idle") || lower.contains("s0ix") {
            return true;
        }
    }

    false
}

fn ps_escape(input: &str) -> String {
    input.replace('\'', "''")
}

fn run_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .creation_flags(CREATE_NO_WINDOW)
        .args(args)
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        None
    }
}

fn run_ps(script: &str) -> Option<String> {
    // Force UTF-8 stdout so PowerShell 5.1 never emits CP850/Windows-1252 mojibake.
    let utf8_script = format!("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n{script}");
    run_stdout(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", &utf8_script],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_powercfg_ac_minutes_english_and_spanish() {
        let en = "\
  Power Setting GUID: 29f6c1db-86da-48c5-9fdb-f2b67b1f44da  (Sleep after)
    Minimum Possible Setting: 0x00000000
    Maximum Possible Setting: 0xffffffff
    Current AC Power Setting Index: 0x00000384
    Current DC Power Setting Index: 0x0000012c
";
        assert_eq!(parse_powercfg_ac_minutes(en), Some(15));

        let es = "\
  GUID de configuración de energía: 29f6c1db-86da-48c5-9fdb-f2b67b1f44da  (Suspender tras)
    Configuración mínima posible: 0x00000000
    Configuración máxima posible: 0xffffffff
    Índice de configuración de energía CA actual: 0x00000000
    Índice de configuración de energía CC actual: 0x00000258
";
        assert_eq!(parse_powercfg_ac_minutes(es), Some(0));
    }

    #[test]
    fn resolves_ac_sleep_combining_standby_and_video() {
        let zero = "Current AC Power Setting Index: 0x00000000\nCurrent DC Power Setting Index: 0x00000258\n";
        let fifteen = "Current AC Power Setting Index: 0x00000384\nCurrent DC Power Setting Index: 0x00000258\n";
        assert_eq!(resolve_windows_ac_sleep_minutes(zero, zero), 0);
        assert_eq!(resolve_windows_ac_sleep_minutes(zero, fifteen), 15);
        assert_eq!(resolve_windows_ac_sleep_minutes(fifteen, zero), 15);
    }

    #[test]
    fn parses_nic_advanced_property_states() {
        assert_eq!(parse_nic_toggle("0", "disabled", "enabled"), "disabled");
        assert_eq!(parse_nic_toggle("1", "disabled", "enabled"), "enabled");
        assert_eq!(parse_nic_toggle("", "disabled", "enabled"), "n/a");

        assert_eq!(parse_nic_toggle("0", "optimized", "default"), "optimized");
        assert_eq!(parse_nic_toggle("1", "optimized", "default"), "default");
        assert_eq!(parse_nic_toggle("", "optimized", "default"), "n/a");
        assert_eq!(
            parse_windows_power_scheme(
                "Power Scheme GUID: e9a42b02-d5df-448d-aa00-03f14749eb61 (Ultimate Performance)"
            ),
            "high_performance"
        );
    }

    #[test]
    fn builds_language_independent_nic_commands() {
        let eee = command_for_change(&SettingChange {
            key: SettingKey::NetworkPowerSaving,
            previous_value: "enabled".into(),
            target_value: "disabled".into(),
            network_service: "Ethernet 2".into(),
        });
        assert!(
            eee.command_preview.contains(
                "Get-NetAdapterAdvancedProperty -Name 'Ethernet 2' -RegistryKeyword '*EEE'"
            )
        );
        assert!(eee.command_preview.contains(
            "Set-NetAdapterAdvancedProperty -Name 'Ethernet 2' -RegistryKeyword '*EEE' -RegistryValue 0"
        ));

        let im = command_for_change(&SettingChange {
            key: SettingKey::NetworkLowLatency,
            previous_value: "default".into(),
            target_value: "optimized".into(),
            network_service: "Ethernet 2".into(),
        });
        assert!(im.command_preview.contains(
            "Get-NetAdapterAdvancedProperty -Name 'Ethernet 2' -RegistryKeyword '*InterruptModeration'"
        ));
        assert!(im.command_preview.contains(
            "Set-NetAdapterAdvancedProperty -Name 'Ethernet 2' -RegistryKeyword '*InterruptModeration' -RegistryValue 0"
        ));
    }

    #[test]
    fn rejects_dns_injection_payload_in_command_builder() {
        let evil = command_for_change(&SettingChange {
            key: SettingKey::DnsServers,
            previous_value: "system".into(),
            target_value: "1.1.1.1'); calc.exe; #".into(),
            network_service: "Ethernet 2".into(),
        });
        assert!(!evil.command_preview.contains("calc.exe"));
        assert!(evil.command_preview.starts_with("throw "));

        let valid = command_for_change(&SettingChange {
            key: SettingKey::DnsServers,
            previous_value: "system".into(),
            target_value: "1.1.1.1, 8.8.8.8".into(),
            network_service: "Ethernet 2".into(),
        });
        assert!(valid.command_preview.contains("('1.1.1.1', '8.8.8.8')"));
    }

    #[test]
    fn marks_game_mode_as_user_scoped_and_power_as_elevated() {
        let gm = command_for_change(&SettingChange {
            key: SettingKey::GameMode,
            previous_value: "disabled".into(),
            target_value: "enabled".into(),
            network_service: "Ethernet 2".into(),
        });
        assert!(!gm.requires_elevation);

        let pm = command_for_change(&SettingChange {
            key: SettingKey::PowerMode,
            previous_value: "balanced".into(),
            target_value: "high_performance".into(),
            network_service: "Ethernet 2".into(),
        });
        assert!(pm.requires_elevation);
        assert!(pm.command_preview.contains(SCHEME_ULTIMATE_PERFORMANCE));
    }

    #[test]
    fn builds_reversible_winutil_tweaks_with_correct_elevation_scope() {
        let mk = |key: SettingKey, target: &str| {
            command_for_change(&SettingChange {
                key,
                previous_value: "enabled".into(),
                target_value: target.into(),
                network_service: "Ethernet 2".into(),
            })
        };

        // User-scoped HKCU tweaks must NOT require elevation.
        let mouse = mk(SettingKey::MouseAcceleration, "disabled");
        assert!(!mouse.requires_elevation);
        assert!(mouse.command_preview.contains("SystemParametersInfo"));

        let bg = mk(SettingKey::BackgroundApps, "disabled");
        assert!(!bg.requires_elevation);
        assert!(bg.command_preview.contains("GlobalUserDisabled"));

        let end_task = mk(SettingKey::EndTaskOnTaskbar, "enabled");
        assert!(!end_task.requires_elevation);
        assert!(end_task.command_preview.contains("TaskbarEndTask"));

        let bing = mk(SettingKey::BingStartSearch, "disabled");
        assert!(!bing.requires_elevation);
        assert!(bing.command_preview.contains("DisableSearchBoxSuggestions"));

        // Machine-scoped HKLM / powercfg tweaks must require elevation.
        let do_p2p = mk(SettingKey::DeliveryOptimization, "disabled");
        assert!(do_p2p.requires_elevation);
        assert!(do_p2p.command_preview.contains("DODownloadMode"));

        let tel = mk(SettingKey::WindowsTelemetry, "disabled");
        assert!(tel.requires_elevation);
        assert!(tel.command_preview.contains("DiagTrack"));

        let hib = mk(SettingKey::Hibernation, "disabled");
        assert!(hib.requires_elevation);
        assert_eq!(hib.command_preview, "powercfg /h off");

        let lp = mk(SettingKey::LongPathsEnabled, "enabled");
        assert!(lp.requires_elevation);
        assert!(lp.command_preview.contains("LongPathsEnabled"));

        let mpo_off = mk(SettingKey::MultiplaneOverlay, "disabled");
        assert!(mpo_off.requires_elevation);
        assert!(mpo_off.command_preview.contains("OverlayTestMode"));

        let mpo_on = mk(SettingKey::MultiplaneOverlay, "enabled");
        assert!(mpo_on.command_preview.contains("Remove-ItemProperty"));

        // NIC advanced properties must guard existence so Wi-Fi adapters lacking *EEE do not abort batches.
        let eee = mk(SettingKey::NetworkPowerSaving, "disabled");
        assert!(
            eee.command_preview
                .contains("Get-NetAdapterAdvancedProperty")
        );
        assert!(eee.command_preview.contains("'*EEE'"));

        let im = mk(SettingKey::NetworkLowLatency, "optimized");
        assert!(
            im.command_preview
                .contains("Get-NetAdapterAdvancedProperty")
        );
        assert!(im.command_preview.contains("'*InterruptModeration'"));
    }

    #[test]
    fn detects_windows_modern_standby_english_and_spanish() {
        let en_s0ix = "\
The following sleep states are available on this system:
    Standby (S0 Low Power Idle) Network Connected
    Hibernate
    Fast Startup

The following sleep states are not available on this system:
    Standby (S3)
        The system firmware does not support this standby state.
";
        assert!(detect_windows_modern_standby(en_s0ix));

        let es_s0ix = "\
Los siguientes estados de suspensión están disponibles en este sistema:
    En espera (S0 de bajo consumo inactivo) Conectado a la red
    Hibernar
    Inicio rápido

Los siguientes estados de suspensión no están disponibles en este sistema:
    En espera (S3)
        El firmware del sistema no es compatible con este estado de espera.
";
        assert!(detect_windows_modern_standby(es_s0ix));

        let en_s3_only = "\
The following sleep states are available on this system:
    Standby (S3)
    Hibernate

The following sleep states are not available on this system:
    Standby (S0 Low Power Idle)
        The system firmware does not support this standby state.
";
        assert!(!detect_windows_modern_standby(en_s3_only));

        let es_s3_only = "\
Los siguientes estados de suspensión están disponibles en este sistema:
    En espera (S3)
    Hibernar

Los siguientes estados de suspensión no están disponibles en este sistema:
    En espera (S0 de bajo consumo inactivo)
        El firmware del sistema no es compatible con este estado de espera.
";
        assert!(!detect_windows_modern_standby(es_s3_only));
        assert!(!detect_windows_modern_standby(""));
    }
}
