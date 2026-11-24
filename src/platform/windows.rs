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
@{{ iface = "$iface"; dns = "$dns"; eee = "$eee"; int_mod = "$intMod"; game_mode = $gm; priority = $pr; hags = $hags }} | ConvertTo-Json -Compress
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
        })
    }

    fn read_hardware_extras(&self) -> HardwareExtras {
        let ps_script = format!(
            r#"{PS_SELECT_PRIMARY_ADAPTER}
$gpu = (Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Name)
$disks = @(Get-PhysicalDisk -ErrorAction SilentlyContinue)
$bad = @($disks | Where-Object {{ $_.HealthStatus -ne 'Healthy' }})
$diskBad = ($bad | ForEach-Object {{ "$($_.FriendlyName): $($_.HealthStatus)" }}) -join ', '
$batt = (Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty EstimatedChargeRemaining)
$ramSticks = @(Get-CimInstance Win32_PhysicalMemory -ErrorAction SilentlyContinue)
$ramMhz = 0
if ($ramSticks.Count -gt 0) {{
  $spd = $ramSticks[0].ConfiguredClockSpeed
  if (-not $spd) {{ $spd = $ramSticks[0].Speed }}
  if ($spd) {{ $ramMhz = [int]$spd }}
}}
@{{
  gpu = if ($gpu) {{ "$gpu" }} else {{ '' }}
  disk_count = $disks.Count
  disk_bad = "$diskBad"
  battery = if ($batt) {{ "$batt%" }} else {{ '' }}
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

        HardwareExtras {
            gpu_summary: non_empty_or(parsed.gpu, "Adaptador de pantalla Windows"),
            battery_summary: non_empty_or(parsed.battery, "Desktop / Alimentación AC"),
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
            let guid = match change.target_value.as_str() {
                "low_power" => SCHEME_POWER_SAVER,
                "high_performance" => SCHEME_HIGH_PERFORMANCE,
                _ => SCHEME_BALANCED,
            };
            // On Windows 11 Modern Standby laptops, High Performance / Power Saver may not
            // exist yet; fall back to duplicating the built-in scheme GUID if /setactive fails.
            PlannedCommand {
                key: change.key,
                description: format!("Activar plan de energía '{}'", change.target_value),
                command_preview: format!(
                    "powercfg /setactive {guid} ; if ($LASTEXITCODE -ne 0) {{ $dup = (powercfg /duplicatescheme {guid} | Out-String); if ($dup -match '([0-9a-f-]{{36}})') {{ powercfg /setactive $Matches[1] }} }}"
                ),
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
                    "Set-NetAdapterAdvancedProperty -Name '{}' -RegistryKeyword '*EEE' -RegistryValue {}",
                    iface, reg_val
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
                    "Set-NetAdapterAdvancedProperty -Name '{}' -RegistryKeyword '*InterruptModeration' -RegistryValue {}",
                    iface, reg_val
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
        assert_eq!(
            eee.command_preview,
            "Set-NetAdapterAdvancedProperty -Name 'Ethernet 2' -RegistryKeyword '*EEE' -RegistryValue 0"
        );

        let im = command_for_change(&SettingChange {
            key: SettingKey::NetworkLowLatency,
            previous_value: "default".into(),
            target_value: "optimized".into(),
            network_service: "Ethernet 2".into(),
        });
        assert_eq!(
            im.command_preview,
            "Set-NetAdapterAdvancedProperty -Name 'Ethernet 2' -RegistryKeyword '*InterruptModeration' -RegistryValue 0"
        );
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
    }
}
