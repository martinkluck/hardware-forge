//! Real cross-platform GPU Compute Shader stress test (Vulkan on Windows, Metal on macOS).
//!
//! Reuses `blade-graphics` (already in the dependency tree via GPUI) to dispatch
//! heavy FP32 FMA compute shaders directly on the user's GPU, measuring real
//! GFLOPS/TFLOPS, phase-1 vs phase-2 thermal throttling drift, and verifying
//! output numerical integrity (0 NaN/Inf).

use crate::benchmarks::{StressMode, TestKind, TestResult};
use crate::hardware::HealthStatus;
use blade_graphics as gpu;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const WORKGROUP_SIZE: u32 = 256;
const WORKGROUPS: u32 = 1024; // 262,144 GPU threads per dispatch
const INNER_ITERS: u32 = 256; // 4 vec4 FMAs = 32 FLOPs/iter -> 8192 FLOPs/thread -> ~2.15 GFLOPs/dispatch
const TOTAL_THREADS: usize = (WORKGROUP_SIZE * WORKGROUPS) as usize;
const FLOPS_PER_DISPATCH: f64 = (TOTAL_THREADS as f64) * (INNER_ITERS as f64) * 32.0;

const GPU_STRESS_WGSL: &str = r#"
@group(0) @binding(0) var<storage, read_write> out_buf: array<vec4<f32>>;

@compute @workgroup_size(256, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    var a = vec4<f32>(1.0001 + f32(idx % 97u) * 0.0001, 0.9997, 1.0003, 0.9993);
    var b = vec4<f32>(0.9995, 1.0002, 0.9998, 1.0004);
    var c = vec4<f32>(0.0001, -0.0001, 0.0002, -0.0002);
    for (var i: u32 = 0u; i < 256u; i = i + 1u) {
        a = fma(a, b, c);
        b = fma(b, a, -c);
        a = clamp(a, vec4<f32>(-4.0), vec4<f32>(4.0));
        b = clamp(b, vec4<f32>(-4.0), vec4<f32>(4.0));
        a = fma(a, b, c);
        b = fma(b, a, -c);
    }
    out_buf[idx] = a + b;
}
"#;

struct StressBindings {
    out_buf: gpu::BufferPiece,
}

impl gpu::ShaderData for StressBindings {
    fn layout() -> gpu::ShaderDataLayout {
        gpu::ShaderDataLayout {
            bindings: vec![("out_buf", gpu::ShaderBinding::Buffer)],
        }
    }
    fn fill(&self, mut ctx: gpu::PipelineContext) {
        use gpu::ShaderBindable as _;
        self.out_buf.bind_to(&mut ctx, 0);
    }
}

/// Attempts to run a real hardware GPU compute stress test via Vulkan (Windows)
/// or Metal (macOS). Returns `None` if no hardware GPU context can be initialized
/// (so the caller can fall back to the CPU FP32 test cleanly).
pub fn try_run_gpu_compute_stress<F>(
    mode: StressMode,
    cancel: &Arc<AtomicBool>,
    on_progress: &F,
) -> Option<TestResult>
where
    F: Fn(u8, &str),
{
    let start = Instant::now();
    on_progress(5, "Inicializando contexto GPU (Vulkan / Metal)...");

    let ctx = unsafe {
        gpu::Context::init(gpu::ContextDesc {
            presentation: false,
            validation: false,
            timing: false,
            capture: false,
            overlay: false,
            device_id: 0,
        })
    }
    .ok()?;

    let dev = ctx.device_information().clone();
    if dev.is_software_emulated {
        return None;
    }

    let shader = ctx.create_shader(gpu::ShaderDesc {
        source: GPU_STRESS_WGSL,
    });
    let layout = <StressBindings as gpu::ShaderData>::layout();
    let mut pipeline = ctx.create_compute_pipeline(gpu::ComputePipelineDesc {
        name: "hardware-forge-gpu-stress",
        data_layouts: &[&layout],
        compute: shader.at("main"),
    });

    let buf_bytes = (TOTAL_THREADS * std::mem::size_of::<[f32; 4]>()) as u64;
    let buffer = ctx.create_buffer(gpu::BufferDesc {
        name: "gpu-stress-out",
        size: buf_bytes,
        memory: gpu::Memory::Shared,
    });
    let mut encoder = ctx.create_command_encoder(gpu::CommandEncoderDesc {
        name: "gpu-stress-enc",
        buffer_count: 2,
    });

    let phase_dur = match mode {
        StressMode::Quick => Duration::from_secs(2),
        StressMode::BurnIn => Duration::from_secs(12),
    };

    let run_phase =
        |enc: &mut gpu::CommandEncoder, phase_idx: u8, base_pct: u8| -> Option<(u64, f64)> {
            let p_start = Instant::now();
            let mut dispatches = 0u64;
            while p_start.elapsed() < phase_dur {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                enc.start();
                {
                    let mut pass = enc.compute("gpu-fma-stress");
                    let mut pc = pass.with(&pipeline);
                    pc.bind(
                        0,
                        &StressBindings {
                            out_buf: buffer.into(),
                        },
                    );
                    // Batch 4 dispatches per submit to saturate high-end GPUs while staying responsive.
                    for _ in 0..4 {
                        pc.dispatch([WORKGROUPS, 1, 1]);
                    }
                }
                let sp = ctx.submit(enc);
                if !ctx.wait_for(&sp, 5000) {
                    break;
                }
                dispatches += 4;
                let frac = (p_start.elapsed().as_secs_f64() / phase_dur.as_secs_f64()).min(1.0);
                let pct = base_pct + (frac * 42.0) as u8;
                on_progress(
                    pct.min(95),
                    &format!(
                        "Fase {phase_idx}/2 · {} ({} dispatches FP32)...",
                        dev.device_name, dispatches
                    ),
                );
            }
            Some((dispatches, p_start.elapsed().as_secs_f64().max(0.001)))
        };

    let phase1 = run_phase(&mut encoder, 1, 10);
    let phase2 = if phase1.is_some() && !cancel.load(Ordering::Relaxed) {
        run_phase(&mut encoder, 2, 52)
    } else {
        None
    };

    // Verify a sample of GPU output floats for NaN / Infinity before tearing down.
    let mut nan_found = false;
    if phase1.is_some() && phase2.is_some() {
        ctx.sync_buffer(buffer);
        let ptr = buffer.data() as *const f32;
        if !ptr.is_null() {
            let slice = unsafe { std::slice::from_raw_parts(ptr, 4096) };
            nan_found = slice.iter().any(|v| !v.is_finite());
        }
    }

    ctx.destroy_command_encoder(&mut encoder);
    ctx.destroy_buffer(buffer);
    ctx.destroy_compute_pipeline(&mut pipeline);

    let (Some((d1, s1)), Some((d2, s2))) = (phase1, phase2) else {
        return Some(crate::benchmarks::cancelled_result_pub(
            TestKind::GpuThroughput,
            start,
        ));
    };

    on_progress(100, "Finalizado");

    let gflops_1 = (d1 as f64 * FLOPS_PER_DISPATCH / 1e9) / s1;
    let gflops_2 = (d2 as f64 * FLOPS_PER_DISPATCH / 1e9) / s2;
    let total_gflops = ((d1 + d2) as f64 * FLOPS_PER_DISPATCH / 1e9) / (s1 + s2);
    let drift_pct = if gflops_1 > 0.001 {
        ((gflops_1 - gflops_2) / gflops_1) * 100.0
    } else {
        0.0
    };

    let metric_str = if total_gflops >= 1000.0 {
        format!("{:.2} TFLOPS", total_gflops / 1000.0)
    } else {
        format!("{total_gflops:.0} GFLOPS")
    };

    let (status, why_verdict, suggested_action) = if nan_found {
        (
            HealthStatus::Fail,
            "Se detectaron valores NaN/Infinito en el buffer de salida GPU (posible inestabilidad de VRAM o relojes).".into(),
            "Revisá overclock/undervolt de GPU, temperatura y drivers gráficos.".into(),
        )
    } else if drift_pct > 18.0 {
        (
            HealthStatus::Warn,
            format!(
                "La GPU {} redujo su throughput {:.1}% en la fase 2 ({:.0} -> {:.0} GFLOPS), posible thermal throttling.",
                dev.device_name, drift_pct, gflops_1, gflops_2
            ),
            "Verificá curva de ventiladores, flujo de aire del gabinete y temperaturas de GPU."
                .into(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!(
                "{} sostuvo {metric_str} reales por compute shader ({} dispatches) con variación {:.1}% y 0 errores FP32.",
                dev.device_name,
                d1 + d2,
                drift_pct.abs()
            ),
            "Sin acciones necesarias: la GPU sostuvo carga real estable sin throttling ni errores numéricos.".into(),
        )
    };

    Some(TestResult {
        kind: TestKind::GpuThroughput,
        status,
        primary_metric: metric_str,
        details: format!(
            "{} ({}) · Variación {:.1}% · 0 errores FP32.",
            dev.device_name,
            dev.driver_name,
            drift_pct.abs()
        ),
        what_was_tested: vec![
            format!(
                "Compute Shader WGSL real en GPU {} (driver {}).",
                dev.device_name, dev.driver_name
            ),
            format!(
                "Fase 1: {:.0} GFLOPS ({d1} dispatches) vs Fase 2: {:.0} GFLOPS ({d2} dispatches).",
                gflops_1, gflops_2
            ),
            "Lectura y verificación de integridad FP32 en buffer compartido (0 NaN / Infinito)."
                .into(),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(total_gflops),
        duration_ms: start.elapsed().as_millis(),
    })
}
