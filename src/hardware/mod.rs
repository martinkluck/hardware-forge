//! Live hardware telemetry and system health scoring.
//!
//! Uses `sysinfo` to sample CPU, memory, disks, networks, and thermal sensors
//! without blocking the GPUI render loop, maintaining bounded ring buffers for
//! smooth real-time sparklines.

pub mod recorder;
pub mod smart;

pub use recorder::{SessionPeaks, TelemetryCsvRecorder};

use crate::i18n::{self, Locale};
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
    /// Short badge label localized for `locale`.
    pub fn label_for(self, locale: Locale) -> &'static str {
        let c = i18n::copy(locale);
        match self {
            Self::Pass => c.health_pass,
            Self::Warn => c.health_warn,
            Self::Fail => c.health_fail,
        }
    }

    /// Short Spanish badge label.
    pub fn label(self) -> &'static str {
        self.label_for(Locale::Es)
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

/// Extra hardware live GPU reading (temperature, utilization, VRAM, clocks, power, fan, PCIe).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveGpuMetrics {
    pub driver_version: String,
    pub temp_celsius: f32,
    pub usage_percent: u8,
    pub vram_used_mb: u32,
    pub vram_total_mb: u32,
    pub core_clock_mhz: u32,
    pub mem_clock_mhz: u32,
    pub power_draw_w: f32,
    pub power_limit_w: f32,
    pub fan_speed_pct: Option<u8>,
    pub pcie_link: String,
}

/// Physical RAM DIMM module metadata (read once at startup).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RamModuleInfo {
    pub slot: String,
    pub manufacturer: String,
    pub part_number: String,
    pub capacity_gb: f64,
    pub speed_mhz: u32,
    pub voltage_v: Option<f32>,
    pub mem_type: String,
}

/// Optional Windows hardware sensor provider installable via `winget` so
/// HardwareForge can read CPU (Tctl/Tdie/Package) and RAM DIMM temperatures
/// without bundling an unsigned kernel driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensorBackend {
    LibreHardwareMonitor,
    HwInfo,
}

impl SensorBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::LibreHardwareMonitor => "LibreHardwareMonitor",
            Self::HwInfo => "HWiNFO64",
        }
    }

    pub fn winget_id(self) -> &'static str {
        match self {
            Self::LibreHardwareMonitor => "LibreHardwareMonitor.LibreHardwareMonitor",
            Self::HwInfo => "REALiX.HWiNFO",
        }
    }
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
    pub ram_modules: Vec<RamModuleInfo>,
    pub max_temp_celsius: Option<f32>,
    pub cpu_temp_celsius: Option<f32>,
    pub ram_temp_celsius: Option<f32>,
    pub thermal_source: Option<String>,
    pub gpu_live: Option<LiveGpuMetrics>,
    pub disks: Vec<DiskSnapshot>,
    pub networks: Vec<NetworkSnapshot>,
    pub top_processes_ram: Vec<ProcessSummary>,
    pub top_processes_cpu: Vec<ProcessSummary>,
    pub extras: HardwareExtras,
    pub cpu_history: Vec<f32>,
    pub ram_history: Vec<f32>,
    pub gpu_history: Vec<f32>,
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
    ram_modules: Vec<RamModuleInfo>,
    cpu_history: VecDeque<f32>,
    ram_history: VecDeque<f32>,
    gpu_history: VecDeque<f32>,
    last_sample_at: Instant,
    nvidia_fail_streak: u8,
    wmi_thermal_active: bool,
    sample_tick: u32,
    last_gpu_live: Option<LiveGpuMetrics>,
    last_win_cpu_temp: Option<f32>,
    last_win_ram_temp: Option<f32>,
    last_thermal_source: Option<String>,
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
        let ram_modules = read_ram_modules();

        Self {
            system,
            disks,
            networks,
            components,
            extras,
            ram_modules,
            cpu_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            ram_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            gpu_history: VecDeque::with_capacity(HISTORY_CAPACITY),
            last_sample_at: Instant::now(),
            nvidia_fail_streak: if cfg!(target_os = "windows") {
                0
            } else {
                u8::MAX
            },
            wmi_thermal_active: false,
            sample_tick: 0,
            last_gpu_live: None,
            last_win_cpu_temp: None,
            last_win_ram_temp: None,
            last_thermal_source: None,
        }
    }

    /// Updates periodically refreshed static/slow hardware extras (battery, link speed, etc.).
    pub fn set_extras(&mut self, extras: HardwareExtras) {
        self.extras = extras;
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

        // Sample nvidia-smi every 2 ticks when healthy, backing off to every 20 ticks on
        // transient failures (e.g. Optimus/driver reset) instead of disabling permanently.
        if cfg!(target_os = "windows") {
            let poll_nvidia = if self.nvidia_fail_streak < 3 {
                self.sample_tick.is_multiple_of(2)
            } else {
                self.sample_tick.is_multiple_of(20)
            };
            if poll_nvidia {
                match sample_nvidia_gpu() {
                    Some(m) => {
                        self.last_gpu_live = Some(m);
                        self.nvidia_fail_streak = 0;
                    }
                    None => {
                        self.nvidia_fail_streak = self.nvidia_fail_streak.saturating_add(1);
                        if self.nvidia_fail_streak >= 2 {
                            self.last_gpu_live = None;
                        }
                    }
                }
            }

            // HWiNFO64 Shared Memory is in-process (~0.1ms, zero spawns); WMI PowerShell
            // fallback is spaced to 5 ticks when active or 20 ticks when idle to avoid cold-start overhead.
            let hwinfo = sample_hwinfo_shared_mem();
            if hwinfo.0.is_some() || hwinfo.1.is_some() {
                self.last_win_cpu_temp = hwinfo.0;
                self.last_win_ram_temp = hwinfo.1;
                self.last_thermal_source = Some("HWiNFO64".into());
                self.wmi_thermal_active = false;
            } else {
                let poll_wmi = if self.wmi_thermal_active {
                    self.sample_tick.is_multiple_of(5)
                } else {
                    self.sample_tick.is_multiple_of(20)
                };
                if poll_wmi {
                    let (c, r, src) = sample_windows_cpu_ram_temps();
                    self.wmi_thermal_active = c.is_some() || r.is_some();
                    self.last_win_cpu_temp = c;
                    self.last_win_ram_temp = r;
                    self.last_thermal_source = src;
                }
            }
        }
        self.sample_tick = self.sample_tick.wrapping_add(1);

        if let Some(ref g) = self.last_gpu_live {
            push_bounded(&mut self.gpu_history, g.usage_percent as f32);
        }

        let mut sys_cpu_temp: Option<f32> = None;
        let mut sys_ram_temp: Option<f32> = None;
        let mut sensor_max: Option<f32> = None;
        for c in &self.components {
            if let Some(t) = c.temperature().filter(|t| *t > 10.0 && *t < 130.0) {
                sensor_max = Some(sensor_max.map_or(t, |m| m.max(t)));
                let lbl = c.label().to_ascii_lowercase();
                if lbl.contains("cpu")
                    || lbl.contains("tctl")
                    || lbl.contains("tdie")
                    || lbl.contains("package")
                    || lbl.contains("core")
                    || lbl.contains("soc")
                {
                    sys_cpu_temp = Some(sys_cpu_temp.map_or(t, |m| m.max(t)));
                } else if lbl.contains("dimm") || lbl.contains("ram") || lbl.contains("memory") {
                    sys_ram_temp = Some(sys_ram_temp.map_or(t, |m| m.max(t)));
                }
            }
        }

        let cpu_temp_celsius = sys_cpu_temp.or(self.last_win_cpu_temp);
        let ram_temp_celsius = sys_ram_temp.or(self.last_win_ram_temp);
        let gpu_temp = self
            .last_gpu_live
            .as_ref()
            .map(|g| g.temp_celsius)
            .filter(|t| *t > 10.0 && *t < 130.0);
        let max_temp_celsius = [sensor_max, cpu_temp_celsius, ram_temp_celsius, gpu_temp]
            .into_iter()
            .flatten()
            .reduce(f32::max);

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
            ram_modules: self.ram_modules.clone(),
            max_temp_celsius,
            cpu_temp_celsius,
            ram_temp_celsius,
            thermal_source: if sys_cpu_temp.is_some() {
                Some(PlatformKind::current().label().into())
            } else {
                self.last_thermal_source.clone()
            },
            gpu_live: self.last_gpu_live.clone(),
            disks,
            networks,
            top_processes_ram,
            top_processes_cpu,
            extras: self.extras.clone(),
            cpu_history: self.cpu_history.iter().copied().collect(),
            ram_history: self.ram_history.iter().copied().collect(),
            gpu_history: self.gpu_history.iter().copied().collect(),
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

/// Parses extended `nvidia-smi` CSV output:
/// `driver_version,temperature.gpu,utilization.gpu,memory.used,memory.total,clocks.gr,clocks.mem,power.draw,power.limit,fan.speed,pcie.link.gen.current,pcie.link.width.current`
pub fn parse_nvidia_smi_csv(raw: &str) -> Option<LiveGpuMetrics> {
    let line = raw.lines().find(|l| !l.trim().is_empty())?;
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    if parts.len() < 4 {
        return None;
    }
    // Support both legacy 4-column and extended 12-column formats cleanly.
    if parts.len() >= 12 {
        let temp_celsius = parts[1].parse::<f32>().ok()?;
        let usage_percent = parts[2].parse::<f32>().ok()?.clamp(0.0, 100.0) as u8;
        let vram_used_mb = parts[3].parse::<f32>().ok()?.max(0.0) as u32;
        let vram_total_mb = parts[4].parse::<f32>().ok()?.max(0.0) as u32;
        let core_clock_mhz = parts[5].parse::<f32>().unwrap_or(0.0).max(0.0) as u32;
        let mem_clock_mhz = parts[6].parse::<f32>().unwrap_or(0.0).max(0.0) as u32;
        let power_draw_w = parts[7].parse::<f32>().unwrap_or(0.0).max(0.0);
        let power_limit_w = parts[8].parse::<f32>().unwrap_or(0.0).max(0.0);
        let fan_speed_pct = parts[9]
            .parse::<f32>()
            .ok()
            .map(|v| v.clamp(0.0, 100.0) as u8);
        let pcie_link = match (parts[10].parse::<u8>().ok(), parts[11].parse::<u8>().ok()) {
            (Some(pcie_gen), Some(width)) => format!("PCIe Gen {pcie_gen} x{width}"),
            _ => String::new(),
        };
        return Some(LiveGpuMetrics {
            driver_version: parts[0].to_string(),
            temp_celsius,
            usage_percent,
            vram_used_mb,
            vram_total_mb,
            core_clock_mhz,
            mem_clock_mhz,
            power_draw_w,
            power_limit_w,
            fan_speed_pct,
            pcie_link,
        });
    }

    Some(LiveGpuMetrics {
        temp_celsius: parts[0].parse::<f32>().ok()?,
        usage_percent: parts[1].parse::<f32>().ok()?.clamp(0.0, 100.0) as u8,
        vram_used_mb: parts[2].parse::<f32>().ok()?.max(0.0) as u32,
        vram_total_mb: parts[3].parse::<f32>().ok()?.max(0.0) as u32,
        ..Default::default()
    })
}

#[cfg(target_os = "windows")]
fn sample_nvidia_gpu() -> Option<LiveGpuMetrics> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("nvidia-smi")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "--query-gpu=driver_version,temperature.gpu,utilization.gpu,memory.used,memory.total,clocks.gr,clocks.mem,power.draw,power.limit,fan.speed,pcie.link.gen.current,pcie.link.width.current",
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

/// Parses HWiNFO64 `HWiNFO_SENSORS_SHARED_MEM2` binary buffer into `(cpu_temp_c, ram_temp_c)`.
pub fn parse_hwinfo_shared_mem(buf: &[u8]) -> (Option<f32>, Option<f32>) {
    // Signature "HWiS" (0x53695748), minimum 44-byte header.
    if buf.len() < 44 || &buf[0..4] != b"HWiS" {
        return (None, None);
    }
    let reading_off = u32::from_le_bytes([buf[32], buf[33], buf[34], buf[35]]) as usize;
    let reading_size = u32::from_le_bytes([buf[36], buf[37], buf[38], buf[39]]) as usize;
    let reading_count = u32::from_le_bytes([buf[40], buf[41], buf[42], buf[43]]) as usize;
    if reading_size < 292 {
        return (None, None);
    }

    let mut cpu_temp: Option<f32> = None;
    let mut ram_temp: Option<f32> = None;

    for i in 0..reading_count {
        let base = reading_off.saturating_add(i.saturating_mul(reading_size));
        if base + 292 > buf.len() {
            break;
        }
        let kind = u32::from_le_bytes([buf[base], buf[base + 1], buf[base + 2], buf[base + 3]]);
        if kind != 1 {
            // 1 = SENSOR_TYPE_TEMP
            continue;
        }
        let val = f64::from_le_bytes([
            buf[base + 284],
            buf[base + 285],
            buf[base + 286],
            buf[base + 287],
            buf[base + 288],
            buf[base + 289],
            buf[base + 290],
            buf[base + 291],
        ]) as f32;
        if !(10.0..130.0).contains(&val) {
            continue;
        }
        let label_raw = &buf[base + 12..base + 140];
        let nul = label_raw
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(label_raw.len());
        let lbl = String::from_utf8_lossy(&label_raw[..nul]).to_ascii_lowercase();

        if lbl.contains("tctl")
            || lbl.contains("tdie")
            || lbl.contains("cpu package")
            || lbl.contains("core max")
            || (lbl.contains("cpu") && !lbl.contains("gpu") && !lbl.contains("vrm"))
        {
            cpu_temp = Some(cpu_temp.map_or(val, |m| m.max(val)));
        } else if lbl.contains("dimm")
            || lbl.contains("dram")
            || lbl.contains("ddr")
            || (lbl.contains("memory") && !lbl.contains("gpu"))
        {
            ram_temp = Some(ram_temp.map_or(val, |m| m.max(val)));
        }
    }
    (cpu_temp, ram_temp)
}

#[cfg(target_os = "windows")]
fn sample_hwinfo_shared_mem() -> (Option<f32>, Option<f32>) {
    use std::ffi::c_void;
    const FILE_MAP_READ: u32 = 0x0004;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_ABANDONED: u32 = 0x0000_0080;

    unsafe extern "system" {
        fn OpenFileMappingW(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            lp_name: *const u16,
        ) -> isize;
        fn OpenMutexW(dw_desired_access: u32, b_inherit_handle: i32, lp_name: *const u16) -> isize;
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn ReleaseMutex(h_mutex: isize) -> i32;
        fn MapViewOfFile(
            h_file_mapping_object: isize,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *const c_void;
        fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    // Copies shared memory using volatile reads into a Rust-owned Vec so we never
    // fabricate a `&[u8]` referencing cross-process mutating memory (avoiding UB).
    unsafe fn copy_volatile_bytes(src: *const u8, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            out.push(unsafe { std::ptr::read_volatile(src.add(i)) });
        }
        out
    }

    let name: Vec<u16> = "Global\\HWiNFO_SENS_SM2\0".encode_utf16().collect();
    let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) };
    if handle == 0 {
        return (None, None);
    }

    // Acquire HWiNFO64's SDK mutex (`Global\HWiNFO_SM2_MUTEX`) to prevent torn reads.
    let mutex_name: Vec<u16> = "Global\\HWiNFO_SM2_MUTEX\0".encode_utf16().collect();
    let mutex = unsafe { OpenMutexW(SYNCHRONIZE, 0, mutex_name.as_ptr()) };
    let mut locked = false;
    if mutex != 0 {
        let wait = unsafe { WaitForSingleObject(mutex, 100) };
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            locked = true;
        } else {
            unsafe {
                CloseHandle(mutex);
                CloseHandle(handle);
            }
            return (None, None);
        }
    }

    // Map the 44-byte header first to discover total mapped size safely.
    let hdr_ptr = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 44) };
    let total_size = if hdr_ptr.is_null() {
        0
    } else {
        let hdr = unsafe { copy_volatile_bytes(hdr_ptr as *const u8, 44) };
        unsafe {
            UnmapViewOfFile(hdr_ptr);
        }
        if &hdr[0..4] == b"HWiS" {
            let off = u32::from_le_bytes([hdr[32], hdr[33], hdr[34], hdr[35]]) as usize;
            let sz = u32::from_le_bytes([hdr[36], hdr[37], hdr[38], hdr[39]]) as usize;
            let cnt = u32::from_le_bytes([hdr[40], hdr[41], hdr[42], hdr[43]]) as usize;
            off.saturating_add(sz.saturating_mul(cnt))
                .min(4 * 1024 * 1024)
        } else {
            0
        }
    };

    let owned_snapshot = if total_size >= 44 {
        let full_ptr = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, total_size) };
        if full_ptr.is_null() {
            None
        } else {
            let buf = unsafe { copy_volatile_bytes(full_ptr as *const u8, total_size) };
            unsafe {
                UnmapViewOfFile(full_ptr);
            }
            Some(buf)
        }
    } else {
        None
    };

    if locked {
        unsafe {
            ReleaseMutex(mutex);
        }
    }
    if mutex != 0 {
        unsafe {
            CloseHandle(mutex);
        }
    }
    unsafe {
        CloseHandle(handle);
    }

    owned_snapshot
        .map(|buf| parse_hwinfo_shared_mem(&buf))
        .unwrap_or((None, None))
}

#[cfg(not(target_os = "windows"))]
fn sample_hwinfo_shared_mem() -> (Option<f32>, Option<f32>) {
    (None, None)
}

/// Attempts to read CPU and RAM temperatures on Windows via WMI (LibreHardwareMonitor /
/// OpenHardwareMonitor if running) or standard ACPI `ThermalZoneInformation`.
#[cfg(target_os = "windows")]
fn sample_windows_cpu_ram_temps() -> (Option<f32>, Option<f32>, Option<String>) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ps = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$cpu = $null; $ram = $null; $src = ''
foreach ($ns in @('root/LibreHardwareMonitor', 'root/OpenHardwareMonitor')) {
  $sensors = @(Get-CimInstance -Namespace $ns -ClassName Sensor -ErrorAction SilentlyContinue | Where-Object { $_.SensorType -eq 'Temperature' })
  if ($sensors.Count -gt 0) {
    $c = $sensors | Where-Object { $_.Name -match 'Tctl|Tdie|Package|CPU' } | Sort-Object Value -Descending | Select-Object -First 1
    if ($c) { $cpu = [double]$c.Value }
    $r = $sensors | Where-Object { $_.Name -match 'DIMM|Memory|RAM|DDR' } | Sort-Object Value -Descending | Select-Object -First 1
    if ($r) { $ram = [double]$r.Value }
    $src = ($ns -split '/')[-1]
    break
  }
}
if ($null -eq $cpu) {
  $tz = @(Get-CimInstance Win32_PerfFormattedData_Counters_ThermalZoneInformation -ErrorAction SilentlyContinue)
  foreach ($z in $tz) {
    $c = if ($z.HighPrecisionTemperature -gt 2000) { ($z.HighPrecisionTemperature / 10.0) - 273.15 } elseif ($z.Temperature -gt 200) { $z.Temperature - 273.15 } else { $null }
    if ($null -ne $c -and $c -gt 15 -and $c -lt 120) {
      if ($null -eq $cpu -or $c -gt $cpu) { $cpu = $c; $src = 'ACPI' }
    }
  }
}
@{ cpu = $cpu; ram = $ram; src = $src } | ConvertTo-Json -Compress
"#;
    let Ok(out) = std::process::Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .output()
    else {
        return (None, None, None);
    };
    if !out.status.success() {
        return (None, None, None);
    }
    #[derive(Deserialize)]
    struct TempJson {
        cpu: Option<f32>,
        ram: Option<f32>,
        #[serde(default)]
        src: String,
    }
    serde_json::from_str::<TempJson>(String::from_utf8_lossy(&out.stdout).trim())
        .map(|t| {
            let src = (!t.src.trim().is_empty()).then_some(t.src);
            (t.cpu, t.ram, src)
        })
        .unwrap_or((None, None, None))
}

#[cfg(not(target_os = "windows"))]
fn sample_windows_cpu_ram_temps() -> (Option<f32>, Option<f32>, Option<String>) {
    (None, None, None)
}

/// Checks whether LibreHardwareMonitor or HWiNFO64 is already installed locally on Windows.
pub fn detect_installed_sensor_app() -> Option<(SensorBackend, std::path::PathBuf)> {
    #[cfg(target_os = "windows")]
    {
        find_sensor_exe(SensorBackend::LibreHardwareMonitor)
            .map(|p| (SensorBackend::LibreHardwareMonitor, p))
            .or_else(|| find_sensor_exe(SensorBackend::HwInfo).map(|p| (SensorBackend::HwInfo, p)))
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

#[cfg(target_os = "windows")]
fn find_sensor_exe(backend: SensorBackend) -> Option<std::path::PathBuf> {
    let local = dirs::data_local_dir().unwrap_or_default();
    let candidates: Vec<std::path::PathBuf> = match backend {
        SensorBackend::LibreHardwareMonitor => vec![
            local.join("Microsoft/WinGet/Links/LibreHardwareMonitor.exe"),
            std::path::PathBuf::from(
                "C:/Program Files/LibreHardwareMonitor/LibreHardwareMonitor.exe",
            ),
        ],
        SensorBackend::HwInfo => vec![
            std::path::PathBuf::from("C:/Program Files/HWiNFO64/HWiNFO64.exe"),
            std::path::PathBuf::from("C:/Program Files (x86)/HWiNFO64/HWiNFO64.exe"),
            local.join("Microsoft/WinGet/Links/HWiNFO64.exe"),
        ],
    };
    if let Some(found) = candidates.into_iter().find(|p| p.exists()) {
        return Some(found);
    }
    // Also check WinGet portable package directory (`%LOCALAPPDATA%\Microsoft\WinGet\Packages\`).
    let pkgs = local.join("Microsoft/WinGet/Packages");
    let target_exe = match backend {
        SensorBackend::LibreHardwareMonitor => "LibreHardwareMonitor.exe",
        SensorBackend::HwInfo => "HWiNFO64.exe",
    };
    if let Ok(entries) = std::fs::read_dir(pkgs) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(backend.winget_id()))
            {
                let direct = p.join(target_exe);
                if direct.exists() {
                    return Some(direct);
                }
            }
        }
    }
    None
}

/// Launches an already-installed sensor provider elevated (so its hardware driver loads).
pub fn launch_sensor_app(path: &std::path::Path) -> anyhow::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let esc = path.to_string_lossy().replace('\'', "''");
        let ps = format!("Start-Process -FilePath '{esc}' -Verb RunAs");
        let status = std::process::Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .status()?;
        if !status.success() {
            anyhow::bail!(
                "No se pudo abrir {} (verificá el diálogo UAC).",
                path.display()
            );
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Ok(())
    }
}

/// Installs `backend` automatically via Windows `winget` and launches it so CPU/RAM
/// temperatures start streaming into HardwareForge immediately.
pub fn install_and_launch_sensor_backend(backend: SensorBackend) -> anyhow::Result<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("winget")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "install",
                "--exact",
                "--id",
                backend.winget_id(),
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--silent",
            ])
            .output()
            .map_err(|e| anyhow::anyhow!("No se encontró `winget` en el sistema: {e}"))?;

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if !out.status.success() && !stdout.contains("already installed") {
            let detail = if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            anyhow::bail!(
                "winget no pudo instalar {}: {}",
                backend.label(),
                detail.lines().last().unwrap_or("error desconocido")
            );
        }

        if let Some(exe) = find_sensor_exe(backend) {
            let _ = launch_sensor_app(&exe);
            let extra = if backend == SensorBackend::HwInfo {
                " Activá 'Shared Memory Support' en HWiNFO64 para que HardwareForge lea CPU y RAM."
            } else {
                " En unos segundos verás la temperatura de CPU en vivo automáticamente."
            };
            Ok(format!("{} instalado e iniciado.{extra}", backend.label()))
        } else {
            Ok(format!(
                "{} instalado con winget. Abrilo una vez para activar la lectura de temperatura de CPU.",
                backend.label()
            ))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = backend;
        anyhow::bail!("Instalación vía winget solo aplica a Windows.")
    }
}

/// Reads physical RAM DIMM modules once at startup.
#[cfg(target_os = "windows")]
fn read_ram_modules() -> Vec<RamModuleInfo> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ps = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$mods = @(Get-CimInstance Win32_PhysicalMemory -ErrorAction SilentlyContinue | ForEach-Object {
  $spd = if ($_.ConfiguredClockSpeed) { [int]$_.ConfiguredClockSpeed } else { [int]$_.Speed }
  $v = if ($_.ConfiguredVoltage -and $_.ConfiguredVoltage -gt 0) { [math]::Round($_.ConfiguredVoltage / 1000.0, 2) } else { $null }
  $mtype = switch ([int]$_.SMBIOSMemoryType) { 24 { 'DDR3' } 26 { 'DDR4' } 34 { 'DDR5' } 35 { 'LPDDR5' } default { 'DDR' } }
  @{
    slot = "$($_.DeviceLocator)".Trim()
    manufacturer = "$($_.Manufacturer)".Trim()
    part_number = "$($_.PartNumber)".Trim()
    capacity_gb = [math]::Round($_.Capacity / 1GB, 1)
    speed_mhz = $spd
    voltage_v = $v
    mem_type = $mtype
  }
})
ConvertTo-Json -InputObject @($mods) -Compress
"#;
    let Ok(out) = std::process::Command::new("powershell")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let trimmed = raw.trim();
    if trimmed.starts_with('[') {
        serde_json::from_str(trimmed).unwrap_or_default()
    } else if trimmed.starts_with('{') {
        serde_json::from_str::<RamModuleInfo>(trimmed)
            .map(|m| vec![m])
            .unwrap_or_default()
    } else {
        Vec::new()
    }
}

#[cfg(not(target_os = "windows"))]
fn read_ram_modules() -> Vec<RamModuleInfo> {
    Vec::new()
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

/// Safely terminates a non-protected user process by PID, verifying the live
/// process identity after refresh to prevent PID-reuse TOCTOU kills.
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
    let live_name = proc_ref.name().to_string_lossy();
    if is_protected_process(&live_name) {
        anyhow::bail!("'{live_name}' es un proceso crítico del sistema y está protegido.");
    }
    if !live_name.eq_ignore_ascii_case(name) {
        anyhow::bail!(
            "El PID {pid} cambió de proceso ('{name}' -> '{live_name}'); operación cancelada por seguridad."
        );
    }
    if !proc_ref.kill() {
        anyhow::bail!("El sistema denegó cerrar '{live_name}' (PID {pid}).");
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

        let ext = parse_nvidia_smi_csv(
            "621.24, 47.41, 29, 2525, 12288, 1710, 9501, 215.5, 400.0, 55, 4, 16\r\n",
        )
        .unwrap();
        assert_eq!(ext.driver_version, "621.24");
        assert_eq!(ext.core_clock_mhz, 1710);
        assert_eq!(ext.mem_clock_mhz, 9501);
        assert_eq!(ext.fan_speed_pct, Some(55));
        assert_eq!(ext.pcie_link, "PCIe Gen 4 x16");
    }

    #[test]
    fn parses_hwinfo_shared_mem_cpu_and_ram_temps() {
        let mut buf = vec![0u8; 44 + 2 * 292];
        buf[0..4].copy_from_slice(b"HWiS");
        buf[32..36].copy_from_slice(&44u32.to_le_bytes()); // reading_off
        buf[36..40].copy_from_slice(&292u32.to_le_bytes()); // reading_size
        buf[40..44].copy_from_slice(&2u32.to_le_bytes()); // reading_count

        // Entry 0: CPU (Tctl/Tdie) = 58.5 C
        let e0 = 44;
        buf[e0..e0 + 4].copy_from_slice(&1u32.to_le_bytes());
        buf[e0 + 12..e0 + 27].copy_from_slice(b"CPU (Tctl/Tdie)");
        buf[e0 + 284..e0 + 292].copy_from_slice(&58.5f64.to_le_bytes());

        // Entry 1: DIMM #0 = 37.25 C
        let e1 = 44 + 292;
        buf[e1..e1 + 4].copy_from_slice(&1u32.to_le_bytes());
        buf[e1 + 12..e1 + 19].copy_from_slice(b"DIMM #0");
        buf[e1 + 284..e1 + 292].copy_from_slice(&37.25f64.to_le_bytes());

        let (cpu, ram) = parse_hwinfo_shared_mem(&buf);
        assert_eq!(cpu, Some(58.5));
        assert_eq!(ram, Some(37.25));
    }
}
