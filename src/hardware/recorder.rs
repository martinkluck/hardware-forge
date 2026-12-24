//! Session peak telemetry tracking and live CSV recording.
//!
//! Designed to run exclusively inside the background 1 Hz telemetry thread so
//! filesystem I/O never blocks the GPUI render loop.

use crate::hardware::HardwareSnapshot;
use anyhow::{Context, Result};
use chrono::{Local, SecondsFormat};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// Exact CSV header written to every HardwareForge telemetry recording file.
pub const CSV_HEADER: &str =
    "timestamp,cpu_percent,cpu_temp_c,ram_percent,gpu_temp_c,net_rx_kbs,net_tx_kbs,health_score";

/// Tracks peak utilization, peak temperatures, and minimum health score across the current session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionPeaks {
    pub samples: u64,
    pub peak_cpu_percent: f32,
    pub peak_ram_percent: f32,
    pub peak_cpu_temp_c: Option<f32>,
    pub peak_gpu_temp_c: Option<f32>,
    pub min_health_score: Option<u8>,
}

impl SessionPeaks {
    /// Updates session peaks with a new [`HardwareSnapshot`].
    pub fn update(&mut self, snap: &HardwareSnapshot) {
        self.samples = self.samples.saturating_add(1);

        if snap.cpu_usage_percent.is_finite() {
            self.peak_cpu_percent = self.peak_cpu_percent.max(snap.cpu_usage_percent);
        }
        if snap.ram_usage_percent.is_finite() {
            self.peak_ram_percent = self.peak_ram_percent.max(snap.ram_usage_percent);
        }
        if let Some(temp) = snap.cpu_temp_celsius.filter(|t| t.is_finite()) {
            self.peak_cpu_temp_c = Some(self.peak_cpu_temp_c.map_or(temp, |cur| cur.max(temp)));
        }
        if let Some(temp) = snap
            .gpu_live
            .as_ref()
            .map(|g| g.temp_celsius)
            .filter(|t| t.is_finite())
        {
            self.peak_gpu_temp_c = Some(self.peak_gpu_temp_c.map_or(temp, |cur| cur.max(temp)));
        }
        self.min_health_score = Some(
            self.min_health_score
                .map_or(snap.health_score, |cur| cur.min(snap.health_score)),
        );
    }

    /// Resets all tracked peaks back to their initial empty state.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Returns the highest observed temperature across CPU and GPU sensors.
    pub fn peak_temp_c(&self) -> Option<f32> {
        match (self.peak_cpu_temp_c, self.peak_gpu_temp_c) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

/// Appends live [`HardwareSnapshot`] samples to a timestamped CSV file, flushing each row safely.
pub struct TelemetryCsvRecorder {
    path: PathBuf,
    writer: BufWriter<File>,
    samples_written: u64,
}

impl TelemetryCsvRecorder {
    /// Resolves the default user-accessible export directory (Desktop → Documents → temp dir).
    pub fn default_output_dir() -> PathBuf {
        dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .unwrap_or_else(std::env::temp_dir)
    }

    /// Generates a timestamped filename (`HardwareForge-Telemetry-YYYYMMDD-HHMMSS.csv`).
    pub fn default_filename() -> String {
        format!(
            "HardwareForge-Telemetry-{}.csv",
            Local::now().format("%Y%m%d-%H%M%S")
        )
    }

    /// Starts recording to a timestamped CSV file inside [`Self::default_output_dir`].
    pub fn start_default() -> Result<Self> {
        Self::start_in_dir(Self::default_output_dir())
    }

    /// Starts recording to a timestamped CSV file inside `dir`.
    pub fn start_in_dir(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)
            .with_context(|| format!("creating telemetry output directory {}", dir.display()))?;
        Self::start_at(dir.join(Self::default_filename()))
    }

    /// Starts recording at an exact file `path`, creating parent directories and writing the CSV header.
    pub fn start_at(path: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "creating parent directory for telemetry CSV {}",
                    path.display()
                )
            })?;
        }
        let file = File::create(&path)
            .with_context(|| format!("creating telemetry CSV file {}", path.display()))?;
        let mut writer = BufWriter::new(file);
        writeln!(writer, "{CSV_HEADER}")
            .with_context(|| format!("writing CSV header to {}", path.display()))?;
        writer
            .flush()
            .with_context(|| format!("flushing CSV header to {}", path.display()))?;

        Ok(Self {
            path,
            writer,
            samples_written: 0,
        })
    }

    /// Appends one telemetry sample row and flushes immediately to disk.
    pub fn record(&mut self, snap: &HardwareSnapshot) -> Result<()> {
        let timestamp = Local::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let cpu_temp = snap
            .cpu_temp_celsius
            .filter(|t| t.is_finite())
            .map(|t| format!("{t:.2}"))
            .unwrap_or_default();
        let gpu_temp = snap
            .gpu_live
            .as_ref()
            .map(|g| g.temp_celsius)
            .filter(|t| t.is_finite())
            .map(|t| format!("{t:.2}"))
            .unwrap_or_default();
        let net_rx_kbs: f64 = snap
            .networks
            .iter()
            .map(|n| n.rx_kb_per_sec)
            .filter(|v| v.is_finite())
            .sum();
        let net_tx_kbs: f64 = snap
            .networks
            .iter()
            .map(|n| n.tx_kb_per_sec)
            .filter(|v| v.is_finite())
            .sum();

        writeln!(
            self.writer,
            "{timestamp},{:.2},{cpu_temp},{:.2},{gpu_temp},{net_rx_kbs:.2},{net_tx_kbs:.2},{}",
            snap.cpu_usage_percent, snap.ram_usage_percent, snap.health_score
        )
        .with_context(|| format!("appending telemetry row to {}", self.path.display()))?;

        self.writer
            .flush()
            .with_context(|| format!("flushing telemetry row to {}", self.path.display()))?;
        self.samples_written = self.samples_written.saturating_add(1);
        Ok(())
    }

    /// Path of the active CSV file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Number of telemetry sample rows written so far (excluding header).
    pub fn samples_written(&self) -> u64 {
        self.samples_written
    }

    /// Flushes and closes the CSV file, returning its path.
    pub fn finish(mut self) -> Result<PathBuf> {
        self.writer
            .flush()
            .with_context(|| format!("flushing telemetry CSV {}", self.path.display()))?;
        Ok(self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{HealthStatus, LiveGpuMetrics, NetworkSnapshot};
    use crate::platform::{HardwareExtras, PlatformKind};

    fn make_snapshot(
        cpu_pct: f32,
        ram_pct: f32,
        cpu_temp: Option<f32>,
        gpu_temp: Option<f32>,
        net_rx: f64,
        net_tx: f64,
        health_score: u8,
    ) -> HardwareSnapshot {
        HardwareSnapshot {
            hostname: "test-host".into(),
            os_name: "TestOS".into(),
            os_version: "1.0".into(),
            platform: PlatformKind::current(),
            cpu_brand: "Test CPU".into(),
            physical_cores: 4,
            logical_cores: 8,
            cpu_usage_percent: cpu_pct,
            cpu_frequency_mhz: 3600,
            per_core_usage: vec![cpu_pct; 8],
            ram_total_gb: 32.0,
            ram_used_gb: 32.0 * (ram_pct as f64 / 100.0),
            ram_usage_percent: ram_pct,
            swap_used_gb: 0.0,
            ram_modules: Vec::new(),
            max_temp_celsius: cpu_temp.or(gpu_temp),
            cpu_temp_celsius: cpu_temp,
            ram_temp_celsius: None,
            thermal_source: None,
            gpu_live: gpu_temp.map(|t| LiveGpuMetrics {
                temp_celsius: t,
                usage_percent: 45,
                ..Default::default()
            }),
            disks: Vec::new(),
            networks: vec![NetworkSnapshot {
                name: "en0".into(),
                rx_kb_per_sec: net_rx,
                tx_kb_per_sec: net_tx,
                total_rx_mb: 100.0,
                total_tx_mb: 50.0,
            }],
            top_processes_ram: Vec::new(),
            top_processes_cpu: Vec::new(),
            extras: HardwareExtras::default(),
            cpu_history: vec![cpu_pct],
            ram_history: vec![ram_pct],
            gpu_history: Vec::new(),
            health_score,
            health_status: HealthStatus::Pass,
            health_notes: Vec::new(),
        }
    }

    #[test]
    fn session_peaks_tracks_maxima_minimum_health_and_resets() {
        let mut peaks = SessionPeaks::default();
        assert_eq!(peaks.samples, 0);
        assert_eq!(peaks.peak_temp_c(), None);
        assert_eq!(peaks.min_health_score, None);

        let s1 = make_snapshot(24.5, 48.0, Some(54.0), Some(49.5), 10.0, 5.0, 96);
        let s2 = make_snapshot(87.25, 72.5, Some(78.5), Some(68.0), 20.0, 10.0, 82);
        let s3 = make_snapshot(41.0, 61.0, None, Some(74.2), 15.0, 7.5, 91);

        peaks.update(&s1);
        peaks.update(&s2);
        peaks.update(&s3);

        assert_eq!(peaks.samples, 3);
        assert!((peaks.peak_cpu_percent - 87.25).abs() < 0.01);
        assert!((peaks.peak_ram_percent - 72.5).abs() < 0.01);
        assert_eq!(peaks.peak_cpu_temp_c, Some(78.5));
        assert_eq!(peaks.peak_gpu_temp_c, Some(74.2));
        assert_eq!(peaks.peak_temp_c(), Some(78.5));
        assert_eq!(peaks.min_health_score, Some(82));

        peaks.reset();
        assert_eq!(peaks.samples, 0);
        assert_eq!(peaks.peak_cpu_percent, 0.0);
        assert_eq!(peaks.peak_ram_percent, 0.0);
        assert_eq!(peaks.peak_cpu_temp_c, None);
        assert_eq!(peaks.peak_gpu_temp_c, None);
        assert_eq!(peaks.min_health_score, None);
    }

    #[test]
    fn csv_recorder_writes_exact_header_and_rows_to_temp_dir() {
        let dir = tempfile::tempdir().expect("create tempdir");
        let csv_path = dir.path().join("telemetry-test.csv");

        let mut recorder = TelemetryCsvRecorder::start_at(csv_path.clone()).expect("start csv");
        assert_eq!(recorder.path(), csv_path.as_path());
        assert_eq!(recorder.samples_written(), 0);

        let s1 = make_snapshot(35.5, 62.25, Some(58.4), Some(61.2), 123.45, 67.89, 95);
        let s2 = make_snapshot(78.0, 81.5, None, None, 0.5, 1.25, 74);

        recorder.record(&s1).expect("record row 1");
        recorder.record(&s2).expect("record row 2");
        assert_eq!(recorder.samples_written(), 2);

        let final_path = recorder.finish().expect("finish csv");
        assert_eq!(final_path, csv_path);

        let content = fs::read_to_string(&final_path).expect("read csv");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], CSV_HEADER);

        let row1: Vec<&str> = lines[1].split(',').collect();
        assert_eq!(row1.len(), 8);
        assert!(!row1[0].is_empty(), "timestamp should be populated");
        assert_eq!(row1[1], "35.50");
        assert_eq!(row1[2], "58.40");
        assert_eq!(row1[3], "62.25");
        assert_eq!(row1[4], "61.20");
        assert_eq!(row1[5], "123.45");
        assert_eq!(row1[6], "67.89");
        assert_eq!(row1[7], "95");

        let row2: Vec<&str> = lines[2].split(',').collect();
        assert_eq!(row2.len(), 8);
        assert!(!row2[0].is_empty(), "timestamp should be populated");
        assert_eq!(row2[1], "78.00");
        assert_eq!(row2[2], "");
        assert_eq!(row2[3], "81.50");
        assert_eq!(row2[4], "");
        assert_eq!(row2[5], "0.50");
        assert_eq!(row2[6], "1.25");
        assert_eq!(row2[7], "74");
    }
}
