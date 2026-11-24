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

    enum PhaseOutcome {
        Completed { dispatches: u64, secs: f64 },
        TimedOut { dispatches: u64 },
        Cancelled,
    }

    let run_phase = |enc: &mut gpu::CommandEncoder, phase_idx: u8, base_pct: u8| -> PhaseOutcome {
        let p_start = Instant::now();
        let mut dispatches = 0u64;
        while p_start.elapsed() < phase_dur {
            if cancel.load(Ordering::Relaxed) {
                return PhaseOutcome::Cancelled;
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
                return PhaseOutcome::TimedOut { dispatches };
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
        PhaseOutcome::Completed {
            dispatches,
            secs: p_start.elapsed().as_secs_f64().max(0.001),
        }
    };

    let phase1 = run_phase(&mut encoder, 1, 10);
    let phase2 = match phase1 {
        PhaseOutcome::Completed { .. } if !cancel.load(Ordering::Relaxed) => {
            run_phase(&mut encoder, 2, 52)
        }
        PhaseOutcome::TimedOut { dispatches } => PhaseOutcome::TimedOut { dispatches },
        _ => PhaseOutcome::Cancelled,
    };

    // Verify a sample of GPU output floats for NaN / Infinity before tearing down.
    let mut nan_found = false;
    if matches!(
        (&phase1, &phase2),
        (
            PhaseOutcome::Completed { .. },
            PhaseOutcome::Completed { .. }
        )
    ) {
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
    drop(shader);

    let (d1, s1, d2, s2, timed_out) = match (phase1, phase2) {
        (PhaseOutcome::Cancelled, _) | (_, PhaseOutcome::Cancelled) => {
            return Some(crate::benchmarks::cancelled_result_pub(
                TestKind::GpuThroughput,
                start,
            ));
        }
        (PhaseOutcome::TimedOut { dispatches }, _) | (_, PhaseOutcome::TimedOut { dispatches }) => {
            (dispatches, 5.0, 0, 0.0, true)
        }
        (
            PhaseOutcome::Completed {
                dispatches: d1,
                secs: s1,
            },
            PhaseOutcome::Completed {
                dispatches: d2,
                secs: s2,
            },
        ) => (d1, s1, d2, s2, false),
    };

    on_progress(100, "Finalizado");

    Some(build_gpu_stress_result(
        &dev.device_name,
        &dev.driver_name,
        d1,
        s1,
        d2,
        s2,
        nan_found,
        timed_out,
        start.elapsed().as_millis(),
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_gpu_stress_result(
    device_name: &str,
    driver_name: &str,
    d1: u64,
    s1: f64,
    d2: u64,
    s2: f64,
    nan_found: bool,
    timed_out: bool,
    duration_ms: u128,
) -> TestResult {
    if timed_out || d1 == 0 || d2 == 0 {
        let reason = if timed_out {
            format!(
                "La GPU {device_name} excedió el timeout de 5 s esperando un dispatch compute (posible hang o TDR del driver)."
            )
        } else {
            format!(
                "La GPU {device_name} completó 0 dispatches efectivos (fase 1: {d1}, fase 2: {d2})."
            )
        };
        return TestResult {
            kind: TestKind::GpuThroughput,
            status: HealthStatus::Fail,
            primary_metric: if timed_out {
                "Timeout GPU".into()
            } else {
                "0 dispatches".into()
            },
            details: format!("{device_name} ({driver_name}) · {reason}"),
            what_was_tested: vec![format!(
                "Compute Shader WGSL real en GPU {device_name} (driver {driver_name})."
            )],
            why_verdict: reason,
            suggested_action:
                "Actualizá drivers de video, revisá temperaturas/alimentación PCIe y desactivá overclocks inestables."
                    .into(),
            numeric_score: None,
            duration_ms,
        };
    }

    let gflops_1 = (d1 as f64 * FLOPS_PER_DISPATCH / 1e9) / s1.max(0.001);
    let gflops_2 = (d2 as f64 * FLOPS_PER_DISPATCH / 1e9) / s2.max(0.001);
    let total_gflops = ((d1 + d2) as f64 * FLOPS_PER_DISPATCH / 1e9) / (s1 + s2).max(0.001);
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
                "La GPU {device_name} redujo su throughput {drift_pct:.1}% en la fase 2 ({gflops_1:.0} -> {gflops_2:.0} GFLOPS), posible thermal throttling."
            ),
            "Verificá curva de ventiladores, flujo de aire del gabinete y temperaturas de GPU."
                .into(),
        )
    } else {
        (
            HealthStatus::Pass,
            format!(
                "{device_name} sostuvo {metric_str} reales por compute shader ({} dispatches) con variación {:.1}% y 0 errores FP32.",
                d1 + d2,
                drift_pct.abs()
            ),
            "Sin acciones necesarias: la GPU sostuvo carga real estable sin throttling ni errores numéricos.".into(),
        )
    };

    TestResult {
        kind: TestKind::GpuThroughput,
        status,
        primary_metric: metric_str,
        details: format!(
            "{device_name} ({driver_name}) · Variación {:.1}% · {} errores FP32.",
            drift_pct.abs(),
            if nan_found { ">=1" } else { "0" }
        ),
        what_was_tested: vec![
            format!("Compute Shader WGSL real en GPU {device_name} (driver {driver_name})."),
            format!(
                "Fase 1: {gflops_1:.0} GFLOPS ({d1} dispatches) vs Fase 2: {gflops_2:.0} GFLOPS ({d2} dispatches)."
            ),
            "Lectura y verificación de integridad FP32 en buffer compartido (0 NaN / Infinito)."
                .into(),
        ],
        why_verdict,
        suggested_action,
        numeric_score: Some(total_gflops),
        duration_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_stress_fails_on_timeout_zero_dispatches_and_nan() {
        let timed_out = build_gpu_stress_result("RTX", "drv", 0, 5.0, 0, 0.0, false, true, 5000);
        assert_eq!(timed_out.status, HealthStatus::Fail);
        assert!(timed_out.numeric_score.is_none());

        let zero_d = build_gpu_stress_result("RTX", "drv", 0, 2.0, 0, 2.0, false, false, 4000);
        assert_eq!(zero_d.status, HealthStatus::Fail);

        let nan_res = build_gpu_stress_result("RTX", "drv", 100, 2.0, 100, 2.0, true, false, 4000);
        assert_eq!(nan_res.status, HealthStatus::Fail);

        let throttled =
            build_gpu_stress_result("RTX", "drv", 200, 2.0, 100, 2.0, false, false, 4000);
        assert_eq!(throttled.status, HealthStatus::Warn);

        let healthy = build_gpu_stress_result("RTX", "drv", 200, 2.0, 196, 2.0, false, false, 4000);
        assert_eq!(healthy.status, HealthStatus::Pass);
        assert!(healthy.numeric_score.unwrap() > 100.0);
    }
}
