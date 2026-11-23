//! Live hardware telemetry and system health scoring.
//!
//! Uses `sysinfo` to sample CPU, memory, disks, networks, and thermal sensors
//! without blocking the GPUI render loop, maintaining bounded ring buffers for
//! smooth real-time sparklines.

use crate::platform::{HardwareExtras, PlatformKind};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::Instant;
use sysinfo::{Components, Disks, Networks, ProcessesToUpdate, System};

/// Maximum number of historical samples retained for live telemetry charts.
pub const HISTORY_CAPACITY: usize = 60;

/// High-level health verdict for a hardware subsystem or test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HealthStatus {
    Pass,
    Warn,
    Fail,
}

impl HealthStatus {
    /// Short Spanish badge label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "ÓPTIMO",
            Self::Warn => "ATENCIÓN",
            Self::Fail => "CRÍTICO",
        }
    }
}

/// Summary of a mounted storage volume.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskSnapshot {
    pub name: String,
    pub mount_point: String,
    pub total_gb: f64,
    pub available_gb: f64,
    pub used_percent: f32,
}

/// Summary of an active network interface.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkSnapshot {
    pub name: String,
    pub rx_kb_per_sec: f64,
    pub tx_kb_per_sec: f64,
    pub total_rx_mb: f64,
    pub total_tx_mb: f64,
}

/// Summary of a top resource-consuming OS process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessSummary {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_mb: f64,
}

/// Extra hardware live GPU reading (temperature, utilization, VRAM) when available.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveGpuMetrics {
    pub temp_celsius: f32,
    pub usage_percent: u8,
    pub vram_used_mb: u32,
    pub vram_total_mb: u32,
}

/// Immutable telemetry snapshot consumed by the GPUI views.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareSnapshot {
    pub hostname: String,
    pub os_name: String,
    pub os_version: String,
    pub platform: PlatformKind,
    pub cpu_brand: String,
    pub physical_cores: usize,
    pub logical_cores: usize,
    pub cpu_usage_percent: f32,
    pub cpu_frequency_mhz: u64,
    pub per_core_usage: Vec<f32>,
    pub ram_total_gb: f64,
    pub ram_used_gb: f64,
    pub ram_usage_percent: f32,
    pub swap_used_gb: f64,
    pub max_temp_celsius: Option<f32>,
    pub gpu_live: Option<LiveGpuMetrics>,
    pub disks: Vec<DiskSnapshot>,
    pub networks: Vec<NetworkSnapshot>,
    pub top_processes_ram: Vec<ProcessSummary>,
    pub top_processes_cpu: Vec<ProcessSummary>,
    pub extras: HardwareExtras,
    pub cpu_history: Vec<f32>,
    pub ram_history: Vec<f32>,
    pub health_score: u8,
    pub health_status: HealthStatus,
    pub health_notes: Vec<String>,
}

/// Stateful collector that refreshes OS telemetry incrementally.
pub struct TelemetryCollector {
    system: System,
    disks: Disks,
    networks: Networks,
    components: Components,
    extras: HardwareExtras,
    cpu_history: VecDeque<f32>,
    ram_history: VecDeque<f32>,
    last_sample_at: Instant,
    nvidia_smi_ok: bool,
    sample_tick: u32,
    last_gpu_live: Option<LiveGpuMetrics>,
}

impl TelemetryCollector {
    /// Initializes collectors and captures a baseline sample.
    pub fn new(extras: HardwareExtras) -> Self {
        let mut system = System::new_all().expect("sysinfo System initialization");
        system.refresh_all();
        let disks = Disks::new_with_refreshed_list().expect("sysinfo Disks initialization");
        let networks =
            Networks::new_with_refreshed_list().expect("sysinfo Networks initialization");
        let components =
            Components::new_with_refreshed_list().expect("sysinfo Components initialization");

        Self {
            system,
            disks,
            networks,
            components,
            extras,
            cpu_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            ram_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            last_sample_at: Instant::now(),
            nvidia_smi_ok: cfg!(target_os = "windows"),
            sample_tick: 0,
            last_gpu_live: None,
        }
    }

    /// Samples current hardware metrics and returns an immutable [`HardwareSnapshot`].
    pub fn sample(&mut self) -> HardwareSnapshot {
        let now = Instant::now();
        let elapsed_secs = now
            .duration_since(self.last_sample_at)
            .as_secs_f64()
            .max(0.1);
        self.last_sample_at = now;

        self.system.refresh_cpu_all();
        self.system.refresh_memory();
        self.system.refresh_processes(ProcessesToUpdate::All, true);
        self.disks.refresh(true);
        self.networks.refresh(true);
        self.components.refresh(true);

        let cpu_usage = self.system.global_cpu_usage();
        let per_core: Vec<f32> = self.system.cpus().iter().map(|c| c.usage()).collect();
        let cpu_brand = self
            .system
            .cpus()
            .first()
            .map(|c| c.brand().trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "CPU Desconocida".to_string());
        let cpu_freq = self
            .system
            .cpus()
            .first()
            .map(|c| c.frequency())
            .unwrap_or(0);

        let total_mem_bytes = self.system.total_memory().max(1);
        let used_mem_bytes = self.system.used_memory();
        let ram_total_gb = bytes_to_gb(total_mem_bytes);
        let ram_used_gb = bytes_to_gb(used_mem_bytes);
        let ram_usage_percent = ((used_mem_bytes as f64 / total_mem_bytes as f64) * 100.0) as f32;
        let swap_used_gb = bytes_to_gb(self.system.used_swap());

        push_bounded(&mut self.cpu_history, cpu_usage);
        push_bounded(&mut self.ram_history, ram_usage_percent);

        // ponytail: sample nvidia-smi every 2 ticks (~2s) to keep overhead near zero;
        // disables itself on first missing/failed probe on non-NVIDIA machines.
        if self.nvidia_smi_ok && self.sample_tick.is_multiple_of(2) {
            match sample_nvidia_gpu() {
                Some(m) => self.last_gpu_live = Some(m),
                None => self.nvidia_smi_ok = false,
            }
        }
        self.sample_tick = self.sample_tick.wrapping_add(1);

        let sensor_temp = self
            .components
            .iter()
            .filter_map(|c| c.temperature())
            .filter(|t| *t > 10.0 && *t < 130.0)
            .reduce(f32::max);
        let gpu_temp = self
            .last_gpu_live
            .as_ref()
            .map(|g| g.temp_celsius)
            .filter(|t| *t > 10.0 && *t < 130.0);
        let max_temp_celsius = sensor_temp.into_iter().chain(gpu_temp).reduce(f32::max);

        let disks: Vec<DiskSnapshot> = self
            .disks
            .iter()
            .filter(|d| {
                let mp = d.mount_point().to_string_lossy();
                d.total_space() > 1_000_000_000 && !mp.starts_with("/System/Volumes/")
            })
            .map(|d| {
                let total = d.total_space().max(1);
                let avail = d.available_space();
                let used = total.saturating_sub(avail);
                DiskSnapshot {
                    name: d.name().to_string_lossy().to_string(),
                    mount_point: d.mount_point().to_string_lossy().to_string(),
                    total_gb: bytes_to_gb(total),
                    available_gb: bytes_to_gb(avail),
                    used_percent: ((used as f64 / total as f64) * 100.0) as f32,
                }
            })
            .collect();

        let networks: Vec<NetworkSnapshot> = self
            .networks
            .iter()
            .filter(|(name, data)| {
                let n = name.to_string_lossy();
                let lower = n.to_ascii_lowercase();
                let is_virtual = lower.starts_with("lo")
                    || lower.starts_with("utun")
                    || lower.starts_with("awdl")
                    || lower.starts_with("llw")
                    || lower.starts_with("anpi")
                    || lower.starts_with("bridge")
                    || lower.starts_with("gif")
                    || lower.starts_with("stf")
                    || lower.starts_with("ap")
                    || lower.starts_with("vethernet")
                    || lower.contains("hyper-v")
                    || lower.contains("wsl")
                    || lower.contains("loopback")
                    || lower.contains("teredo")
                    || lower.contains("isatap");
                !is_virtual && (data.total_received() > 0 || data.total_transmitted() > 0)
            })
            .take(4)
            .map(|(name, data)| NetworkSnapshot {
                name: name.to_string_lossy().into_owned(),
                rx_kb_per_sec: (data.received() as f64 / 1024.0) / elapsed_secs,
                tx_kb_per_sec: (data.transmitted() as f64 / 1024.0) / elapsed_secs,
                total_rx_mb: data.total_received() as f64 / (1024.0 * 1024.0),
                total_tx_mb: data.total_transmitted() as f64 / (1024.0 * 1024.0),
            })
            .collect();

        let mut all_procs: Vec<ProcessSummary> = self
            .system
            .processes()
            .values()
            .map(|p| ProcessSummary {
                pid: p.pid().as_u32(),
                name: p.name().to_string_lossy().into_owned(),
                cpu_percent: p.cpu_usage(),
                memory_mb: p.memory() as f64 / (1024.0 * 1024.0),
            })
            .collect();

        all_procs.sort_by(|a, b| b.memory_mb.total_cmp(&a.memory_mb));
        let top_processes_ram: Vec<ProcessSummary> = all_procs.iter().take(8).cloned().collect();

        all_procs.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent));
        let top_processes_cpu: Vec<ProcessSummary> = all_procs.into_iter().take(8).collect();

        let (health_score, health_status, health_notes) =
            compute_health_score(ram_usage_percent, max_temp_celsius, &disks);

        HardwareSnapshot {
            hostname: System::host_name().unwrap_or_else(|_| "Equipo local".into()),
            os_name: System::name().unwrap_or_else(|_| PlatformKind::current().label().into()),
            os_version: System::os_version().unwrap_or_else(|_| "Desconocida".into()),
            platform: PlatformKind::current(),
            cpu_brand,
            physical_cores: System::physical_core_count().unwrap_or(per_core.len()),
            logical_cores: per_core.len(),
            cpu_usage_percent: cpu_usage,
            cpu_frequency_mhz: cpu_freq,
            per_core_usage: per_core,
            ram_total_gb,
            ram_used_gb,
            ram_usage_percent,
            swap_used_gb,
            max_temp_celsius,
            gpu_live: self.last_gpu_live.clone(),
            disks,
            networks,
            top_processes_ram,
            top_processes_cpu,
            extras: self.extras.clone(),
            cpu_history: self.cpu_history.iter().copied().collect(),
            ram_history: self.ram_history.iter().copied().collect(),
            health_score,
            health_status,
            health_notes,
        }
    }
}

/// Computes a transparent 0–100 hardware health score from live metrics.
pub fn compute_health_score(
    ram_usage_percent: f32,
    max_temp_celsius: Option<f32>,
    disks: &[DiskSnapshot],
) -> (u8, HealthStatus, Vec<String>) {
    let mut score: i32 = 100;
    let mut notes = Vec::new();

    if ram_usage_percent > 90.0 {
        score -= 22;
        notes.push("Presión crítica de memoria RAM (>90%).".to_string());
    } else if ram_usage_percent > 80.0 {
        score -= 10;
        notes.push("Uso elevado de memoria RAM (>80%).".to_string());
    }

    if let Some(temp) = max_temp_celsius {
        if temp >= 92.0 {
            score -= 25;
            notes.push(format!(
                "Temperatura elevada ({temp:.1}°C): posible thermal throttling."
            ));
        } else if temp >= 82.0 {
            score -= 10;
            notes.push(format!("Temperatura tibia bajo carga ({temp:.1}°C)."));
        }
    }

    for disk in disks {
        if disk.used_percent >= 92.0 {
            score -= 18;
            notes.push(format!(
                "Disco {} casi lleno ({:.0}% ocupado): degrada rendimiento de SSD.",
                disk.mount_point, disk.used_percent
            ));
        } else if disk.used_percent >= 85.0 {
            score -= 8;
            notes.push(format!(
                "Poco espacio libre en {} ({:.1} GB disponibles).",
                disk.mount_point, disk.available_gb
            ));
        }
    }

    if notes.is_empty() {
        notes.push("Todos los subsistemas monitoreados operan dentro de rangos nominales.".into());
    }

    let clamped = score.clamp(0, 100) as u8;
    let status = if clamped >= 85 {
        HealthStatus::Pass
    } else if clamped >= 65 {
        HealthStatus::Warn
    } else {
        HealthStatus::Fail
    };

    (clamped, status, notes)
}

fn push_bounded(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= HISTORY_CAPACITY {
        buf.pop_front();
    }
    buf.push_back(val.clamp(0.0, 100.0));
}

fn bytes_to_gb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

/// Parses `nvidia-smi --query-gpu=temperature.gpu,utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits`.
pub fn parse_nvidia_smi_csv(raw: &str) -> Option<LiveGpuMetrics> {
    let line = raw.lines().find(|l| !l.trim().is_empty())?;
    let mut parts = line.split(',').map(str::trim);
    let temp_celsius = parts.next()?.parse::<f32>().ok()?;
    let usage_percent = parts.next()?.parse::<f32>().ok()?.clamp(0.0, 100.0) as u8;
    let vram_used_mb = parts.next()?.parse::<f32>().ok()?.max(0.0) as u32;
    let vram_total_mb = parts.next()?.parse::<f32>().ok()?.max(0.0) as u32;
    Some(LiveGpuMetrics {
        temp_celsius,
        usage_percent,
        vram_used_mb,
        vram_total_mb,
    })
}

#[cfg(target_os = "windows")]
fn sample_nvidia_gpu() -> Option<LiveGpuMetrics> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("nvidia-smi")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "--query-gpu=temperature.gpu,utilization.gpu,memory.used,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_nvidia_smi_csv(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(target_os = "windows"))]
fn sample_nvidia_gpu() -> Option<LiveGpuMetrics> {
    None
}

/// Returns `true` if a process name belongs to a critical OS daemon/service
/// that HardwareForge must never terminate.
pub fn is_protected_process(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    const PROTECTED: &[&str] = &[
        "kernel_task",
        "launchd",
        "windowserver",
        "loginwindow",
        "finder",
        "dock",
        "systemuiserver",
        "coreaudiod",
        "mds",
        "mds_stores",
        "system",
        "registry",
        "smss.exe",
        "csrss.exe",
        "wininit.exe",
        "services.exe",
        "lsass.exe",
        "winlogon.exe",
        "svchost.exe",
        "dwm.exe",
        "explorer.exe",
        "hardware-forge",
        "hardware-forge.exe",
    ];
    PROTECTED.iter().any(|&p| lower == p)
}

/// Safely terminates a non-protected user process by PID.
pub fn terminate_process(pid: u32, name: &str) -> anyhow::Result<()> {
    if is_protected_process(name) {
        anyhow::bail!("'{name}' es un proceso crítico del sistema y está protegido.");
    }
    let mut sys = System::new()?;
    let spid = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes(ProcessesToUpdate::Some(&[spid]), true);
    let Some(proc_ref) = sys.process(spid) else {
        anyhow::bail!("El proceso PID {pid} ya no está activo.");
    };
    if !proc_ref.kill() {
        anyhow::bail!("El sistema denegó cerrar '{name}' (PID {pid}).");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_score_penalizes_high_temp_and_full_disk() {
        let disks = vec![DiskSnapshot {
            name: "disk0".into(),
            mount_point: "/".into(),
            total_gb: 500.0,
            available_gb: 20.0,
            used_percent: 96.0,
        }];
        let (score, status, notes) = compute_health_score(55.0, Some(95.0), &disks);
        assert!(score < 65);
        assert_eq!(status, HealthStatus::Fail);
        assert_eq!(notes.len(), 2);
    }

    #[test]
    fn health_score_is_optimal_under_normal_load() {
        let disks = vec![DiskSnapshot {
            name: "disk0".into(),
            mount_point: "/".into(),
            total_gb: 500.0,
            available_gb: 280.0,
            used_percent: 44.0,
        }];
        let (score, status, _) = compute_health_score(42.0, Some(52.0), &disks);
        assert_eq!(score, 100);
        assert_eq!(status, HealthStatus::Pass);
    }

    #[test]
    fn parses_nvidia_smi_csv_with_float_temp() {
        let gpu = parse_nvidia_smi_csv("42.94, 28, 2416, 12288\r\n").unwrap();
        assert!((gpu.temp_celsius - 42.94).abs() < 0.01);
        assert_eq!(gpu.usage_percent, 28);
        assert_eq!(gpu.vram_used_mb, 2416);
        assert_eq!(gpu.vram_total_mb, 12288);
    }
}
