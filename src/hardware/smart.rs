//! CrystalDiskInfo-grade physical drive SMART & NVMe Health diagnostics.
//!
//! - **Windows (native Win32 IOCTLs, 0 external tools):**
//!   - Basic drive inventory (`Get-PhysicalDisk` + drive letters) works without elevation.
//!   - Deep SMART reading uses direct `DeviceIoControl` against `\\.\PhysicalDriveN`:
//!     - **NVMe:** `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceProtocolSpecificProperty`,
//!       NVMe Health Information Log Page `0x02`) — exact 512-byte NVMe health log
//!       (composite temp, spare %, wear %, TBW/TBR, power-on hours, cycles, unsafe
//!       shutdowns, media errors, extra thermal sensors).
//!     - **SATA / ATA:** `SMART_RCV_DRIVE_DATA` (`READ_ATTRIBUTES` + `READ_THRESHOLDS`) —
//!       full 30-slot SMART attribute table with current/worst/threshold/raw values and
//!       CrystalDiskInfo-style health scoring.
//!   - When HardwareForge is not running elevated, a single UAC prompt invokes
//!     `hardware-forge.exe --read-smart <temp.json>` to collect all drives cleanly.
//! - **macOS:** inspects physical disks via `diskutil` + `ioreg` (and `smartctl -j` if installed).

use crate::hardware::HealthStatus;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Single row in a CrystalDiskInfo-style SMART attribute table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartAttribute {
    pub id: String,
    pub name: String,
    pub current: Option<u8>,
    pub worst: Option<u8>,
    pub threshold: Option<u8>,
    pub raw_hex: String,
    pub raw_display: String,
    pub status: HealthStatus,
}

/// Complete physical disk identity, health score, telemetry, and SMART attributes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskSmartReport {
    pub index: u32,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub interface: String,
    pub media_type: String,
    pub size_gb: f64,
    pub drive_letters: Vec<String>,
    pub rotation_rpm: Option<u32>,
    pub os_health: String,
    pub health_status: HealthStatus,
    pub health_percent: Option<u8>,
    pub health_label: String,
    pub temperature_c: Option<i32>,
    pub extra_temps_c: Vec<i32>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub total_reads_gb: Option<f64>,
    pub total_writes_gb: Option<f64>,
    pub available_spare_pct: Option<u8>,
    pub wear_used_pct: Option<u8>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    pub reallocated_sectors: Option<u64>,
    pub pending_sectors: Option<u64>,
    pub uncorrectable_sectors: Option<u64>,
    pub deep_smart_read: bool,
    pub attributes: Vec<SmartAttribute>,
}

/// Reads physical disk inventory and (when privileges allow) full raw SMART/NVMe logs.
pub fn scan_disks_smart() -> Vec<DiskSmartReport> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::scan_windows_disks()
    }
    #[cfg(target_os = "macos")]
    {
        macos_impl::scan_macos_disks()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Vec::new()
    }
}

/// Runs deep SMART scan with UAC elevation on Windows (re-invoking this binary with
/// `--read-smart <path>`), or direct scan on macOS.
pub fn scan_disks_smart_elevated() -> Result<Vec<DiskSmartReport>> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::scan_windows_disks_elevated()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(scan_disks_smart())
    }
}

/// CLI helper invoked by elevated child process (`hardware-forge --read-smart <path>`).
pub fn write_smart_report_to_file(out_path: &Path) -> Result<()> {
    let reports = scan_disks_smart();
    let json = serde_json::to_string(&reports)?;
    std::fs::write(out_path, json)
        .with_context(|| format!("No se pudo escribir SMART JSON en {}", out_path.display()))
}

/// Formats power-on hours as `"4.812 hs (200 días)"`.
pub fn format_hours(hours: u64) -> String {
    let days = hours / 24;
    if days >= 1 {
        format!("{hours} hs ({days} días)")
    } else {
        format!("{hours} hs")
    }
}

/// Formats GB or TB cleanly (`"842 GB"` or `"14.2 TB"`).
pub fn format_data_volume_gb(gb: f64) -> String {
    if gb >= 1024.0 {
        format!("{:.2} TB", gb / 1024.0)
    } else {
        format!("{gb:.1} GB")
    }
}

// ============================================================================
// Pure-Rust NVMe (512-byte Log Page 0x02) & ATA SMART (512-byte table) parsers
// ============================================================================

/// Parses the standard 512-byte NVMe SMART / Health Information Log (Log Page `0x02`)
/// into `report`, computing CrystalDiskInfo-compatible health % and attribute rows.
pub fn apply_nvme_health_log(report: &mut DiskSmartReport, log: &[u8]) {
    if log.len() < 216 {
        return;
    }

    let critical_warning = log[0];
    let temp_kelvin = u16::from_le_bytes([log[1], log[2]]) as i32;
    let temp_c = if temp_kelvin > 200 && temp_kelvin < 450 {
        Some(temp_kelvin - 273)
    } else {
        None
    };
    let available_spare = log[3];
    let spare_threshold = log[4];
    let pct_used = log[5];

    let data_units_read = read_le_u128_clamped(&log[32..48]);
    let data_units_written = read_le_u128_clamped(&log[48..64]);
    let host_read_cmds = read_le_u128_clamped(&log[64..80]);
    let host_write_cmds = read_le_u128_clamped(&log[80..96]);
    let ctrl_busy_min = read_le_u128_clamped(&log[96..112]);
    let power_cycles = read_le_u128_clamped(&log[112..128]);
    let power_on_hours = read_le_u128_clamped(&log[128..144]);
    let unsafe_shutdowns = read_le_u128_clamped(&log[144..160]);
    let media_errors = read_le_u128_clamped(&log[160..176]);
    let error_log_entries = read_le_u128_clamped(&log[176..192]);
    let warn_temp_time = u32::from_le_bytes([log[192], log[193], log[194], log[195]]) as u64;
    let crit_temp_time = u32::from_le_bytes([log[196], log[197], log[198], log[199]]) as u64;

    // Each NVMe data unit = 1000 * 512 bytes = 512,000 bytes.
    let reads_gb = (data_units_read as f64 * 512_000.0) / (1024.0 * 1024.0 * 1024.0);
    let writes_gb = (data_units_written as f64 * 512_000.0) / (1024.0 * 1024.0 * 1024.0);

    let mut extra_temps = Vec::new();
    for s in 0..8 {
        let off = 200 + s * 2;
        let k = u16::from_le_bytes([log[off], log[off + 1]]) as i32;
        if k > 200 && k < 450 {
            extra_temps.push(k - 273);
        }
    }

    let health_pct = 100u8.saturating_sub(pct_used);
    let health_status = if critical_warning != 0
        || media_errors > 0
        || (spare_threshold > 0 && available_spare < spare_threshold)
        || health_pct <= 10
    {
        HealthStatus::Fail
    } else if health_pct < 70 || temp_c.is_some_and(|t| t >= 70) {
        HealthStatus::Warn
    } else {
        HealthStatus::Pass
    };

    report.deep_smart_read = true;
    report.temperature_c = temp_c;
    report.extra_temps_c = extra_temps.clone();
    report.power_on_hours = Some(power_on_hours);
    report.power_cycles = Some(power_cycles);
    report.total_reads_gb = Some(reads_gb);
    report.total_writes_gb = Some(writes_gb);
    report.available_spare_pct = Some(available_spare);
    report.wear_used_pct = Some(pct_used);
    report.unsafe_shutdowns = Some(unsafe_shutdowns);
    report.media_errors = Some(media_errors);
    report.health_percent = Some(health_pct);
    report.health_status = health_status;
    report.health_label = format!(
        "{} · {health_pct}%",
        match health_status {
            HealthStatus::Pass => "Bueno",
            HealthStatus::Warn => "Riesgo",
            HealthStatus::Fail => "Malo",
        }
    );

    let mut attrs = vec![
        nvme_attr(
            "01",
            "Advertencia crítica (Critical Warning)",
            critical_warning as u64,
            if critical_warning == 0 {
                "0 (Sin alertas)".into()
            } else {
                format!("0x{critical_warning:02X} (Alerta activa)")
            },
            if critical_warning == 0 {
                HealthStatus::Pass
            } else {
                HealthStatus::Fail
            },
        ),
        nvme_attr(
            "02",
            "Temperatura compuesta",
            temp_kelvin as u64,
            temp_c
                .map(|t| format!("{t} °C"))
                .unwrap_or_else(|| "N/D".into()),
            match temp_c {
                Some(t) if t >= 75 => HealthStatus::Fail,
                Some(t) if t >= 62 => HealthStatus::Warn,
                _ => HealthStatus::Pass,
            },
        ),
        nvme_attr(
            "03",
            "Bloques de repuesto disponibles (Available Spare)",
            available_spare as u64,
            format!("{available_spare}% (umbral {spare_threshold}%)"),
            if spare_threshold > 0 && available_spare < spare_threshold {
                HealthStatus::Fail
            } else if available_spare < 25 {
                HealthStatus::Warn
            } else {
                HealthStatus::Pass
            },
        ),
        nvme_attr(
            "04",
            "Umbral de repuesto (Available Spare Threshold)",
            spare_threshold as u64,
            format!("{spare_threshold}%"),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "05",
            "Porcentaje de vida útil usada (Wear)",
            pct_used as u64,
            format!("{pct_used}% usado · {health_pct}% restante"),
            if pct_used >= 90 {
                HealthStatus::Fail
            } else if pct_used >= 70 {
                HealthStatus::Warn
            } else {
                HealthStatus::Pass
            },
        ),
        nvme_attr(
            "06",
            "Unidades de datos leídas (Total Host Reads)",
            data_units_read,
            format_data_volume_gb(reads_gb),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "07",
            "Unidades de datos escritas (Total Host Writes / TBW)",
            data_units_written,
            format_data_volume_gb(writes_gb),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "08",
            "Comandos de lectura del host",
            host_read_cmds,
            host_read_cmds.to_string(),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "09",
            "Comandos de escritura del host",
            host_write_cmds,
            host_write_cmds.to_string(),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "0A",
            "Tiempo ocupado del controlador",
            ctrl_busy_min,
            format!("{ctrl_busy_min} min"),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "0B",
            "Ciclos de encendido (Power Cycles)",
            power_cycles,
            format!("{power_cycles} encendidos"),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "0C",
            "Horas encendido (Power-On Hours)",
            power_on_hours,
            format_hours(power_on_hours),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "0D",
            "Apagados inseguros (Unsafe Shutdowns)",
            unsafe_shutdowns,
            unsafe_shutdowns.to_string(),
            HealthStatus::Pass,
        ),
        nvme_attr(
            "0E",
            "Errores de medios e integridad de datos",
            media_errors,
            media_errors.to_string(),
            if media_errors > 0 {
                HealthStatus::Fail
            } else {
                HealthStatus::Pass
            },
        ),
        nvme_attr(
            "0F",
            "Entradas en registro de errores",
            error_log_entries,
            error_log_entries.to_string(),
            HealthStatus::Pass,
        ),
    ];

    if warn_temp_time > 0 || crit_temp_time > 0 {
        attrs.push(nvme_attr(
            "10",
            "Tiempo en temperatura advertencia / crítica",
            warn_temp_time + crit_temp_time,
            format!("{warn_temp_time} min adv · {crit_temp_time} min crít"),
            if crit_temp_time > 0 {
                HealthStatus::Warn
            } else {
                HealthStatus::Pass
            },
        ));
    }
    for (idx, t) in extra_temps.iter().enumerate() {
        attrs.push(nvme_attr(
            &format!("T{}", idx + 1),
            &format!("Sensor térmico NVMe #{}", idx + 1),
            *t as u64,
            format!("{t} °C"),
            if *t >= 75 {
                HealthStatus::Warn
            } else {
                HealthStatus::Pass
            },
        ));
    }

    report.attributes = attrs;
}

/// Parses standard 512-byte ATA SMART attribute data (`READ_ATTRIBUTES`) and
/// optional 512-byte threshold data (`READ_THRESHOLDS`) into `report`.
/// `predict_failure` comes from `IOCTL_STORAGE_PREDICT_FAILURE` (bytes 0..4).
pub fn apply_ata_smart_tables(
    report: &mut DiskSmartReport,
    attr_buf: &[u8],
    thresh_buf: Option<&[u8]>,
    predict_failure: bool,
) {
    if attr_buf.len() < 362 {
        return;
    }

    let mut thresholds = std::collections::HashMap::new();
    if let Some(tb) = thresh_buf
        && tb.len() >= 362
    {
        for i in 0..30 {
            let off = 2 + i * 12;
            let id = tb[off];
            if id != 0 {
                thresholds.insert(id, tb[off + 1]);
            }
        }
    }

    let is_silicon_motion_32mb = {
        let m = report.model.to_ascii_uppercase();
        m.contains("ADATA") || m.contains("SP550") || m.contains("SU6") || m.contains("SU8")
    };

    let mut attrs = Vec::new();
    let mut temp_c: Option<i32> = None;
    let mut poh: Option<u64> = None;
    let mut cycles: Option<u64> = None;
    let mut reallocated: u64 = 0;
    let mut pending: u64 = 0;
    let mut uncorrectable: u64 = 0;
    let mut ssd_health_pct: Option<u8> = None;
    let mut spare_pct: Option<u8> = None;
    let mut writes_gb: Option<f64> = None;
    let mut reads_gb: Option<f64> = None;
    let mut any_threshold_breach = false;

    for i in 0..30 {
        let off = 2 + i * 12;
        let id = attr_buf[off];
        if id == 0 {
            continue;
        }
        let current = attr_buf[off + 3];
        let worst = attr_buf[off + 4];
        let raw_bytes = &attr_buf[off + 5..off + 11];
        let raw_u64 = raw_bytes
            .iter()
            .enumerate()
            .fold(0u64, |acc, (idx, &b)| acc | ((b as u64) << (idx * 8)));
        let threshold = thresholds.get(&id).copied();

        let breach = threshold.is_some_and(|th| th > 0 && current <= th);
        if breach {
            any_threshold_breach = true;
        }

        match id {
            0x05 => reallocated = raw_u64 & 0xFFFF_FFFF,
            0x09 => poh = Some(raw_u64 & 0xFFFF_FFFF),
            0x0C => cycles = Some(raw_u64 & 0xFFFF_FFFF),
            0xC2 | 0xBE => {
                let c = (raw_bytes[0] as i8) as i32;
                if c > 5 && c < 110 && (id == 0xC2 || temp_c.is_none()) {
                    temp_c = Some(c);
                }
            }
            0xC5 => pending = raw_u64 & 0xFFFF_FFFF,
            0xC6 => uncorrectable = raw_u64 & 0xFFFF_FFFF,
            0xE8 => {
                let raw_low = raw_u64 & 0xFF;
                if (1..=100).contains(&raw_low) {
                    spare_pct = Some(raw_low as u8);
                } else if (1..=100).contains(&current) {
                    spare_pct = Some(current);
                }
            }
            // Remaining SSD life attributes (CrystalDiskInfo standard mapping)
            0xA9 if ssd_health_pct.is_none() => {
                // Silicon Motion / ADATA / Kingston store remaining life % in raw (1..=100) when cur=100.
                if (1..=100).contains(&raw_u64) {
                    ssd_health_pct = Some(raw_u64 as u8);
                } else if (1..=100).contains(&current) {
                    ssd_health_pct = Some(current);
                }
            }
            0xE7 | 0xE9 | 0xAD if ssd_health_pct.is_none() => {
                if current <= 100 && current > 0 {
                    ssd_health_pct = Some(current);
                }
            }
            0xCA => {
                // Micron/Crucial: Percentage of Rated Lifetime Used
                let used = (raw_u64 & 0xFF).min(100) as u8;
                ssd_health_pct = Some(100u8.saturating_sub(used));
            }
            0xF1 => {
                // Vendor unit calibration: ADATA/SM2256 uses 32 MiB units; SanDisk uses GiB; others use 512B LBAs.
                if is_silicon_motion_32mb && raw_u64 > 0 {
                    writes_gb = Some((raw_u64 as f64 * 32.0) / 1024.0);
                } else if raw_u64 > 1_000_000 {
                    writes_gb = Some((raw_u64 as f64 * 512.0) / (1024.0 * 1024.0 * 1024.0));
                } else if raw_u64 > 0 {
                    writes_gb = Some(raw_u64 as f64);
                }
            }
            0xF2 => {
                if is_silicon_motion_32mb && raw_u64 > 0 {
                    reads_gb = Some((raw_u64 as f64 * 32.0) / 1024.0);
                } else if raw_u64 > 1_000_000 {
                    reads_gb = Some((raw_u64 as f64 * 512.0) / (1024.0 * 1024.0 * 1024.0));
                } else if raw_u64 > 0 {
                    reads_gb = Some(raw_u64 as f64);
                }
            }
            _ => {}
        }

        let temp_signed = (raw_bytes[0] as i8) as i32;
        let attr_status = if breach
            || (id == 0xC6 && (raw_u64 & 0xFFFF_FFFF) > 0)
            || (matches!(id, 0xC2 | 0xBE) && temp_signed >= 65)
        {
            HealthStatus::Fail
        } else if (matches!(id, 0x05 | 0xC5) && (raw_u64 & 0xFFFF_FFFF) > 0)
            || (matches!(id, 0xC2 | 0xBE) && temp_signed >= 55)
        {
            HealthStatus::Warn
        } else {
            HealthStatus::Pass
        };

        let raw_display = match id {
            0x09 => format_hours(raw_u64 & 0xFFFF_FFFF),
            0x0C => format!("{} encendidos", raw_u64 & 0xFFFF_FFFF),
            0xC2 | 0xBE => format!("{temp_signed} °C"),
            0xF1 => writes_gb
                .map(format_data_volume_gb)
                .unwrap_or_else(|| raw_u64.to_string()),
            0xF2 => reads_gb
                .map(format_data_volume_gb)
                .unwrap_or_else(|| raw_u64.to_string()),
            _ => raw_u64.to_string(),
        };

        attrs.push(SmartAttribute {
            id: format!("{id:02X}"),
            name: ata_attr_name(id).to_string(),
            current: Some(current),
            worst: Some(worst),
            threshold,
            raw_hex: format!("{raw_u64:012X}"),
            raw_display,
            status: attr_status,
        });
    }

    if attrs.is_empty() {
        return;
    }

    let prev_os_status = report.health_status;
    let ata_status = if predict_failure || any_threshold_breach || uncorrectable > 0 {
        HealthStatus::Fail
    } else if reallocated > 0 || pending > 0 || ssd_health_pct.is_some_and(|p| p < 70) {
        HealthStatus::Warn
    } else {
        HealthStatus::Pass
    };

    // Never silently downgrade an OS-reported failure (`Unhealthy` -> `Fail`) or
    // degrade an OS warning when ATA thresholds were not read (non-elevated path).
    let health_status = match (prev_os_status, ata_status) {
        (HealthStatus::Fail, _) | (_, HealthStatus::Fail) => HealthStatus::Fail,
        (HealthStatus::Warn, _) if thresh_buf.is_none() => HealthStatus::Warn,
        (_, HealthStatus::Warn) => HealthStatus::Warn,
        _ => HealthStatus::Pass,
    };

    let computed_pct = if predict_failure || health_status == HealthStatus::Fail {
        Some(ssd_health_pct.unwrap_or(10).min(20))
    } else {
        ssd_health_pct.or_else(|| {
            let penalty = (reallocated.min(50) * 2
                + pending.min(25) * 4
                + uncorrectable.min(20) * 5)
                .min(100) as u8;
            Some(100u8.saturating_sub(penalty))
        })
    };

    // Only mark as full deep read when thresholds were also retrieved (elevated)
    // so non-elevated ATA drives keep the "Leer SMART completo (Admin)" option visible.
    report.deep_smart_read = thresh_buf.is_some();
    report.temperature_c = temp_c;
    report.power_on_hours = poh;
    report.power_cycles = cycles;
    report.total_reads_gb = reads_gb;
    report.total_writes_gb = writes_gb;
    report.available_spare_pct = spare_pct;
    report.wear_used_pct = ssd_health_pct.map(|h| 100u8.saturating_sub(h));
    report.reallocated_sectors = Some(reallocated);
    report.pending_sectors = Some(pending);
    report.uncorrectable_sectors = Some(uncorrectable);
    report.health_percent = computed_pct;
    report.health_status = health_status;
    report.health_label = if predict_failure {
        "Malo · Falla predicha (SMART)".into()
    } else {
        match computed_pct {
            Some(pct) => format!(
                "{} · {pct}%",
                match health_status {
                    HealthStatus::Pass => "Bueno",
                    HealthStatus::Warn => "Riesgo",
                    HealthStatus::Fail => "Malo",
                }
            ),
            None => match health_status {
                HealthStatus::Pass => "Bueno".into(),
                HealthStatus::Warn => "Riesgo".into(),
                HealthStatus::Fail => "Malo".into(),
            },
        }
    };
    report.attributes = attrs;
}

fn nvme_attr(
    id: &str,
    name: &str,
    raw: u64,
    raw_display: String,
    status: HealthStatus,
) -> SmartAttribute {
    SmartAttribute {
        id: id.to_string(),
        name: name.to_string(),
        current: None,
        worst: None,
        threshold: None,
        raw_hex: format!("{raw:012X}"),
        raw_display,
        status,
    }
}

fn read_le_u128_clamped(bytes: &[u8]) -> u64 {
    let mut arr = [0u8; 16];
    arr.copy_from_slice(&bytes[..16]);
    u128::from_le_bytes(arr).min(u64::MAX as u128) as u64
}

fn ata_attr_name(id: u8) -> &'static str {
    match id {
        0x01 => "Tasa de errores de lectura (Read Error Rate)",
        0x02 => "Rendimiento de transferencia (Throughput)",
        0x03 => "Tiempo de arranque de giro (Spin-Up Time)",
        0x04 => "Conteo de arranques/paradas",
        0x05 => "Sectores reasignados (Reallocated Sectors)",
        0x07 => "Tasa de errores de búsqueda (Seek Error Rate)",
        0x08 => "Rendimiento de búsqueda",
        0x09 => "Horas encendido (Power-On Hours)",
        0x0A => "Reintentos de giro (Spin Retry Count)",
        0x0B => "Reintentos de recalibración",
        0x0C => "Ciclos de encendido (Power Cycle Count)",
        0xA7 => "Modo protección SSD",
        0xA8 => "Conteo de errores SATA PHY",
        0xA9 => "Vida útil restante del SSD (%)",
        0xAA => "Bloques de repuesto reservados",
        0xAB => "Fallos de programación NAND",
        0xAC => "Fallos de borrado NAND",
        0xAD => "Conteo de nivelación de desgaste (Wear Leveling)",
        0xAE => "Pérdidas inesperadas de energía",
        0xB1 => "Rango de nivelación de desgaste",
        0xB3 => "Bloques reservados usados",
        0xB5 => "Fallos de programación totales",
        0xB6 => "Fallos de borrado totales",
        0xB7 => "Degradación de interfaz SATA",
        0xB8 => "Errores End-to-End",
        0xBB => "Errores incorregibles reportados",
        0xBC => "Timeouts de comandos",
        0xBD => "Escrituras de alta vibración",
        0xBE => "Temperatura de flujo de aire",
        0xBF => "Errores por golpes/vibración (G-Sense)",
        0xC0 => "Apagados inseguros / retracciones",
        0xC1 => "Ciclos de carga/descarga cabezal",
        0xC2 => "Temperatura del disco",
        0xC3 => "Errores ECC recuperados por hardware",
        0xC4 => "Eventos de reasignación de sectores",
        0xC5 => "Sectores pendientes actuales (Pending)",
        0xC6 => "Sectores incorregibles offline",
        0xC7 => "Errores CRC UltraDMA (cable/puerto SATA)",
        0xC8 => "Tasa de errores de escritura",
        0xCA => "Porcentaje de vida útil usada",
        0xE6 => "Estado de vida útil del drive",
        0xE7 => "Vida útil restante SSD (SSD Life Left)",
        0xE8 => "Espacio reservado disponible",
        0xE9 => "Indicador de desgaste de medios (Media Wearout)",
        0xF1 => "Total LBAs escritos (TBW)",
        0xF2 => "Total LBAs leídos (TBR)",
        0xF9 => "Escrituras NAND totales (GB)",
        _ => "Atributo específico del fabricante",
    }
}

// ============================================================================
// Windows Native Win32 IOCTL + PowerShell Inventory Implementation
// ============================================================================
#[cfg(target_os = "windows")]
mod windows_impl {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: isize = -1;

    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_STORAGE_PREDICT_FAILURE: u32 = 0x002D_1100;
    const SMART_RCV_DRIVE_DATA: u32 = 0x0007_C088;

    unsafe extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: isize,
        ) -> isize;
        fn DeviceIoControl(
            h_device: isize,
            dw_io_control_code: u32,
            lp_in_buffer: *const c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    #[derive(Debug, Deserialize)]
    struct WinDiskInventory {
        index: u32,
        #[serde(default)]
        model: String,
        #[serde(default)]
        serial: String,
        #[serde(default)]
        firmware: String,
        #[serde(default)]
        bus: String,
        #[serde(default)]
        media: String,
        #[serde(default)]
        size_gb: f64,
        #[serde(default)]
        health: String,
        #[serde(default)]
        rpm: Option<u32>,
        #[serde(default)]
        letters_csv: String,
        #[serde(default)]
        rel_temp: Option<i32>,
        #[serde(default)]
        rel_wear: Option<u8>,
        #[serde(default)]
        rel_poh: Option<u64>,
        #[serde(default)]
        rel_cycles: Option<u64>,
        #[serde(default)]
        rel_read_err: Option<u64>,
    }

    struct HandleGuard(isize);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if self.0 != INVALID_HANDLE_VALUE && self.0 != 0 {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub fn scan_windows_disks() -> Vec<DiskSmartReport> {
        let ps = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$partsByDisk = @{}
foreach ($p in @(Get-Partition -ErrorAction SilentlyContinue | Where-Object { $_.DriveLetter })) {
  $k = [int]$p.DiskNumber
  if (-not $partsByDisk.ContainsKey($k)) { $partsByDisk[$k] = @() }
  $partsByDisk[$k] += "$($p.DriveLetter):"
}
$items = @()
foreach ($d in @(Get-PhysicalDisk -ErrorAction SilentlyContinue | Sort-Object { [int]$_.DeviceId })) {
  $idx = [int]$d.DeviceId
  $r = $d | Get-StorageReliabilityCounter -ErrorAction SilentlyContinue
  $letters = if ($partsByDisk.ContainsKey($idx)) { (@($partsByDisk[$idx] | Sort-Object -Unique) -join ',') } else { '' }
  $items += @{
    index = $idx
    model = "$($d.FriendlyName)".Trim()
    serial = "$($d.SerialNumber)".Trim()
    firmware = "$($d.FirmwareVersion)".Trim()
    bus = "$($d.BusType)"
    media = "$($d.MediaType)"
    size_gb = [math]::Round($d.Size / 1GB, 1)
    health = "$($d.HealthStatus)"
    rpm = if ($d.SpindleSpeed -gt 0) { [int]$d.SpindleSpeed } else { $null }
    letters_csv = "$letters"
    rel_temp = if ($r -and $null -ne $r.Temperature -and $r.Temperature -gt 0) { [int]$r.Temperature } else { $null }
    rel_wear = if ($r -and $null -ne $r.Wear) { [int]$r.Wear } else { $null }
    rel_poh = if ($r -and $null -ne $r.PowerOnHours) { [uint64]$r.PowerOnHours } else { $null }
    rel_cycles = if ($r -and $null -ne $r.StartStopCycleCount) { [uint64]$r.StartStopCycleCount } else { $null }
    rel_read_err = if ($r -and $null -ne $r.ReadErrorsUncorrected) { [uint64]$r.ReadErrorsUncorrected } else { $null }
  }
}
ConvertTo-Json -InputObject @($items) -Compress
"#;

        let Ok(out) = Command::new("powershell")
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
        let inv: Vec<WinDiskInventory> = if trimmed.starts_with('[') {
            serde_json::from_str(trimmed).unwrap_or_default()
        } else if trimmed.starts_with('{') {
            serde_json::from_str::<WinDiskInventory>(trimmed)
                .map(|x| vec![x])
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut reports = Vec::with_capacity(inv.len());
        for d in inv {
            let os_status = match d.health.as_str() {
                "Healthy" => HealthStatus::Pass,
                "Warning" => HealthStatus::Warn,
                _ => HealthStatus::Fail,
            };
            let media_type = if d.media == "Unspecified" {
                if d.bus.eq_ignore_ascii_case("NVMe") {
                    "NVMe SSD".into()
                } else if d.model.to_ascii_uppercase().contains("SSD") {
                    "SSD".into()
                } else {
                    "HDD / SATA".into()
                }
            } else {
                d.media.clone()
            };

            let drive_letters: Vec<String> = d
                .letters_csv
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect();

            let mut rep = DiskSmartReport {
                index: d.index,
                model: d.model,
                serial: d.serial,
                firmware: d.firmware,
                interface: d.bus.clone(),
                media_type,
                size_gb: d.size_gb,
                drive_letters,
                rotation_rpm: d.rpm,
                os_health: d.health.clone(),
                health_status: os_status,
                health_percent: d.rel_wear.map(|w| 100u8.saturating_sub(w)),
                health_label: match os_status {
                    HealthStatus::Pass => "Bueno (SO)".into(),
                    HealthStatus::Warn => "Riesgo (SO)".into(),
                    HealthStatus::Fail => "Malo (SO)".into(),
                },
                temperature_c: d.rel_temp,
                extra_temps_c: Vec::new(),
                power_on_hours: d.rel_poh,
                power_cycles: d.rel_cycles,
                total_reads_gb: None,
                total_writes_gb: None,
                available_spare_pct: None,
                wear_used_pct: d.rel_wear,
                unsafe_shutdowns: None,
                media_errors: d.rel_read_err,
                reallocated_sectors: None,
                pending_sectors: None,
                uncorrectable_sectors: None,
                deep_smart_read: d.rel_temp.is_some()
                    || d.rel_poh.is_some()
                    || d.rel_wear.is_some(),
                attributes: Vec::new(),
            };

            // Try direct native Win32 SMART / NVMe IOCTL (succeeds automatically when elevated,
            // and on some NVMe drivers even non-elevated for StorageDeviceProtocolSpecificProperty).
            try_read_win32_smart(&mut rep);
            reports.push(rep);
        }
        reports
    }

    pub fn scan_windows_disks_elevated() -> Result<Vec<DiskSmartReport>> {
        let exe = std::env::current_exe().context("No se pudo resolver el ejecutable actual")?;
        let out_path = tempfile::Builder::new()
            .prefix("hardware-forge-smart-")
            .suffix(".json")
            .tempfile()
            .context("No se pudo crear archivo temporal para lectura SMART")?
            .into_temp_path();

        let exe_esc = exe.to_string_lossy().replace('\'', "''");
        let out_esc = out_path.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "try {{ $p = Start-Process -FilePath '{exe_esc}' -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList @('--read-smart', '{out_esc}'); exit $p.ExitCode }} catch {{ exit 1223 }}"
        );

        let status = Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps])
            .status()
            .context("No se pudo solicitar elevación UAC para lectura SMART")?;

        if status.code() == Some(1223) {
            anyhow::bail!("Lectura SMART cancelada en el diálogo de administrador (UAC).");
        }
        if !status.success() || !out_path.exists() {
            anyhow::bail!("No se pudo completar la lectura profunda de SMART.");
        }

        let raw = std::fs::read_to_string(&out_path)?;
        let parsed: Vec<DiskSmartReport> =
            serde_json::from_str(&raw).context("Respuesta JSON inválida desde el lector SMART")?;
        Ok(parsed)
    }

    fn open_physical_drive(index: u32, access: u32) -> Option<HandleGuard> {
        let path = format!("\\\\.\\PhysicalDrive{index}\0");
        let wide: Vec<u16> = path.encode_utf16().collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle == 0 {
            None
        } else {
            Some(HandleGuard(handle))
        }
    }

    fn try_read_win32_smart(report: &mut DiskSmartReport) {
        if report.interface.eq_ignore_ascii_case("NVMe")
            && let Some(log) = read_nvme_health_ioctl(report.index)
        {
            apply_nvme_health_log(report, &log);
            return;
        }
        if let Some((attrs, thresh, predict_failure)) = read_ata_smart_ioctl(report.index) {
            apply_ata_smart_tables(
                report,
                &attrs,
                thresh.as_ref().map(|t| t.as_slice()),
                predict_failure,
            );
            if report.temperature_c.is_none() {
                report.temperature_c = read_storage_temp_ioctl(report.index);
            }
            return;
        }
        // Fallback: some USB/NVMe enclosures report bus != NVMe yet answer NVMe query.
        if !report.interface.eq_ignore_ascii_case("NVMe")
            && let Some(log) = read_nvme_health_ioctl(report.index)
        {
            apply_nvme_health_log(report, &log);
            return;
        }
        if report.temperature_c.is_none() {
            report.temperature_c = read_storage_temp_ioctl(report.index);
        }
    }

    /// Queries Windows `StorageDeviceTemperatureProperty` (PropertyId = 52) with zero-access handle.
    fn read_storage_temp_ioctl(index: u32) -> Option<i32> {
        let guard = open_physical_drive(index, 0)?;
        let mut buf = [0u8; 128];
        buf[0..4].copy_from_slice(&52u32.to_le_bytes()); // StorageDeviceTemperatureProperty
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                guard.0,
                IOCTL_STORAGE_QUERY_PROPERTY,
                buf.as_ptr() as *const c_void,
                12,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || (returned as usize) < 28 {
            return None;
        }
        // STORAGE_TEMPERATURE_DATA_DESCRIPTOR: TemperatureInfo[0].Temperature (i16) is at offset 26.
        let temp = i16::from_le_bytes([buf[26], buf[27]]) as i32;
        (temp > 5 && temp < 120).then_some(temp)
    }

    /// Queries NVMe Health Information Log Page (`0x02`, 512 bytes) via `IOCTL_STORAGE_QUERY_PROPERTY`.
    /// Opens with `access = 0` first so NVMe SMART reads work without Admin/UAC.
    fn read_nvme_health_ioctl(index: u32) -> Option<[u8; 512]> {
        let guard = open_physical_drive(index, 0)
            .or_else(|| open_physical_drive(index, GENERIC_READ | GENERIC_WRITE))
            .or_else(|| open_physical_drive(index, GENERIC_READ))?;

        const HEADER_LEN: usize = 8 + 40;
        let mut buf = vec![0u8; HEADER_LEN + 512];
        buf[0..4].copy_from_slice(&50u32.to_le_bytes()); // StorageDeviceProtocolSpecificProperty
        buf[4..8].copy_from_slice(&0u32.to_le_bytes()); // PropertyStandardQuery
        buf[8..12].copy_from_slice(&3u32.to_le_bytes()); // ProtocolTypeNvme
        buf[12..16].copy_from_slice(&2u32.to_le_bytes()); // NVMeDataTypeLogPage
        buf[16..20].copy_from_slice(&2u32.to_le_bytes()); // LogPage 0x02 (Health Info)
        buf[24..28].copy_from_slice(&40u32.to_le_bytes()); // ProtocolDataOffset
        buf[28..32].copy_from_slice(&512u32.to_le_bytes()); // ProtocolDataLength

        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                guard.0,
                IOCTL_STORAGE_QUERY_PROPERTY,
                buf.as_ptr() as *const c_void,
                buf.len() as u32,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || (returned as usize) < HEADER_LEN + 216 {
            return None;
        }
        let data_offset = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]) as usize;
        let start = 8 + data_offset;
        if start + 512 > buf.len() {
            return None;
        }
        let mut log = [0u8; 512];
        log.copy_from_slice(&buf[start..start + 512]);
        Some(log)
    }

    /// Queries ATA SMART Attributes (and Thresholds when elevated).
    /// Returns `(attributes_512, optional_thresholds_512, predict_failure_flag)`.
    fn read_ata_smart_ioctl(index: u32) -> Option<([u8; 512], Option<[u8; 512]>, bool)> {
        if let Some(guard) = open_physical_drive(index, GENERIC_READ | GENERIC_WRITE)
            && let Some(attrs) = ata_smart_subcommand(guard.0, index as u8, 0xD0)
        {
            let thresh = ata_smart_subcommand(guard.0, index as u8, 0xD1);
            return Some((attrs, thresh, false));
        }
        let guard = open_physical_drive(index, 0)?;
        let mut out_buf = [0u8; 516];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                guard.0,
                IOCTL_STORAGE_PREDICT_FAILURE,
                std::ptr::null(),
                0,
                out_buf.as_mut_ptr() as *mut c_void,
                out_buf.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || (returned as usize) < 4 + 362 {
            return None;
        }
        let predict_failure =
            u32::from_le_bytes([out_buf[0], out_buf[1], out_buf[2], out_buf[3]]) != 0;
        let mut attrs = [0u8; 512];
        attrs.copy_from_slice(&out_buf[4..516]);
        Some((attrs, None, predict_failure))
    }

    fn ata_smart_subcommand(handle: isize, drive_num: u8, feature: u8) -> Option<[u8; 512]> {
        // Packed SENDCMDINPARAMS (32 bytes):
        // [0..4] cBufferSize = 512
        // [4] bFeaturesReg (0xD0 READ_ATTRIBUTES, 0xD1 READ_THRESHOLDS)
        // [5] bSectorCountReg = 1
        // [6] bSectorNumberReg = 1
        // [7] bCylLowReg = 0x4F
        // [8] bCylHighReg = 0xC2
        // [9] bDriveHeadReg = 0xA0
        // [10] bCommandReg = 0xB0 (SMART_CMD)
        // [11] bReserved = 0
        // [12] bDriveNumber = drive_num
        let mut in_buf = [0u8; 32];
        in_buf[0..4].copy_from_slice(&512u32.to_le_bytes());
        in_buf[4] = feature;
        in_buf[5] = 1;
        in_buf[6] = 1;
        in_buf[7] = 0x4F;
        in_buf[8] = 0xC2;
        in_buf[9] = 0xA0;
        in_buf[10] = 0xB0;
        in_buf[12] = drive_num;

        // Packed SENDCMDOUTPARAMS header = 16 bytes + 512 bytes data = 528 bytes.
        let mut out_buf = [0u8; 528];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                SMART_RCV_DRIVE_DATA,
                in_buf.as_ptr() as *const c_void,
                in_buf.len() as u32,
                out_buf.as_mut_ptr() as *mut c_void,
                out_buf.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || (returned as usize) < 16 + 362 {
            return None;
        }
        // SENDCMDOUTPARAMS.DriverStatus: [4] bDriverError, [5] bIDEError must be 0.
        if out_buf[4] != 0 || out_buf[5] != 0 {
            return None;
        }
        let mut data = [0u8; 512];
        data.copy_from_slice(&out_buf[16..528]);
        Some(data)
    }
}

// ============================================================================
// macOS Disk SMART Implementation (diskutil)
// ============================================================================
#[cfg(target_os = "macos")]
mod macos_impl {
    use super::*;
    use std::process::Command;

    fn parse_diskutil_size_gb(raw: &str) -> f64 {
        // Format: "500.3 GB (500277792768 Bytes) (exactly ...)"
        if let Some(start) = raw.find('(')
            && let Some(end) = raw[start + 1..].find(" Bytes")
            && let Ok(bytes) = raw[start + 1..start + 1 + end].trim().parse::<u64>()
        {
            return bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        }
        let mut parts = raw.split_whitespace();
        if let (Some(num), Some(unit)) = (parts.next(), parts.next())
            && let Ok(val) = num.parse::<f64>()
        {
            return match unit.to_ascii_uppercase().as_str() {
                "TB" => val * 1000.0,
                "GB" => val,
                "MB" => val / 1024.0,
                _ => 0.0,
            };
        }
        0.0
    }

    pub fn scan_macos_disks() -> Vec<DiskSmartReport> {
        let Ok(list_out) = Command::new("diskutil").args(["list", "physical"]).output() else {
            return Vec::new();
        };
        if !list_out.status.success() {
            return Vec::new();
        }
        let raw = String::from_utf8_lossy(&list_out.stdout);
        let mut reports = Vec::new();
        for (idx, line) in raw
            .lines()
            .filter(|l| l.starts_with("/dev/disk"))
            .enumerate()
        {
            let dev = line.split_whitespace().next().unwrap_or("/dev/disk0");
            let info = Command::new("diskutil")
                .args(["info", dev])
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .unwrap_or_default();

            let field = |prefix: &str| -> String {
                info.lines()
                    .find_map(|l| l.trim().strip_prefix(prefix).map(|v| v.trim().to_string()))
                    .unwrap_or_default()
            };
            let model = {
                let n = field("Device / Media Name:");
                if n.is_empty() { dev.to_string() } else { n }
            };
            let protocol = field("Protocol:");
            let smart = field("SMART Status:");
            let size_gb = parse_diskutil_size_gb(&field("Disk Size:"));
            let not_supported = smart.eq_ignore_ascii_case("Not Supported");
            let status = if smart.eq_ignore_ascii_case("Verified") || not_supported {
                HealthStatus::Pass
            } else if smart.eq_ignore_ascii_case("Failing") {
                HealthStatus::Fail
            } else {
                HealthStatus::Warn
            };

            reports.push(DiskSmartReport {
                index: idx as u32,
                model,
                serial: String::new(),
                firmware: String::new(),
                interface: if protocol.is_empty() {
                    "Apple NVMe".into()
                } else {
                    protocol
                },
                media_type: if field("Solid State:").eq_ignore_ascii_case("Yes") {
                    "SSD".into()
                } else {
                    "Disk".into()
                },
                size_gb,
                drive_letters: vec![dev.to_string()],
                rotation_rpm: None,
                os_health: if smart.is_empty() {
                    "N/D".into()
                } else {
                    smart.clone()
                },
                health_status: status,
                health_percent: (status == HealthStatus::Pass && !not_supported).then_some(100),
                health_label: if not_supported {
                    "SMART no soportado (USB/Externo)".into()
                } else {
                    match status {
                        HealthStatus::Pass => "Bueno (SMART Verified)".into(),
                        HealthStatus::Warn => "Sin datos SMART".into(),
                        HealthStatus::Fail => "Malo (SMART Failing)".into(),
                    }
                },
                temperature_c: None,
                extra_temps_c: Vec::new(),
                power_on_hours: None,
                power_cycles: None,
                total_reads_gb: None,
                total_writes_gb: None,
                available_spare_pct: None,
                wear_used_pct: None,
                unsafe_shutdowns: None,
                media_errors: None,
                reallocated_sectors: None,
                pending_sectors: None,
                uncorrectable_sectors: None,
                deep_smart_read: smart.eq_ignore_ascii_case("Verified"),
                attributes: Vec::new(),
            });
        }
        reports
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_report() -> DiskSmartReport {
        DiskSmartReport {
            index: 0,
            model: "Test Drive".into(),
            serial: "SN123".into(),
            firmware: "FW1".into(),
            interface: "NVMe".into(),
            media_type: "SSD".into(),
            size_gb: 1000.0,
            drive_letters: vec!["C:".into()],
            rotation_rpm: None,
            os_health: "Healthy".into(),
            health_status: HealthStatus::Pass,
            health_percent: None,
            health_label: String::new(),
            temperature_c: None,
            extra_temps_c: vec![],
            power_on_hours: None,
            power_cycles: None,
            total_reads_gb: None,
            total_writes_gb: None,
            available_spare_pct: None,
            wear_used_pct: None,
            unsafe_shutdowns: None,
            media_errors: None,
            reallocated_sectors: None,
            pending_sectors: None,
            uncorrectable_sectors: None,
            deep_smart_read: false,
            attributes: vec![],
        }
    }

    #[test]
    fn parses_nvme_health_log_accurately() {
        let mut log = [0u8; 512];
        log[0] = 0; // no critical warning
        log[1..3].copy_from_slice(&314u16.to_le_bytes()); // 41 C
        log[3] = 100; // available spare 100%
        log[4] = 10; // threshold 10%
        log[5] = 3; // 3% used -> 97% health
        log[48..64].copy_from_slice(&20_000_000u128.to_le_bytes()); // ~9.5 TB written
        log[112..128].copy_from_slice(&412u128.to_le_bytes()); // 412 cycles
        log[128..144].copy_from_slice(&1500u128.to_le_bytes()); // 1500 hours

        let mut rep = blank_report();
        apply_nvme_health_log(&mut rep, &log);
        assert!(rep.deep_smart_read);
        assert_eq!(rep.temperature_c, Some(41));
        assert_eq!(rep.health_percent, Some(97));
        assert_eq!(rep.power_on_hours, Some(1500));
        assert_eq!(rep.power_cycles, Some(412));
        assert_eq!(rep.health_status, HealthStatus::Pass);
        assert!(rep.total_writes_gb.unwrap() > 9000.0);
        assert!(rep.attributes.len() >= 15);
    }

    #[test]
    fn parses_ata_smart_table_and_flags_pending_sectors() {
        let mut attrs = [0u8; 512];
        // Entry 0: Temp 0xC2 = 36 C
        attrs[2] = 0xC2;
        attrs[5] = 64;
        attrs[6] = 55;
        attrs[7] = 36;
        // Entry 1: Pending sectors 0xC5 = 2 -> Warn
        attrs[14] = 0xC5;
        attrs[17] = 100;
        attrs[18] = 100;
        attrs[19] = 2;

        let mut rep = blank_report();
        rep.interface = "SATA".into();
        apply_ata_smart_tables(&mut rep, &attrs, None, false);
        assert!(!rep.deep_smart_read);
        assert_eq!(rep.temperature_c, Some(36));
        assert_eq!(rep.pending_sectors, Some(2));
        assert_eq!(rep.health_status, HealthStatus::Warn);
        assert_eq!(rep.attributes.len(), 2);
    }

    #[test]
    fn ata_smart_preserves_os_failure_predict_failure_and_signed_temp() {
        let mut attrs = [0u8; 512];
        // Entry 0: Temp 0xC2 = 0xFF (-1°C sentinel, must NOT trigger >=65°C Fail)
        attrs[2] = 0xC2;
        attrs[5] = 100;
        attrs[6] = 100;
        attrs[7] = 0xFF;

        // Case 1: OS already flagged Unhealthy (Fail) — non-elevated ATA read without
        // thresholds must NEVER downgrade it to Pass.
        let mut rep_os_fail = blank_report();
        rep_os_fail.interface = "SATA".into();
        rep_os_fail.health_status = HealthStatus::Fail;
        apply_ata_smart_tables(&mut rep_os_fail, &attrs, None, false);
        assert_eq!(rep_os_fail.health_status, HealthStatus::Fail);
        assert_eq!(rep_os_fail.attributes[0].status, HealthStatus::Pass);

        // Case 2: IOCTL_STORAGE_PREDICT_FAILURE reports predict_failure = true.
        let mut rep_pred = blank_report();
        rep_pred.interface = "SATA".into();
        apply_ata_smart_tables(&mut rep_pred, &attrs, None, true);
        assert_eq!(rep_pred.health_status, HealthStatus::Fail);
        assert!(rep_pred.health_label.contains("Falla predicha"));
    }
}
