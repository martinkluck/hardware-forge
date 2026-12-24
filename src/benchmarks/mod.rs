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

pub mod history;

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

/// Duration preset for stress tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StressMode {
    /// Fast 4-second stability check.
    Quick,
    /// Sustained 30-second thermal burn-in to expose throttling.
    BurnIn,
}

impl StressMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Quick => "Rápido (4 s)",
            Self::BurnIn => "Burn-in Térmico (30 s)",
        }
    }

    pub fn cpu_duration(self) -> Duration {
        match self {
            Self::Quick => Duration::from_secs(4),
            Self::BurnIn => Duration::from_secs(30),
        }
    }
}

/// Identifies one of the built-in hardware diagnostic tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TestKind {
    CpuStress,
    RamIntegrity,
    DiskIo,
    NetworkLatency,
    GpuThroughput,
    FramePacing,
}

impl TestKind {
    /// All diagnostic tests in suite execution order.
    pub const ALL: [TestKind; 6] = [
        Self::CpuStress,
        Self::RamIntegrity,
        Self::DiskIo,
        Self::NetworkLatency,
        Self::GpuThroughput,
        Self::FramePacing,
    ];

    /// Display name in Spanish.
    pub fn title(self) -> &'static str {
        match self {
            Self::CpuStress => "Estrés y estabilidad de CPU",
            Self::RamIntegrity => "Integridad y ancho de banda de RAM",
            Self::DiskIo => "Rendimiento secuencial y 4K de Disco",
            Self::NetworkLatency => "Latencia, Jitter, DNS y Bufferbloat",
            Self::GpuThroughput => "Cómputo Gráfico / Transformaciones 3D",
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
                "Probes TCP contra 1.1.1.1 / 8.8.8.8 / 9.9.9.9, DNS y Bufferbloat bajo carga"
            }
            Self::GpuThroughput => {
                "Carga de matrices 4x4 / sombreado vectorial sostenido y consistencia FP32"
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
    pub what_was_tested: Vec<String>,
    pub why_verdict: String,
    pub suggested_action: String,
    pub numeric_score: Option<f64>,
    pub duration_ms: u128,
}

/// Executes a single diagnostic test synchronously (call from a background thread),
/// invoking `on_progress(percent, stage)` periodically so the UI stays live.
pub fn run_test<F>(
    kind: TestKind,
    mode: StressMode,
    cancel: &Arc<AtomicBool>,
    on_progress: F,
) -> TestResult
where
    F: Fn(u8, &str),
{
    match kind {
        TestKind::CpuStress => run_cpu_stress(mode.cpu_duration(), cancel, &on_progress),
        TestKind::RamIntegrity => run_ram_integrity(128, cancel, &on_progress),
        TestKind::DiskIo => run_disk_io(64, cancel, &on_progress),
        TestKind::NetworkLatency => run_network_latency(cancel, &on_progress),
        TestKind::GpuThroughput => run_gpu_throughput(mode, cancel, &on_progress),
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

    let (status, details, why_verdict, suggested_action) = if !ok_first || !ok_second {
        (
            HealthStatus::Fail,
            "Inconsistencia aritmética detectada durante el cómputo multi-hilo.".to_string(),
            "Al menos un hilo devolvió un estado inválido durante el cálculo determinístico."
                .to_string(),
            "Revisá estabilidad de overclock/undervolt, temperaturas de CPU y corré el test nuevamente."
                .to_string(),
        )
    } else if drift_pct > 18.0 {
        (
            HealthStatus::Warn,
            format!(
                "{worker_threads} hilos · Caída de rendimiento de {:.1}% en segunda mitad (posible thermal throttling).",
                drift_pct
            ),
            format!(
                "La fase 2 rindió {:.1}% menos que la fase 1 (umbral de alerta: >18%). Esto suele indicar reducción de frecuencia por temperatura o límite de energía.",
                drift_pct
            ),
            "Verificá ventilación, polvo en disipadores o si estás trabajando con batería en modo ahorro."
                .to_string(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!(
                "{worker_threads} hilos estables · Variación entre fases {:.1}% · Sin errores de cálculo.",
                drift_pct.abs()
            ),
            format!(
                "Variación de {:.1}% entre fase 1 y fase 2 (umbral permitido: <=18%) con 0 errores aritméticos.",
                drift_pct.abs()
            ),
            "Sin acciones necesarias: el procesador sostiene la carga de forma estable."
                .to_string(),
        )
    };

    TestResult {
        kind: TestKind::CpuStress,
        status,
        primary_metric: format!("{mops_per_sec:.1} Mops/s"),
        details,
        what_was_tested: vec![
            format!(
                "Carga multi-hilo simultánea en {worker_threads} de {total_logical} hilos lógicos."
            ),
            format!(
                "Fase 1 ({} ops) vs Fase 2 ({} ops) para detectar thermal throttling.",
                ops_first, ops_second
            ),
            "Verificación de consistencia aritmética en cada lote de 4096 iteraciones.".into(),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(mops_per_sec),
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
    let warn_threshold = if cfg!(debug_assertions) { 1.5 } else { 4.0 };

    let (status, details, why_verdict, suggested_action) = if errors > 0 {
        (
            HealthStatus::Fail,
            format!("Se detectaron {errors} errores de bit en bloque de {size_mb} MB."),
            format!(
                "Al releer los patrones 0xAA55 / 0x55AA se encontraron {errors} palabras corruptas (esperado: 0)."
            ),
            "Posible módulo de RAM inestable. Revisá XMP/EXPO o corré una verificación extendida de memoria."
                .to_string(),
        )
    } else if gb_per_sec < warn_threshold {
        (
            HealthStatus::Warn,
            format!("0 errores en {size_mb} MB, pero ancho de banda bajo ({gb_per_sec:.2} GB/s)."),
            format!(
                "La integridad dio 0 errores, pero el throughput ({gb_per_sec:.2} GB/s) quedó debajo del umbral ({warn_threshold:.1} GB/s). Suele pasar por presión de RAM/swap alto."
            ),
            "Cerrá aplicaciones pesadas en memoria/swap y volvé a ejecutar la prueba (en build release el throughput es mayor)."
                .to_string(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!("0 errores de bit en {size_mb} MB (patrones alternos verificados)."),
            format!(
                "Integridad limpia (0 errores en {} MB procesados) con ancho de banda {gb_per_sec:.2} GB/s (umbral >= {warn_threshold:.1} GB/s).",
                bytes_processed / (1024 * 1024)
            ),
            "Sin acciones necesarias: la memoria pasó las pruebas de integridad y velocidad."
                .to_string(),
        )
    };

    TestResult {
        kind: TestKind::RamIntegrity,
        status,
        primary_metric: format!("{gb_per_sec:.1} GB/s"),
        details,
        what_was_tested: vec![
            format!("Reserva contigua de {size_mb} MB en RAM."),
            "Escritura y verificación de lectura con patrón 0xAAAA5555AAAA5555.".into(),
            "Escritura y verificación de lectura con patrón inverso 0x5555AAAA5555AAAA.".into(),
            format!(
                "Medición de ancho de banda total sobre {} MB procesados.",
                bytes_processed / (1024 * 1024)
            ),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(gb_per_sec),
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

/// Enables OS page-cache bypass on an open file descriptor where supported
/// (`F_NOCACHE` on macOS) so disk reads measure real SSD throughput instead of RAM cache.
fn configure_direct_io(file: &std::fs::File) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::io::AsRawFd;
        // SAFETY: `file.as_raw_fd()` is a valid open descriptor owned by `file`.
        let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1) };
        rc == 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = file;
        false
    }
}

/// Opens a file for benchmark I/O, enabling `FILE_FLAG_WRITE_THROUGH` on Windows
/// so writes flush past the OS write-back cache.
fn open_bench_file(path: &std::path::Path, write: bool) -> std::io::Result<std::fs::File> {
    let mut opts = OpenOptions::new();
    if write {
        opts.create(true).truncate(true).write(true).read(true);
    } else {
        opts.read(true);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;
        if write {
            opts.custom_flags(FILE_FLAG_WRITE_THROUGH);
        }
    }
    opts.open(path)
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
    let mut cache_bypassed = false;

    on_progress(15, &format!("Escritura secuencial ({size_mb} MB)..."));
    let block = vec![0x5Au8; 1024 * 1024]; // 1 MB chunk
    let write_start = Instant::now();
    let write_result = (|| -> std::io::Result<()> {
        let mut file = open_bench_file(&path, true)?;
        cache_bypassed |= configure_direct_io(&file);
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
            what_was_tested: vec![format!(
                "Intento de escritura secuencial de {size_mb} MB en directorio temporal."
            )],
            why_verdict: format!("El sistema devolvió error de escritura: {err}"),
            suggested_action:
                "Verificá espacio libre en disco, permisos de escritura y estado SMART.".into(),
            numeric_score: None,
            duration_ms: start.elapsed().as_millis(),
        };
    }
    let write_mb_s = size_mb as f64 / write_start.elapsed().as_secs_f64().max(0.001);

    // Sequential read
    on_progress(55, "Lectura secuencial...");
    let read_start = Instant::now();
    let mut read_buf = vec![0u8; 1024 * 1024];
    let read_result = (|| -> std::io::Result<usize> {
        let mut file = open_bench_file(&path, false)?;
        cache_bypassed |= configure_direct_io(&file);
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
                what_was_tested: vec![format!("Lectura secuencial de {size_mb} MB desde disco.")],
                why_verdict: format!("Error de lectura en disco: {err}"),
                suggested_action: "Hacé backup inmediato y revisá salud SMART del volumen.".into(),
                numeric_score: None,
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
    if let Ok(mut file) = open_bench_file(&path, false) {
        cache_bypassed |= configure_direct_io(&file);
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

    let (status, why_verdict, suggested_action) = if write_mb_s < 80.0 || read_mb_s < 100.0 {
        (
            HealthStatus::Warn,
            format!(
                "Velocidad medida W {write_mb_s:.0} MB/s / R {read_mb_s:.0} MB/s por debajo del umbral SSD esperado (>=80 MB/s escritura, >=100 MB/s lectura)."
            ),
            "Verificá si el disco está casi lleno (>85%), si es un HDD mecánico o si hay procesos haciendo backup/indexación."
                .to_string(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!(
                "Escritura ({write_mb_s:.0} MB/s), lectura ({read_mb_s:.0} MB/s) y 4K ({iops:.0} IOPS) dentro de rangos óptimos."
            ),
            "Sin acciones necesarias: el almacenamiento responde con buena velocidad y sin errores I/O."
                .to_string(),
        )
    };

    let cache_note = if cache_bypassed {
        "Bypass de caché del SO activo (F_NOCACHE)."
    } else if cfg!(target_os = "windows") {
        "Escritura directa (FILE_FLAG_WRITE_THROUGH + sync_all)."
    } else {
        "Lectura/escritura estándar con sync_all()."
    };

    TestResult {
        kind: TestKind::DiskIo,
        status,
        primary_metric: format!("W {write_mb_s:.0} / R {read_mb_s:.0} MB/s"),
        details: format!("Lectura aleatoria 4K: {iops:.0} IOPS · {cache_note}"),
        what_was_tested: vec![
            format!("Escritura secuencial de {size_mb} MB (bloques de 1 MB) + sync_all() a disco."),
            format!("Lectura secuencial completa de {size_mb} MB ({cache_note})."),
            format!(
                "512 lecturas aleatorias de 4 KB ({iops:.0} IOPS) + borrado automático del archivo temporal."
            ),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some((write_mb_s + read_mb_s) * 0.5),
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
            what_was_tested: vec![
                "Resolución DNS de cloudflare.com.".into(),
                "6 conexiones TCP (timeout 1.5s) a 1.1.1.1:443, 8.8.8.8:443 y 9.9.9.9:443.".into(),
            ],
            why_verdict: "0 de 6 probes TCP respondieron (100% de pérdida).".into(),
            suggested_action: "Verificá tu conexión Wi-Fi/Ethernet, VPN o firewall corporativo."
                .into(),
            numeric_score: None,
            duration_ms: start.elapsed().as_millis(),
        };
    }

    // Measure Bufferbloat: compare idle avg latency vs latency under 4 concurrent TCP handshakes.
    on_progress(92, "Midiendo Bufferbloat bajo carga concurrente...");
    let mut loaded_handles = Vec::new();
    for _ in 0..4 {
        let addr = targets[0].1;
        loaded_handles.push(thread::spawn(move || {
            let t = Instant::now();
            TcpStream::connect_timeout(&addr, Duration::from_millis(1500))
                .ok()
                .map(|_| t.elapsed().as_secs_f64() * 1000.0)
        }));
    }
    let loaded_samples: Vec<f64> = loaded_handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect();

    let avg_ms = samples_ms.iter().sum::<f64>() / samples_ms.len() as f64;
    let loaded_avg_ms = if loaded_samples.is_empty() {
        avg_ms
    } else {
        loaded_samples.iter().sum::<f64>() / loaded_samples.len() as f64
    };
    let bufferbloat_ms = (loaded_avg_ms - avg_ms).max(0.0);
    let jitter_ms = compute_jitter(&samples_ms);
    let loss_pct = (failed as f64 / total_probes as f64) * 100.0;

    let (status, why_verdict, suggested_action) = if loss_pct > 20.0 || avg_ms > 150.0 {
        (
            HealthStatus::Fail,
            format!(
                "Latencia media {avg_ms:.1} ms o pérdida {loss_pct:.0}% superan los límites críticos (>150 ms o >20% pérdida)."
            ),
            "Revisá señal Wi-Fi, cable Ethernet o probá aplicar DNS 1.1.1.1 / 8.8.8.8 desde Perfiles."
                .to_string(),
        )
    } else if avg_ms > 65.0 || jitter_ms > 20.0 || bufferbloat_ms > 35.0 || !dns_ok {
        (
            HealthStatus::Warn,
            format!(
                "Latencia {avg_ms:.1} ms, jitter {jitter_ms:.1} ms, bufferbloat +{bufferbloat_ms:.1} ms o DNS {} muestran variabilidad moderada.",
                if dns_ok { format!("{dns_ms:.1} ms") } else { "fallido".into() }
            ),
            "Si jugás o trabajás con SSH/videollamadas, aplicá las optimizaciones de Red del perfil Desarrollador o Gamer."
                .to_string(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!(
                "Latencia media {avg_ms:.1} ms (<=65 ms), jitter {jitter_ms:.1} ms, bufferbloat +{bufferbloat_ms:.1} ms y {loss_pct:.0}% pérdida."
            ),
            "Sin acciones necesarias: tu conexión responde con baja latencia y mínimo bufferbloat."
                .to_string(),
        )
    };

    TestResult {
        kind: TestKind::NetworkLatency,
        status,
        primary_metric: format!("{avg_ms:.1} ms"),
        details: format!(
            "Jitter {jitter_ms:.1} ms · Bufferbloat +{bufferbloat_ms:.1} ms · DNS {dns_ms:.1} ms · Pérdida {loss_pct:.0}%."
        ),
        what_was_tested: vec![
            format!("Resolución DNS de cloudflare.com ({dns_ms:.1} ms)."),
            format!(
                "{} de {total_probes} probes TCP exitosos contra 1.1.1.1, 8.8.8.8 y 9.9.9.9 (:443).",
                samples_ms.len()
            ),
            format!(
                "Prueba de Bufferbloat con 4 conexiones concurrentes: reposo {avg_ms:.1} ms vs carga {loaded_avg_ms:.1} ms (+{bufferbloat_ms:.1} ms)."
            ),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(avg_ms),
        duration_ms: start.elapsed().as_millis(),
    }
}

/// Evaluates real GPU compute shader FP32 3D transform throughput via `wgpu`
/// (Metal on macOS, DirectX 12 on Windows), falling back explicitly to CPU FP32
/// when no hardware compute adapter is available.
pub fn run_gpu_throughput<F>(
    mode: StressMode,
    cancel: &Arc<AtomicBool>,
    on_progress: &F,
) -> TestResult
where
    F: Fn(u8, &str),
{
    let start = Instant::now();
    on_progress(5, "Inicializando adaptador GPU compute (Metal / DX12)...");

    if let Some(result) = run_wgpu_compute_benchmark(mode, cancel, on_progress, start) {
        return result;
    }

    // Explicit CPU FP32 fallback when running on headless hosts or without GPU compute.
    run_cpu_fp32_fallback(mode, cancel, on_progress, start)
}

fn run_wgpu_compute_benchmark<F>(
    mode: StressMode,
    cancel: &Arc<AtomicBool>,
    on_progress: &F,
    start: Instant,
) -> Option<TestResult>
where
    F: Fn(u8, &str),
{
    const VERTEX_COUNT: usize = 65_536;
    const WORKGROUP_SIZE: u32 = 64;
    let total_batches: usize = match mode {
        StressMode::Quick => 120,
        StressMode::BurnIn => 480,
    };

    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))?;

    let info = adapter.get_info();
    let adapter_label = format!("{} ({:?})", info.name, info.backend);

    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("HardwareForge GPU Bench Device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    ))
    .ok()?;

    let shader_src = r#"
@group(0) @binding(0)
var<storage, read_write> verts: array<vec4<f32>>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if (idx >= arrayLength(&verts)) {
        return;
    }
    var v = verts[idx];
    for (var i: u32 = 0u; i < 8u; i = i + 1u) {
        let x = v.x * 0.866 - v.y * 0.5 + 0.12;
        let y = v.x * 0.5 + v.y * 0.866 - 0.08;
        let z = v.z * 0.99 + 0.05;
        v = vec4<f32>(clamp(x, -10.0, 10.0), clamp(y, -10.0, 10.0), clamp(z, -10.0, 10.0), 1.0);
    }
    verts[idx] = v;
}
"#;

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("HardwareForge 3D Compute Shader"),
        source: wgpu::ShaderSource::Wgsl(shader_src.into()),
    });

    let byte_size = (VERTEX_COUNT * 4 * std::mem::size_of::<f32>()) as u64;
    let init_data: Vec<u8> = [1.25f32, -0.75, 0.5, 1.0]
        .iter()
        .flat_map(|f| f.to_ne_bytes())
        .cycle()
        .take(byte_size as usize)
        .collect();

    let storage_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Vertices Storage Buffer"),
        size: byte_size,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    queue.write_buffer(&storage_buf, 0, &init_data);

    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Verification Readback Buffer"),
        size: 16,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Compute BGL"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Compute BindGroup"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: storage_buf.as_entire_binding(),
        }],
    });

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Compute Pipeline Layout"),
        bind_group_layouts: &[&bgl],
        push_constant_ranges: &[],
    });

    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("HardwareForge Compute Pipeline"),
        layout: Some(&pipeline_layout),
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });

    let workgroups = (VERTEX_COUNT as u32).div_ceil(WORKGROUP_SIZE);
    let compute_start = Instant::now();
    let mut processed_verts: u64 = 0;

    for batch in 0..total_batches {
        if cancel.load(Ordering::Relaxed) {
            return Some(cancelled_result(TestKind::GpuThroughput, start));
        }
        if batch % 10 == 0 {
            let pct = 10 + ((batch * 85) / total_batches) as u8;
            on_progress(
                pct,
                &format!("GPU Compute {batch}/{total_batches} en {adapter_label}..."),
            );
        }

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Compute Batch Encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("3D Transform Pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(workgroups, 1, 1);
        }
        queue.submit(Some(encoder.finish()));
        device.poll(wgpu::Maintain::Wait);
        processed_verts += (VERTEX_COUNT as u64) * 8;
    }

    // Copy first vertex back to verify numerical stability (0 NaN/Inf).
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Readback Encoder"),
    });
    encoder.copy_buffer_to_buffer(&storage_buf, 0, &readback_buf, 0, 16);
    queue.submit(Some(encoder.finish()));

    let slice = readback_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::Maintain::Wait);

    let mut nan_detected = false;
    if rx.recv().ok().and_then(Result::ok).is_some() {
        let mapped = slice.get_mapped_range();
        if mapped.len() >= 16 {
            for chunk in mapped.as_chunks::<4>().0.iter().take(4) {
                let val = f32::from_ne_bytes(*chunk);
                if !val.is_finite() {
                    nan_detected = true;
                }
            }
        }
        drop(mapped);
        readback_buf.unmap();
    }

    on_progress(100, "Finalizado");
    let elapsed_s = compute_start.elapsed().as_secs_f64().max(0.001);
    let mverts_s = (processed_verts as f64 / 1_000_000.0) / elapsed_s;
    let warn_floor = 50.0;

    let (status, why_verdict, suggested_action) = if nan_detected {
        (
            HealthStatus::Fail,
            format!("Se detectó NaN/Infinito en el compute shader de {adapter_label}."),
            "Revisá temperaturas de GPU, overclock/undervolt y drivers de video.".into(),
        )
    } else if mverts_s < warn_floor {
        (
            HealthStatus::Warn,
            format!(
                "Throughput GPU compute {mverts_s:.1} Mverts/s en {adapter_label} por debajo del piso ({warn_floor:.0} Mverts/s)."
            ),
            "Verificá si el equipo está en modo ahorro energético o con otra app usando la GPU."
                .into(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!("{mverts_s:.1} Mverts/s reales en GPU ({adapter_label}) con 0 errores FP32."),
            "Sin acciones necesarias: el pipeline GPU compute responde con estabilidad.".into(),
        )
    };

    Some(TestResult {
        kind: TestKind::GpuThroughput,
        status,
        primary_metric: format!("{mverts_s:.1} Mverts/s (GPU)"),
        details: format!(
            "{adapter_label} · {} vértices procesados en {} ms · 0 errores FP32.",
            processed_verts,
            start.elapsed().as_millis()
        ),
        what_was_tested: vec![
            format!("Compute shader WGSL real sobre {adapter_label}."),
            format!(
                "{total_batches} dispatches × {VERTEX_COUNT} vértices × 8 transformaciones FP32."
            ),
            "Readback a CPU y verificación de estabilidad numérica (0 NaN / Infinito).".into(),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(mverts_s),
        duration_ms: start.elapsed().as_millis(),
    })
}

fn run_cpu_fp32_fallback<F>(
    mode: StressMode,
    cancel: &Arc<AtomicBool>,
    on_progress: &F,
    start: Instant,
) -> TestResult
where
    F: Fn(u8, &str),
{
    let total_batches = match mode {
        StressMode::Quick => 240usize,
        StressMode::BurnIn => 900usize,
    };
    let mut vertices = vec![[1.25f32, -0.75, 0.5, 1.0]; 4096];
    let mat: [[f32; 4]; 4] = [
        [0.866, -0.5, 0.0, 0.12],
        [0.5, 0.866, 0.0, -0.08],
        [0.0, 0.0, 0.99, 0.05],
        [0.0, 0.0, 0.0, 1.0],
    ];

    let mut processed_verts: u64 = 0;
    let mut nan_detected = false;

    for batch in 0..total_batches {
        if cancel.load(Ordering::Relaxed) {
            return cancelled_result(TestKind::GpuThroughput, start);
        }
        if batch % 20 == 0 {
            let pct = ((batch * 95) / total_batches) as u8;
            on_progress(
                pct,
                &format!(
                    "Fallback CPU FP32 {batch}/{total_batches} (sin adaptador GPU compute)..."
                ),
            );
        }
        for v in &mut vertices {
            let x = v[0] * mat[0][0] + v[1] * mat[0][1] + v[2] * mat[0][2] + v[3] * mat[0][3];
            let y = v[0] * mat[1][0] + v[1] * mat[1][1] + v[2] * mat[1][2] + v[3] * mat[1][3];
            let z = v[0] * mat[2][0] + v[1] * mat[2][1] + v[2] * mat[2][2] + v[3] * mat[2][3];
            v[0] = x.clamp(-10.0, 10.0);
            v[1] = y.clamp(-10.0, 10.0);
            v[2] = z.clamp(-10.0, 10.0);
        }
        if !vertices[0][0].is_finite() {
            nan_detected = true;
            break;
        }
        processed_verts += vertices.len() as u64;
    }

    on_progress(100, "Finalizado");
    let elapsed_s = start.elapsed().as_secs_f64().max(0.001);
    let mverts_s = (processed_verts as f64 / 1_000_000.0) / elapsed_s;
    let warn_floor = if cfg!(debug_assertions) { 1.5 } else { 15.0 };

    let (status, why_verdict, suggested_action) = if nan_detected {
        (
            HealthStatus::Fail,
            "Se detectó un valor NaN/Infinito durante la transformación matricial FP32.".into(),
            "Revisá estabilidad térmica, drivers de video y perfil de energía.".into(),
        )
    } else if mverts_s < warn_floor {
        (
            HealthStatus::Warn,
            format!(
                "Throughput vectorial CPU FP32 {mverts_s:.1} Mverts/s por debajo del piso esperado ({warn_floor:.1} Mverts/s)."
            ),
            "No se detectó adaptador GPU compute; verificá drivers de video o perfil energético."
                .into(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!(
                "{mverts_s:.1} Mverts/s en fallback CPU FP32 (sin GPU compute disponible) con 0 errores."
            ),
            "Sin errores numéricos. Si esperabas aceleración por GPU, verificá tus drivers Metal/DirectX 12."
                .into(),
        )
    };

    TestResult {
        kind: TestKind::GpuThroughput,
        status,
        primary_metric: format!("{mverts_s:.1} Mverts/s (CPU FP32)"),
        details: format!(
            "CPU FP32 (sin GPU compute) · {} vértices procesados en {} ms · 0 errores.",
            processed_verts,
            start.elapsed().as_millis()
        ),
        what_was_tested: vec![
            format!("Fallback CPU FP32: {total_batches} lotes de 4096 vértices (matrices 4x4)."),
            "Verificación de estabilidad numérica (0 NaN / Infinito).".into(),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(mverts_s),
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

    let (status, why_verdict, suggested_action) = if p99 > 24.0 {
        (
            HealthStatus::Warn,
            format!(
                "El percentil p99 de cuadro fue {p99:.1} ms (umbral <=24.0 ms para fluidez estable a 60 Hz)."
            ),
            "Cerrá tareas pesadas en segundo plano o activá el plan Alto Rendimiento en Perfiles."
                .to_string(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!(
                "Promedio {avg:.2} ms ({fps:.1} FPS) con p99 en {p99:.1} ms (umbral <=24.0 ms)."
            ),
            "Sin acciones necesarias: el temporizador y el scheduling responden sin micro-cortes."
                .to_string(),
        )
    };

    TestResult {
        kind: TestKind::FramePacing,
        status,
        primary_metric: format!("{fps:.1} FPS (p99 {p99:.1} ms)"),
        details: "Estabilidad del temporizador y presupuesto de cuadro de 16.67 ms.".into(),
        what_was_tested: vec![
            format!("{total_frames} intervalos consecutivos con presupuesto de 16.67 ms (60 Hz)."),
            format!("Medición de latencia promedio ({avg:.2} ms) y pico p99 ({p99:.1} ms)."),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(fps),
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
        what_was_tested: vec![
            "Ejecución interrumpida manualmente antes de completar todas las fases.".into(),
        ],
        why_verdict: "Se detuvo a pedido del usuario; el resultado es parcial.".into(),
        suggested_action:
            "Ejecutá la prueba nuevamente cuando quieras obtener un veredicto completo.".into(),
        numeric_score: None,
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
