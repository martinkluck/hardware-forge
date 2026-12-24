//! macOS implementation of [`SystemAdapter`].
//!
//! Uses standard macOS system utilities (`pmset`, `networksetup`, `diskutil`,
//! `system_profiler`, `sysctl`) and requests privilege elevation on demand via
//! a single native `osascript` administrator prompt when applying changes.

use crate::platform::{
    ExecutionPlan, ExecutionReport, HardwareExtras, PlannedCommand, PlatformKind, SettingChange,
    SettingKey, SystemAdapter, SystemSettingsState, parse_valid_dns_ips,
};
use anyhow::{Context, Result};
use std::fs;
use std::io::Write;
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
        let mouse_linear = run_stdout(
            "defaults",
            &["read", "NSGlobalDomain", "com.apple.mouse.linear"],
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
        let mouse_acceleration =
            if mouse_linear.trim() == "1" || mouse_linear.trim().eq_ignore_ascii_case("true") {
                "disabled".to_string()
            } else {
                "enabled".to_string()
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
            mouse_acceleration,
            delivery_optimization: "n/a".to_string(),
            background_apps: "n/a".to_string(),
            windows_telemetry: "n/a".to_string(),
            hibernation: "n/a".to_string(),
            long_paths_enabled: "n/a".to_string(),
            end_task_on_taskbar: "n/a".to_string(),
            bing_start_search: "n/a".to_string(),
            multiplane_overlay: "n/a".to_string(),
        })
    }

    fn read_hardware_extras(&self) -> HardwareExtras {
        let gpu_summary =
            read_macos_gpu().unwrap_or_else(|| "GPU integrada / Apple Silicon".into());
        let mut battery_summary =
            read_macos_battery().unwrap_or_else(|| "Alimentación AC / Sin batería".into());
        if let Some(thermal) = read_macos_thermal_level() {
            battery_summary = format!("{battery_summary} · {thermal}");
        }
        let disk_health_summary =
            read_macos_smart().unwrap_or_else(|| "Verificación SMART no disponible".into());
        let mut ram_details = read_macos_ram_type().unwrap_or_else(|| "Memoria del sistema".into());
        if let Some(pressure) = read_macos_memory_pressure() {
            ram_details = format!("{ram_details} · {pressure}");
        }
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

        // Always execute user-scoped commands (e.g., `defaults write NSGlobalDomain`)
        // under the current user's UID rather than inside the root `osascript` batch,
        // otherwise they silently write into `/var/root/Library/Preferences`.
        let (user_cmds, elevated_cmds): (Vec<&PlannedCommand>, Vec<&PlannedCommand>) = plan
            .commands
            .iter()
            .partition(|cmd| !cmd.requires_elevation);

        let mut total_applied = 0usize;
        let mut stdout_acc = String::new();
        let mut stderr_acc = String::new();

        for cmd in &user_cmds {
            let output = Command::new("/bin/sh")
                .arg("-c")
                .arg(&cmd.command_preview)
                .output()
                .with_context(|| format!("Error ejecutando: {}", cmd.command_preview))?;
            stdout_acc.push_str(&String::from_utf8_lossy(&output.stdout));
            stderr_acc.push_str(&String::from_utf8_lossy(&output.stderr));
            if !output.status.success() {
                return Ok(ExecutionReport {
                    applied_count: total_applied,
                    stdout: stdout_acc,
                    stderr: stderr_acc,
                    succeeded: false,
                });
            }
            total_applied += 1;
        }

        if elevated_cmds.is_empty() {
            return Ok(ExecutionReport {
                applied_count: total_applied,
                stdout: stdout_acc,
                stderr: stderr_acc,
                succeeded: true,
            });
        }

        // Write a single owner-only temporary shell script via `tempfile` and run it
        // via a single native macOS administrator dialog (Touch ID / password).
        let mut script_file = tempfile::Builder::new()
            .prefix("hardware-forge-apply-")
            .suffix(".sh")
            .tempfile()
            .with_context(|| "No se pudo crear el script temporal de optimización")?;
        let count_path = tempfile::Builder::new()
            .prefix("hardware-forge-cnt-")
            .suffix(".txt")
            .tempfile()
            .with_context(|| "No se pudo crear archivo temporal de progreso")?
            .into_temp_path();

        let count_sh = shell_escape(&count_path.to_string_lossy());
        let mut script = format!(
            "#!/bin/sh\nset -e\napplied=0\ntrap 'printf \"%s\" \"$applied\" > {count_sh}' EXIT\n"
        );
        for cmd in &elevated_cmds {
            script.push_str(&cmd.command_preview);
            script.push_str("\napplied=$((applied + 1))\n");
        }
        script_file.write_all(script.as_bytes())?;
        script_file.flush()?;
        let script_path = script_file.into_temp_path();
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700))?;

        let sh_cmd = format!("/bin/sh {}", shell_escape(&script_path.to_string_lossy()));
        let applescript = format!(
            "do shell script \"{}\" with administrator privileges",
            escape_applescript_string(&sh_cmd)
        );

        let output = Command::new("osascript")
            .arg("-e")
            .arg(&applescript)
            .output()
            .with_context(|| "No se pudo invocar el diálogo de privilegios de macOS")?;

        let elevated_applied = fs::read_to_string(&count_path)
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or_else(|| {
                if output.status.success() {
                    elevated_cmds.len()
                } else {
                    0
                }
            });
        total_applied += elevated_applied;

        stdout_acc.push_str(&String::from_utf8_lossy(&output.stdout));
        let raw_stderr = String::from_utf8_lossy(&output.stderr);
        if raw_stderr.contains("User canceled") || raw_stderr.contains("(-128)") {
            stderr_acc.push_str("Autorización de administrador cancelada por el usuario.");
        } else {
            stderr_acc.push_str(&raw_stderr);
        }

        Ok(ExecutionReport {
            applied_count: total_applied,
            stdout: stdout_acc,
            stderr: stderr_acc,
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
            let cmd = match parse_valid_dns_ips(&change.target_value) {
                Ok(ips) if ips.is_empty() => format!(
                    "networksetup -setdnsservers {} Empty && dscacheutil -flushcache",
                    service
                ),
                Ok(ips) => {
                    let servers: Vec<String> = ips.iter().map(ToString::to_string).collect();
                    format!(
                        "networksetup -setdnsservers {} {} && dscacheutil -flushcache",
                        service,
                        servers.join(" ")
                    )
                }
                Err(_) => "echo 'Dirección IP DNS inválida' >&2; exit 1".to_string(),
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
                    "Ajustar TCP delayed_ack -> {} (sesión actual hasta reiniciar)",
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
        SettingKey::MouseAcceleration => {
            // macOS 14+ (Sonoma/Sequoia) linear pointer tracking (`com.apple.mouse.linear = YES` disables acceleration).
            let linear_val = if change.target_value == "disabled" {
                "YES"
            } else {
                "NO"
            };
            PlannedCommand {
                key: change.key,
                description: format!("Aceleración del mouse en macOS -> {}", change.target_value),
                command_preview: format!(
                    "defaults write NSGlobalDomain com.apple.mouse.linear -bool {linear_val}"
                ),
                requires_elevation: false,
            }
        }
        SettingKey::UsbSelectiveSuspend
        | SettingKey::GpuHardwareScheduling
        | SettingKey::DeliveryOptimization
        | SettingKey::BackgroundApps
        | SettingKey::WindowsTelemetry
        | SettingKey::Hibernation
        | SettingKey::LongPathsEnabled
        | SettingKey::EndTaskOnTaskbar
        | SettingKey::BingStartSearch
        | SettingKey::MultiplaneOverlay => PlannedCommand {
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

fn escape_applescript_string(input: &str) -> String {
    input.replace('\\', "\\\\").replace('"', "\\\"")
}

fn detect_default_route_device() -> Option<String> {
    let route_out = run_stdout("route", &["-n", "get", "default"])?;
    route_out
        .lines()
        .find_map(|l| l.trim().strip_prefix("interface:").map(str::trim))
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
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

fn parse_macos_gpus(raw: &str) -> Option<String> {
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

    for line in raw.lines() {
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

fn read_macos_gpu() -> Option<String> {
    let out = run_stdout("system_profiler", &["SPDisplaysDataType"])?;
    parse_macos_gpus(&out)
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
    let iface = detect_default_route_device().unwrap_or_else(|| "en0".into());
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
    let service = detect_primary_network_service().unwrap_or(iface);
    if active {
        if let Some(m) = media {
            return Some(format!("{service} · {m}"));
        }
        return Some(format!("{service} · Activa"));
    }
    Some(format!("{service} · Conectada"))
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
    for line in info.lines() {
        let trimmed = line.trim();
        if let Some(chip) = trimmed.strip_prefix("Chip:") {
            return Some(format!("Memoria Unificada · {}", chip.trim()));
        }
    }
    // Intel Macs do not report `Chip:`; inspect SPMemoryDataType for DDR type/speed.
    if let Some(mem) = run_stdout("system_profiler", &["SPMemoryDataType"]) {
        let mem_type = mem
            .lines()
            .find_map(|l| l.trim().strip_prefix("Type:").map(str::trim))
            .filter(|s| !s.is_empty());
        let speed = mem
            .lines()
            .find_map(|l| l.trim().strip_prefix("Speed:").map(str::trim))
            .filter(|s| !s.is_empty());
        match (mem_type, speed) {
            (Some(t), Some(s)) => return Some(format!("{t} · {s}")),
            (Some(t), None) => return Some(t.to_string()),
            _ => {}
        }
    }
    None
}

/// Parses `memory_pressure -Q` output into a concise pressure level and free percentage.
pub fn parse_macos_memory_pressure(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(idx) = lower.find("memory free percentage:") {
            let rest = &trimmed[idx + "memory free percentage:".len()..];
            let digits: String = rest
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(pct) = digits.parse::<u32>() {
                let pct = pct.min(100);
                let level = if pct >= 35 {
                    "Normal"
                } else if pct >= 15 {
                    "Media"
                } else {
                    "Crítica"
                };
                return Some(format!("Presión {level} ({pct}% libre)"));
            }
        }
    }
    None
}

/// Parses `pmset -g therm` output for CPU speed limit throttling or thermal warnings.
pub fn parse_macos_thermal_level(raw: &str) -> Option<String> {
    let mut cpu_speed_limit: Option<u32> = None;
    let mut thermal_warning: Option<u32> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("note:") {
            continue;
        }
        if lower.contains("cpu_speed_limit")
            && let Some((_, val)) = trimmed.split_once('=')
            && let Ok(limit) = val.trim().parse::<u32>()
        {
            cpu_speed_limit = Some(limit);
        } else if lower.contains("thermal warning level")
            && let Some((_, val)) = trimmed.rsplit_once(':')
            && let Ok(level) = val.trim().parse::<u32>()
        {
            thermal_warning = Some(level);
        }
    }

    match (cpu_speed_limit, thermal_warning) {
        (Some(limit), _) if limit < 100 => Some(format!("Throttling térmico (CPU {limit}%)")),
        (_, Some(level)) if level > 0 => Some(format!("Alerta térmica (nivel {level})")),
        (Some(limit), _) => Some(format!("Térmica Normal (CPU {limit}%)")),
        (None, Some(0)) => Some("Térmica Normal".to_string()),
        (None, None) => None,
    }
}

fn read_macos_memory_pressure() -> Option<String> {
    let out = run_stdout("memory_pressure", &["-Q"])?;
    parse_macos_memory_pressure(&out)
}

fn read_macos_thermal_level() -> Option<String> {
    let out = run_stdout("pmset", &["-g", "therm"])?;
    parse_macos_thermal_level(&out)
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

    #[test]
    fn rejects_dns_shell_injection_and_escapes_applescript() {
        let evil = command_for_change(&SettingChange {
            key: SettingKey::DnsServers,
            previous_value: "system".into(),
            target_value: "1.1.1.1; id > /tmp/pwn #".into(),
            network_service: "Wi-Fi".into(),
        });
        assert!(!evil.command_preview.contains("/tmp/pwn"));
        assert!(evil.command_preview.contains("exit 1"));

        assert_eq!(
            escape_applescript_string(r#"foo "bar" \ baz"#),
            r#"foo \"bar\" \\ baz"#
        );
    }

    #[test]
    fn builds_macos_mouse_acceleration_and_parses_multi_gpu() {
        let off = command_for_change(&SettingChange {
            key: SettingKey::MouseAcceleration,
            previous_value: "enabled".into(),
            target_value: "disabled".into(),
            network_service: "Wi-Fi".into(),
        });
        assert!(!off.requires_elevation);
        assert!(
            off.command_preview
                .contains("com.apple.mouse.linear -bool YES")
        );

        let sample = "\
Graphics/Displays:
    Apple M3 Pro:
      Chipset Model: Apple M3 Pro
      Total Number of Cores: 18
";
        assert_eq!(
            parse_macos_gpus(sample).as_deref(),
            Some("Apple M3 Pro (18 núcleos)")
        );
    }

    #[test]
    fn parses_macos_memory_pressure_levels() {
        let normal = "\
The system has 34359738368 (2097152 pages with a page size of 16384).
System-wide memory free percentage: 58%
";
        assert_eq!(
            parse_macos_memory_pressure(normal).as_deref(),
            Some("Presión Normal (58% libre)")
        );

        let warn = "System-wide memory free percentage: 22%\n";
        assert_eq!(
            parse_macos_memory_pressure(warn).as_deref(),
            Some("Presión Media (22% libre)")
        );

        let critical = "System-wide memory free percentage: 8%\n";
        assert_eq!(
            parse_macos_memory_pressure(critical).as_deref(),
            Some("Presión Crítica (8% libre)")
        );

        assert_eq!(parse_macos_memory_pressure(""), None);
    }

    #[test]
    fn parses_macos_thermal_throttling_and_nominal_output() {
        let nominal = "\
Note: No thermal warning level has been recorded
Note: No performance warning level has been recorded
Note: No CPU power status has been recorded
";
        assert_eq!(parse_macos_thermal_level(nominal), None);

        let throttled = "\
Note: No thermal warning level has been recorded
2026-05-01 12:00:00 -0300 CPU Power notify
\tCPU_Scheduler_Limit \t= 100
\tCPU_Available_CPUs \t= 8
\tCPU_Speed_Limit \t= 72
";
        assert_eq!(
            parse_macos_thermal_level(throttled).as_deref(),
            Some("Throttling térmico (CPU 72%)")
        );

        let full_speed = "\
2026-05-01 12:00:00 -0300 CPU Power notify
\tCPU_Speed_Limit \t= 100
";
        assert_eq!(
            parse_macos_thermal_level(full_speed).as_deref(),
            Some("Térmica Normal (CPU 100%)")
        );

        let warning = "2026-05-01 12:00:00 -0300 Thermal warning level: 2\n";
        assert_eq!(
            parse_macos_thermal_level(warning).as_deref(),
            Some("Alerta térmica (nivel 2)")
        );
    }
}
