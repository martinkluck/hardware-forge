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
        let foreground_priority = if parse_pmset_numeric(&pmset, "womp").unwrap_or(0) == 1 {
            "foreground".to_string()
        } else {
            "balanced".to_string()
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
                format!("networksetup -setdnsservers {} Empty", service)
            } else {
                let servers: Vec<&str> = change
                    .target_value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                format!(
                    "networksetup -setdnsservers {} {}",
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
                description: format!(
                    "Ajustar TCP delayed_ack -> {} (vigente hasta reinicio)",
                    delayed_ack
                ),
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
            let val = if change.target_value == "foreground" {
                1
            } else {
                0
            };
            PlannedCommand {
                key: change.key,
                description: format!(
                    "Prioridad de energía para sesiones activas -> {}",
                    change.target_value
                ),
                command_preview: format!("pmset -c womp {}", val),
                requires_elevation: true,
            }
        }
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
    let mut gpus: Vec<String> = Vec::new();
    let mut current_model: Option<String> = None;
    let mut current_cores: Option<String> = None;

    let flush =
        |model: &mut Option<String>, cores: &mut Option<String>, out_list: &mut Vec<String>| {
            if let Some(m) = model.take() {
                if let Some(c) = cores.take() {
                    out_list.push(format!("{m} ({c} núcleos)"));
                } else {
                    out_list.push(m);
                }
            } else {
                cores.take();
            }
        };

    for line in out.lines() {
        let trimmed = line.trim();
        if let Some(model) = trimmed.strip_prefix("Chipset Model:") {
            flush(&mut current_model, &mut current_cores, &mut gpus);
            current_model = Some(model.trim().to_string());
        } else if let Some(cores) = trimmed.strip_prefix("Total Number of Cores:") {
            current_cores = Some(cores.trim().to_string());
        }
    }
    flush(&mut current_model, &mut current_cores, &mut gpus);

    if gpus.is_empty() {
        None
    } else {
        Some(gpus.join(" + "))
    }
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

fn detect_default_route_interface() -> Option<String> {
    let out = run_stdout("route", &["-n", "get", "default"])?;
    for line in out.lines() {
        let trimmed = line.trim();
        if let Some(iface) = trimmed.strip_prefix("interface:") {
            let iface = iface.trim();
            if !iface.is_empty() {
                return Some(iface.to_string());
            }
        }
    }
    None
}

fn read_macos_link_speed() -> Option<String> {
    let iface = detect_default_route_interface().unwrap_or_else(|| "en0".to_string());
    let out = run_stdout("ifconfig", &[&iface])?;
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
    let service = detect_primary_network_service().unwrap_or_else(|| iface.clone());
    if active {
        if let Some(m) = media {
            return Some(format!("{service} ({iface}) · {m}"));
        }
        return Some(format!("{service} ({iface}) · Activa"));
    }
    Some(format!("{service} ({iface}) · Conectada"))
}

fn detect_root_disk_whole() -> Option<String> {
    let root_info = run_stdout("diskutil", &["info", "/"])?;
    for line in root_info.lines() {
        let trimmed = line.trim();
        if let Some(whole) = trimmed.strip_prefix("Part of Whole:") {
            let w = whole.trim();
            if !w.is_empty() {
                return Some(w.to_string());
            }
        }
    }
    None
}

fn read_macos_smart() -> Option<String> {
    let target_disk = detect_root_disk_whole().unwrap_or_else(|| "disk0".to_string());
    let info = run_stdout("diskutil", &["info", &target_disk])
        .or_else(|| run_stdout("diskutil", &["info", "disk0"]))?;
    for line in info.lines() {
        let trimmed = line.trim();
        if let Some(status) = trimmed.strip_prefix("SMART Status:") {
            return Some(format!("SMART {} ({})", status.trim(), target_disk));
        }
    }
    None
}

fn read_macos_ram_type() -> Option<String> {
    let info = run_stdout("system_profiler", &["SPHardwareDataType"])?;
    let mut chip = None;
    let mut mem = None;
    for line in info.lines() {
        let trimmed = line.trim();
        if let Some(c) = trimmed.strip_prefix("Chip:") {
            chip = Some(c.trim().to_string());
        } else if let Some(m) = trimmed.strip_prefix("Memory:") {
            mem = Some(m.trim().to_string());
        }
    }
    match (chip, mem) {
        (Some(c), Some(m)) => Some(format!("Memoria Unificada ({m}) · {c}")),
        (Some(c), None) => Some(format!("Memoria Unificada · {c}")),
        (None, Some(m)) => Some(format!("Memoria del sistema ({m})")),
        (None, None) => None,
    }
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
 womp                 1
";
        assert_eq!(parse_pmset_power_mode(sample), "low_power");
        assert_eq!(parse_pmset_numeric(sample, "displaysleep"), Some(15));
        assert_eq!(parse_pmset_numeric(sample, "powernap"), Some(0));
        assert_eq!(parse_pmset_numeric(sample, "womp"), Some(1));
    }

    #[test]
    fn foreground_priority_command_matches_womp_setting() {
        let fg = SettingChange {
            key: SettingKey::ForegroundPriority,
            previous_value: "balanced".into(),
            target_value: "foreground".into(),
            network_service: "Wi-Fi".into(),
        };
        let cmd = command_for_change(&fg);
        assert_eq!(cmd.command_preview, "pmset -c womp 1");
        assert!(cmd.requires_elevation);

        let bal = SettingChange {
            key: SettingKey::ForegroundPriority,
            previous_value: "foreground".into(),
            target_value: "balanced".into(),
            network_service: "Wi-Fi".into(),
        };
        assert_eq!(command_for_change(&bal).command_preview, "pmset -c womp 0");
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
            "networksetup -setdnsservers 'Wi-Fi' 1.1.1.1 8.8.8.8"
        );
        assert!(cmd.requires_elevation);
    }
}
