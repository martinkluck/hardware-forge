//! End-to-end integration test suite for HardwareForge workflows.
//!
//! Exercises full cross-module pipelines without mutating host OS settings:
//! 1. Profile evaluation -> plan -> snapshot -> apply -> rollback -> cancel cleanup.
//! 2. Custom profile JSON export/import round-trip and injection defense.
//! 3. Live TelemetryCollector + active benchmarks + cancellation + history deltas.
//! 4. Black-box CLI `--read-smart <path>` subprocess execution and JSON verification.
//! 5. Maintenance startup toggle + nested temporary directory cleaner.
//! 6. Updater semver + SHA256SUMS manifest verification pipeline.

use anyhow::Result;
use hardware_forge::benchmarks::history::BenchmarkHistory;
use hardware_forge::benchmarks::{
    TestKind, run_cpu_stress, run_disk_io, run_frame_pacing, run_ram_integrity,
};
use hardware_forge::cli::{DiagnosticReport, ProfileDiffReport};
use hardware_forge::hardware::smart::DiskSmartReport;
use hardware_forge::hardware::{HealthStatus, TelemetryCollector};
use hardware_forge::maintenance::{
    clean_temp_dir, list_macos_launch_agents, toggle_macos_launch_agent,
};
use hardware_forge::optimizer::Optimizer;
use hardware_forge::platform::{
    ExecutionPlan, ExecutionReport, HardwareExtras, PlannedCommand, PlatformKind, SettingChange,
    SettingKey, SystemAdapter, SystemSettingsState,
};
use hardware_forge::profiles::{
    CustomProfileSettings, ProfileKind, evaluate_profile, evaluate_profile_with_custom,
};
use hardware_forge::updater::{extract_checksum, is_newer_version, verify_sha256};
use sha2::{Digest, Sha256};
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

/// Deterministic in-memory adapter simulating both user-scoped and elevated OS changes,
/// plus optional UAC / Touch ID cancellation.
struct E2eSystemAdapter {
    state: Mutex<SystemSettingsState>,
    cancel_with_stderr: Option<String>,
}

impl E2eSystemAdapter {
    fn new(initial: SystemSettingsState) -> Self {
        Self {
            state: Mutex::new(initial),
            cancel_with_stderr: None,
        }
    }

    fn canceling(initial: SystemSettingsState, stderr: &str) -> Self {
        Self {
            state: Mutex::new(initial),
            cancel_with_stderr: Some(stderr.to_string()),
        }
    }
}

impl SystemAdapter for E2eSystemAdapter {
    fn platform(&self) -> PlatformKind {
        self.state.lock().unwrap().platform
    }

    fn read_system_state(&self) -> Result<SystemSettingsState> {
        Ok(self.state.lock().unwrap().clone())
    }

    fn read_hardware_extras(&self) -> HardwareExtras {
        HardwareExtras {
            gpu_summary: "E2E GPU".into(),
            battery_summary: "Desktop / AC".into(),
            disk_health_summary: "SMART Healthy".into(),
            ram_details: "32 GB DDR4".into(),
            link_speed_summary: "Ethernet · 1 Gbps".into(),
        }
    }

    fn build_apply_plan(&self, changes: &[SettingChange]) -> ExecutionPlan {
        let commands: Vec<PlannedCommand> = changes
            .iter()
            .map(|c| PlannedCommand {
                key: c.key,
                description: format!("{:?} -> {}", c.key, c.target_value),
                command_preview: c.target_value.clone(),
                requires_elevation: !matches!(c.key, SettingKey::GameMode),
            })
            .collect();
        let requires_elevation = commands.iter().any(|c| c.requires_elevation);
        ExecutionPlan {
            commands,
            requires_elevation,
        }
    }

    fn execute_plan(&self, plan: &ExecutionPlan) -> Result<ExecutionReport> {
        if let Some(ref err) = self.cancel_with_stderr {
            return Ok(ExecutionReport {
                applied_count: 0,
                stdout: String::new(),
                stderr: err.clone(),
                succeeded: false,
            });
        }
        let mut st = self.state.lock().unwrap();
        for cmd in &plan.commands {
            let val = cmd.command_preview.clone();
            match cmd.key {
                SettingKey::PowerMode => st.power_mode = val,
                SettingKey::AcSleepMinutes => {
                    st.ac_sleep_minutes = val.parse().unwrap_or(st.ac_sleep_minutes)
                }
                SettingKey::DnsServers => st.dns_servers = val,
                SettingKey::NetworkPowerSaving => st.network_power_saving = val,
                SettingKey::NetworkLowLatency => st.network_low_latency = val,
                SettingKey::GameMode => st.game_mode = val,
                SettingKey::ForegroundPriority => st.foreground_priority = val,
                SettingKey::UsbSelectiveSuspend => st.usb_selective_suspend = val,
                SettingKey::GpuHardwareScheduling => st.gpu_hardware_scheduling = val,
                SettingKey::MouseAcceleration => st.mouse_acceleration = val,
                SettingKey::DeliveryOptimization => st.delivery_optimization = val,
                SettingKey::BackgroundApps => st.background_apps = val,
                SettingKey::WindowsTelemetry => st.windows_telemetry = val,
                SettingKey::Hibernation => st.hibernation = val,
                SettingKey::LongPathsEnabled => st.long_paths_enabled = val,
                SettingKey::EndTaskOnTaskbar => st.end_task_on_taskbar = val,
                SettingKey::BingStartSearch => st.bing_start_search = val,
                SettingKey::MultiplaneOverlay => st.multiplane_overlay = val,
            }
        }
        Ok(ExecutionReport {
            applied_count: plan.commands.len(),
            stdout: "ok".into(),
            stderr: String::new(),
            succeeded: true,
        })
    }
}

fn baseline_state() -> SystemSettingsState {
    SystemSettingsState {
        platform: PlatformKind::Windows,
        primary_network_service: "Ethernet 2".into(),
        power_mode: "balanced".into(),
        ac_sleep_minutes: 15,
        dns_servers: "system".into(),
        network_power_saving: "enabled".into(),
        network_low_latency: "default".into(),
        game_mode: "disabled".into(),
        foreground_priority: "balanced".into(),
        usb_selective_suspend: "enabled".into(),
        gpu_hardware_scheduling: "disabled".into(),
        mouse_acceleration: "enabled".into(),
        delivery_optimization: "enabled".into(),
        background_apps: "enabled".into(),
        windows_telemetry: "enabled".into(),
        hibernation: "enabled".into(),
        long_paths_enabled: "disabled".into(),
        end_task_on_taskbar: "disabled".into(),
        bing_start_search: "enabled".into(),
        multiplane_overlay: "enabled".into(),
    }
}

#[test]
fn e2e_profile_apply_snapshot_rollback_and_cancel_cleanup() {
    let initial = baseline_state();
    let adapter = E2eSystemAdapter::new(initial.clone());
    let dir = TempDir::new().unwrap();
    let optimizer = Optimizer::with_dir(dir.path().to_path_buf());

    // 1. Evaluate Gamer profile -> apply -> verify all 16 pending settings mutated and persisted snapshot.
    let recs = evaluate_profile(ProfileKind::Gamer, &initial);
    let changes: Vec<_> = recs
        .iter()
        .filter(|r| !r.already_optimal)
        .map(|r| r.to_change(&initial.primary_network_service))
        .collect();
    assert_eq!(changes.len(), 16);

    let (snap, report) = optimizer
        .apply_changes(&adapter, ProfileKind::Gamer, &initial, &changes)
        .unwrap();
    assert!(report.succeeded);
    assert_eq!(report.applied_count, 16);

    // Verify backward compatibility with legacy v0.5.0 SystemSettingsState JSON (missing v0.6.0 fields).
    let legacy_json = r#"{
        "platform": "Windows",
        "primary_network_service": "Ethernet 2",
        "power_mode": "balanced",
        "ac_sleep_minutes": 15,
        "dns_servers": "system",
        "network_power_saving": "enabled",
        "network_low_latency": "default",
        "game_mode": "disabled",
        "foreground_priority": "balanced"
    }"#;
    let legacy: SystemSettingsState = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(legacy.mouse_acceleration, "n/a");
    assert_eq!(legacy.hibernation, "n/a");
    assert_eq!(legacy.long_paths_enabled, "n/a");

    let after = adapter.read_system_state().unwrap();
    let post_recs = evaluate_profile(ProfileKind::Gamer, &after);
    assert!(
        post_recs.iter().all(|r| r.already_optimal),
        "all Gamer recommendations should be optimal after apply"
    );

    // 2. Manual snapshot + delete workflow.
    let manual = optimizer
        .create_manual_snapshot("E2E Manual Baseline", &after)
        .unwrap();
    assert_ne!(manual.id, snap.id);
    assert_eq!(optimizer.list_snapshots().unwrap().len(), 2);
    optimizer.delete_snapshot(&manual.id).unwrap();
    assert_eq!(optimizer.list_snapshots().unwrap().len(), 1);

    // 3. Rollback exact state.
    let rb = optimizer
        .rollback_snapshot(&adapter, &snap, &after)
        .unwrap();
    assert!(rb.succeeded);
    assert_eq!(adapter.read_system_state().unwrap(), initial);

    // 4. Cancellation (Windows & macOS messages) must delete unused snapshot automatically.
    for cancel_msg in [
        "Autorización de administrador (UAC) cancelada por el usuario.",
        "execution error: User canceled. (-128)",
    ] {
        let cancel_adapter = E2eSystemAdapter::canceling(initial.clone(), cancel_msg);
        let (_, rep) = optimizer
            .apply_changes(&cancel_adapter, ProfileKind::Gamer, &initial, &changes)
            .unwrap();
        assert!(!rep.succeeded);
        assert_eq!(
            optimizer.list_snapshots().unwrap().len(),
            1,
            "canceled apply must not leave orphan snapshots for: {cancel_msg}"
        );
    }
}

#[test]
fn e2e_custom_profile_json_roundtrip_and_injection_defense() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("hardware-forge-profile.json");

    let custom = CustomProfileSettings {
        power_mode: "high_performance".into(),
        ac_sleep_minutes: 0,
        dns_servers: "1.1.1.1, 9.9.9.9".into(),
        ..Default::default()
    };
    fs::write(&path, serde_json::to_string_pretty(&custom).unwrap()).unwrap();

    let loaded: CustomProfileSettings =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    loaded.validate().expect("valid exported profile");

    let recs = evaluate_profile_with_custom(ProfileKind::Custom, &loaded, &baseline_state());
    let dns = recs
        .iter()
        .find(|r| r.key == SettingKey::DnsServers)
        .unwrap();
    assert_eq!(dns.recommended_value, "1.1.1.1, 9.9.9.9");
    assert!(!dns.already_optimal);

    // Tampered JSON containing shell / PowerShell command injection must be rejected.
    let evil_json = r#"{
        "power_mode": "high_performance",
        "ac_sleep_minutes": 0,
        "dns_servers": "1.1.1.1'); Start-Process calc; #",
        "network_power_saving": "disabled",
        "network_low_latency": "optimized",
        "game_mode": "enabled",
        "foreground_priority": "foreground"
    }"#;
    let evil: CustomProfileSettings = serde_json::from_str(evil_json).unwrap();
    assert!(evil.validate().is_err());
}

#[test]
fn e2e_telemetry_benchmarks_cancellation_and_history_persistence() {
    // 1. Live telemetry snapshot populates core system metrics.
    let mut collector = TelemetryCollector::new(HardwareExtras::default());
    let hw = collector.sample();
    assert!(hw.logical_cores >= 1);
    assert!(hw.ram_total_gb > 0.0);
    assert!(hw.health_score <= 100);

    // 2. Run fast real benchmarks (CPU, RAM, Disk, Frame Pacing) and record history.
    let cancel = Arc::new(AtomicBool::new(false));
    let cpu = run_cpu_stress(Duration::from_millis(300), &cancel, &|_, _| {});
    let ram = run_ram_integrity(8, &cancel, &|_, _| {});
    let disk = run_disk_io(4, &cancel, &|_, _| {});
    let pacing = run_frame_pacing(&cancel, &|_, _| {});

    assert_ne!(cpu.status, HealthStatus::Fail);
    assert_ne!(ram.status, HealthStatus::Fail);
    assert_ne!(disk.status, HealthStatus::Fail);
    assert_ne!(pacing.status, HealthStatus::Fail);

    // 3. Cancellation flag aborts CPU stress cleanly with Warn status.
    let pre_cancel = Arc::new(AtomicBool::new(true));
    let cancelled = run_cpu_stress(Duration::from_secs(5), &pre_cancel, &|_, _| {});
    assert_eq!(cancelled.status, HealthStatus::Warn);
    assert_eq!(cancelled.primary_metric, "Cancelado");
    assert!(pre_cancel.load(Ordering::Relaxed));

    // 4. Persist benchmark history and verify reload + before/after delta.
    let dir = TempDir::new().unwrap();
    let hist_path = dir.path().join("benchmark-history.json");
    let mut history = BenchmarkHistory::default();
    for res in [&cpu, &ram, &disk, &pacing] {
        history.record(res);
    }
    history.save_to(&hist_path).unwrap();

    let reloaded = BenchmarkHistory::load_from(&hist_path);
    assert_eq!(reloaded.entries.len(), 4);
    assert_eq!(reloaded.recent_for_kind(TestKind::CpuStress, 5).len(), 1);
    let (delta, improved) =
        BenchmarkHistory::format_delta(TestKind::CpuStress, 500.0, 600.0).unwrap();
    assert!(improved);
    assert!(delta.contains("+20.0%"));
}

#[test]
fn e2e_smart_cli_subprocess_produces_valid_json() {
    let dir = TempDir::new().unwrap();
    let out_json = dir.path().join("smart-e2e.json");
    let bin = env!("CARGO_BIN_EXE_hardware-forge");

    let output = Command::new(bin)
        .args(["--read-smart", &out_json.to_string_lossy()])
        .output()
        .expect("spawn hardware-forge --read-smart");

    assert!(
        output.status.success(),
        "--read-smart failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let raw = fs::read_to_string(&out_json).expect("smart json output exists");
    let disks: Vec<DiskSmartReport> =
        serde_json::from_str(&raw).expect("valid DiskSmartReport JSON array");
    for d in &disks {
        assert!(!d.model.trim().is_empty());
    }
}

#[test]
fn e2e_maintenance_startup_toggle_and_temp_cleaner() {
    let dir = TempDir::new().unwrap();
    let enabled = dir.path().join("LaunchAgents");
    let disabled = dir.path().join("LaunchAgents.disabled");
    fs::create_dir_all(&enabled).unwrap();
    fs::write(enabled.join("com.e2e.demo.plist"), "<plist/>").unwrap();

    let items = list_macos_launch_agents(&enabled, &disabled);
    assert_eq!(items.len(), 1);
    assert!(items[0].enabled);

    toggle_macos_launch_agent("com.e2e.demo.plist", false, &enabled, &disabled).unwrap();
    let items = list_macos_launch_agents(&enabled, &disabled);
    assert!(!items[0].enabled);

    toggle_macos_launch_agent("com.e2e.demo.plist", true, &enabled, &disabled).unwrap();
    let items = list_macos_launch_agents(&enabled, &disabled);
    assert!(items[0].enabled);

    let cache_dir = dir.path().join("cache");
    fs::create_dir_all(cache_dir.join("nested")).unwrap();
    fs::write(cache_dir.join("top.tmp"), vec![0xAAu8; 4096]).unwrap();
    fs::write(cache_dir.join("nested/sub.tmp"), vec![0xBBu8; 2048]).unwrap();

    let clean = clean_temp_dir(&cache_dir).unwrap();
    assert_eq!(clean.removed_files, 2);
    assert_eq!(clean.freed_bytes, 6144);
}

#[test]
fn e2e_updater_semver_and_checksum_pipeline() {
    let payload = b"hardware-forge-v0.5.1-release-binary";
    let digest = hex::encode(Sha256::digest(payload));
    let manifest =
        format!("\n# HardwareForge SHA256SUMS\n\n{digest}  hardware-forge-windows-x86_64.exe\n");

    assert!(is_newer_version("0.5.0", "v0.5.1").unwrap());
    let expected = extract_checksum(&manifest, "hardware-forge-windows-x86_64.exe").unwrap();
    verify_sha256(payload, &expected).unwrap();
    assert!(verify_sha256(b"corrupted-bytes", &expected).is_err());
}

#[test]
fn e2e_cli_help_version_and_usage_errors() {
    let bin = env!("CARGO_BIN_EXE_hardware-forge");

    let help = Command::new(bin)
        .arg("--help")
        .output()
        .expect("spawn hardware-forge --help");
    assert!(
        help.status.success(),
        "--help failed: {}",
        String::from_utf8_lossy(&help.stderr)
    );
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("HardwareForge"));
    assert!(stdout.contains("--diagnose"));
    assert!(stdout.contains("--export-report"));
    assert!(stdout.contains("--profile-diff"));

    let ver = Command::new(bin)
        .arg("--version")
        .output()
        .expect("spawn hardware-forge --version");
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).contains("HardwareForge"));

    let bad_profile = Command::new(bin)
        .args(["--profile-diff", "not-a-profile"])
        .output()
        .expect("spawn hardware-forge --profile-diff invalid");
    assert_eq!(bad_profile.status.code(), Some(2));
    assert!(!bad_profile.stderr.is_empty());

    let missing_arg = Command::new(bin)
        .arg("--export-report")
        .output()
        .expect("spawn hardware-forge --export-report without path");
    assert_eq!(missing_arg.status.code(), Some(2));
    assert!(!missing_arg.stderr.is_empty());
}

#[test]
fn e2e_cli_profile_diff_json_and_human() {
    let bin = env!("CARGO_BIN_EXE_hardware-forge");

    let json_out = Command::new(bin)
        .args(["--profile-diff", "developer", "--json"])
        .output()
        .expect("spawn hardware-forge --profile-diff developer --json");
    assert!(
        json_out.status.success(),
        "--profile-diff --json failed: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let diff: ProfileDiffReport =
        serde_json::from_slice(&json_out.stdout).expect("valid ProfileDiffReport JSON on stdout");
    assert_eq!(diff.profile, ProfileKind::Developer);
    assert_eq!(diff.profile_slug, "developer");
    assert!(diff.total_settings > 0);
    assert_eq!(diff.pending_count + diff.optimal_count, diff.total_settings);
    assert_eq!(diff.pending.len(), diff.pending_count);
    assert_eq!(diff.optimal.len(), diff.optimal_count);

    let human_out = Command::new(bin)
        .args(["--profile-diff", "developer"])
        .output()
        .expect("spawn hardware-forge --profile-diff developer");
    assert!(
        human_out.status.success(),
        "--profile-diff human failed: {}",
        String::from_utf8_lossy(&human_out.stderr)
    );
    assert!(String::from_utf8_lossy(&human_out.stdout).contains("developer"));
}

#[test]
fn e2e_cli_export_report_markdown_and_html() {
    let dir = TempDir::new().unwrap();
    let md_path = dir.path().join("report.md");
    let html_path = dir.path().join("report.html");
    let bin = env!("CARGO_BIN_EXE_hardware-forge");

    let md_out = Command::new(bin)
        .args(["--export-report", &md_path.to_string_lossy()])
        .output()
        .expect("spawn hardware-forge --export-report report.md");
    assert!(
        md_out.status.success(),
        "--export-report md failed: {}",
        String::from_utf8_lossy(&md_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&md_out.stdout)
            .trim()
            .ends_with("report.md")
    );
    let md_body = fs::read_to_string(&md_path).expect("markdown report file exists");
    assert!(md_body.starts_with("# "));
    assert!(md_body.contains("Health Score"));

    let html_out = Command::new(bin)
        .args(["--export-report", &html_path.to_string_lossy()])
        .output()
        .expect("spawn hardware-forge --export-report report.html");
    assert!(
        html_out.status.success(),
        "--export-report html failed: {}",
        String::from_utf8_lossy(&html_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&html_out.stdout)
            .trim()
            .ends_with("report.html")
    );
    let html_body = fs::read_to_string(&html_path).expect("html report file exists");
    assert!(html_body.contains("<!DOCTYPE html>"));
    assert!(html_body.contains("Health Score"));
}

#[test]
fn e2e_cli_diagnose_json_returns_valid_report() {
    let bin = env!("CARGO_BIN_EXE_hardware-forge");

    let out = Command::new(bin)
        .args(["--diagnose", "--json"])
        .output()
        .expect("spawn hardware-forge --diagnose --json");
    assert!(
        out.status.success(),
        "--diagnose --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: DiagnosticReport =
        serde_json::from_slice(&out.stdout).expect("valid DiagnosticReport JSON on stdout");
    assert!(!report.version.is_empty());
    assert!(report.hardware.logical_cores >= 1);
    assert!(report.hardware.ram_total_gb > 0.0);
    assert_eq!(report.benchmarks.len(), 3);
    assert!(
        report
            .benchmarks
            .iter()
            .any(|b| b.kind == TestKind::CpuStress)
    );
    assert!(
        report
            .benchmarks
            .iter()
            .any(|b| b.kind == TestKind::RamIntegrity)
    );
    assert!(
        report
            .benchmarks
            .iter()
            .any(|b| b.kind == TestKind::FramePacing)
    );
}
