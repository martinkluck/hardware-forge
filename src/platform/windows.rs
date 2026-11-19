//! Windows implementation of [`SystemAdapter`].
//!
//! Uses built-in Windows tooling (`powercfg` and a single consolidated
//! PowerShell JSON query with `CREATE_NO_WINDOW`) so inspecting system settings
//! never flashes console windows or stalls the UI thread. Elevation is
//! requested on demand via a single UAC prompt when applying changes.

use crate::platform::{
    ExecutionPlan, ExecutionReport, HardwareExtras, PlannedCommand, PlatformKind, SettingChange,
    SettingKey, SystemAdapter, SystemSettingsState,
};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::fs;
use std::os::windows::process::CommandExt;
use std::process::Command;

/// Prevents hidden child `powershell`/`powercfg` processes from flashing console windows.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Standard Windows Power Plan GUIDs.
const SCHEME_BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
const SCHEME_HIGH_PERFORMANCE: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
const SCHEME_POWER_SAVER: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";

#[derive(Debug, Default, Deserialize)]
struct WinStateJson {
    #[serde(default)]
    iface: String,
    #[serde(default)]
    dns: String,
    #[serde(default)]
    game_mode: Option<u32>,
    #[serde(default)]
    priority: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct WinExtrasJson {
    #[serde(default)]
    gpu: String,
    #[serde(default)]
    disk: String,
    #[serde(default)]
    battery: String,
    #[serde(default)]
    ram: String,
    #[serde(default)]
    link_speed: String,
}

/// Native Windows system adapter.
pub struct WindowsAdapter;

impl SystemAdapter for WindowsAdapter {
    fn platform(&self) -> PlatformKind {
        PlatformKind::Windows
    }

    fn read_system_state(&self) -> Result<SystemSettingsState> {
        let scheme_out = run_stdout("powercfg", &["/getactivescheme"]).unwrap_or_default();
        let power_mode = parse_windows_power_scheme(&scheme_out);

        // Single consolidated PowerShell call returning JSON (avoids 4x cold-start overhead).
        let ps_script = r#"
$iface = (Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object Status -eq 'Up' | Select-Object -First 1 -ExpandProperty Name)
if (-not $iface) { $iface = 'Ethernet' }
$dnsList = (Get-DnsClientServerAddress -InterfaceAlias $iface -AddressFamily IPv4 -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty ServerAddresses)
$dns = if ($dnsList) { $dnsList -join ', ' } else { '' }
$gm = (Get-ItemProperty -Path 'HKCU:\Software\Microsoft\GameBar' -Name 'AutoGameModeEnabled' -ErrorAction SilentlyContinue).AutoGameModeEnabled
$pr = (Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\PriorityControl' -Name 'Win32PrioritySeparation' -ErrorAction SilentlyContinue).Win32PrioritySeparation
@{ iface = "$iface"; dns = "$dns"; game_mode = $gm; priority = $pr } | ConvertTo-Json -Compress
"#;

        let parsed: WinStateJson = run_ps(ps_script)
            .and_then(|raw| serde_json::from_str(raw.trim()).ok())
            .unwrap_or_default();

        let primary_network_service = if parsed.iface.trim().is_empty() {
            "Ethernet".to_string()
        } else {
            parsed.iface.trim().to_string()
        };
        let dns_servers = if parsed.dns.trim().is_empty() {
            "system".to_string()
        } else {
            parsed.dns.trim().to_string()
        };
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

        Ok(SystemSettingsState {
            platform: PlatformKind::Windows,
            primary_network_service,
            power_mode,
            ac_sleep_minutes: 15,
            dns_servers,
            network_power_saving: "enabled".to_string(),
            network_low_latency: "default".to_string(),
            game_mode,
            foreground_priority,
        })
    }

    fn read_hardware_extras(&self) -> HardwareExtras {
        let ps_script = r#"
$gpu = (Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Name)
$disk = (Get-PhysicalDisk -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty HealthStatus)
$batt = (Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty EstimatedChargeRemaining)
$ram = (Get-CimInstance Win32_PhysicalMemory -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Speed)
$net = (Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object Status -eq 'Up' | Select-Object -First 1)
$link = if ($net) { "$($net.Name) · $($net.LinkSpeed)" } else { '' }
@{
  gpu = if ($gpu) { "$gpu" } else { '' }
  disk = if ($disk) { "SMART $disk" } else { '' }
  battery = if ($batt) { "$batt%" } else { '' }
  ram = if ($ram) { "$ram MHz" } else { '' }
  link_speed = "$link"
} | ConvertTo-Json -Compress
"#;

        let parsed: WinExtrasJson = run_ps(ps_script)
            .and_then(|raw| serde_json::from_str(raw.trim()).ok())
            .unwrap_or_default();

        HardwareExtras {
            gpu_summary: non_empty_or(parsed.gpu, "Adaptador de pantalla Windows"),
            battery_summary: non_empty_or(parsed.battery, "Desktop / Alimentación AC"),
            disk_health_summary: non_empty_or(parsed.disk, "Salud de disco no reportada"),
            ram_details: non_empty_or(parsed.ram, "DDR RAM"),
            link_speed_summary: non_empty_or(parsed.link_speed, "Adaptador de red activo"),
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

        let script_path =
            std::env::temp_dir().join(format!("hardware-forge-apply-{}.ps1", std::process::id()));
        let mut script = String::from("$ErrorActionPreference = 'Stop'\n");
        for cmd in &plan.commands {
            script.push_str(&cmd.command_preview);
            script.push('\n');
        }
        fs::write(&script_path, &script)
            .with_context(|| "No se pudo crear el script temporal PowerShell")?;

        let output = if plan.requires_elevation {
            let escaped = ps_escape(&script_path.to_string_lossy());
            Command::new("powershell")
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "-NoProfile",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                    &format!(
                        "$p = Start-Process powershell -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File \"{}\"'; exit $p.ExitCode",
                        escaped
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

        let _ = fs::remove_file(&script_path);

        Ok(ExecutionReport {
            applied_count: if output.status.success() {
                plan.commands.len()
            } else {
                0
            },
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
            succeeded: output.status.success(),
        })
    }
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
            PlannedCommand {
                key: change.key,
                description: format!("Activar plan de energía '{}'", change.target_value),
                command_preview: format!("powercfg /setactive {}", guid),
                requires_elevation: true,
            }
        }
        SettingKey::AcSleepMinutes => {
            let mins: u32 = change.target_value.parse().unwrap_or(15);
            PlannedCommand {
                key: change.key,
                description: format!("Ajustar suspensión AC a {} min", mins),
                command_preview: format!(
                    "powercfg /change monitor-timeout-ac {} ; powercfg /change standby-timeout-ac {}",
                    mins, mins
                ),
                requires_elevation: true,
            }
        }
        SettingKey::DnsServers => {
            let cmd = if change.target_value == "system" || change.target_value.is_empty() {
                format!(
                    "Set-DnsClientServerAddress -InterfaceAlias '{}' -ResetServerAddresses",
                    iface
                )
            } else {
                let list: Vec<String> = change
                    .target_value
                    .split(',')
                    .map(|s| format!("'{}'", s.trim()))
                    .filter(|s| s != "''")
                    .collect();
                format!(
                    "Set-DnsClientServerAddress -InterfaceAlias '{}' -ServerAddresses ({})",
                    iface,
                    list.join(", ")
                )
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
            let val = if change.target_value == "disabled" {
                "Disabled"
            } else {
                "Enabled"
            };
            PlannedCommand {
                key: change.key,
                description: format!("Energy-Efficient Ethernet -> {}", val),
                command_preview: format!(
                    "Set-NetAdapterAdvancedProperty -Name '{}' -DisplayName 'Energy-Efficient Ethernet' -DisplayValue '{}' -ErrorAction SilentlyContinue",
                    iface, val
                ),
                requires_elevation: true,
            }
        }
        SettingKey::NetworkLowLatency => {
            let val = if change.target_value == "optimized" {
                "Disabled"
            } else {
                "Enabled"
            };
            PlannedCommand {
                key: change.key,
                description: format!("Interrupt Moderation en adaptador -> {}", val),
                command_preview: format!(
                    "Set-NetAdapterAdvancedProperty -Name '{}' -DisplayName 'Interrupt Moderation' -DisplayValue '{}' -ErrorAction SilentlyContinue",
                    iface, val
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
                    "Set-ItemProperty -Path 'HKCU:\\Software\\Microsoft\\GameBar' -Name 'AutoGameModeEnabled' -Type DWord -Value {}",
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

fn parse_windows_power_scheme(output: &str) -> String {
    let lower = output.to_ascii_lowercase();
    if lower.contains(SCHEME_HIGH_PERFORMANCE)
        || lower.contains("high performance")
        || lower.contains("alto rendimiento")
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
    run_stdout(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", script],
    )
}
