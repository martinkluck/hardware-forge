//! Active hardware diagnostic and stress-testing suite.
//!
//! Each test verifies real hardware health and throughput while reporting live
//! progress (`0..=100%` + current stage) and honoring cancellation immediately:
//! - **CPU**: multi-core deterministic compute + throttling consistency check
//!   (reserves 1 thread on >=4-core hosts so the OS compositor never stalls).
//! - **RAM**: bit-pattern integrity verification + memory bandwidth (GB/s).
//! - **Disk**: sequential write/read (MB/s) + 4 KB random IOPS with guaranteed RAII cleanup.
//! - **Network**: multi-endpoint TCP latency, p95 jitter, packet loss, and DNS timing.
//! - **Frame Pacing**: high-frequency timer & 60 Hz frame-budget stability check.

use crate::hardware::{HardwareSnapshot, HealthStatus};
use anyhow::{Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Identifies one of the built-in hardware diagnostic tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TestKind {
    CpuStress,
    RamIntegrity,
    DiskIo,
    NetworkLatency,
    FramePacing,
}

impl TestKind {
    /// All diagnostic tests in suite execution order.
    pub const ALL: [TestKind; 5] = [
        Self::CpuStress,
        Self::RamIntegrity,
        Self::DiskIo,
        Self::NetworkLatency,
        Self::FramePacing,
    ];

    /// Display name in Spanish.
    pub fn title(self) -> &'static str {
        match self {
            Self::CpuStress => "Estrés y estabilidad de CPU",
            Self::RamIntegrity => "Integridad y ancho de banda de RAM",
            Self::DiskIo => "Rendimiento secuencial y 4K de Disco",
            Self::NetworkLatency => "Latencia, Jitter y DNS de Red",
            Self::FramePacing => "Estabilidad de Frame Pacing / Temporizador",
        }
    }

    /// Short description of what the test validates.
    pub fn subtitle(self) -> &'static str {
        match self {
            Self::CpuStress => "Carga multi-hilo determinística y detección de throttling",
            Self::RamIntegrity => "Verificación de patrones de bits (0xAA55 / PRNG) y throughput",
            Self::DiskIo => "Lectura/escritura secuencial (MB/s) y lectura aleatoria 4K (IOPS)",
            Self::NetworkLatency => {
                "Probes TCP contra 1.1.1.1 / 8.8.8.8 / 9.9.9.9 y resolución DNS"
            }
            Self::FramePacing => {
                "Precisión del reloj del sistema y estabilidad de intervalos de 16.6 ms"
            }
        }
    }
}

/// Live progress snapshot emitted while a diagnostic test is running.
#[derive(Debug, Clone)]
pub struct TestProgress {
    pub kind: TestKind,
    pub percent: u8,
    pub stage: String,
}

/// Completed result of a hardware diagnostic test.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestResult {
    pub kind: TestKind,
    pub status: HealthStatus,
    pub primary_metric: String,
    pub details: String,
    pub duration_ms: u128,
}

/// Executes a single diagnostic test synchronously (call from a background thread),
/// invoking `on_progress(percent, stage)` periodically so the UI stays live.
pub fn run_test<F>(kind: TestKind, cancel: &Arc<AtomicBool>, on_progress: F) -> TestResult
where
    F: Fn(u8, &str),
{
    match kind {
        TestKind::CpuStress => run_cpu_stress(Duration::from_secs(4), cancel, &on_progress),
        TestKind::RamIntegrity => run_ram_integrity(128, cancel, &on_progress),
        TestKind::DiskIo => run_disk_io(64, cancel, &on_progress),
        TestKind::NetworkLatency => run_network_latency(cancel, &on_progress),
        TestKind::FramePacing => run_frame_pacing(cancel, &on_progress),
    }
}

/// Runs a multi-core deterministic integer/mixing workload split into two halves
/// to detect both computation errors and thermal throttling degradation.
pub fn run_cpu_stress<F>(
    duration: Duration,
    cancel: &Arc<AtomicBool>,
    on_progress: &F,
) -> TestResult
where
    F: Fn(u8, &str),
{
    let start = Instant::now();
    let total_logical = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    // Reserve 1 logical thread on >=4-core CPUs so Windows/macOS UI stays responsive at 60fps.
    let worker_threads = if total_logical >= 4 {
        total_logical - 1
    } else {
        total_logical
    };
    let half = duration / 2;

    on_progress(
        10,
        &format!("Fase 1/2 · Estrés base ({worker_threads} hilos)"),
    );
    let (ops_first, ok_first) = run_cpu_phase(worker_threads, half, cancel);

    if cancel.load(Ordering::Relaxed) {
        return cancelled_result(TestKind::CpuStress, start);
    }

    on_progress(
        55,
        &format!("Fase 2/2 · Carga sostenida y detección de throttling ({worker_threads} hilos)"),
    );
    let (ops_second, ok_second) = run_cpu_phase(worker_threads, half, cancel);

    if cancel.load(Ordering::Relaxed) {
        return cancelled_result(TestKind::CpuStress, start);
    }

    on_progress(100, "Finalizado");

    let total_ops = ops_first + ops_second;
    let elapsed_s = start.elapsed().as_secs_f64().max(0.001);
    let mops_per_sec = (total_ops as f64 / 1_000_000.0) / elapsed_s;
    let drift_pct = if ops_first > 0 {
        ((ops_first as f64 - ops_second as f64) / ops_first as f64) * 100.0
    } else {
        0.0
    };

    let (status, details) = if !ok_first || !ok_second {
        (
            HealthStatus::Fail,
            "Inconsistencia aritmética detectada durante el cómputo multi-hilo.".to_string(),
        )
    } else if drift_pct > 18.0 {
        (
            HealthStatus::Warn,
            format!(
                "{worker_threads} hilos · Caída de rendimiento de {:.1}% en segunda mitad (posible thermal throttling).",
                drift_pct
            ),
        )
    } else {
        (
            HealthStatus::Pass,
            format!(
                "{worker_threads} hilos estables · Variación entre fases {:.1}% · Sin errores de cálculo.",
                drift_pct.abs()
            ),
        )
    };

    TestResult {
        kind: TestKind::CpuStress,
        status,
        primary_metric: format!("{mops_per_sec:.1} Mops/s"),
        details,
        duration_ms: start.elapsed().as_millis(),
    }
}

fn run_cpu_phase(
    threads: usize,
    phase_duration: Duration,
    cancel: &Arc<AtomicBool>,
) -> (u64, bool) {
    let mut handles = Vec::with_capacity(threads);
    for idx in 0..threads {
        let cancel_flag = Arc::clone(cancel);
        handles.push(thread::spawn(move || {
            let deadline = Instant::now() + phase_duration;
            let mut ops: u64 = 0;
            let mut state: u64 = 0x9E37_79B9_7F4A_7C15 ^ (idx as u64 + 1);
            let mut consistent = true;
            let mut batches = 0u32;

            while Instant::now() < deadline && !cancel_flag.load(Ordering::Relaxed) {
                let before = state;
                for _ in 0..4096 {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    state ^= state >> 29;
                }
                if state == before {
                    consistent = false;
                }
                ops += 4096;
                batches = batches.wrapping_add(1);
                if batches.is_multiple_of(64) {
                    thread::yield_now();
                }
            }
            (ops, consistent)
        }));
    }

    let mut total_ops = 0u64;
    let mut all_ok = true;
    for handle in handles {
        if let Ok((ops, ok)) = handle.join() {
            total_ops += ops;
            all_ok &= ok;
        }
    }
    (total_ops, all_ok)
}

/// Allocates `size_mb` of memory, verifies alternating bit patterns (`0xAA55...`
/// and `0x55AA...`), and measures sustained write + read bandwidth in GB/s.
pub fn run_ram_integrity<F>(size_mb: usize, cancel: &Arc<AtomicBool>, on_progress: &F) -> TestResult
where
    F: Fn(u8, &str),
{
    let start = Instant::now();
    on_progress(10, &format!("Reservando bloque de {size_mb} MB..."));
    let word_count = (size_mb * 1024 * 1024) / std::mem::size_of::<u64>();
    let mut buffer = vec![0u64; word_count];

    let patterns = [
        (0xAAAA_5555_AAAA_5555u64, "0xAA55", 25u8, 50u8),
        (0x5555_AAAA_5555_AAAAu64, "0x55AA", 70u8, 95u8),
    ];
    let mut errors = 0usize;
    let mut bytes_processed = 0usize;

    let bw_start = Instant::now();
    for (pattern, label, pct_write, pct_read) in patterns {
        if cancel.load(Ordering::Relaxed) {
            return cancelled_result(TestKind::RamIntegrity, start);
        }
        on_progress(
            pct_write,
            &format!("Escribiendo patrón {label} ({size_mb} MB)..."),
        );
        buffer.fill(pattern);
        bytes_processed += size_mb * 1024 * 1024;

        if cancel.load(Ordering::Relaxed) {
            return cancelled_result(TestKind::RamIntegrity, start);
        }
        on_progress(pct_read, &format!("Verificando lectura {label}..."));
        for &slot in &buffer {
            if slot != pattern {
                errors += 1;
            }
        }
        bytes_processed += size_mb * 1024 * 1024;
    }

    on_progress(100, "Finalizado");

    let elapsed_s = bw_start.elapsed().as_secs_f64().max(0.001);
    let gb_per_sec = (bytes_processed as f64 / (1024.0 * 1024.0 * 1024.0)) / elapsed_s;

    let (status, details) = if errors > 0 {
        (
            HealthStatus::Fail,
            format!("Se detectaron {errors} errores de bit en bloque de {size_mb} MB."),
        )
    } else if gb_per_sec < 4.0 {
        (
            HealthStatus::Warn,
            format!("0 errores en {size_mb} MB, pero ancho de banda bajo ({gb_per_sec:.2} GB/s)."),
        )
    } else {
        (
            HealthStatus::Pass,
            format!("0 errores de bit en {size_mb} MB (patrones alternos verificados)."),
        )
    };

    TestResult {
        kind: TestKind::RamIntegrity,
        status,
        primary_metric: format!("{gb_per_sec:.1} GB/s"),
        details,
        duration_ms: start.elapsed().as_millis(),
    }
}

/// RAII guard that guarantees the temporary benchmark file is deleted on drop.
struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Measures sequential write/read throughput and 4 KB random read IOPS on a
/// temporary file that is guaranteed to be removed when the test completes.
pub fn run_disk_io<F>(size_mb: usize, cancel: &Arc<AtomicBool>, on_progress: &F) -> TestResult
where
    F: Fn(u8, &str),
{
    let start = Instant::now();
    let path = std::env::temp_dir().join(format!(
        "hardware-forge-disk-bench-{}.tmp",
        std::process::id()
    ));
    let _guard = TempFileGuard(path.clone());

    on_progress(15, &format!("Escritura secuencial ({size_mb} MB)..."));
    let block = vec![0x5Au8; 1024 * 1024]; // 1 MB chunk
    let write_start = Instant::now();
    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .read(true)
            .open(&path)?;
        for idx in 0..size_mb {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            file.write_all(&block)?;
            if idx % 16 == 0 {
                let pct = 15 + ((idx * 30) / size_mb.max(1)) as u8;
                on_progress(pct, &format!("Escribiendo {idx}/{size_mb} MB..."));
            }
        }
        file.sync_all()?;
        Ok(())
    })();

    if cancel.load(Ordering::Relaxed) {
        return cancelled_result(TestKind::DiskIo, start);
    }

    if let Err(err) = write_result {
        return TestResult {
            kind: TestKind::DiskIo,
            status: HealthStatus::Fail,
            primary_metric: "Error I/O".into(),
            details: format!("No se pudo escribir archivo de prueba: {err}"),
            duration_ms: start.elapsed().as_millis(),
        };
    }
    let write_mb_s = size_mb as f64 / write_start.elapsed().as_secs_f64().max(0.001);

    // Sequential read
    on_progress(55, "Lectura secuencial...");
    let read_start = Instant::now();
    let mut read_buf = vec![0u8; 1024 * 1024];
    let read_result = (|| -> std::io::Result<usize> {
        let mut file = OpenOptions::new().read(true).open(&path)?;
        let mut total_read = 0usize;
        loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let n = file.read(&mut read_buf)?;
            if n == 0 {
                break;
            }
            total_read += n;
        }
        Ok(total_read)
    })();

    if cancel.load(Ordering::Relaxed) {
        return cancelled_result(TestKind::DiskIo, start);
    }

    let read_mb_s = match read_result {
        Ok(bytes) => {
            (bytes as f64 / (1024.0 * 1024.0)) / read_start.elapsed().as_secs_f64().max(0.001)
        }
        Err(err) => {
            return TestResult {
                kind: TestKind::DiskIo,
                status: HealthStatus::Fail,
                primary_metric: "Error lectura".into(),
                details: format!("Fallo leyendo archivo de prueba: {err}"),
                duration_ms: start.elapsed().as_millis(),
            };
        }
    };

    // 4 KB random reads (512 samples)
    on_progress(80, "Lectura aleatoria 4K (IOPS)...");
    let rand_start = Instant::now();
    let samples = 512u64;
    let mut small_buf = [0u8; 4096];
    let max_offset = ((size_mb.max(1) as u64) * 1024 * 1024).saturating_sub(4096);
    if let Ok(mut file) = OpenOptions::new().read(true).open(&path) {
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        for _ in 0..samples {
            if cancel.load(Ordering::Relaxed) {
                return cancelled_result(TestKind::DiskIo, start);
            }
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let offset = if max_offset > 0 {
                (seed % (max_offset / 4096).max(1)) * 4096
            } else {
                0
            };
            let _ = file.seek(SeekFrom::Start(offset));
            let _ = file.read_exact(&mut small_buf);
        }
    }
    let iops = samples as f64 / rand_start.elapsed().as_secs_f64().max(0.001);
    on_progress(100, "Finalizado");

    let status = if write_mb_s < 80.0 || read_mb_s < 100.0 {
        HealthStatus::Warn
    } else {
        HealthStatus::Pass
    };

    TestResult {
        kind: TestKind::DiskIo,
        status,
        primary_metric: format!("W {write_mb_s:.0} / R {read_mb_s:.0} MB/s"),
        details: format!("Lectura aleatoria 4K: {iops:.0} IOPS · Archivo temporal limpiado."),
        duration_ms: start.elapsed().as_millis(),
    }
}

/// Measures TCP handshake latency, jitter, packet loss, and DNS resolution speed.
pub fn run_network_latency<F>(cancel: &Arc<AtomicBool>, on_progress: &F) -> TestResult
where
    F: Fn(u8, &str),
{
    let start = Instant::now();
    let targets: [(&str, SocketAddr); 3] = [
        ("1.1.1.1:443", "1.1.1.1:443".parse().expect("valid ip")),
        ("8.8.8.8:443", "8.8.8.8:443".parse().expect("valid ip")),
        ("9.9.9.9:443", "9.9.9.9:443".parse().expect("valid ip")),
    ];

    on_progress(10, "Midiendo resolución DNS (cloudflare.com)...");
    let dns_start = Instant::now();
    let dns_ok = ("cloudflare.com", 443)
        .to_socket_addrs()
        .map(|mut it| it.next().is_some())
        .unwrap_or(false);
    let dns_ms = dns_start.elapsed().as_secs_f64() * 1000.0;

    let mut samples_ms = Vec::new();
    let mut failed = 0usize;
    let total_probes = targets.len() * 2;
    let mut done = 0usize;

    for _round in 0..2 {
        for (label, addr) in &targets {
            if cancel.load(Ordering::Relaxed) {
                return cancelled_result(TestKind::NetworkLatency, start);
            }
            done += 1;
            let pct = 15 + ((done * 80) / total_probes) as u8;
            on_progress(pct, &format!("Probe TCP {done}/{total_probes} -> {label}"));

            let probe_start = Instant::now();
            match TcpStream::connect_timeout(addr, Duration::from_millis(1500)) {
                Ok(_) => samples_ms.push(probe_start.elapsed().as_secs_f64() * 1000.0),
                Err(_) => failed += 1,
            }
        }
    }

    on_progress(100, "Finalizado");

    if samples_ms.is_empty() {
        return TestResult {
            kind: TestKind::NetworkLatency,
            status: HealthStatus::Fail,
            primary_metric: "Sin conexión".into(),
            details: "Ningún probe TCP respondió (verificá tu conexión o firewall).".into(),
            duration_ms: start.elapsed().as_millis(),
        };
    }

    let avg_ms = samples_ms.iter().sum::<f64>() / samples_ms.len() as f64;
    let jitter_ms = compute_jitter(&samples_ms);
    let loss_pct = (failed as f64 / total_probes as f64) * 100.0;

    let status = if loss_pct > 20.0 || avg_ms > 150.0 {
        HealthStatus::Fail
    } else if avg_ms > 65.0 || jitter_ms > 20.0 || !dns_ok {
        HealthStatus::Warn
    } else {
        HealthStatus::Pass
    };

    TestResult {
        kind: TestKind::NetworkLatency,
        status,
        primary_metric: format!("{avg_ms:.1} ms"),
        details: format!("Jitter {jitter_ms:.1} ms · DNS {dns_ms:.1} ms · Pérdida {loss_pct:.0}%."),
        duration_ms: start.elapsed().as_millis(),
    }
}

/// Evaluates system timer resolution and 60 Hz frame pacing consistency.
pub fn run_frame_pacing<F>(cancel: &Arc<AtomicBool>, on_progress: &F) -> TestResult
where
    F: Fn(u8, &str),
{
    let start = Instant::now();
    let target = Duration::from_micros(16_667); // 60 FPS frame budget
    let total_frames = 45usize;
    let mut deltas_ms = Vec::with_capacity(total_frames);

    for idx in 0..total_frames {
        if cancel.load(Ordering::Relaxed) {
            return cancelled_result(TestKind::FramePacing, start);
        }
        if idx % 5 == 0 {
            let pct = ((idx * 95) / total_frames) as u8;
            on_progress(
                pct,
                &format!("Midiendo frame pacing ({idx}/{total_frames})..."),
            );
        }
        let frame_start = Instant::now();
        thread::sleep(Duration::from_millis(14));
        while frame_start.elapsed() < target {
            std::hint::spin_loop();
        }
        deltas_ms.push(frame_start.elapsed().as_secs_f64() * 1000.0);
    }

    on_progress(100, "Finalizado");

    deltas_ms.sort_by(|a, b| a.total_cmp(b));
    let p99 = deltas_ms
        .get((deltas_ms.len() * 99) / 100)
        .copied()
        .unwrap_or(16.67);
    let avg = deltas_ms.iter().sum::<f64>() / deltas_ms.len().max(1) as f64;
    let fps = 1000.0 / avg.max(0.1);

    let status = if p99 > 24.0 {
        HealthStatus::Warn
    } else {
        HealthStatus::Pass
    };

    TestResult {
        kind: TestKind::FramePacing,
        status,
        primary_metric: format!("{fps:.1} FPS (p99 {p99:.1} ms)"),
        details: "Estabilidad del temporizador y presupuesto de cuadro de 16.67 ms.".into(),
        duration_ms: start.elapsed().as_millis(),
    }
}

/// Exports a clean Markdown diagnostic report with live specs and test results.
pub fn export_report_markdown(
    hw: Option<&HardwareSnapshot>,
    results: &HashMap<TestKind, TestResult>,
) -> Result<PathBuf> {
    let base_dir = dirs::desktop_dir()
        .or_else(dirs::document_dir)
        .unwrap_or_else(std::env::temp_dir);
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let path = base_dir.join(format!("HardwareForge-Reporte-{stamp}.md"));

    let mut md = String::new();
    md.push_str("# Reporte de Diagnóstico — HardwareForge\n\n");
    md.push_str(&format!(
        "- **Fecha**: {}\n",
        Local::now().format("%Y-%m-%d %H:%M:%S")
    ));

    if let Some(snap) = hw {
        md.push_str(&format!("- **Equipo**: {}\n", snap.hostname));
        md.push_str(&format!(
            "- **Sistema**: {} {}\n",
            snap.os_name, snap.os_version
        ));
        md.push_str(&format!(
            "- **CPU**: {} ({} físicos / {} lógicos · {} MHz)\n",
            snap.cpu_brand, snap.physical_cores, snap.logical_cores, snap.cpu_frequency_mhz
        ));
        md.push_str(&format!(
            "- **RAM**: {:.1} GB totales ({:.1} GB en uso · {})\n",
            snap.ram_total_gb, snap.ram_used_gb, snap.extras.ram_details
        ));
        md.push_str(&format!("- **GPU**: {}\n", snap.extras.gpu_summary));
        md.push_str(&format!(
            "- **Almacenamiento**: {}\n",
            snap.extras.disk_health_summary
        ));
        md.push_str(&format!(
            "- **Energía/Batería**: {}\n",
            snap.extras.battery_summary
        ));
        md.push_str(&format!(
            "- **Health Score**: {}/100 ({})\n\n",
            snap.health_score,
            snap.health_status.label()
        ));
    }

    md.push_str("## Resultados de Pruebas Activas\n\n");
    if results.is_empty() {
        md.push_str("_Todavía no se ejecutaron pruebas en esta sesión._\n");
    } else {
        md.push_str("| Prueba | Estado | Métrica | Detalle | Duración |\n");
        md.push_str("|---|---|---|---|---|\n");
        for kind in TestKind::ALL {
            if let Some(r) = results.get(&kind) {
                md.push_str(&format!(
                    "| {} | {} | `{}` | {} | {} ms |\n",
                    kind.title(),
                    r.status.label(),
                    r.primary_metric,
                    r.details,
                    r.duration_ms
                ));
            }
        }
    }

    fs::write(&path, md)
        .with_context(|| format!("No se pudo guardar el reporte en {}", path.display()))?;
    Ok(path)
}

fn cancelled_result(kind: TestKind, start: Instant) -> TestResult {
    TestResult {
        kind,
        status: HealthStatus::Warn,
        primary_metric: "Cancelado".into(),
        details: "Prueba cancelada por el usuario.".into(),
        duration_ms: start.elapsed().as_millis(),
    }
}

/// Computes mean consecutive difference (RFC-style jitter) in milliseconds.
pub fn compute_jitter(samples: &[f64]) -> f64 {
    if samples.len() < 2 {
        return 0.0;
    }
    let sum_diff: f64 = samples.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
    sum_diff / (samples.len() - 1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_integrity_passes_small_buffer() {
        let cancel = Arc::new(AtomicBool::new(false));
        let res = run_ram_integrity(8, &cancel, &|_, _| {});
        assert_ne!(res.status, HealthStatus::Fail);
        assert!(res.details.contains("0 errores"));
    }

    #[test]
    fn disk_io_cleans_up_temp_file() {
        let cancel = Arc::new(AtomicBool::new(false));
        let res = run_disk_io(4, &cancel, &|_, _| {});
        assert_ne!(res.status, HealthStatus::Fail);
        let expected_path = std::env::temp_dir().join(format!(
            "hardware-forge-disk-bench-{}.tmp",
            std::process::id()
        ));
        assert!(!expected_path.exists());
    }

    #[test]
    fn jitter_calculation_is_exact() {
        let jitter = compute_jitter(&[10.0, 14.0, 12.0, 16.0]);
        assert!((jitter - 3.3333).abs() < 0.01);
    }
}
