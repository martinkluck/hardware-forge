//! macOS implementation of [`SystemAdapter`].
//!
//! Uses standard macOS system utilities (`pmset`, `networksetup`, `diskutil`,
//! `system_profiler`, `sysctl`) and requests privilege elevation on demand via
//! a single native `osascript` administrator prompt when applying changes.

use crate::platform::{
    ExecutionPlan, ExecutionReport, HardwareExtras, PlannedCommand, PlatformKind, SettingChange,
    SettingKey, SystemAdapter, SystemSettingsState,
};
use anyhow::{Context, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// Native macOS system adapter.
pub struct MacOsAdapter;

impl SystemAdapter for MacOsAdapter {
    fn platform(&self) -> PlatformKind {
        PlatformKind::MacOs
    }

    fn read_system_state(&self) -> Result<SystemSettingsState> {
        let pmset = run_stdout("pmset", &["-g"]).unwrap_or_default();
        let service = detect_primary_network_service().unwrap_or_else(|| "Wi-Fi".to_string());
        let dns_raw = run_stdout("networksetup", &["-getdnsservers", &service]).unwrap_or_default();
        let tcp_delayed_ack =
            run_stdout("sysctl", &["-n", "net.inet.tcp.delayed_ack"]).unwrap_or_default();
        let app_nap_disabled = run_stdout(
            "defaults",
            &["read", "NSGlobalDomain", "NSAppSleepDisabled"],
        )
        .unwrap_or_default();
        let resize_time = run_stdout(
            "defaults",
            &["read", "NSGlobalDomain", "NSWindowResizeTime"],
        )
        .unwrap_or_default();

        let power_mode = parse_pmset_power_mode(&pmset);
        let ac_sleep_minutes = parse_pmset_numeric(&pmset, "displaysleep").unwrap_or(10);
        let dns_servers = parse_dns_servers(&dns_raw);
        let network_power_saving = if parse_pmset_numeric(&pmset, "powernap").unwrap_or(1) == 0 {
            "disabled".to_string()
        } else {
            "enabled".to_string()
        };
        let network_low_latency = if tcp_delayed_ack.trim() == "0" {
            "optimized".to_string()
        } else {
            "default".to_string()
        };
        let game_mode = if app_nap_disabled.trim() == "1" || app_nap_disabled.trim() == "true" {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        };
        let foreground_priority = match resize_time.trim().parse::<f64>() {
            Ok(val) if val <= 0.01 => "foreground".to_string(),
            _ => "balanced".to_string(),
        };

        Ok(SystemSettingsState {
            platform: PlatformKind::MacOs,
            primary_network_service: service,
            power_mode,
            ac_sleep_minutes,
            dns_servers,
            network_power_saving,
            network_low_latency,
            game_mode,
            foreground_priority,
            usb_selective_suspend: "n/a".to_string(),
            gpu_hardware_scheduling: "n/a".to_string(),
        })
    }

    fn read_hardware_extras(&self) -> HardwareExtras {
        let gpu_summary =
            read_macos_gpu().unwrap_or_else(|| "GPU integrada / Apple Silicon".into());
        let battery_summary =
            read_macos_battery().unwrap_or_else(|| "Alimentación AC / Sin batería".into());
        let disk_health_summary =
            read_macos_smart().unwrap_or_else(|| "Verificación SMART no disponible".into());
        let ram_details = read_macos_ram_type().unwrap_or_else(|| "Memoria del sistema".into());
        let link_speed_summary =
            read_macos_link_speed().unwrap_or_else(|| "Interfaz activa estándar".into());

        HardwareExtras {
            gpu_summary,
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

        if !plan.requires_elevation {
            let mut stdout_acc = String::new();
            let mut stderr_acc = String::new();
            for cmd in &plan.commands {
                let output = Command::new("/bin/sh")
                    .arg("-c")
                    .arg(&cmd.command_preview)
                    .output()
                    .with_context(|| format!("Error ejecutando: {}", cmd.command_preview))?;
                stdout_acc.push_str(&String::from_utf8_lossy(&output.stdout));
                stderr_acc.push_str(&String::from_utf8_lossy(&output.stderr));
                if !output.status.success() {
                    return Ok(ExecutionReport {
                        applied_count: 0,
                        stdout: stdout_acc,
                        stderr: stderr_acc,
                        succeeded: false,
                    });
                }
            }
            return Ok(ExecutionReport {
                applied_count: plan.commands.len(),
                stdout: stdout_acc,
                stderr: stderr_acc,
                succeeded: true,
            });
        }

        // Write a single owner-only temporary shell script and run it via a single
        // native macOS administrator dialog (Touch ID / password).
        let script_path =
            std::env::temp_dir().join(format!("hardware-forge-apply-{}.sh", std::process::id()));
        let mut script = String::from("#!/bin/sh\nset -e\n");
        for cmd in &plan.commands {
            script.push_str(&cmd.command_preview);
            script.push('\n');
        }
        fs::write(&script_path, &script)
            .with_context(|| "No se pudo crear el script temporal de optimización")?;
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700))?;

        let escaped_path = script_path.to_string_lossy().replace('\'', "'\\''");
        let applescript = format!(
            "do shell script \"/bin/sh '{}'\" with administrator privileges",
            escaped_path
        );

        let output = Command::new("osascript")
            .arg("-e")
            .arg(&applescript)
            .output()
            .with_context(|| "No se pudo invocar el diálogo de privilegios de macOS")?;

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

/// Builds the exact shell command for a single macOS setting change.
pub fn command_for_change(change: &SettingChange) -> PlannedCommand {
    let service = shell_escape(&change.network_service);
    match change.key {
        SettingKey::PowerMode => {
            let cmd = match change.target_value.as_str() {
                "low_power" => "pmset -a lowpowermode 1".to_string(),
                "high_performance" => "pmset -a lowpowermode 0 && pmset -c powermode 2 2>/dev/null || pmset -a lowpowermode 0".to_string(),
                _ => "pmset -a lowpowermode 0 && pmset -c powermode 0 2>/dev/null || pmset -a lowpowermode 0".to_string(),
            };
            PlannedCommand {
                key: change.key,
                description: format!("Ajustar modo de energía a '{}'", change.target_value),
                command_preview: cmd,
                requires_elevation: true,
            }
        }
        SettingKey::AcSleepMinutes => {
            let mins: u32 = change.target_value.parse().unwrap_or(15);
            let sleep_val = if mins == 0 { 0 } else { mins.saturating_add(5) };
            PlannedCommand {
                key: change.key,
                description: format!("Configurar suspensión en AC a {} min", mins),
                command_preview: format!("pmset -c displaysleep {} sleep {}", mins, sleep_val),
                requires_elevation: true,
            }
        }
        SettingKey::DnsServers => {
            let cmd = if change.target_value == "system" || change.target_value.is_empty() {
                format!(
                    "networksetup -setdnsservers {} Empty && dscacheutil -flushcache",
                    service
                )
            } else {
                let servers: Vec<&str> = change
                    .target_value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                format!(
                    "networksetup -setdnsservers {} {} && dscacheutil -flushcache",
                    service,
                    servers.join(" ")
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
            let powernap = if change.target_value == "disabled" {
                0
            } else {
                1
            };
            PlannedCommand {
                key: change.key,
                description: format!("Power Nap / ahorro de red -> {}", change.target_value),
                command_preview: format!("pmset -c powernap {}", powernap),
                requires_elevation: true,
            }
        }
        SettingKey::NetworkLowLatency => {
            let delayed_ack = if change.target_value == "optimized" {
                0
            } else {
                3
            };
            PlannedCommand {
                key: change.key,
                description: format!("Ajustar TCP delayed_ack -> {}", delayed_ack),
                command_preview: format!("sysctl -w net.inet.tcp.delayed_ack={}", delayed_ack),
                requires_elevation: true,
            }
        }
        SettingKey::GameMode => {
            let val = if change.target_value == "enabled" {
                "YES"
            } else {
                "NO"
            };
            PlannedCommand {
                key: change.key,
                description: format!("Desactivar App Nap global -> {}", val),
                command_preview: format!(
                    "defaults write NSGlobalDomain NSAppSleepDisabled -bool {}",
                    val
                ),
                requires_elevation: false,
            }
        }
        SettingKey::ForegroundPriority => {
            let cmd = if change.target_value == "foreground" {
                "defaults write NSGlobalDomain NSWindowResizeTime -float 0.001".to_string()
            } else {
                "defaults delete NSGlobalDomain NSWindowResizeTime 2>/dev/null || defaults write NSGlobalDomain NSWindowResizeTime -float 0.2".to_string()
            };
            PlannedCommand {
                key: change.key,
                description: format!(
                    "Respuesta de ventanas / prioridad primer plano -> {}",
                    change.target_value
                ),
                command_preview: cmd,
                requires_elevation: false,
            }
        }
        SettingKey::UsbSelectiveSuspend | SettingKey::GpuHardwareScheduling => PlannedCommand {
            key: change.key,
            description: "Ajuste exclusivo de Windows (sin cambios en macOS)".to_string(),
            command_preview: "true".to_string(),
            requires_elevation: false,
        },
    }
}

fn shell_escape(input: &str) -> String {
    format!("'{}'", input.replace('\'', "'\\''"))
}

fn run_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        None
    }
}

fn detect_primary_network_service() -> Option<String> {
    // 1. Resolve the active default-route interface (e.g. en0/en7) and map it to its macOS service name.
    if let Some(route_out) = run_stdout("route", &["-n", "get", "default"])
        && let Some(dev) = route_out
            .lines()
            .find_map(|l| l.trim().strip_prefix("interface:").map(str::trim))
        && let Some(ports_out) = run_stdout("networksetup", &["-listallhardwareports"])
        && let Some(service) = map_macos_device_to_service(&ports_out, dev)
    {
        return Some(service);
    }

    // 2. Fallback: first enabled Wi-Fi or Ethernet service.
    let raw = run_stdout("networksetup", &["-listallnetworkservices"])?;
    for line in raw.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('*') {
            continue;
        }
        if trimmed.eq_ignore_ascii_case("Wi-Fi") || trimmed.contains("Ethernet") {
            return Some(trimmed.to_string());
        }
    }
    raw.lines()
        .skip(1)
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('*'))
        .map(ToString::to_string)
}

fn map_macos_device_to_service(hardware_ports: &str, device: &str) -> Option<String> {
    let mut current_port: Option<&str> = None;
    for line in hardware_ports.lines() {
        let trimmed = line.trim();
        if let Some(port) = trimmed.strip_prefix("Hardware Port:") {
            current_port = Some(port.trim());
        } else if let Some(dev) = trimmed.strip_prefix("Device:")
            && dev.trim() == device
        {
            return current_port.map(ToString::to_string);
        }
    }
    None
}

fn parse_pmset_power_mode(pmset: &str) -> String {
    if parse_pmset_numeric(pmset, "lowpowermode").unwrap_or(0) == 1 {
        return "low_power".to_string();
    }
    if parse_pmset_numeric(pmset, "powermode").unwrap_or(0) == 2 {
        return "high_performance".to_string();
    }
    "balanced".to_string()
}

fn parse_pmset_numeric(pmset: &str, key: &str) -> Option<u32> {
    for line in pmset.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(k), Some(v)) = (parts.next(), parts.next())
            && k == key
        {
            return v.parse::<u32>().ok();
        }
    }
    None
}

fn parse_dns_servers(raw: &str) -> String {
    if raw.contains("There aren't any DNS Servers") || raw.trim().is_empty() {
        return "system".to_string();
    }
    let servers: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if servers.is_empty() {
        "system".to_string()
    } else {
        servers.join(", ")
    }
}

fn read_macos_gpu() -> Option<String> {
    let out = run_stdout("system_profiler", &["SPDisplaysDataType"])?;
    for line in out.lines() {
        let trimmed = line.trim();
        if let Some(model) = trimmed.strip_prefix("Chipset Model:") {
            return Some(model.trim().to_string());
        }
    }
    None
}

fn read_macos_battery() -> Option<String> {
    let batt = run_stdout("pmset", &["-g", "batt"])?;
    let charge = batt
        .lines()
        .nth(1)
        .and_then(|l| l.split('\t').nth(1))
        .map(|s| s.split(';').take(2).collect::<Vec<_>>().join(" · "))
        .unwrap_or_default();

    // Enrich with real cycle count and design vs max capacity health from AppleSmartBattery.
    let ioreg = run_stdout("ioreg", &["-rn", "AppleSmartBattery"]).unwrap_or_default();
    let cycles = parse_ioreg_u64(&ioreg, "CycleCount");
    let max_cap = parse_ioreg_u64(&ioreg, "AppleRawMaxCapacity")
        .or_else(|| parse_ioreg_u64(&ioreg, "MaxCapacity"));
    let design_cap = parse_ioreg_u64(&ioreg, "DesignCapacity");

    let health = match (max_cap, design_cap) {
        (Some(max), Some(design)) if design > 0 => {
            let pct = ((max as f64 / design as f64) * 100.0).min(100.0);
            Some(format!("Salud {pct:.0}%"))
        }
        _ => None,
    };

    let mut parts = Vec::new();
    if !charge.trim().is_empty() {
        parts.push(charge.trim().to_string());
    }
    if let Some(h) = health {
        parts.push(h);
    }
    if let Some(c) = cycles {
        parts.push(format!("{c} ciclos"));
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

fn parse_ioreg_u64(raw: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\" = ");
    for line in raw.lines() {
        if let Some(rest) = line.trim().strip_prefix(&needle)
            && let Ok(val) = rest.trim().parse::<u64>()
        {
            return Some(val);
        }
    }
    None
}

fn read_macos_link_speed() -> Option<String> {
    let out = run_stdout("ifconfig", &["en0"])?;
    let mut media = None;
    let mut active = false;
    for line in out.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("status: active") {
            active = true;
        }
        if let Some(m) = trimmed.strip_prefix("media:") {
            media = Some(m.trim().to_string());
        }
    }
    let service = detect_primary_network_service().unwrap_or_else(|| "en0".into());
    if active {
        if let Some(m) = media {
            return Some(format!("{service} · {m}"));
        }
        return Some(format!("{service} · Activa"));
    }
    Some(format!("{service} · Conectada"))
}

fn read_macos_smart() -> Option<String> {
    let info = run_stdout("diskutil", &["info", "disk0"])?;
    for line in info.lines() {
        let trimmed = line.trim();
        if let Some(status) = trimmed.strip_prefix("SMART Status:") {
            return Some(format!("SMART {}", status.trim()));
        }
    }
    None
}

fn read_macos_ram_type() -> Option<String> {
    let info = run_stdout("system_profiler", &["SPHardwareDataType"])?;
    for line in info.lines() {
        let trimmed = line.trim();
        if let Some(chip) = trimmed.strip_prefix("Chip:") {
            return Some(format!("Memoria Unificada · {}", chip.trim()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pmset_values_accurately() {
        let sample = "\
System-wide power settings:
Currently in use:
 displaysleep         15
 powernap             0
 lowpowermode         1
";
        assert_eq!(parse_pmset_power_mode(sample), "low_power");
        assert_eq!(parse_pmset_numeric(sample, "displaysleep"), Some(15));
        assert_eq!(parse_pmset_numeric(sample, "powernap"), Some(0));
    }

    #[test]
    fn builds_dns_command_with_escaped_service() {
        let change = SettingChange {
            key: SettingKey::DnsServers,
            previous_value: "system".into(),
            target_value: "1.1.1.1, 8.8.8.8".into(),
            network_service: "Wi-Fi".into(),
        };
        let cmd = command_for_change(&change);
        assert_eq!(
            cmd.command_preview,
            "networksetup -setdnsservers 'Wi-Fi' 1.1.1.1 8.8.8.8 && dscacheutil -flushcache"
        );
        assert!(cmd.requires_elevation);

        let ports = "\
Hardware Port: USB 10/100/1000 LAN
Device: en7
Ethernet Address: aa:bb:cc:dd:ee:ff

Hardware Port: Wi-Fi
Device: en0
Ethernet Address: 11:22:33:44:55:66
";
        assert_eq!(
            map_macos_device_to_service(ports, "en7").as_deref(),
            Some("USB 10/100/1000 LAN")
        );
    }
}
