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
    #[serde(default)]
    eee: Option<String>,
    #[serde(default)]
    int_mod: Option<String>,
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

        let ac_sleep_out = run_stdout(
            "powercfg",
            &["/query", "SCHEME_CURRENT", "SUB_VIDEO", "VIDEOIDLE"],
        )
        .unwrap_or_default();
        let ac_sleep_minutes = parse_powercfg_ac_minutes(&ac_sleep_out).unwrap_or(15);

        // Single consolidated PowerShell call returning JSON (avoids 4x cold-start overhead).
        let ps_script = r#"
$iface = (Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object Status -eq 'Up' | Select-Object -First 1 -ExpandProperty Name)
if (-not $iface) { $iface = 'Ethernet' }
$dnsList = (Get-DnsClientServerAddress -InterfaceAlias $iface -AddressFamily IPv4 -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty ServerAddresses)
$dns = if ($dnsList) { $dnsList -join ', ' } else { '' }
$gm = (Get-ItemProperty -Path 'HKCU:\Software\Microsoft\GameBar' -Name 'AutoGameModeEnabled' -ErrorAction SilentlyContinue).AutoGameModeEnabled
$pr = (Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\PriorityControl' -Name 'Win32PrioritySeparation' -ErrorAction SilentlyContinue).Win32PrioritySeparation
$adv = @(Get-NetAdapterAdvancedProperty -Name $iface -ErrorAction SilentlyContinue)
$eeeProp = $adv | Where-Object { $_.RegistryKeyword -in @('*EEE', 'EEELinkAdvertisement', 'EEE') } | Select-Object -First 1
$eee = if ($eeeProp) { "$($eeeProp.RegistryValue)" } else { $null }
$imProp = $adv | Where-Object { $_.RegistryKeyword -eq '*InterruptModeration' } | Select-Object -First 1
$im = if ($imProp) { "$($imProp.RegistryValue)" } else { $null }
@{ iface = "$iface"; dns = "$dns"; game_mode = $gm; priority = $pr; eee = $eee; int_mod = $im } | ConvertTo-Json -Compress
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
        let network_power_saving = match parsed.eee.as_deref().map(str::trim) {
            Some("0") => "disabled".to_string(),
            _ => "enabled".to_string(),
        };
        let network_low_latency = match parsed.int_mod.as_deref().map(str::trim) {
            Some("0") => "optimized".to_string(),
            _ => "default".to_string(),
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
        })
    }

    fn read_hardware_extras(&self) -> HardwareExtras {
        let ps_script = r#"
$gpus = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Where-Object { $_.Name })
$filteredGpus = @($gpus | Where-Object { $_.Name -notlike '*Basic Display*' })
if ($filteredGpus.Count -gt 0) { $gpus = $filteredGpus }
$gpuNames = @($gpus | ForEach-Object {
  $vram = if ($_.AdapterRAM -and $_.AdapterRAM -gt 0) {
    $gb = [math]::Round($_.AdapterRAM / 1GB, 1)
    if ($gb -ge 0.5) { " ($gb GB)" } else { '' }
  } else { '' }
  "$($_.Name)$vram"
} | Select-Object -Unique)
$gpu = $gpuNames -join ' + '

$disk = (Get-PhysicalDisk -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty HealthStatus)

$battObj = Get-CimInstance Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1
$battParts = @()
if ($battObj -and $null -ne $battObj.EstimatedChargeRemaining) {
  $battParts += "$($battObj.EstimatedChargeRemaining)%"
  $designCap = (Get-CimInstance -Namespace root\wmi -ClassName BatteryStaticData -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty DesignedCapacity)
  $fullCap = (Get-CimInstance -Namespace root\wmi -ClassName BatteryFullChargedCapacity -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullChargedCapacity)
  if ($designCap -and $fullCap -and $designCap -gt 0) {
    $health = [math]::Min(100, [math]::Round(($fullCap / $designCap) * 100))
    $battParts += "Salud $health%"
  }
  $cycles = (Get-CimInstance -Namespace root\wmi -ClassName BatteryCycleCount -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty CycleCount)
  if ($cycles -and $cycles -gt 0) {
    $battParts += "$cycles ciclos"
  }
}
$batt = $battParts -join ' · '

$ram = (Get-CimInstance Win32_PhysicalMemory -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Speed)
$net = (Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object Status -eq 'Up' | Select-Object -First 1)
$link = if ($net) { "$($net.Name) · $($net.LinkSpeed)" } else { '' }
@{
  gpu = "$gpu"
  disk = if ($disk) { "SMART $disk" } else { '' }
  battery = "$batt"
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

        let pid = std::process::id();
        let script_path = std::env::temp_dir().join(format!("hardware-forge-apply-{pid}.ps1"));
        let out_log = std::env::temp_dir().join(format!("hardware-forge-out-{pid}.log"));
        let err_log = std::env::temp_dir().join(format!("hardware-forge-err-{pid}.log"));

        let mut script = String::from("$ErrorActionPreference = 'Stop'\n");
        if plan.requires_elevation {
            let out_esc = ps_escape(&out_log.to_string_lossy());
            let err_esc = ps_escape(&err_log.to_string_lossy());
            script.push_str(&format!("try {{\n  $__out = & {{\n"));
            for cmd in &plan.commands {
                script.push_str("    ");
                script.push_str(&cmd.command_preview);
                script.push('\n');
            }
            script.push_str(&format!(
                "  }} 2>&1 | Out-String\n  Set-Content -Path '{out_esc}' -Value $__out -Encoding UTF8\n}} catch {{\n  Set-Content -Path '{err_esc}' -Value ($_.Exception.Message) -Encoding UTF8\n  exit 1\n}}\n"
            ));
        } else {
            for cmd in &plan.commands {
                script.push_str(&cmd.command_preview);
                script.push('\n');
            }
        }
        fs::write(&script_path, &script)
            .with_context(|| "No se pudo crear el script temporal PowerShell")?;

        let output = if plan.requires_elevation {
            let script_esc = ps_escape(&script_path.to_string_lossy());
            let launcher = format!(
                "try {{ \
                   $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '{script_esc}'); \
                   $p = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList $argList; \
                   exit $p.ExitCode \
                 }} catch {{ \
                   [Console]::Error.WriteLine($_.Exception.Message); \
                   if ($_.Exception.NativeErrorCode -eq 1223) {{ exit 1223 }} else {{ exit 1 }} \
                 }}"
            );
            let encoded = encode_ps_utf16_base64(&launcher);
            Command::new("powershell")
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-EncodedCommand",
                    &encoded,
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

        let captured_out = fs::read_to_string(&out_log).unwrap_or_default();
        let captured_err = fs::read_to_string(&err_log).unwrap_or_default();
        let _ = fs::remove_file(&script_path);
        let _ = fs::remove_file(&out_log);
        let _ = fs::remove_file(&err_log);

        let raw_stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let raw_stderr = String::from_utf8_lossy(&output.stderr).to_string();
        let stdout = if !captured_out.trim().is_empty() {
            captured_out
        } else {
            raw_stdout
        };
        let stderr = if output.status.code() == Some(1223) {
            "Elevación UAC cancelada por el usuario.".to_string()
        } else if !captured_err.trim().is_empty() {
            captured_err
        } else {
            raw_stderr
        };

        Ok(ExecutionReport {
            applied_count: if output.status.success() {
                plan.commands.len()
            } else {
                0
            },
            stdout,
            stderr,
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
            // On Windows 11 Modern Standby (S0ix) laptops, classic High Performance / Power Saver
            // schemes may be absent; try duplicating if missing and fall back cleanly if S0ix blocks it.
            let cmd = format!(
                "$plans = (powercfg /list) -join \"`n\"; \
                 if ($plans -notmatch '{guid}') {{ powercfg /duplicatescheme {guid} 2>$null | Out-Null }}; \
                 powercfg /setactive {guid} 2>$null; \
                 if ($LASTEXITCODE -ne 0) {{ powercfg /setactive {SCHEME_BALANCED} 2>$null | Out-Null }}"
            );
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
                    "Set-NetAdapterAdvancedProperty -Name '{}' -RegistryKeyword '*EEE' -RegistryValue {} -ErrorAction SilentlyContinue; \
                     Set-NetAdapterAdvancedProperty -Name '{}' -RegistryKeyword 'EEELinkAdvertisement' -RegistryValue {} -ErrorAction SilentlyContinue",
                    iface, reg_val, iface, reg_val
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
                    change.target_value
                ),
                command_preview: format!(
                    "Set-NetAdapterAdvancedProperty -Name '{}' -RegistryKeyword '*InterruptModeration' -RegistryValue {} -ErrorAction SilentlyContinue",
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

fn parse_powercfg_ac_minutes(output: &str) -> Option<u32> {
    // Language-independent: in `powercfg /query SCHEME_CURRENT SUB_VIDEO VIDEOIDLE`,
    // the first `0x` hex index line after the setting header is AC timeout in seconds.
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(hex_part) = trimmed.rsplit(':').next() {
            let candidate = hex_part.trim();
            if let Some(hex_digits) = candidate
                .strip_prefix("0x")
                .or_else(|| candidate.strip_prefix("0X"))
                && hex_digits.len() <= 8
                && let Ok(seconds) = u32::from_str_radix(hex_digits, 16)
            {
                return Some(seconds / 60);
            }
        }
    }
    None
}

fn encode_ps_utf16_base64(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_powercfg_ac_minutes_language_independently() {
        let en = "\
Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)
  Subgroup GUID: 7516b95f-f776-4464-8c53-06167f40cc99  (Display)
    Power Setting GUID: 3c0bc021-c8a8-4e07-a973-6b14cbcb2b7e  (Turn off display after)
    Current AC Power Setting Index: 0x00000384
    Current DC Power Setting Index: 0x0000012c
";
        assert_eq!(parse_powercfg_ac_minutes(en), Some(15));

        let es = "\
    Índice de configuración de energía de CA actual: 0x00000708
    Índice de configuración de energía de CC actual: 0x0000012c
";
        assert_eq!(parse_powercfg_ac_minutes(es), Some(30));
    }

    #[test]
    fn network_commands_use_language_independent_registry_keywords() {
        let eee = command_for_change(&SettingChange {
            key: SettingKey::NetworkPowerSaving,
            previous_value: "enabled".into(),
            target_value: "disabled".into(),
            network_service: "Ethernet".into(),
        });
        assert!(eee.command_preview.contains("-RegistryKeyword '*EEE'"));
        assert!(eee.command_preview.contains("-RegistryValue 0"));

        let im = command_for_change(&SettingChange {
            key: SettingKey::NetworkLowLatency,
            previous_value: "default".into(),
            target_value: "optimized".into(),
            network_service: "Ethernet".into(),
        });
        assert!(
            im.command_preview
                .contains("-RegistryKeyword '*InterruptModeration'")
        );
        assert!(im.command_preview.contains("-RegistryValue 0"));
    }

    #[test]
    fn encodes_utf16le_base64_for_powershell() {
        // "hi" -> UTF-16LE bytes [0x68, 0x00, 0x69, 0x00] -> "aABpAA=="
        assert_eq!(encode_ps_utf16_base64("hi"), "aABpAA==");
    }
}
