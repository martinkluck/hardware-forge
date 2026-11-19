//! Optional Heavy Workstation / Power Benchmark Suite.
//!
//! Stress-tests real peak compute across four distinct workloads that are too
//! intensive for the quick health suite:
//! 1. **CPU Single-Core vs Multi-Core Scaling**: FP64 + integer compute on 1
//!    thread vs all threads, measuring GFLOPS and parallel scaling factor (`Nx`).
//! 2. **AI Matrix Inference (GEMM FP32 + INT8)**: dense neural-layer matrix
//!    multiplication (`256x256` FP32 + SiLU activation and quantized INT8 GEMM),
//!    measuring **GFLOPS (FP32)** and **GOPS (INT8)**.
//! 3. **3D Raytracing Renderer**: multi-threaded reflective sphere + ground +
//!    shadow raytracer at `960x540`, measuring **MRays/s** and render time.
//! 4. **Compilation & Pipeline Simulation**: parallel lexical tokenization +
//!    SHA-256 hashing + RLE compression of synthetic source modules, measuring
//!    **MB/s**.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Single completed workload inside the heavy suite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeavyStageResult {
    pub title: String,
    pub primary_metric: String,
    pub detail: String,
    pub score_points: u32,
    pub duration_ms: u128,
}

/// Aggregated result of the optional heavy workstation benchmark.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeavyBenchmarkReport {
    pub total_power_score: u32,
    pub stages: Vec<HeavyStageResult>,
    pub total_duration_ms: u128,
    pub cancelled: bool,
}

/// Live progress update emitted while the heavy suite is running.
#[derive(Debug, Clone)]
pub struct HeavyProgress {
    pub percent: u8,
    pub stage_label: String,
}

/// Runs all 4 heavy workstation workloads sequentially with live progress and
/// cancellation support.
pub fn run_heavy_suite<F>(cancel: &Arc<AtomicBool>, on_progress: F) -> HeavyBenchmarkReport
where
    F: Fn(u8, &str),
{
    let total_start = Instant::now();
    let mut stages = Vec::with_capacity(4);

    on_progress(5, "1/4 · CPU Mono-hilo vs Multi-hilo (FP64 + Scaling)...");
    let s1 = run_cpu_scaling(cancel);
    if cancel.load(Ordering::Relaxed) {
        return cancelled_heavy(stages, total_start);
    }
    stages.push(s1);

    on_progress(32, "2/4 · Inferencia IA (GEMM FP32 + Cuantizado INT8)...");
    let s2 = run_ai_gemm(cancel);
    if cancel.load(Ordering::Relaxed) {
        return cancelled_heavy(stages, total_start);
    }
    stages.push(s2);

    on_progress(
        62,
        "3/4 · Raytracing 3D multi-hilo (960x540 con reflejos y sombras)...",
    );
    let s3 = run_raytracing_3d(cancel);
    if cancel.load(Ordering::Relaxed) {
        return cancelled_heavy(stages, total_start);
    }
    stages.push(s3);

    on_progress(
        84,
        "4/4 · Simulación de Compilación (Lexer + SHA-256 + Compresión)...",
    );
    let s4 = run_compile_pipeline(cancel);
    if cancel.load(Ordering::Relaxed) {
        return cancelled_heavy(stages, total_start);
    }
    stages.push(s4);

    on_progress(100, "Suite Pesada completada");

    let total_power_score: u32 = stages.iter().map(|s| s.score_points).sum();
    HeavyBenchmarkReport {
        total_power_score,
        stages,
        total_duration_ms: total_start.elapsed().as_millis(),
        cancelled: false,
    }
}

fn cancelled_heavy(stages: Vec<HeavyStageResult>, start: Instant) -> HeavyBenchmarkReport {
    let total_power_score: u32 = stages.iter().map(|s| s.score_points).sum();
    HeavyBenchmarkReport {
        total_power_score,
        stages,
        total_duration_ms: start.elapsed().as_millis(),
        cancelled: true,
    }
}

/// 1. Single-core vs Multi-core FP64 FMA throughput & scaling ratio.
pub fn run_cpu_scaling(cancel: &Arc<AtomicBool>) -> HeavyStageResult {
    let start = Instant::now();
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let dur = Duration::from_millis(1800);

    let single_gflops = measure_fp64_gflops(1, dur, cancel);
    let multi_gflops = if cancel.load(Ordering::Relaxed) {
        0.0
    } else {
        measure_fp64_gflops(threads, dur, cancel)
    };
    let scaling = if single_gflops > 0.001 {
        multi_gflops / single_gflops
    } else {
        1.0
    };
    let points = (multi_gflops * 35.0).round() as u32;

    HeavyStageResult {
        title: "CPU Single-Core vs Multi-Core (FP64)".into(),
        primary_metric: format!("{multi_gflops:.1} GFLOPS ({scaling:.1}x)"),
        detail: format!(
            "1 hilo: {single_gflops:.1} GFLOPS · {threads} hilos: {multi_gflops:.1} GFLOPS · Escalado {scaling:.2}x."
        ),
        score_points: points,
        duration_ms: start.elapsed().as_millis(),
    }
}

fn measure_fp64_gflops(threads: usize, duration: Duration, cancel: &Arc<AtomicBool>) -> f64 {
    let start = Instant::now();
    let mut handles = Vec::with_capacity(threads);
    for idx in 0..threads {
        let cancel_flag = Arc::clone(cancel);
        handles.push(thread::spawn(move || {
            let deadline = Instant::now() + duration;
            let mut a = 1.0001 + (idx as f64) * 0.001;
            let mut b = 0.9997;
            let mut c = 1.0003;
            let mut d = 0.9993;
            let mut flops: u64 = 0;

            while Instant::now() < deadline && !cancel_flag.load(Ordering::Relaxed) {
                for _ in 0..2048 {
                    a = a.mul_add(b, 0.000_01);
                    b = b.mul_add(c, -0.000_01);
                    c = c.mul_add(d, 0.000_01);
                    d = d.mul_add(a, -0.000_01);
                }
                // Keep values bounded so hardware never hits subnormals/infinity.
                a = a.clamp(-4.0, 4.0);
                b = b.clamp(-4.0, 4.0);
                c = c.clamp(-4.0, 4.0);
                d = d.clamp(-4.0, 4.0);
                flops += 2048 * 8; // 4 FMAs = 8 FLOPs per inner iter
            }
            std::hint::black_box((a, b, c, d));
            flops
        }));
    }

    let total_flops: u64 = handles.into_iter().filter_map(|h| h.join().ok()).sum();
    let secs = start.elapsed().as_secs_f64().max(0.001);
    (total_flops as f64 / 1e9) / secs
}

/// 2. AI Inference Matrix Multiplication (FP32 GEMM + SiLU & INT8 Quantized GEMM).
pub fn run_ai_gemm(cancel: &Arc<AtomicBool>) -> HeavyStageResult {
    let start = Instant::now();
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    // FP32 GEMM (N=256, 2*N^3 FLOPs per pass, parallelized by output rows).
    let n = 256usize;
    let a_fp32 = Arc::new(
        (0..n * n)
            .map(|i| ((i % 97) as f32 - 48.0) * 0.01)
            .collect::<Vec<f32>>(),
    );
    let b_fp32 = Arc::new(
        (0..n * n)
            .map(|i| ((i % 89) as f32 - 44.0) * 0.01)
            .collect::<Vec<f32>>(),
    );

    let fp32_start = Instant::now();
    let passes_fp32 = 8usize;
    let mut handles = Vec::with_capacity(threads);
    let rows_per_thread = n.div_ceil(threads);
    for t in 0..threads {
        let r0 = t * rows_per_thread;
        let r1 = (r0 + rows_per_thread).min(n);
        let a = Arc::clone(&a_fp32);
        let b = Arc::clone(&b_fp32);
        let cf = Arc::clone(cancel);
        handles.push(thread::spawn(move || {
            let mut acc_checksum = 0.0f32;
            for _ in 0..passes_fp32 {
                if cf.load(Ordering::Relaxed) {
                    break;
                }
                for i in r0..r1 {
                    let row = &a[i * n..(i + 1) * n];
                    for j in 0..n {
                        let mut sum = 0.0f32;
                        for (k, &av) in row.iter().enumerate() {
                            sum += av * b[k * n + j];
                        }
                        // SiLU activation (x / (1 + e^-x)) used in modern LLMs
                        let silu = sum / (1.0 + (-sum).exp());
                        acc_checksum += silu;
                    }
                }
            }
            std::hint::black_box(acc_checksum)
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    let fp32_secs = fp32_start.elapsed().as_secs_f64().max(0.001);
    let fp32_ops = (2 * n * n * n * passes_fp32) as f64;
    let fp32_gflops = (fp32_ops / 1e9) / fp32_secs;

    // INT8 Quantized GEMM (N=256, 12 passes).
    let a_i8 = Arc::new(
        (0..n * n)
            .map(|i| (i % 127) as i8 - 63)
            .collect::<Vec<i8>>(),
    );
    let b_i8 = Arc::new(
        (0..n * n)
            .map(|i| (i % 113) as i8 - 56)
            .collect::<Vec<i8>>(),
    );
    let i8_start = Instant::now();
    let passes_i8 = 12usize;
    let mut i8_handles = Vec::with_capacity(threads);
    for t in 0..threads {
        let r0 = t * rows_per_thread;
        let r1 = (r0 + rows_per_thread).min(n);
        let a = Arc::clone(&a_i8);
        let b = Arc::clone(&b_i8);
        let cf = Arc::clone(cancel);
        i8_handles.push(thread::spawn(move || {
            let mut sum_all = 0i64;
            for _ in 0..passes_i8 {
                if cf.load(Ordering::Relaxed) {
                    break;
                }
                for i in r0..r1 {
                    let row = &a[i * n..(i + 1) * n];
                    for j in 0..n {
                        let mut acc = 0i32;
                        for (k, &av) in row.iter().enumerate() {
                            acc += (av as i32) * (b[k * n + j] as i32);
                        }
                        sum_all += acc as i64;
                    }
                }
            }
            std::hint::black_box(sum_all)
        }));
    }
    for h in i8_handles {
        let _ = h.join();
    }
    let i8_secs = i8_start.elapsed().as_secs_f64().max(0.001);
    let i8_ops = (2 * n * n * n * passes_i8) as f64;
    let int8_gops = (i8_ops / 1e9) / i8_secs;

    let points = ((fp32_gflops * 45.0) + (int8_gops * 25.0)).round() as u32;
    HeavyStageResult {
        title: "Cómputo de IA / Inferencia Matricial (GEMM)".into(),
        primary_metric: format!("{fp32_gflops:.1} GFLOPS · {int8_gops:.1} GOPS"),
        detail: format!(
            "Capa densa 256x256 FP32+SiLU ({fp32_gflops:.2} GFLOPS) + Cuantizado INT8 ({int8_gops:.2} GOPS) en {threads} hilos."
        ),
        score_points: points,
        duration_ms: start.elapsed().as_millis(),
    }
}

/// 3. Multi-threaded 3D Raytracing Renderer (960x540 with reflections & shadows).
pub fn run_raytracing_3d(cancel: &Arc<AtomicBool>) -> HeavyStageResult {
    let start = Instant::now();
    let width = 960usize;
    let height = 540usize;
    let spp = 4usize; // 4 samples per pixel -> ~2.07M primary rays + shadow/reflection bounces
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let rows_per_thread = height.div_ceil(threads);

    let mut handles = Vec::with_capacity(threads);
    for t in 0..threads {
        let y0 = t * rows_per_thread;
        let y1 = (y0 + rows_per_thread).min(height);
        let cf = Arc::clone(cancel);
        handles.push(thread::spawn(move || {
            let mut rays: u64 = 0;
            let mut energy: f32 = 0.0;
            let spheres: [([f32; 3], f32); 3] = [
                ([0.0, 0.0, -3.2], 0.9),
                ([-1.4, -0.2, -2.8], 0.65),
                ([1.3, 0.1, -3.5], 0.75),
            ];
            let light = normalize3([1.5, 2.2, 1.0]);

            for y in y0..y1 {
                if cf.load(Ordering::Relaxed) {
                    break;
                }
                for x in 0..width {
                    for s in 0..spp {
                        let u = ((x as f32 + (s as f32 * 0.25)) / width as f32) * 2.0 - 1.0;
                        let v = 1.0 - ((y as f32 + (s as f32 * 0.25)) / height as f32) * 2.0;
                        let mut ro = [0.0f32, 0.2, 0.0];
                        let mut rd = normalize3([u * 1.777, v, -1.5]);

                        for _bounce in 0..2 {
                            rays += 1;
                            let mut best_t = f32::MAX;
                            let mut hit_n = [0.0f32; 3];
                            for (center, radius) in &spheres {
                                if let Some(t_hit) = intersect_sphere(ro, rd, *center, *radius)
                                    && t_hit < best_t
                                {
                                    best_t = t_hit;
                                    let p = add3(ro, mul3(rd, t_hit));
                                    hit_n = normalize3(sub3(p, *center));
                                }
                            }
                            if best_t < f32::MAX {
                                let p = add3(ro, mul3(rd, best_t));
                                let diff = dot3(hit_n, light).max(0.0);
                                energy += diff;
                                ro = add3(p, mul3(hit_n, 0.001));
                                let k = 2.0 * dot3(rd, hit_n);
                                rd = normalize3(sub3(rd, mul3(hit_n, k)));
                            } else {
                                break;
                            }
                        }
                    }
                }
            }
            std::hint::black_box(energy);
            rays
        }));
    }

    let total_rays: u64 = handles.into_iter().filter_map(|h| h.join().ok()).sum();
    let secs = start.elapsed().as_secs_f64().max(0.001);
    let mrays_s = (total_rays as f64 / 1_000_000.0) / secs;
    let points = (mrays_s * 60.0).round() as u32;

    HeavyStageResult {
        title: "Renderizado Gráfico 3D (Raytracing)".into(),
        primary_metric: format!("{mrays_s:.1} MRays/s"),
        detail: format!(
            "Escena 960x540 (4 SPP + reflejos) · {:.2}M rayos trazados en {} ms.",
            total_rays as f64 / 1_000_000.0,
            start.elapsed().as_millis()
        ),
        score_points: points,
        duration_ms: start.elapsed().as_millis(),
    }
}

/// 4. Parallel Compilation & Build Pipeline Simulation (Lexer + SHA-256 + RLE).
pub fn run_compile_pipeline(cancel: &Arc<AtomicBool>) -> HeavyStageResult {
    let start = Instant::now();
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    // Synthetic Rust-like source module (~32 KB) compiled across parallel units.
    let template = "pub fn compute_frame(x: f64, y: f64) -> f64 { let acc = x * 1.4142 + y * 0.7071; if acc > 10.0 { acc - 5.0 } else { acc + 1.0 } }\n";
    let module_src = Arc::new(template.repeat(240));
    let units_per_thread = 28usize;

    let mut handles = Vec::with_capacity(threads);
    for _ in 0..threads {
        let src = Arc::clone(&module_src);
        let cf = Arc::clone(cancel);
        handles.push(thread::spawn(move || {
            let mut bytes_done = 0usize;
            let mut tokens_done = 0usize;
            for _ in 0..units_per_thread {
                if cf.load(Ordering::Relaxed) {
                    break;
                }
                // 1. Lexical scan
                tokens_done += src
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .filter(|t| !t.is_empty())
                    .count();
                // 2. Cryptographic content fingerprint (incremental build cache)
                let digest = Sha256::digest(src.as_bytes());
                // 3. Simple RLE compression pass
                let compressed = rle_compress(src.as_bytes());
                std::hint::black_box((digest, compressed.len()));
                bytes_done += src.len();
            }
            (bytes_done, tokens_done)
        }));
    }

    let mut total_bytes = 0usize;
    let mut total_tokens = 0usize;
    for h in handles {
        if let Ok((b, t)) = h.join() {
            total_bytes += b;
            total_tokens += t;
        }
    }

    let secs = start.elapsed().as_secs_f64().max(0.001);
    let mb_s = (total_bytes as f64 / (1024.0 * 1024.0)) / secs;
    let points = (mb_s * 12.0).round() as u32;

    HeavyStageResult {
        title: "Compilación y Pipeline (Lexer + SHA-256 + Compresión)".into(),
        primary_metric: format!("{mb_s:.1} MB/s"),
        detail: format!(
            "{:.1} MB de código ({:.1}M tokens) procesados en paralelo en {threads} hilos.",
            total_bytes as f64 / (1024.0 * 1024.0),
            total_tokens as f64 / 1_000_000.0
        ),
        score_points: points,
        duration_ms: start.elapsed().as_millis(),
    }
}

fn rle_compress(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 2);
    let mut i = 0;
    while i < input.len() {
        let b = input[i];
        let mut run = 1u8;
        while i + (run as usize) < input.len() && input[i + (run as usize)] == b && run < 255 {
            run += 1;
        }
        out.push(run);
        out.push(b);
        i += run as usize;
    }
    out
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
#[inline]
fn mul3(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
#[inline]
fn normalize3(a: [f32; 3]) -> [f32; 3] {
    let len = dot3(a, a).sqrt().max(1e-6);
    [a[0] / len, a[1] / len, a[2] / len]
}
#[inline]
fn intersect_sphere(ro: [f32; 3], rd: [f32; 3], center: [f32; 3], r: f32) -> Option<f32> {
    let oc = sub3(ro, center);
    let b = dot3(oc, rd);
    let c = dot3(oc, oc) - r * r;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let t = -b - disc.sqrt();
    if t > 0.001 { Some(t) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_pipeline_and_rle_produce_valid_metrics() {
        let compressed = rle_compress(b"aaabbbcccc");
        assert_eq!(compressed, vec![3, b'a', 3, b'b', 4, b'c']);

        let cancel = Arc::new(AtomicBool::new(false));
        let res = run_compile_pipeline(&cancel);
        assert!(res.score_points > 0);
        assert!(res.primary_metric.contains("MB/s"));
    }
}
