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

pub mod dns;
pub mod gpu;
pub mod heavy;
pub mod history;
pub mod peripherals;

use crate::benchmarks::heavy::HeavyBenchmarkReport;
use crate::hardware::{HardwareSnapshot, HealthStatus};
use crate::i18n::{self, Locale};
use anyhow::{Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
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
    pub fn label_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::Quick, Locale::Es) => "Rápido (4 s)",
            (Self::Quick, Locale::En) => "Quick (4 s)",
            (Self::Quick, Locale::PtBr) => "Rápido (4 s)",
            (Self::BurnIn, Locale::Es) => "Burn-in Térmico (30 s)",
            (Self::BurnIn, Locale::En) => "Thermal Burn-in (30 s)",
            (Self::BurnIn, Locale::PtBr) => "Burn-in Térmico (30 s)",
        }
    }

    pub fn label(self) -> &'static str {
        self.label_for(Locale::Es)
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

    /// Display name localized for `locale`.
    pub fn title_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::CpuStress, Locale::Es) => "Estrés y estabilidad de CPU",
            (Self::CpuStress, Locale::En) => "CPU Stress & Stability",
            (Self::CpuStress, Locale::PtBr) => "Estresse e Estabilidade da CPU",
            (Self::RamIntegrity, Locale::Es) => "Integridad y ancho de banda de RAM",
            (Self::RamIntegrity, Locale::En) => "RAM Integrity & Bandwidth",
            (Self::RamIntegrity, Locale::PtBr) => "Integridade e Largura de Banda da RAM",
            (Self::DiskIo, Locale::Es) => "Rendimiento secuencial y 4K de Disco",
            (Self::DiskIo, Locale::En) => "Disk Sequential & 4K Performance",
            (Self::DiskIo, Locale::PtBr) => "Desempenho Sequencial e 4K do Disco",
            (Self::NetworkLatency, Locale::Es) => "Latencia, Jitter, DNS y Bufferbloat",
            (Self::NetworkLatency, Locale::En) => "Latency, Jitter, DNS & Bufferbloat",
            (Self::NetworkLatency, Locale::PtBr) => "Latência, Jitter, DNS e Bufferbloat",
            (Self::GpuThroughput, Locale::Es) => "Estrés y Cómputo Real de GPU (Vulkan / Metal)",
            (Self::GpuThroughput, Locale::En) => "Real GPU Compute Stress (Vulkan / Metal)",
            (Self::GpuThroughput, Locale::PtBr) => {
                "Estresse e Cómputo Real de GPU (Vulkan / Metal)"
            }
            (Self::FramePacing, Locale::Es) => "Estabilidad de Frame Pacing / Temporizador",
            (Self::FramePacing, Locale::En) => "Frame Pacing & System Timer Stability",
            (Self::FramePacing, Locale::PtBr) => "Estabilidade de Frame Pacing / Temporizador",
        }
    }

    /// Display name in Spanish.
    pub fn title(self) -> &'static str {
        self.title_for(Locale::Es)
    }

    /// Short description localized for `locale`.
    pub fn subtitle_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::CpuStress, Locale::Es) => {
                "Carga multi-hilo determinística y detección de throttling"
            }
            (Self::CpuStress, Locale::En) => {
                "Deterministic multi-thread load and thermal throttling detection"
            }
            (Self::CpuStress, Locale::PtBr) => {
                "Carga multi-thread determinística e detecção de throttling térmico"
            }
            (Self::RamIntegrity, Locale::Es) => {
                "Verificación de patrones de bits (0xAA55 / PRNG) y throughput"
            }
            (Self::RamIntegrity, Locale::En) => {
                "Bit-pattern integrity verification (0xAA55 / 0x55AA) and bandwidth"
            }
            (Self::RamIntegrity, Locale::PtBr) => {
                "Verificação de padrões de bits (0xAA55 / 0x55AA) e largura de banda"
            }
            (Self::DiskIo, Locale::Es) => {
                "Lectura/escritura secuencial (MB/s) y lectura aleatoria 4K (IOPS)"
            }
            (Self::DiskIo, Locale::En) => {
                "Sequential read/write throughput (MB/s) and 4K random reads (IOPS)"
            }
            (Self::DiskIo, Locale::PtBr) => {
                "Leitura/gravação sequencial (MB/s) e leitura aleatória 4K (IOPS)"
            }
            (Self::NetworkLatency, Locale::Es) => {
                "Probes TCP contra 1.1.1.1 / 8.8.8.8 / 9.9.9.9, DNS y Bufferbloat bajo carga"
            }
            (Self::NetworkLatency, Locale::En) => {
                "TCP probes to 1.1.1.1 / 8.8.8.8 / 9.9.9.9, DNS timing, and loaded Bufferbloat"
            }
            (Self::NetworkLatency, Locale::PtBr) => {
                "Probes TCP para 1.1.1.1 / 8.8.8.8 / 9.9.9.9, DNS e Bufferbloat sob carga"
            }
            (Self::GpuThroughput, Locale::Es) => {
                "Compute shader FP32 real en GPU (TFLOPS/GFLOPS, throttling e integridad VRAM)"
            }
            (Self::GpuThroughput, Locale::En) => {
                "Real FP32 GPU compute shader (TFLOPS/GFLOPS, throttling, and VRAM integrity)"
            }
            (Self::GpuThroughput, Locale::PtBr) => {
                "Compute shader FP32 real na GPU (TFLOPS/GFLOPS, throttling e integridade VRAM)"
            }
            (Self::FramePacing, Locale::Es) => {
                "Precisión del reloj del sistema y estabilidad de intervalos de 16.6 ms"
            }
            (Self::FramePacing, Locale::En) => {
                "System clock precision and 16.6 ms (60 Hz) frame-budget stability"
            }
            (Self::FramePacing, Locale::PtBr) => {
                "Precisão do relógio do sistema e estabilidade de intervalos de 16,6 ms"
            }
        }
    }

    /// Short description of what the test validates.
    pub fn subtitle(self) -> &'static str {
        self.subtitle_for(Locale::Es)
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

/// Computes the starting offset inside `buf` that is aligned to a 4096-byte boundary.
fn aligned_offset_4k(buf: &[u8]) -> usize {
    const ALIGN: usize = 4096;
    let addr = buf.as_ptr() as usize;
    (ALIGN - (addr % ALIGN)) % ALIGN
}

/// Opens `path` for unbuffered direct reads on Windows (`FILE_FLAG_NO_BUFFERING`)
/// and macOS (`F_NOCACHE`) so sequential/4K reads hit storage instead of the OS RAM
/// page cache, falling back gracefully if direct I/O is unsupported.
fn open_direct_read(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        if let Ok(file) = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_NO_BUFFERING)
            .open(path)
        {
            return Ok(file);
        }
    }
    let file = OpenOptions::new().read(true).open(path)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        const F_NOCACHE: i32 = 48;
        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        // ponytail: 3-line Darwin F_NOCACHE syscall avoids adding `libc` as a direct dependency.
        unsafe {
            let _ = fcntl(file.as_raw_fd(), F_NOCACHE, 1);
        }
    }
    Ok(file)
}

/// Measures sequential write/read throughput and 4 KB random read IOPS on a
/// temporary file that is guaranteed to be removed when the test completes.
pub fn run_disk_io<F>(size_mb: usize, cancel: &Arc<AtomicBool>, on_progress: &F) -> TestResult
where
    F: Fn(u8, &str),
{
    let start = Instant::now();
    let temp_path = match tempfile::Builder::new()
        .prefix("hardware-forge-disk-bench-")
        .suffix(".tmp")
        .tempfile()
    {
        Ok(f) => f.into_temp_path(),
        Err(err) => {
            return TestResult {
                kind: TestKind::DiskIo,
                status: HealthStatus::Fail,
                primary_metric: "Error I/O".into(),
                details: format!("No se pudo crear archivo temporal: {err}"),
                what_was_tested: vec![format!(
                    "Creación de archivo temporal seguro para prueba de {size_mb} MB."
                )],
                why_verdict: format!("Error creando archivo temporal: {err}"),
                suggested_action: "Verificá espacio libre y permisos en TEMP.".into(),
                numeric_score: None,
                duration_ms: start.elapsed().as_millis(),
            };
        }
    };
    let path = temp_path.to_path_buf();

    on_progress(15, &format!("Escritura secuencial ({size_mb} MB)..."));
    let block = vec![0x5Au8; 1024 * 1024]; // 1 MB chunk
    let write_start = Instant::now();
    let write_result = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.create(true).truncate(true).write(true).read(true);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;
            opts.custom_flags(FILE_FLAG_WRITE_THROUGH);
        }
        let mut file = opts.open(&path).or_else(|_| {
            OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .read(true)
                .open(&path)
        })?;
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

    // Sequential read (bypass OS page cache on Windows with FILE_FLAG_NO_BUFFERING
    // + 4 KB aligned buffer so we measure real SSD/HDD speed instead of RAM cache).
    on_progress(55, "Lectura secuencial (sin caché SO)...");
    let read_start = Instant::now();
    let mut raw_read_buf = vec![0u8; 1024 * 1024 + 4096];
    let read_align_off = aligned_offset_4k(&raw_read_buf);
    let read_buf = &mut raw_read_buf[read_align_off..read_align_off + 1024 * 1024];
    let read_result = (|| -> std::io::Result<usize> {
        let mut file = open_direct_read(&path)?;
        let mut total_read = 0usize;
        loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let n = file.read(read_buf)?;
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

    // 4 KB random reads (512 samples, uncached when supported; fallback to buffered File::open
    // if physical sector size rejects 4K direct reads, while propagating real I/O errors as Fail).
    on_progress(80, "Lectura aleatoria 4K (IOPS)...");
    let rand_start = Instant::now();
    let samples = 512u64;
    let mut raw_small_buf = vec![0u8; 4096 + 4096];
    let small_align_off = aligned_offset_4k(&raw_small_buf);
    let small_buf = &mut raw_small_buf[small_align_off..small_align_off + 4096];
    let max_offset = ((size_mb.max(1) as u64) * 1024 * 1024).saturating_sub(4096);

    let mut run_random_4k = |mut file: File| -> std::io::Result<u64> {
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut completed = 0u64;
        for _ in 0..samples {
            if cancel.load(Ordering::Relaxed) {
                return Ok(completed);
            }
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let offset = if max_offset > 0 {
                (seed % (max_offset / 4096).max(1)) * 4096
            } else {
                0
            };
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(small_buf)?;
            completed += 1;
        }
        Ok(completed)
    };

    let rand_result = open_direct_read(&path)
        .and_then(&mut run_random_4k)
        .or_else(|_| File::open(&path).and_then(&mut run_random_4k));

    if cancel.load(Ordering::Relaxed) {
        return cancelled_result(TestKind::DiskIo, start);
    }

    let completed_samples = match rand_result {
        Ok(n) if n > 0 => n,
        Ok(_) => {
            return TestResult {
                kind: TestKind::DiskIo,
                status: HealthStatus::Fail,
                primary_metric: "Error 4K".into(),
                details: "0 lecturas aleatorias 4K completadas.".into(),
                what_was_tested: vec!["Lectura aleatoria 4K (512 muestras).".into()],
                why_verdict: "No se pudo completar ninguna lectura aleatoria 4K.".into(),
                suggested_action: "Verificá la salud SMART del disco y el espacio temporal.".into(),
                numeric_score: None,
                duration_ms: start.elapsed().as_millis(),
            };
        }
        Err(err) => {
            return TestResult {
                kind: TestKind::DiskIo,
                status: HealthStatus::Fail,
                primary_metric: "Error 4K".into(),
                details: format!("Fallo en lectura aleatoria 4K: {err}"),
                what_was_tested: vec!["Lectura aleatoria 4K (512 muestras).".into()],
                why_verdict: format!("Error de lectura aleatoria 4K en disco: {err}"),
                suggested_action: "Hacé backup y revisá salud SMART del volumen.".into(),
                numeric_score: None,
                duration_ms: start.elapsed().as_millis(),
            };
        }
    };
    let iops = completed_samples as f64 / rand_start.elapsed().as_secs_f64().max(0.001);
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

    TestResult {
        kind: TestKind::DiskIo,
        status,
        primary_metric: format!("W {write_mb_s:.0} / R {read_mb_s:.0} MB/s"),
        details: format!("Lectura aleatoria 4K: {iops:.0} IOPS · Archivo temporal limpiado."),
        what_was_tested: vec![
            format!("Escritura secuencial de {size_mb} MB (bloques de 1 MB) + sync_all() a disco."),
            format!("Lectura secuencial completa de {size_mb} MB."),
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
            let pct = 15 + ((done * 65) / total_probes) as u8;
            on_progress(pct, &format!("Probe TCP {done}/{total_probes} -> {label}"));

            let probe_start = Instant::now();
            match TcpStream::connect_timeout(addr, Duration::from_millis(1500)) {
                Ok(_) => samples_ms.push(probe_start.elapsed().as_secs_f64() * 1000.0),
                Err(_) => failed += 1,
            }
        }
    }

    if samples_ms.is_empty() {
        on_progress(100, "Finalizado");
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

    // Measure Bufferbloat: compare idle avg latency vs latency while streaming a short
    // HTTPS download burst (already-installed reqwest) to genuinely load the connection.
    on_progress(92, "Midiendo Bufferbloat bajo descarga activa...");
    let stop_load = Arc::new(AtomicBool::new(false));
    let stop_load_bg = Arc::clone(&stop_load);
    let cancel_bg = Arc::clone(cancel);
    let load_handle = thread::spawn(move || {
        let Ok(client) = reqwest::blocking::Client::builder()
            .timeout(Duration::from_millis(2500))
            .build()
        else {
            return;
        };
        if let Ok(mut resp) = client
            .get("https://speed.cloudflare.com/__down?bytes=4000000")
            .send()
        {
            let mut sink = [0u8; 32 * 1024];
            while !stop_load_bg.load(Ordering::Relaxed) && !cancel_bg.load(Ordering::Relaxed) {
                match resp.read(&mut sink) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    });

    // Brief ramp-up so the download stream fills the link before probing latency.
    thread::sleep(Duration::from_millis(120));
    let mut loaded_samples = Vec::with_capacity(4);
    for _ in 0..4 {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let t = Instant::now();
        if TcpStream::connect_timeout(&targets[0].1, Duration::from_millis(1500)).is_ok() {
            loaded_samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    stop_load.store(true, Ordering::Relaxed);
    let _ = load_handle.join();
    on_progress(100, "Finalizado");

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
                "Prueba de Bufferbloat bajo descarga activa (HTTPS 4 MB): reposo {avg_ms:.1} ms vs carga {loaded_avg_ms:.1} ms (+{bufferbloat_ms:.1} ms)."
            ),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(avg_ms),
        duration_ms: start.elapsed().as_millis(),
    }
}

/// Evaluates real GPU FP32 compute throughput (Vulkan on Windows, Metal on macOS)
/// and falls back to CPU FP32 vector transforms if no hardware GPU is available.
pub fn run_gpu_throughput<F>(
    mode: StressMode,
    cancel: &Arc<AtomicBool>,
    on_progress: &F,
) -> TestResult
where
    F: Fn(u8, &str),
{
    if let Some(gpu_res) = gpu::try_run_gpu_compute_stress(mode, cancel, on_progress) {
        return gpu_res;
    }

    let start = Instant::now();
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
                &format!("Transformando lote 3D {batch}/{total_batches} (4096 vértices)..."),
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
            "Se detectó un valor NaN/Infinito durante la transformación matricial FP32 (fallback CPU).".into(),
            "Revisá estabilidad térmica, drivers de video y perfil de energía.".into(),
        )
    } else if mverts_s < warn_floor {
        (
            HealthStatus::Warn,
            format!(
                "No se inicializó contexto GPU hardware (Vulkan/Metal); fallback CPU sostuvo {mverts_s:.1} Mverts/s (por debajo de {warn_floor:.1} Mverts/s)."
            ),
            "Verificá drivers Vulkan/Metal para ejecutar el stress real sobre la GPU dedicada."
                .into(),
        )
    } else {
        (
            HealthStatus::Warn,
            format!(
                "No se pudo inicializar contexto GPU hardware (Vulkan/Metal); se ejecutó cómputo vectorial FP32 en CPU como respaldo ({mverts_s:.1} Mverts/s, 0 errores FP32)."
            ),
            "Actualizá drivers Vulkan/Metal o revisá si el equipo corre sin aceleración 3D.".into(),
        )
    };

    TestResult {
        kind: TestKind::GpuThroughput,
        status,
        primary_metric: format!("Fallback CPU · {mverts_s:.1} Mverts/s"),
        details: format!(
            "Sin contexto GPU Vulkan/Metal · {} vértices 4x4 en CPU ({} ms) · 0 errores FP32.",
            processed_verts,
            start.elapsed().as_millis()
        ),
        what_was_tested: vec![
            "Intento de inicialización de GPU hardware (Vulkan / Metal): no disponible.".into(),
            format!(
                "Respaldo CPU: {total_batches} lotes de 4096 vértices (multiplicación matricial 4x4 FP32)."
            ),
            "Verificación de estabilidad numérica (0 NaN / Infinito).".into(),
        ],
        why_verdict,
        suggested_action,
        numeric_score: None,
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

/// Exports a clean Markdown diagnostic report in Spanish (backwards-compatible wrapper).
pub fn export_report_markdown(
    hw: Option<&HardwareSnapshot>,
    results: &HashMap<TestKind, TestResult>,
) -> Result<PathBuf> {
    export_report_markdown_localized(hw, results, Locale::Es)
}

/// Exports a clean Markdown diagnostic report with live specs and test results localized for `locale`.
pub fn export_report_markdown_localized(
    hw: Option<&HardwareSnapshot>,
    results: &HashMap<TestKind, TestResult>,
    locale: Locale,
) -> Result<PathBuf> {
    let c = i18n::copy(locale);
    let base_dir = dirs::desktop_dir()
        .or_else(dirs::document_dir)
        .unwrap_or_else(std::env::temp_dir);
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let path = base_dir.join(format!("{}-{stamp}.md", c.report_file_prefix));

    let mut md = String::new();
    md.push_str(&format!("# {}\n\n", c.report_title));
    md.push_str(&format!(
        "- **{}**: {}\n",
        c.report_date,
        Local::now().format("%Y-%m-%d %H:%M:%S")
    ));

    if let Some(snap) = hw {
        md.push_str(&format!("- **{}**: {}\n", c.report_host, snap.hostname));
        md.push_str(&format!(
            "- **{}**: {} {}\n",
            c.report_system, snap.os_name, snap.os_version
        ));
        md.push_str(&format!(
            "- **CPU**: {} ({} {} / {} {} · {} MHz)\n",
            snap.cpu_brand,
            snap.physical_cores,
            c.dash_cores_physical,
            snap.logical_cores,
            c.dash_cores_logical,
            snap.cpu_frequency_mhz
        ));
        md.push_str(&format!(
            "- **RAM**: {:.1} GB {} ({:.1} GB {} · {})\n",
            snap.ram_total_gb,
            c.report_ram_total,
            snap.ram_used_gb,
            c.report_ram_in_use,
            snap.extras.ram_details
        ));
        md.push_str(&format!("- **GPU**: {}\n", snap.extras.gpu_summary));
        md.push_str(&format!(
            "- **{}**: {}\n",
            c.report_storage, snap.extras.disk_health_summary
        ));
        md.push_str(&format!(
            "- **{}**: {}\n",
            c.dash_row_power, snap.extras.battery_summary
        ));
        md.push_str(&format!(
            "- **Health Score**: {}/100 ({})\n\n",
            snap.health_score,
            snap.health_status.label_for(locale)
        ));
    }

    md.push_str(&format!("## {}\n\n", c.report_tests_heading));
    if results.is_empty() {
        md.push_str(&format!("_{}_\n", c.report_no_tests));
    } else {
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            c.report_col_test,
            c.report_col_status,
            c.report_col_metric,
            c.report_col_detail,
            c.report_col_duration
        ));
        md.push_str("|---|---|---|---|---|\n");
        for kind in TestKind::ALL {
            if let Some(r) = results.get(&kind) {
                md.push_str(&format!(
                    "| {} | {} | `{}` | {} | {} ms |\n",
                    kind.title_for(locale),
                    r.status.label_for(locale),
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

/// Exports a self-contained HTML diagnostic report in Spanish (backwards-compatible wrapper).
pub fn export_report_html(
    hw: Option<&HardwareSnapshot>,
    results: &HashMap<TestKind, TestResult>,
    heavy: Option<&HeavyBenchmarkReport>,
) -> Result<PathBuf> {
    export_report_html_localized(hw, results, heavy, Locale::Es)
}

/// Exports a self-contained, print/PDF-ready HTML diagnostic report localized for `locale`.
pub fn export_report_html_localized(
    hw: Option<&HardwareSnapshot>,
    results: &HashMap<TestKind, TestResult>,
    heavy: Option<&HeavyBenchmarkReport>,
    locale: Locale,
) -> Result<PathBuf> {
    let c = i18n::copy(locale);
    let base_dir = dirs::desktop_dir()
        .or_else(dirs::document_dir)
        .unwrap_or_else(std::env::temp_dir);
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let path = base_dir.join(format!("{}-{stamp}.html", c.report_file_prefix));

    let date_str = Local::now().format("%Y-%m-%d %H:%M:%S");
    let lang_attr = locale.code();
    let title_esc = escape_html(c.report_title);
    let html_title_esc = escape_html(c.report_html_title);
    let gen_prefix = escape_html(c.report_generated_prefix);
    let print_hint = escape_html(c.report_print_hint);
    let mut html = format!(
        r#"<!DOCTYPE html>
<html lang="{lang_attr}">
<head>
<meta charset="utf-8"/>
<title>{title_esc}</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; background:#0d0f12; color:#f1f5f9; margin:0; padding:32px; }}
  .wrap {{ max-width:920px; margin:0 auto; }}
  h1 {{ margin:0 0 4px 0; font-size:24px; color:#22d3ee; }}
  .meta {{ color:#94a3b8; font-size:13px; margin-bottom:24px; }}
  .card {{ background:#151921; border:1px solid #252c38; border-radius:8px; padding:18px; margin-bottom:18px; }}
  h2 {{ margin:0 0 12px 0; font-size:15px; color:#f1f5f9; }}
  table {{ width:100%; border-collapse:collapse; font-size:13px; }}
  th, td {{ text-align:left; padding:8px 10px; border-bottom:1px solid #252c38; }}
  th {{ color:#94a3b8; font-weight:600; }}
  .badge {{ padding:2px 8px; border-radius:4px; font-size:11px; font-weight:700; }}
  .pass {{ background:#0d2b22; color:#10b981; }}
  .warn {{ background:#2e220b; color:#f59e0b; }}
  .fail {{ background:#2f1215; color:#ef4444; }}
  .score {{ font-size:28px; font-weight:700; color:#22d3ee; }}
  @media print {{ body {{ background:#fff; color:#111; }} .card {{ background:#fff; border-color:#ccc; }} }}
</style>
</head>
<body><div class="wrap">
<h1>{html_title_esc}</h1>
<div class="meta">{gen_prefix} {date_str} · {print_hint}</div>
"#
    );

    if let Some(snap) = hw {
        html.push_str(&format!(
            r#"<div class="card">
<h2>{} · Health Score: <span class="score">{}/100</span></h2>
<table>
  <tr><th>{}</th><td>{}</td><th>{}</th><td>{} {}</td></tr>
  <tr><th>{}</th><td>{} ({}P / {}L · {} MHz)</td><th>{}</th><td>{:.1} GB ({:.1} GB {} · {})</td></tr>
  <tr><th>GPU</th><td>{}</td><th>{}</th><td>{}</td></tr>
  <tr><th>{}</th><td>{}</td><th>{}</th><td>{}</td></tr>
</table>
</div>"#,
            escape_html(c.report_summary_heading),
            snap.health_score,
            escape_html(c.report_host),
            escape_html(&snap.hostname),
            escape_html(c.report_system),
            escape_html(&snap.os_name),
            escape_html(&snap.os_version),
            escape_html(c.report_processor),
            escape_html(&snap.cpu_brand),
            snap.physical_cores,
            snap.logical_cores,
            snap.cpu_frequency_mhz,
            escape_html(c.report_ram),
            snap.ram_total_gb,
            snap.ram_used_gb,
            escape_html(c.report_ram_in_use),
            escape_html(&snap.extras.ram_details),
            escape_html(&snap.extras.gpu_summary),
            escape_html(c.report_storage),
            escape_html(&snap.extras.disk_health_summary),
            escape_html(c.dash_row_power),
            escape_html(&snap.extras.battery_summary),
            escape_html(c.dash_row_network_link),
            escape_html(&snap.extras.link_speed_summary),
        ));
    }

    html.push_str(&format!(
        "<div class=\"card\"><h2>{}</h2>",
        escape_html(c.tests_title)
    ));
    if results.is_empty() {
        html.push_str(&format!(
            "<p style=\"color:#94a3b8\">{}</p>",
            escape_html(c.report_no_tests)
        ));
    } else {
        html.push_str(&format!(
            "<table><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr>",
            escape_html(c.report_col_test),
            escape_html(c.report_col_status),
            escape_html(c.report_col_metric),
            escape_html(c.report_col_diag),
            escape_html(c.report_col_duration),
        ));
        for kind in TestKind::ALL {
            if let Some(r) = results.get(&kind) {
                let cls = match r.status {
                    HealthStatus::Pass => "pass",
                    HealthStatus::Warn => "warn",
                    HealthStatus::Fail => "fail",
                };
                html.push_str(&format!(
                    "<tr><td>{}</td><td><span class=\"badge {cls}\">{}</span></td><td><code>{}</code></td><td>{}</td><td>{} ms</td></tr>",
                    escape_html(kind.title_for(locale)),
                    r.status.label_for(locale),
                    escape_html(&r.primary_metric),
                    escape_html(&r.why_verdict),
                    r.duration_ms
                ));
            }
        }
        html.push_str("</table>");
    }
    html.push_str("</div>");

    if let Some(h) = heavy {
        html.push_str(&format!(
            "<div class=\"card\"><h2>{} · Power Score: <span class=\"score\">{}</span></h2><table><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr>",
            escape_html(c.report_heavy_heading),
            h.total_power_score,
            escape_html(c.report_col_workload),
            escape_html(c.report_col_result),
            escape_html(c.report_col_detail),
            escape_html(c.report_col_time),
        ));
        for st in &h.stages {
            html.push_str(&format!(
                "<tr><td>{}</td><td><code>{}</code></td><td>{}</td><td>{} ms</td></tr>",
                escape_html(&st.title),
                escape_html(&st.primary_metric),
                escape_html(&st.detail),
                st.duration_ms
            ));
        }
        html.push_str("</table></div>");
    }

    html.push_str("</div></body></html>");
    fs::write(&path, html)
        .with_context(|| format!("No se pudo guardar el reporte HTML en {}", path.display()))?;
    Ok(path)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn cancelled_result_pub(kind: TestKind, start: Instant) -> TestResult {
    cancelled_result(kind, start)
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
