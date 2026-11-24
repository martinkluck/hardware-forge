//! GPUI application root and operational views for HardwareForge.
//!
//! Organizes the interface into a fixed left navigation rail (with our bespoke
//! embedded emblem) and five focused workspaces:
//! 1. **Telemetría**: live hardware status, oscilloscope strips, and inventory.
//! 2. **Tests de Hardware**: active stress & integrity diagnostics with live
//!    progress, cancellation, and Markdown report export.
//! 3. **Perfiles**: 2x2 grid (*Oficina Liviano*, *Oficina Pesado*, *Desarrollador*,
//!    *Gamer*) + non-clipping diff table + exact command preview.
//! 4. **Snapshots**: automatic pre-apply backups with 1-click rollback.
//! 5. **Actualizaciones**: private GitHub Releases updater with SHA-256 verification.
//!
//! All OS inspection, optimization apply, rollback, benchmark, and HTTP work runs
//! strictly on background threads so the GPUI render loop never stalls.

pub mod components;
pub mod theme;

use crate::benchmarks::dns::{self, DnsProviderResult};
use crate::benchmarks::heavy::{self, HeavyBenchmarkReport, HeavyProgress};
use crate::benchmarks::history::{BenchmarkHistory, HistoryEntry};
use crate::benchmarks::peripherals::{self, AudioChannel, MousePollingTracker};
use crate::benchmarks::{self, StressMode, TestKind, TestProgress, TestResult};
use crate::config::AppConfig;
use crate::hardware::smart::{self, DiskSmartReport};
use crate::hardware::{self, HardwareSnapshot, HealthStatus, SensorBackend, TelemetryCollector};
use crate::maintenance::{self, StartupItem, TempCacheTarget};
use crate::optimizer::{ConfigSnapshot, Optimizer};
use crate::platform::{self, ExecutionPlan, SettingKey, SystemAdapter, SystemSettingsState};
use crate::profiles::{self, CustomProfileSettings, ProfileKind, Recommendation};
use crate::updater::{self, CURRENT_VERSION, UpdateCheckOutcome, UpdateInfo};
use gpui::{
    App, Context, FocusHandle, FontWeight, Image, ImageFormat, IntoElement, KeyBinding,
    KeyDownEvent, Menu, MenuItem, MouseMoveEvent, SharedString, Window, actions, div, img,
    prelude::*, px, rgb,
};

actions!(hardware_forge, [Quit]);
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Embedded 64x64 HardwareForge emblem PNG rendered in the sidebar header.
const LOGO_PNG_BYTES: &[u8] = include_bytes!("../../assets/icon-64.png");

/// Active navigation view in the left rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Dashboard,
    DiskHealth,
    Tests,
    Profiles,
    Maintenance,
    Snapshots,
    Settings,
}

impl ActiveTab {
    const ALL: [ActiveTab; 7] = [
        Self::Dashboard,
        Self::DiskHealth,
        Self::Tests,
        Self::Profiles,
        Self::Maintenance,
        Self::Snapshots,
        Self::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Telemetría",
            Self::DiskHealth => "Salud de Discos",
            Self::Tests => "Tests de Hardware",
            Self::Profiles => "Perfiles y Optimización",
            Self::Maintenance => "Mantenimiento",
            Self::Snapshots => "Snapshots y Rollback",
            Self::Settings => "Actualizaciones",
        }
    }
}

/// Sort criterion for the Top Processes bottleneck panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessSort {
    Ram,
    Cpu,
}

/// Optional expanded drill-down view opened by clicking CPU, RAM, or GPU cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TelemetryDetail {
    Cpu,
    Ram,
    Gpu,
}

/// Shared state bridged between background worker threads and the GPUI main view.
#[derive(Clone, Default)]
struct AsyncBridge {
    latest_hardware: Option<HardwareSnapshot>,
    system_state: Option<SystemSettingsState>,
    system_loading: bool,
    applying_changes: bool,
    snapshots: Vec<ConfigSnapshot>,
    smart_disks: Vec<DiskSmartReport>,
    smart_loading: bool,
    test_results: HashMap<TestKind, TestResult>,
    previous_scores: HashMap<TestKind, HistoryEntry>,
    benchmark_history: BenchmarkHistory,
    active_progress: Option<TestProgress>,
    suite_running: bool,
    heavy_progress: Option<HeavyProgress>,
    heavy_report: Option<HeavyBenchmarkReport>,
    dns_results: Vec<DnsProviderResult>,
    dns_running: bool,
    startup_items: Vec<StartupItem>,
    temp_caches: Vec<TempCacheTarget>,
    maintenance_loading: bool,
    update_status: Option<String>,
    available_update: Option<UpdateInfo>,
    updater_busy: bool,
    update_installed: bool,
    installed_sensor_app: Option<(SensorBackend, std::path::PathBuf)>,
    sensor_backend_busy: bool,
    banner_message: Option<(String, bool)>, // (text, is_error)
}

/// Root GPUI view entity for HardwareForge.
pub struct HardwareForgeApp {
    active_tab: ActiveTab,
    telemetry_detail: Option<TelemetryDetail>,
    dismissed_sensor_prompt: bool,
    selected_disk_idx: usize,
    process_sort: ProcessSort,
    confirm_kill_pid: Option<u32>,
    stress_mode: StressMode,
    mouse_tracker: MousePollingTracker,
    last_keys: Vec<String>,
    dead_pixel_stage: Option<usize>,
    focus_handle: FocusHandle,
    adapter: Arc<dyn SystemAdapter>,
    optimizer: Arc<Optimizer>,
    config: AppConfig,
    logo_image: Arc<Image>,
    selected_keys: HashSet<SettingKey>,
    expanded_tests: HashSet<TestKind>,
    selection_initialized: bool,
    bridge: Arc<Mutex<AsyncBridge>>,
    cancel_flag: Arc<AtomicBool>,
}

impl HardwareForgeApp {
    /// Initializes HardwareForge without blocking the UI thread and spawns
    /// background workers for telemetry, OS state inspection, and update checks.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let adapter: Arc<dyn SystemAdapter> = Arc::from(platform::native_adapter());
        let optimizer = Arc::new(Optimizer::default_store());
        let config = AppConfig::load();
        let logo_image = Arc::new(Image::from_bytes(ImageFormat::Png, LOGO_PNG_BYTES.to_vec()));

        let initial_snapshots = optimizer.list_snapshots().unwrap_or_default();
        let initial_history = BenchmarkHistory::load();
        let installed_sensor_app = hardware::detect_installed_sensor_app();
        let bridge = Arc::new(Mutex::new(AsyncBridge {
            system_loading: true,
            snapshots: initial_snapshots,
            previous_scores: initial_history.latest_by_kind(),
            benchmark_history: initial_history,
            installed_sensor_app,
            ..Default::default()
        }));

        // 1. Background OS settings read (never blocks window startup on Windows/macOS).
        spawn_system_state_refresh(
            Arc::clone(&adapter),
            Arc::clone(&optimizer),
            Arc::clone(&bridge),
        );

        // 2. Dedicated 1 Hz hardware telemetry thread.
        let tel_bridge = Arc::clone(&bridge);
        let tel_adapter = Arc::clone(&adapter);
        thread::spawn(move || {
            let extras = tel_adapter.read_hardware_extras();
            let mut collector = TelemetryCollector::new(extras);
            loop {
                let snap = collector.sample();
                if let Ok(mut guard) = tel_bridge.lock() {
                    guard.latest_hardware = Some(snap);
                }
                thread::sleep(Duration::from_secs(1));
            }
        });

        // 3. Silent startup update check when enabled and token is available.
        if config.auto_check_updates {
            let token = config.effective_update_token();
            let upd_bridge = Arc::clone(&bridge);
            thread::spawn(move || {
                if let Ok(UpdateCheckOutcome::UpdateAvailable(info)) =
                    updater::check_for_updates(token.as_deref())
                    && let Ok(mut guard) = upd_bridge.lock()
                {
                    guard.update_status = Some(format!(
                        "Nueva versión disponible: v{}",
                        info.latest_version
                    ));
                    guard.available_update = Some(info);
                }
            });
        }

        // 4. Adaptive UI refresh loop (150ms when tests/ops are active, 500ms at rest).
        let tick_bridge = Arc::clone(&bridge);
        cx.spawn(async move |this, cx| {
            loop {
                let fast = tick_bridge
                    .lock()
                    .map(|g| {
                        g.active_progress.is_some()
                            || g.heavy_progress.is_some()
                            || g.dns_running
                            || g.system_loading
                            || g.applying_changes
                            || g.smart_loading
                            || g.sensor_backend_busy
                    })
                    .unwrap_or(false);
                let interval = if fast {
                    Duration::from_millis(150)
                } else {
                    Duration::from_millis(500)
                };
                cx.background_executor().timer(interval).await;
                let updated = this.update(cx, |view, cx| {
                    view.sync_initial_selection();
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            active_tab: ActiveTab::Dashboard,
            telemetry_detail: None,
            dismissed_sensor_prompt: false,
            selected_disk_idx: 0,
            process_sort: ProcessSort::Ram,
            confirm_kill_pid: None,
            stress_mode: StressMode::Quick,
            mouse_tracker: MousePollingTracker::default(),
            last_keys: Vec::new(),
            dead_pixel_stage: None,
            focus_handle: cx.focus_handle(),
            adapter,
            optimizer,
            config,
            logo_image,
            selected_keys: HashSet::new(),
            expanded_tests: HashSet::new(),
            selection_initialized: false,
            bridge,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Automatically selects non-optimal recommendations once the first OS state arrives.
    fn sync_initial_selection(&mut self) {
        if self.selection_initialized {
            return;
        }
        let state = self.bridge.lock().ok().and_then(|g| g.system_state.clone());
        if let Some(state) = state {
            let recs = profiles::evaluate_profile_with_custom(
                self.config.active_profile,
                &self.config.custom_profile,
                &state,
            );
            self.selected_keys = recs
                .iter()
                .filter(|r| !r.already_optimal)
                .map(|r| r.key)
                .collect();
            self.selection_initialized = true;
        }
    }

    fn select_profile(&mut self, profile: ProfileKind, cx: &mut Context<Self>) {
        self.config.active_profile = profile;
        let _ = self.config.save();
        if let Some(state) = self.bridge.lock().ok().and_then(|g| g.system_state.clone()) {
            let recs = profiles::evaluate_profile_with_custom(
                profile,
                &self.config.custom_profile,
                &state,
            );
            self.selected_keys = recs
                .iter()
                .filter(|r| !r.already_optimal)
                .map(|r| r.key)
                .collect();
            self.selection_initialized = true;
        }
        cx.notify();
    }

    fn request_system_refresh(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut guard) = self.bridge.lock() {
            if guard.system_loading {
                return;
            }
            guard.system_loading = true;
        }
        spawn_system_state_refresh(
            Arc::clone(&self.adapter),
            Arc::clone(&self.optimizer),
            Arc::clone(&self.bridge),
        );
        cx.notify();
    }

    fn toggle_recommendation(&mut self, key: SettingKey, cx: &mut Context<Self>) {
        if !self.selected_keys.remove(&key) {
            self.selected_keys.insert(key);
        }
        cx.notify();
    }

    fn evaluate_current(&self, state: &Option<SystemSettingsState>) -> Vec<Recommendation> {
        state
            .as_ref()
            .map(|s| {
                profiles::evaluate_profile_with_custom(
                    self.config.active_profile,
                    &self.config.custom_profile,
                    s,
                )
            })
            .unwrap_or_default()
    }

    fn build_plan_for(
        &self,
        state: &Option<SystemSettingsState>,
        recs: &[Recommendation],
    ) -> ExecutionPlan {
        let Some(state) = state else {
            return ExecutionPlan {
                commands: Vec::new(),
                requires_elevation: false,
            };
        };
        let changes: Vec<_> = recs
            .iter()
            .filter(|r| !r.already_optimal && self.selected_keys.contains(&r.key))
            .map(|r| r.to_change(&state.primary_network_service))
            .collect();
        self.optimizer.preview_plan(self.adapter.as_ref(), &changes)
    }

    fn apply_selected(&mut self, cx: &mut Context<Self>) {
        let state = self.bridge.lock().ok().and_then(|g| g.system_state.clone());
        let Some(state) = state else {
            return;
        };
        let recs = profiles::evaluate_profile_with_custom(
            self.config.active_profile,
            &self.config.custom_profile,
            &state,
        );
        let changes: Vec<_> = recs
            .iter()
            .filter(|r| !r.already_optimal && self.selected_keys.contains(&r.key))
            .map(|r| r.to_change(&state.primary_network_service))
            .collect();
        if changes.is_empty() {
            return;
        }

        if let Ok(mut guard) = self.bridge.lock() {
            if guard.applying_changes {
                return;
            }
            guard.applying_changes = true;
            guard.banner_message = Some((
                "Aplicando optimizaciones y guardando backup (aceptá el diálogo de permisos si aparece)...".into(),
                false,
            ));
        }

        let adapter = Arc::clone(&self.adapter);
        let optimizer = Arc::clone(&self.optimizer);
        let bridge = Arc::clone(&self.bridge);
        let profile = self.config.active_profile;

        thread::spawn(move || {
            let outcome = optimizer.apply_changes(adapter.as_ref(), profile, &state, &changes);
            let refreshed = adapter.read_system_state().ok();
            let snaps = optimizer.list_snapshots().unwrap_or_default();

            if let Ok(mut guard) = bridge.lock() {
                guard.applying_changes = false;
                if let Some(new_state) = refreshed {
                    guard.system_state = Some(new_state);
                }
                guard.snapshots = snaps;
                match outcome {
                    Ok((snap, report)) => {
                        if report.succeeded {
                            guard.banner_message = Some((
                                format!(
                                    "Se aplicaron {} optimizaciones. Backup guardado: {}",
                                    report.applied_count, snap.id
                                ),
                                false,
                            ));
                        } else {
                            guard.banner_message = Some((
                                format!(
                                    "La aplicación fue cancelada o devolvió error: {}",
                                    report.stderr.trim()
                                ),
                                true,
                            ));
                        }
                    }
                    Err(err) => {
                        guard.banner_message =
                            Some((format!("Error aplicando cambios: {err}"), true));
                    }
                }
            }
        });
        cx.notify();
    }

    fn rollback_snapshot(&mut self, snapshot: ConfigSnapshot, cx: &mut Context<Self>) {
        let current = self.bridge.lock().ok().and_then(|g| g.system_state.clone());
        let Some(current) = current else {
            return;
        };

        if let Ok(mut guard) = self.bridge.lock() {
            if guard.applying_changes {
                return;
            }
            guard.applying_changes = true;
            guard.banner_message =
                Some((format!("Revirtiendo snapshot {}...", snapshot.id), false));
        }

        let adapter = Arc::clone(&self.adapter);
        let optimizer = Arc::clone(&self.optimizer);
        let bridge = Arc::clone(&self.bridge);

        thread::spawn(move || {
            let outcome = optimizer.rollback_snapshot(adapter.as_ref(), &snapshot, &current);
            let refreshed = adapter.read_system_state().ok();

            if let Ok(mut guard) = bridge.lock() {
                guard.applying_changes = false;
                if let Some(new_state) = refreshed {
                    guard.system_state = Some(new_state);
                }
                match outcome {
                    Ok(report) => {
                        if report.succeeded {
                            guard.banner_message = Some((
                                format!("Snapshot {} restaurado correctamente.", snapshot.id),
                                false,
                            ));
                        } else {
                            guard.banner_message = Some((
                                format!("Error al revertir snapshot: {}", report.stderr.trim()),
                                true,
                            ));
                        }
                    }
                    Err(err) => {
                        guard.banner_message = Some((format!("Error en rollback: {err}"), true));
                    }
                }
            }
        });
        cx.notify();
    }

    fn start_single_test(&mut self, kind: TestKind, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let cancel = Arc::clone(&self.cancel_flag);
        let mode = self.stress_mode;
        cancel.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = bridge.lock() {
            if guard.active_progress.is_some() {
                return;
            }
            snapshot_prev_score(&mut guard, kind);
            guard.active_progress = Some(TestProgress {
                kind,
                percent: 2,
                stage: "Iniciando prueba...".into(),
            });
        }
        thread::spawn(move || {
            let prog_bridge = Arc::clone(&bridge);
            let result = benchmarks::run_test(kind, mode, &cancel, move |pct, stage| {
                if let Ok(mut guard) = prog_bridge.lock() {
                    guard.active_progress = Some(TestProgress {
                        kind,
                        percent: pct,
                        stage: stage.to_string(),
                    });
                }
            });
            persist_benchmark_result(&result);
            if let Ok(mut guard) = bridge.lock() {
                guard.benchmark_history.record(&result);
                guard.test_results.insert(kind, result);
                guard.active_progress = None;
            }
        });
        cx.notify();
    }

    fn start_full_suite(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let cancel = Arc::clone(&self.cancel_flag);
        let mode = self.stress_mode;
        cancel.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = bridge.lock() {
            if guard.active_progress.is_some() || guard.suite_running {
                return;
            }
            guard.suite_running = true;
        }
        thread::spawn(move || {
            for kind in TestKind::ALL {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(mut guard) = bridge.lock() {
                    snapshot_prev_score(&mut guard, kind);
                    guard.active_progress = Some(TestProgress {
                        kind,
                        percent: 2,
                        stage: "Preparando...".into(),
                    });
                }
                let prog_bridge = Arc::clone(&bridge);
                let result = benchmarks::run_test(kind, mode, &cancel, move |pct, stage| {
                    if let Ok(mut guard) = prog_bridge.lock() {
                        guard.active_progress = Some(TestProgress {
                            kind,
                            percent: pct,
                            stage: stage.to_string(),
                        });
                    }
                });
                persist_benchmark_result(&result);
                if let Ok(mut guard) = bridge.lock() {
                    guard.benchmark_history.record(&result);
                    guard.test_results.insert(kind, result);
                }
            }
            if let Ok(mut guard) = bridge.lock() {
                guard.active_progress = None;
                guard.suite_running = false;
            }
        });
        cx.notify();
    }

    fn install_sensor_backend(&mut self, backend: SensorBackend, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        if let Ok(mut guard) = bridge.lock() {
            if guard.sensor_backend_busy {
                return;
            }
            guard.sensor_backend_busy = true;
            guard.banner_message = Some((
                format!(
                    "Instalando {} con winget (puede tardar unos segundos y pedir confirmación UAC)...",
                    backend.label()
                ),
                false,
            ));
        }
        thread::spawn(move || {
            let res = hardware::install_and_launch_sensor_backend(backend);
            let detected = hardware::detect_installed_sensor_app();
            if let Ok(mut guard) = bridge.lock() {
                guard.sensor_backend_busy = false;
                guard.installed_sensor_app = detected;
                match res {
                    Ok(msg) => guard.banner_message = Some((msg, false)),
                    Err(err) => guard.banner_message = Some((format!("{err}"), true)),
                }
            }
        });
        cx.notify();
    }

    fn launch_installed_sensor(
        &mut self,
        path: std::path::PathBuf,
        label: &'static str,
        cx: &mut Context<Self>,
    ) {
        let bridge = Arc::clone(&self.bridge);
        if let Ok(mut guard) = bridge.lock() {
            if guard.sensor_backend_busy {
                return;
            }
            guard.sensor_backend_busy = true;
            guard.banner_message = Some((
                format!("Iniciando {label} (aceptá UAC para cargar el sensor de CPU)..."),
                false,
            ));
        }
        thread::spawn(move || {
            let res = hardware::launch_sensor_app(&path);
            if let Ok(mut guard) = bridge.lock() {
                guard.sensor_backend_busy = false;
                match res {
                    Ok(()) => {
                        guard.banner_message = Some((
                            format!(
                                "{label} iniciado. HardwareForge leerá la temperatura de CPU en unos segundos."
                            ),
                            false,
                        ));
                    }
                    Err(err) => guard.banner_message = Some((format!("{err}"), true)),
                }
            }
        });
        cx.notify();
    }

    fn refresh_smart_disks(&mut self, elevated: bool, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        if let Ok(mut guard) = bridge.lock() {
            if guard.smart_loading {
                return;
            }
            guard.smart_loading = true;
            if elevated {
                guard.banner_message = Some((
                    "Solicitando acceso de administrador (UAC) para leer registros SMART / NVMe reales...".into(),
                    false,
                ));
            }
        }
        thread::spawn(move || {
            let outcome = if elevated {
                smart::scan_disks_smart_elevated()
            } else {
                Ok(smart::scan_disks_smart())
            };
            if let Ok(mut guard) = bridge.lock() {
                guard.smart_loading = false;
                match outcome {
                    Ok(disks) => {
                        let deep_count = disks.iter().filter(|d| d.deep_smart_read).count();
                        if elevated {
                            guard.banner_message = Some((
                                format!(
                                    "Lectura SMART completada: {} discos escaneados ({deep_count} con telemetría SMART/NVMe completa).",
                                    disks.len()
                                ),
                                false,
                            ));
                        }
                        guard.smart_disks = disks;
                    }
                    Err(err) => {
                        guard.banner_message = Some((format!("{err}"), true));
                    }
                }
            }
        });
        cx.notify();
    }

    fn refresh_maintenance(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        if let Ok(mut guard) = bridge.lock() {
            if guard.maintenance_loading {
                return;
            }
            guard.maintenance_loading = true;
        }
        thread::spawn(move || {
            let items = maintenance::list_startup_items();
            let caches = maintenance::scan_temp_caches();
            if let Ok(mut guard) = bridge.lock() {
                guard.startup_items = items;
                guard.temp_caches = caches;
                guard.maintenance_loading = false;
            }
        });
        cx.notify();
    }

    fn toggle_startup_item(&mut self, id: String, enable: bool, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        thread::spawn(move || {
            let res = maintenance::set_startup_item_enabled(&id, enable);
            let items = maintenance::list_startup_items();
            if let Ok(mut guard) = bridge.lock() {
                guard.startup_items = items;
                match res {
                    Ok(()) => {
                        guard.banner_message = Some((
                            format!(
                                "Elemento de inicio '{}' {}.",
                                id,
                                if enable { "activado" } else { "desactivado" }
                            ),
                            false,
                        ));
                    }
                    Err(err) => {
                        guard.banner_message =
                            Some((format!("Error actualizando inicio: {err}"), true));
                    }
                }
            }
        });
        cx.notify();
    }

    fn clean_temp_target(
        &mut self,
        path: std::path::PathBuf,
        label: String,
        cx: &mut Context<Self>,
    ) {
        let bridge = Arc::clone(&self.bridge);
        thread::spawn(move || {
            let res = maintenance::clean_temp_dir(&path);
            let caches = maintenance::scan_temp_caches();
            if let Ok(mut guard) = bridge.lock() {
                guard.temp_caches = caches;
                match res {
                    Ok(rep) => {
                        let mb = rep.freed_bytes as f64 / (1024.0 * 1024.0);
                        guard.banner_message = Some((
                            format!(
                                "Limpieza completada en '{}': {:.1} MB liberados ({} archivos; {} en uso omitidos).",
                                label, mb, rep.removed_files, rep.skipped_locked
                            ),
                            false,
                        ));
                    }
                    Err(err) => {
                        guard.banner_message =
                            Some((format!("Error limpiando temporales: {err}"), true));
                    }
                }
            }
        });
        cx.notify();
    }

    fn cancel_tests(&mut self, cx: &mut Context<Self>) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.bridge.lock() {
            if let Some(prog) = &mut guard.active_progress {
                prog.stage = "Cancelando...".into();
            }
            if let Some(hp) = &mut guard.heavy_progress {
                hp.stage_label = "Cancelando Suite Pesada...".into();
            }
        }
        cx.notify();
    }

    fn toggle_test_detail(&mut self, kind: TestKind, cx: &mut Context<Self>) {
        if !self.expanded_tests.remove(&kind) {
            self.expanded_tests.insert(kind);
        }
        cx.notify();
    }

    fn create_manual_snapshot(&mut self, cx: &mut Context<Self>) {
        let state = self.bridge.lock().ok().and_then(|g| g.system_state.clone());
        let Some(state) = state else {
            if let Ok(mut guard) = self.bridge.lock() {
                guard.banner_message = Some((
                    "Esperá un segundo a que termine de leer el estado del sistema.".into(),
                    true,
                ));
            }
            cx.notify();
            return;
        };

        let label = format!("Manual ({})", self.config.active_profile.title());
        match self.optimizer.create_manual_snapshot(&label, &state) {
            Ok(snap) => {
                let snaps = self.optimizer.list_snapshots().unwrap_or_default();
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.snapshots = snaps;
                    guard.banner_message =
                        Some((format!("Snapshot manual guardado: {}", snap.id), false));
                }
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((format!("Error creando snapshot: {err}"), true));
                }
            }
        }
        cx.notify();
    }

    fn delete_snapshot(&mut self, id: String, cx: &mut Context<Self>) {
        match self.optimizer.delete_snapshot(&id) {
            Ok(()) => {
                let snaps = self.optimizer.list_snapshots().unwrap_or_default();
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.snapshots = snaps;
                    guard.banner_message = Some((format!("Snapshot {id} eliminado."), false));
                }
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message =
                        Some((format!("Error eliminando snapshot: {err}"), true));
                }
            }
        }
        cx.notify();
    }

    fn open_snapshots_folder(&mut self) {
        let dir = self.optimizer.snapshots_dir().to_path_buf();
        let _ = std::fs::create_dir_all(&dir);
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open").arg(&dir).spawn();
        }
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("explorer").arg(&dir).spawn();
        }
    }

    fn cycle_custom_setting(&mut self, key: SettingKey, cx: &mut Context<Self>) {
        self.config.custom_profile.cycle_setting(key);
        let _ = self.config.save();
        self.selected_keys.insert(key);
        cx.notify();
    }

    fn export_custom_profile(&mut self, cx: &mut Context<Self>) {
        let base = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .unwrap_or_else(std::env::temp_dir);
        let path = base.join("hardware-forge-profile.json");
        let res = serde_json::to_string_pretty(&self.config.custom_profile)
            .map_err(anyhow::Error::from)
            .and_then(|json| std::fs::write(&path, json).map_err(anyhow::Error::from));
        if let Ok(mut guard) = self.bridge.lock() {
            match res {
                Ok(()) => {
                    guard.banner_message = Some((
                        format!("Perfil personalizado exportado en: {}", path.display()),
                        false,
                    ));
                }
                Err(err) => {
                    guard.banner_message = Some((format!("Error exportando perfil: {err}"), true));
                }
            }
        }
        cx.notify();
    }

    fn import_custom_profile(&mut self, cx: &mut Context<Self>) {
        let base = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .unwrap_or_else(std::env::temp_dir);
        let path = base.join("hardware-forge-profile.json");
        let res = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|raw| {
                serde_json::from_str::<CustomProfileSettings>(&raw).map_err(anyhow::Error::from)
            });
        match res {
            Ok(imported) => {
                self.config.custom_profile = imported;
                self.select_profile(ProfileKind::Custom, cx);
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message =
                        Some((format!("Perfil importado desde {}", path.display()), false));
                }
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((
                        format!("No se pudo importar '{}': {err}", path.display()),
                        true,
                    ));
                }
            }
        }
        cx.notify();
    }

    fn start_heavy_suite(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let cancel = Arc::clone(&self.cancel_flag);
        cancel.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = bridge.lock() {
            if guard.heavy_progress.is_some() || guard.active_progress.is_some() {
                return;
            }
            guard.heavy_progress = Some(HeavyProgress {
                percent: 2,
                stage_label: "Preparando Suite Pesada...".into(),
            });
        }
        thread::spawn(move || {
            let prog_bridge = Arc::clone(&bridge);
            let report = heavy::run_heavy_suite(&cancel, move |pct, label| {
                if let Ok(mut guard) = prog_bridge.lock() {
                    guard.heavy_progress = Some(HeavyProgress {
                        percent: pct,
                        stage_label: label.to_string(),
                    });
                }
            });
            if let Ok(mut guard) = bridge.lock() {
                guard.heavy_report = Some(report);
                guard.heavy_progress = None;
            }
        });
        cx.notify();
    }

    fn start_dns_benchmark(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        if let Ok(mut guard) = bridge.lock() {
            if guard.dns_running {
                return;
            }
            guard.dns_running = true;
        }
        thread::spawn(move || {
            let results = dns::run_dns_benchmark();
            if let Ok(mut guard) = bridge.lock() {
                guard.dns_results = results;
                guard.dns_running = false;
            }
        });
        cx.notify();
    }

    fn apply_dns_servers(
        &mut self,
        servers_csv: String,
        provider_name: String,
        cx: &mut Context<Self>,
    ) {
        let state = self.bridge.lock().ok().and_then(|g| g.system_state.clone());
        let Some(state) = state else {
            if let Ok(mut guard) = self.bridge.lock() {
                guard.banner_message = Some((
                    "Esperá un segundo a que termine de leerse el estado del sistema.".into(),
                    true,
                ));
            }
            cx.notify();
            return;
        };
        let change = crate::platform::SettingChange {
            key: SettingKey::DnsServers,
            previous_value: state.dns_servers.clone(),
            target_value: servers_csv.clone(),
            network_service: state.primary_network_service.clone(),
        };
        let adapter = Arc::clone(&self.adapter);
        let optimizer = Arc::clone(&self.optimizer);
        let bridge = Arc::clone(&self.bridge);
        let profile = self.config.active_profile;

        if let Ok(mut guard) = bridge.lock() {
            if guard.applying_changes {
                return;
            }
            guard.applying_changes = true;
            guard.banner_message = Some((
                format!("Aplicando DNS {provider_name} ({servers_csv}) con backup automático..."),
                false,
            ));
        }

        thread::spawn(move || {
            let res = optimizer.apply_changes(adapter.as_ref(), profile, &state, &[change]);
            let refreshed = adapter.read_system_state().ok();
            let snaps = optimizer.list_snapshots().unwrap_or_default();
            if let Ok(mut guard) = bridge.lock() {
                guard.applying_changes = false;
                if let Some(s) = refreshed {
                    guard.system_state = Some(s);
                }
                guard.snapshots = snaps;
                match res {
                    Ok((snap, rep)) if rep.succeeded => {
                        guard.banner_message = Some((
                            format!(
                                "DNS actualizado a {provider_name} ({servers_csv}). Snapshot: {}",
                                snap.id
                            ),
                            false,
                        ));
                    }
                    Ok((_, rep)) => {
                        guard.banner_message = Some((
                            format!(
                                "Aplicación de DNS cancelada o con error: {}",
                                rep.stderr.trim()
                            ),
                            true,
                        ));
                    }
                    Err(err) => {
                        guard.banner_message = Some((format!("Error aplicando DNS: {err}"), true));
                    }
                }
            }
        });
        cx.notify();
    }

    fn export_report_html(&mut self, cx: &mut Context<Self>) {
        let (hw, results, heavy) = match self.bridge.lock() {
            Ok(g) => (
                g.latest_hardware.clone(),
                g.test_results.clone(),
                g.heavy_report.clone(),
            ),
            Err(_) => return,
        };
        match benchmarks::export_report_html(hw.as_ref(), &results, heavy.as_ref()) {
            Ok(path) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((
                        format!(
                            "Reporte HTML (listo para imprimir/PDF) guardado en: {}",
                            path.display()
                        ),
                        false,
                    ));
                }
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message =
                        Some((format!("Error exportando reporte HTML: {err}"), true));
                }
            }
        }
        cx.notify();
    }

    fn request_or_confirm_kill(&mut self, pid: u32, name: String, cx: &mut Context<Self>) {
        if self.confirm_kill_pid == Some(pid) {
            self.confirm_kill_pid = None;
            let res = hardware::terminate_process(pid, &name);
            if let Ok(mut guard) = self.bridge.lock() {
                match res {
                    Ok(()) => {
                        guard.banner_message =
                            Some((format!("Proceso '{name}' (PID {pid}) cerrado."), false));
                    }
                    Err(err) => {
                        guard.banner_message = Some((format!("{err}"), true));
                    }
                }
            }
        } else {
            self.confirm_kill_pid = Some(pid);
        }
        cx.notify();
    }

    fn play_audio(&mut self, channel: AudioChannel, cx: &mut Context<Self>) {
        if let Err(err) = peripherals::play_test_tone(channel)
            && let Ok(mut guard) = self.bridge.lock()
        {
            guard.banner_message = Some((format!("Error de audio: {err}"), true));
        }
        cx.notify();
    }

    fn export_report(&mut self, cx: &mut Context<Self>) {
        let (hw, results) = match self.bridge.lock() {
            Ok(g) => (g.latest_hardware.clone(), g.test_results.clone()),
            Err(_) => return,
        };
        match benchmarks::export_report_markdown(hw.as_ref(), &results) {
            Ok(path) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message =
                        Some((format!("Reporte exportado en: {}", path.display()), false));
                }
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((format!("Error exportando reporte: {err}"), true));
                }
            }
        }
        cx.notify();
    }

    fn trigger_update_check(&mut self, cx: &mut Context<Self>) {
        let token = self.config.effective_update_token();
        let bridge = Arc::clone(&self.bridge);
        if let Ok(mut guard) = bridge.lock() {
            if guard.updater_busy {
                return;
            }
            guard.updater_busy = true;
            guard.update_status = Some("Consultando GitHub Releases...".into());
        }
        thread::spawn(move || {
            let outcome = updater::check_for_updates(token.as_deref());
            if let Ok(mut guard) = bridge.lock() {
                guard.updater_busy = false;
                match outcome {
                    Ok(UpdateCheckOutcome::UpToDate { current }) => {
                        guard.update_status =
                            Some(format!("HardwareForge v{current} está actualizado."));
                        guard.available_update = None;
                    }
                    Ok(UpdateCheckOutcome::UpdateAvailable(info)) => {
                        guard.update_status = Some(format!(
                            "Nueva versión v{} disponible para descargar.",
                            info.latest_version
                        ));
                        guard.available_update = Some(info);
                    }
                    Ok(UpdateCheckOutcome::MissingToken) => {
                        guard.update_status = Some(
                            "Configurá tu GitHub PAT (Contents: Read) en config.json o en el secret de CI para consultar releases privados.".into(),
                        );
                    }
                    Err(err) => {
                        guard.update_status =
                            Some(format!("Error buscando actualizaciones: {err}"));
                    }
                }
            }
        });
        cx.notify();
    }

    fn restart_app(&mut self, cx: &mut Context<Self>) {
        if let Ok(exe) = std::env::current_exe() {
            #[cfg(target_os = "macos")]
            {
                // If running inside a .app bundle (Contents/MacOS/hardware-forge), relaunch via `open -n`.
                let app_bundle = exe
                    .parent()
                    .and_then(|p| p.parent())
                    .and_then(|p| p.parent())
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("app"));
                if let Some(bundle) = app_bundle {
                    let _ = std::process::Command::new("open")
                        .arg("-n")
                        .arg(bundle)
                        .spawn();
                } else {
                    let _ = std::process::Command::new(&exe).spawn();
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = std::process::Command::new(&exe).spawn();
            }
        }
        cx.quit();
    }

    fn trigger_update_install(&mut self, cx: &mut Context<Self>) {
        let Some(token) = self.config.effective_update_token() else {
            return;
        };
        let info = self
            .bridge
            .lock()
            .ok()
            .and_then(|g| g.available_update.clone());
        let Some(info) = info else {
            return;
        };

        let bridge = Arc::clone(&self.bridge);
        if let Ok(mut guard) = bridge.lock() {
            guard.updater_busy = true;
            guard.update_status = Some(format!(
                "Descargando v{} y verificando SHA-256...",
                info.latest_version
            ));
        }

        thread::spawn(move || {
            let res = updater::download_and_install(&info, &token);
            if let Ok(mut guard) = bridge.lock() {
                guard.updater_busy = false;
                match res {
                    Ok(()) => {
                        guard.update_status = Some(format!(
                            "Actualización v{} instalada y verificada. Hacé clic en \"Reiniciar HardwareForge ahora\" para usarla.",
                            info.latest_version
                        ));
                        guard.available_update = None;
                        guard.update_installed = true;
                    }
                    Err(err) => {
                        guard.update_status =
                            Some(format!("Error instalando actualización: {err}"));
                    }
                }
            }
        });
        cx.notify();
    }

    fn render_rail(
        &self,
        hw: &Option<HardwareSnapshot>,
        has_update: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut nav = div().flex().flex_col().gap(px(4.));

        for tab in ActiveTab::ALL {
            let is_active = self.active_tab == tab;
            let show_dot = tab == ActiveTab::Settings && has_update;
            nav = nav.child(
                div()
                    .id(SharedString::from(format!("nav-{tab:?}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(if is_active {
                        rgb(theme::BG_CONTROL)
                    } else {
                        rgb(theme::BG_RAIL)
                    })
                    .border_1()
                    .border_color(if is_active {
                        rgb(theme::BORDER_ACTIVE)
                    } else {
                        rgb(theme::BG_RAIL)
                    })
                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_tab = tab;
                        this.telemetry_detail = None;
                        this.confirm_kill_pid = None;
                        if let Ok(mut guard) = this.bridge.lock() {
                            guard.banner_message = None;
                        }
                        if tab == ActiveTab::Profiles || tab == ActiveTab::Snapshots {
                            this.request_system_refresh(cx);
                        } else if tab == ActiveTab::Maintenance {
                            this.refresh_maintenance(cx);
                        } else if tab == ActiveTab::DiskHealth {
                            let empty = this
                                .bridge
                                .lock()
                                .map(|g| g.smart_disks.is_empty())
                                .unwrap_or(true);
                            if empty {
                                this.refresh_smart_disks(false, cx);
                            }
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_active {
                                rgb(theme::TEXT_PRIMARY)
                            } else {
                                rgb(theme::TEXT_SECONDARY)
                            })
                            .child(tab.label()),
                    )
                    .when(show_dot, |el| {
                        el.child(
                            div()
                                .w(px(7.))
                                .h(px(7.))
                                .rounded(px(4.))
                                .bg(rgb(theme::ACCENT_CYAN)),
                        )
                    }),
            );
        }

        let health_block = match hw {
            Some(snap) => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(6.))
                .bg(rgb(theme::BG_PANEL))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child("SALUD DEL EQUIPO"),
                        )
                        .child(components::status_pill(snap.health_status)),
                )
                .child(
                    div()
                        .text_size(px(28.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .child(format!("{}/100", snap.health_score)),
                )
                .child(components::progress_bar(
                    snap.health_score as f32,
                    theme::status_color(snap.health_status),
                )),
            None => div()
                .p(px(12.))
                .text_size(px(12.))
                .text_color(rgb(theme::TEXT_MUTED))
                .child("Inicializando sensores..."),
        };

        div()
            .w(px(248.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .justify_between()
            .p(px(16.))
            .bg(rgb(theme::BG_RAIL))
            .border_r_1()
            .border_color(rgb(theme::BORDER_HAIRLINE))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .px(px(2.))
                            .child(
                                img(Arc::clone(&self.logo_image))
                                    .w(px(34.))
                                    .h(px(34.))
                                    .rounded(px(7.)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.))
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("HardwareForge"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child(format!(
                                                "{} · v{}",
                                                self.adapter.platform().label(),
                                                CURRENT_VERSION
                                            )),
                                    ),
                            ),
                    )
                    .child(health_block)
                    .child(nav),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child("PERFIL SELECCIONADO"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::ACCENT_CYAN))
                            .child(self.config.active_profile.title()),
                    ),
            )
    }

    fn render_dashboard(
        &self,
        hw: &Option<HardwareSnapshot>,
        installed_sensor: &Option<(SensorBackend, std::path::PathBuf)>,
        sensor_busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(snap) = hw else {
            return div()
                .p(px(24.))
                .text_color(rgb(theme::TEXT_SECONDARY))
                .child("Leyendo telemetría de hardware...")
                .into_any_element();
        };

        if let Some(detail) = self.telemetry_detail {
            return self
                .render_telemetry_detail(detail, snap, installed_sensor, sensor_busy, cx)
                .into_any_element();
        }

        let temp_label = snap
            .max_temp_celsius
            .map(|t| format!("{t:.1} °C"))
            .unwrap_or_else(|| "N/D".into());

        let mut disks_col = div().flex().flex_col().gap(px(6.));
        for disk in &snap.disks {
            disks_col = disks_col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(if disk.name.trim().is_empty() {
                                        disk.mount_point.clone()
                                    } else {
                                        format!("{} ({})", disk.mount_point, disk.name.trim())
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(format!(
                                        "{:.1} GB libres / {:.0} GB ({:.0}%)",
                                        disk.available_gb, disk.total_gb, disk.used_percent
                                    )),
                            ),
                    )
                    .child(components::progress_bar(
                        disk.used_percent,
                        if disk.used_percent > 88.0 {
                            rgb(theme::STATUS_WARN)
                        } else {
                            rgb(theme::ACCENT_CYAN)
                        },
                    )),
            );
        }

        let mut net_col = div().flex().flex_col();
        for net in &snap.networks {
            net_col = net_col.child(components::ledger_row(
                net.name.clone(),
                format!(
                    "RX {:.1} KB/s · TX {:.1} KB/s (Total {:.0}/{:.0} MB)",
                    net.rx_kb_per_sec, net.tx_kb_per_sec, net.total_rx_mb, net.total_tx_mb
                ),
            ));
        }

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_end()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(snap.hostname.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(format!(
                                        "{} {} · {} ({} físicos / {} lógicos)",
                                        snap.os_name,
                                        snap.os_version,
                                        snap.cpu_brand,
                                        snap.physical_cores,
                                        snap.logical_cores
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(format!("Temperatura máx.: {temp_label}")),
                    ),
            )
            // Primary interactive oscilloscope strip: CPU, RAM & GPU (click any card for full detail)
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap(px(16.))
                    .child(
                        div()
                            .id("card-detail-cpu")
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| {
                                s.bg(rgb(theme::BG_CONTROL))
                                    .border_color(rgb(theme::ACCENT_CYAN))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.telemetry_detail = Some(TelemetryDetail::Cpu);
                                this.focus_handle.focus(window);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Procesador (CPU)"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::ACCENT_CYAN))
                                            .child(match snap.cpu_temp_celsius {
                                                Some(t) => format!(
                                                    "{:.1}% · {:.0}°C",
                                                    snap.cpu_usage_percent, t
                                                ),
                                                None => format!("{:.1}%", snap.cpu_usage_percent),
                                            }),
                                    ),
                            )
                            .child(components::telemetry_bars(
                                &snap.cpu_history,
                                rgb(theme::ACCENT_CYAN),
                                72.0,
                            ))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .gap(px(8.))
                                    .text_size(px(11.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child(format!(
                                                "{} MHz · {} hilos",
                                                snap.cpu_frequency_mhz, snap.logical_cores
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(rgb(theme::ACCENT_CYAN))
                                            .child("Ver detalle →"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("card-detail-ram")
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| {
                                s.bg(rgb(theme::BG_CONTROL))
                                    .border_color(rgb(theme::STATUS_PASS))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.telemetry_detail = Some(TelemetryDetail::Ram);
                                this.focus_handle.focus(window);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Memoria (RAM)"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::STATUS_PASS))
                                            .child(format!(
                                                "{:.1} / {:.1} GB",
                                                snap.ram_used_gb, snap.ram_total_gb
                                            )),
                                    ),
                            )
                            .child(components::telemetry_bars(
                                &snap.ram_history,
                                rgb(theme::STATUS_PASS),
                                72.0,
                            ))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .gap(px(8.))
                                    .text_size(px(11.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child(format!(
                                                "{:.1}% · {}",
                                                snap.ram_usage_percent, snap.extras.ram_details
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(rgb(theme::STATUS_PASS))
                                            .child("Ver detalle →"),
                                    ),
                            ),
                    )
                    .when_some(snap.gpu_live.as_ref(), |row, gpu| {
                        row.child(
                            div()
                                .id("card-detail-gpu")
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .cursor_pointer()
                                .flex()
                                .flex_col()
                                .gap(px(10.))
                                .p(px(16.))
                                .rounded(px(8.))
                                .bg(rgb(theme::BG_PANEL))
                                .border_1()
                                .border_color(rgb(theme::BORDER_HAIRLINE))
                                .hover(|s| {
                                    s.bg(rgb(theme::BG_CONTROL))
                                        .border_color(rgb(theme::STATUS_WARN))
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.telemetry_detail = Some(TelemetryDetail::Gpu);
                                    this.focus_handle.focus(window);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .justify_between()
                                        .items_baseline()
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child("Gráficos (GPU)"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(20.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(rgb(theme::STATUS_WARN))
                                                .child(format!(
                                                    "{}% · {:.0}°C",
                                                    gpu.usage_percent, gpu.temp_celsius
                                                )),
                                        ),
                                )
                                .child(components::telemetry_bars(
                                    &snap.gpu_history,
                                    rgb(theme::STATUS_WARN),
                                    72.0,
                                ))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .flex_row()
                                        .justify_between()
                                        .gap(px(8.))
                                        .text_size(px(11.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_color(rgb(theme::TEXT_MUTED))
                                                .child(format!(
                                                    "VRAM {:.1} / {:.1} GB",
                                                    gpu.vram_used_mb as f32 / 1024.0,
                                                    gpu.vram_total_mb as f32 / 1024.0
                                                )),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(rgb(theme::STATUS_WARN))
                                                .child("Ver detalle →"),
                                        ),
                                ),
                        )
                    }),
            )
            // Optional 1-click winget prompt on Windows when CPU temp sensor backend is not active
            .when(
                cfg!(target_os = "windows")
                    && snap.cpu_temp_celsius.is_none()
                    && !self.dismissed_sensor_prompt,
                |el| {
                    el.child(self.render_cpu_sensor_prompt(installed_sensor, sensor_busy, true, cx))
                },
            )
            // Operational ledger: Hardware inventory + Storage/Network
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Subsistemas e Inventario"),
                            )
                            .child(components::ledger_row(
                                "GPU / Gráficos",
                                match &snap.gpu_live {
                                    Some(g) => format!(
                                        "{} · {:.0}°C · {}% · {:.1}/{:.1} GB VRAM",
                                        snap.extras.gpu_summary,
                                        g.temp_celsius,
                                        g.usage_percent,
                                        g.vram_used_mb as f32 / 1024.0,
                                        g.vram_total_mb as f32 / 1024.0
                                    ),
                                    None => snap.extras.gpu_summary.clone(),
                                },
                            ))
                            .child(components::ledger_row(
                                "Energía / Batería",
                                snap.extras.battery_summary.clone(),
                            ))
                            .child(components::ledger_row(
                                "Salud de Almacenamiento",
                                snap.extras.disk_health_summary.clone(),
                            ))
                            .child(components::ledger_row(
                                "Enlace de Red",
                                snap.extras.link_speed_summary.clone(),
                            ))
                            .child(components::ledger_row(
                                "Diagnóstico rápido",
                                snap.health_notes
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| "Nominal".into()),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Almacenamiento y Red"),
                            )
                            .child(disks_col)
                            .child(net_col),
                    ),
            )
            // Top resource-consuming processes panel with safe termination & session prep
            .child({
                let procs = match self.process_sort {
                    ProcessSort::Ram => &snap.top_processes_ram,
                    ProcessSort::Cpu => &snap.top_processes_cpu,
                };
                let mut proc_rows = div().w_full().min_w_0().flex().flex_col();
                for p in procs {
                    let pid = p.pid;
                    let name = p.name.clone();
                    let protected = hardware::is_protected_process(&p.name);
                    let heavy_consumer =
                        !protected && (p.memory_mb > 500.0 || p.cpu_percent > 25.0);
                    let confirming = self.confirm_kill_pid == Some(pid);

                    proc_rows = proc_rows.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_center()
                            .gap(px(12.))
                            .py(px(7.))
                            .border_b_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(format!("{} (PID {})", p.name, p.pid)),
                                    )
                                    .when(heavy_consumer, |el| {
                                        el.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded(px(3.))
                                                .bg(rgb(0x2E220B))
                                                .text_size(px(10.))
                                                .text_color(rgb(theme::STATUS_WARN))
                                                .child("Alto consumo"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(theme::TEXT_SECONDARY))
                                            .child(format!(
                                                "{:.0} MB · {:.1}% CPU",
                                                p.memory_mb, p.cpu_percent
                                            )),
                                    )
                                    .child(if protected {
                                        div()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(4.))
                                            .bg(rgb(0x141820))
                                            .text_size(px(10.))
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child("Protegido")
                                            .into_any_element()
                                    } else {
                                        div()
                                            .id(SharedString::from(format!("kill-{pid}")))
                                            .px(px(9.))
                                            .py(px(3.))
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .bg(if confirming {
                                                rgb(0x2F1215)
                                            } else {
                                                rgb(theme::BG_CONTROL)
                                            })
                                            .border_1()
                                            .border_color(if confirming {
                                                rgb(theme::STATUS_FAIL)
                                            } else {
                                                rgb(theme::BORDER_HAIRLINE)
                                            })
                                            .hover(|s| s.bg(rgb(0x2F1215)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.request_or_confirm_kill(pid, name.clone(), cx);
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if confirming {
                                                        rgb(theme::STATUS_FAIL)
                                                    } else {
                                                        rgb(theme::TEXT_SECONDARY)
                                                    })
                                                    .child(if confirming {
                                                        "Confirmar"
                                                    } else {
                                                        "Cerrar"
                                                    }),
                                            )
                                            .into_any_element()
                                    }),
                            ),
                    );
                }
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Cuellos de botella — Top 8 Procesos"),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .id("sort-proc-ram")
                                            .px(px(10.))
                                            .py(px(4.))
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .bg(if self.process_sort == ProcessSort::Ram {
                                                rgb(theme::ACCENT_CYAN_BG)
                                            } else {
                                                rgb(theme::BG_CONTROL)
                                            })
                                            .border_1()
                                            .border_color(
                                                if self.process_sort == ProcessSort::Ram {
                                                    rgb(theme::ACCENT_CYAN)
                                                } else {
                                                    rgb(theme::BORDER_HAIRLINE)
                                                },
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.process_sort = ProcessSort::Ram;
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                                    .child("Por RAM"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("sort-proc-cpu")
                                            .px(px(10.))
                                            .py(px(4.))
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .bg(if self.process_sort == ProcessSort::Cpu {
                                                rgb(theme::ACCENT_CYAN_BG)
                                            } else {
                                                rgb(theme::BG_CONTROL)
                                            })
                                            .border_1()
                                            .border_color(
                                                if self.process_sort == ProcessSort::Cpu {
                                                    rgb(theme::ACCENT_CYAN)
                                                } else {
                                                    rgb(theme::BORDER_HAIRLINE)
                                                },
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.process_sort = ProcessSort::Cpu;
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                                    .child("Por CPU"),
                                            ),
                                    ),
                            ),
                    )
                    .child(proc_rows)
            })
            .into_any_element()
    }

    fn render_cpu_sensor_prompt(
        &self,
        installed_sensor: &Option<(SensorBackend, std::path::PathBuf)>,
        sensor_busy: bool,
        allow_dismiss: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut actions = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.));

        if let Some((backend, path)) = installed_sensor {
            let p = path.clone();
            let lbl = backend.label();
            actions = actions.child(
                div()
                    .id("launch-sensor-app-btn")
                    .px(px(12.))
                    .py(px(7.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .bg(rgb(theme::ACCENT_CYAN_BG))
                    .border_1()
                    .border_color(rgb(theme::ACCENT_CYAN))
                    .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.launch_installed_sensor(p.clone(), lbl, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child(if sensor_busy {
                                "Iniciando...".to_string()
                            } else {
                                format!("Abrir {lbl} ahora")
                            }),
                    ),
            );
        } else {
            actions = actions
                .child(
                    div()
                        .id("install-lhm-winget-btn")
                        .px(px(12.))
                        .py(px(7.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .bg(rgb(theme::ACCENT_CYAN_BG))
                        .border_1()
                        .border_color(rgb(theme::ACCENT_CYAN))
                        .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.install_sensor_backend(SensorBackend::LibreHardwareMonitor, cx);
                        }))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme::TEXT_PRIMARY))
                                .child(if sensor_busy {
                                    "Instalando con winget..."
                                } else {
                                    "Instalar LibreHardwareMonitor (winget)"
                                }),
                        ),
                )
                .child(
                    div()
                        .id("install-hwinfo-winget-btn")
                        .px(px(12.))
                        .py(px(7.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .bg(rgb(theme::BG_CONTROL))
                        .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.install_sensor_backend(SensorBackend::HwInfo, cx);
                        }))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::TEXT_PRIMARY))
                                .child("Instalar HWiNFO64 (winget)"),
                        ),
                );
        }

        if allow_dismiss {
            actions = actions.child(
                div()
                    .id("dismiss-sensor-prompt-btn")
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismissed_sensor_prompt = true;
                        cx.notify();
                    }))
                    .child("Omitir"),
            );
        }

        let subtitle = match installed_sensor {
            Some((backend, _)) => format!(
                "{} está instalado pero no está abierto. Abrilo para activar lectura en vivo de temperatura de CPU y RAM.",
                backend.label()
            ),
            None => "Windows no expone la temperatura del CPU sin un proveedor firmado. ¿Querés instalarlo automáticamente con winget? (LibreHardwareMonitor funciona 100% automático; HWiNFO64 usa Shared Memory)."
                .to_string(),
        };

        div()
            .w_full()
            .min_w_0()
            .p(px(14.))
            .rounded(px(8.))
            .bg(rgb(theme::BG_PANEL))
            .border_1()
            .border_color(rgb(theme::BORDER_ACTIVE))
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(260.))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child("Temperatura en vivo de CPU y RAM no detectada"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(subtitle),
                    ),
            )
            .child(actions)
    }

    fn render_telemetry_detail(
        &self,
        detail: TelemetryDetail,
        snap: &HardwareSnapshot,
        installed_sensor: &Option<(SensorBackend, std::path::PathBuf)>,
        sensor_busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut switcher = div().flex().flex_row().items_center().gap(px(6.));
        let tabs: [(TelemetryDetail, &str); 3] = [
            (TelemetryDetail::Cpu, "CPU"),
            (TelemetryDetail::Ram, "RAM"),
            (TelemetryDetail::Gpu, "GPU"),
        ];
        for (kind, label) in tabs {
            if kind == TelemetryDetail::Gpu && snap.gpu_live.is_none() {
                continue;
            }
            let active = detail == kind;
            switcher = switcher.child(
                div()
                    .id(SharedString::from(format!("detail-tab-{kind:?}")))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .bg(if active {
                        rgb(theme::ACCENT_CYAN_BG)
                    } else {
                        rgb(theme::BG_CONTROL)
                    })
                    .border_1()
                    .border_color(if active {
                        rgb(theme::ACCENT_CYAN)
                    } else {
                        rgb(theme::BORDER_HAIRLINE)
                    })
                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.telemetry_detail = Some(kind);
                        this.focus_handle.focus(window);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child(label),
                    ),
            );
        }

        let body = match detail {
            TelemetryDetail::Cpu => {
                let cpu_temp_str = snap
                    .cpu_temp_celsius
                    .map(|t| match &snap.thermal_source {
                        Some(src) => format!("{t:.1} °C ({src})"),
                        None => format!("{t:.1} °C"),
                    })
                    .unwrap_or_else(|| {
                        "No detectada — usá LibreHardwareMonitor o HWiNFO64 abajo".into()
                    });
                let mut cores_grid = div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.));
                for (idx, &usage) in snap.per_core_usage.iter().enumerate() {
                    let bar_color = if usage >= 85.0 {
                        rgb(theme::STATUS_WARN)
                    } else {
                        rgb(theme::ACCENT_CYAN)
                    };
                    cores_grid = cores_grid.child(
                        div()
                            .w(px(136.))
                            .p(px(10.))
                            .rounded(px(6.))
                            .bg(rgb(0x0E1117))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .text_size(px(11.))
                                    .child(
                                        div()
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child(format!("Hilo {idx}")),
                                    )
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(format!("{usage:.0}%")),
                                    ),
                            )
                            .child(components::progress_bar(usage, bar_color)),
                    );
                }

                let mut top_cpu = div().w_full().min_w_0().flex().flex_col();
                for p in &snap.top_processes_cpu {
                    top_cpu = top_cpu.child(components::ledger_row(
                        format!("{} (PID {})", p.name, p.pid),
                        format!("{:.1}% CPU · {:.0} MB", p.cpu_percent, p.memory_mb),
                    ));
                }

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .w_full()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(snap.cpu_brand.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(24.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::ACCENT_CYAN))
                                            .child(format!("{:.1}%", snap.cpu_usage_percent)),
                                    ),
                            )
                            .child(components::telemetry_bars(
                                &snap.cpu_history,
                                rgb(theme::ACCENT_CYAN),
                                108.0,
                            ))
                            .child(components::ledger_row(
                                "Núcleos físicos / Hilos lógicos",
                                format!(
                                    "{} físicos / {} lógicos",
                                    snap.physical_cores, snap.logical_cores
                                ),
                            ))
                            .child(components::ledger_row(
                                "Frecuencia base/actual",
                                format!("{} MHz", snap.cpu_frequency_mhz),
                            ))
                            .child(components::ledger_row("Temperatura CPU", cpu_temp_str)),
                    )
                    .when(
                        cfg!(target_os = "windows") && snap.cpu_temp_celsius.is_none(),
                        |el| {
                            el.child(self.render_cpu_sensor_prompt(
                                installed_sensor,
                                sensor_busy,
                                false,
                                cx,
                            ))
                        },
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(format!(
                                        "Carga en vivo por hilo ({} hilos)",
                                        snap.per_core_usage.len()
                                    )),
                            )
                            .child(cores_grid),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Top procesos por CPU"),
                            )
                            .child(top_cpu),
                    )
                    .into_any_element()
            }
            TelemetryDetail::Ram => {
                let free_gb = (snap.ram_total_gb - snap.ram_used_gb).max(0.0);
                let ram_temp_str = snap
                    .ram_temp_celsius
                    .map(|t| format!("{t:.1} °C"))
                    .unwrap_or_else(|| {
                        "Sin sensor térmico DIMM expuesto (habitual en DDR4 o sin LibreHardwareMonitor)".into()
                    });

                let mut dimm_rows = div().w_full().min_w_0().flex().flex_col();
                if snap.ram_modules.is_empty() {
                    dimm_rows = dimm_rows.child(components::ledger_row(
                        "Configuración",
                        snap.extras.ram_details.clone(),
                    ));
                } else {
                    for m in &snap.ram_modules {
                        let volt = m
                            .voltage_v
                            .map(|v| format!(" · {v:.2} V"))
                            .unwrap_or_default();
                        dimm_rows = dimm_rows.child(components::ledger_row(
                            format!("{} · {} {}", m.slot, m.manufacturer, m.part_number),
                            format!(
                                "{:.0} GB {} · {} MHz{volt}",
                                m.capacity_gb, m.mem_type, m.speed_mhz
                            ),
                        ));
                    }
                }

                let mut top_ram = div().w_full().min_w_0().flex().flex_col();
                for p in &snap.top_processes_ram {
                    top_ram = top_ram.child(components::ledger_row(
                        format!("{} (PID {})", p.name, p.pid),
                        format!("{:.0} MB · {:.1}% CPU", p.memory_mb, p.cpu_percent),
                    ));
                }

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .w_full()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(format!(
                                                "Memoria del sistema · {}",
                                                snap.extras.ram_details
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(24.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::STATUS_PASS))
                                            .child(format!(
                                                "{:.1} / {:.1} GB ({:.1}%)",
                                                snap.ram_used_gb,
                                                snap.ram_total_gb,
                                                snap.ram_usage_percent
                                            )),
                                    ),
                            )
                            .child(components::telemetry_bars(
                                &snap.ram_history,
                                rgb(theme::STATUS_PASS),
                                108.0,
                            ))
                            .child(components::ledger_row(
                                "Disponible / Swap en uso",
                                format!(
                                    "{free_gb:.1} GB libres · Swap {:.2} GB",
                                    snap.swap_used_gb
                                ),
                            ))
                            .child(components::ledger_row("Temperatura RAM", ram_temp_str)),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(format!(
                                        "Módulos físicos instalados ({} DIMMs)",
                                        snap.ram_modules.len()
                                    )),
                            )
                            .child(dimm_rows),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Top procesos por memoria RAM"),
                            )
                            .child(top_ram),
                    )
                    .into_any_element()
            }
            TelemetryDetail::Gpu => {
                let Some(gpu) = &snap.gpu_live else {
                    return div()
                        .p(px(16.))
                        .text_color(rgb(theme::TEXT_SECONDARY))
                        .child("No hay telemetría GPU detallada disponible.")
                        .into_any_element();
                };
                let vram_pct = if gpu.vram_total_mb > 0 {
                    (gpu.vram_used_mb as f32 / gpu.vram_total_mb as f32) * 100.0
                } else {
                    0.0
                };
                let power_pct = if gpu.power_limit_w > 0.0 {
                    (gpu.power_draw_w / gpu.power_limit_w) * 100.0
                } else {
                    0.0
                };

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .w_full()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(snap.extras.gpu_summary.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(24.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::STATUS_WARN))
                                            .child(format!(
                                                "{}% · {:.1} °C",
                                                gpu.usage_percent, gpu.temp_celsius
                                            )),
                                    ),
                            )
                            .child(components::telemetry_bars(
                                &snap.gpu_history,
                                rgb(theme::STATUS_WARN),
                                108.0,
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Telemetría en vivo de GPU"),
                            )
                            .child(components::ledger_row(
                                "Driver NVIDIA",
                                if gpu.driver_version.is_empty() {
                                    "N/D".into()
                                } else {
                                    gpu.driver_version.clone()
                                },
                            ))
                            .child(components::ledger_row(
                                "Memoria VRAM",
                                format!(
                                    "{:.2} / {:.2} GB ({vram_pct:.0}%)",
                                    gpu.vram_used_mb as f32 / 1024.0,
                                    gpu.vram_total_mb as f32 / 1024.0
                                ),
                            ))
                            .child(components::progress_bar(vram_pct, rgb(theme::ACCENT_CYAN)))
                            .child(components::ledger_row(
                                "Reloj GPU (Core) / Reloj VRAM",
                                format!("{} MHz / {} MHz", gpu.core_clock_mhz, gpu.mem_clock_mhz),
                            ))
                            .child(components::ledger_row(
                                "Consumo energético",
                                format!(
                                    "{:.1} W / {:.0} W ({power_pct:.0}%)",
                                    gpu.power_draw_w, gpu.power_limit_w
                                ),
                            ))
                            .child(components::progress_bar(power_pct, rgb(theme::STATUS_WARN)))
                            .child(components::ledger_row(
                                "Ventiladores / Enlace PCIe",
                                format!(
                                    "{} · {}",
                                    gpu.fan_speed_pct
                                        .map(|f| format!("{f}%"))
                                        .unwrap_or_else(|| "N/D".into()),
                                    if gpu.pcie_link.is_empty() {
                                        "PCIe".into()
                                    } else {
                                        gpu.pcie_link.clone()
                                    }
                                ),
                            )),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("telemetry-detail-view")
            .track_focus(&self.focus_handle)
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    this.telemetry_detail = None;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .id("telemetry-detail-back-btn")
                            .flex_shrink_0()
                            .px(px(14.))
                            .py(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::ACCENT_CYAN))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.telemetry_detail = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::ACCENT_CYAN))
                                    .child("← Volver a Telemetría"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .child(switcher)
                            .child(
                                div()
                                    .id("telemetry-detail-close-btn")
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(0x2F1215)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.telemetry_detail = None;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_SECONDARY))
                                            .child("Cerrar (Esc)"),
                                    ),
                            ),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tests(
        &self,
        hw: &Option<HardwareSnapshot>,
        results: &HashMap<TestKind, TestResult>,
        previous_scores: &HashMap<TestKind, HistoryEntry>,
        history: &BenchmarkHistory,
        progress: &Option<TestProgress>,
        suite_running: bool,
        heavy_progress: &Option<HeavyProgress>,
        heavy_report: &Option<HeavyBenchmarkReport>,
        dns_results: &[DnsProviderResult],
        dns_running: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let any_running = progress.is_some() || suite_running || heavy_progress.is_some();
        let mut rows = div().flex().flex_col().gap(px(10.));

        for kind in TestKind::ALL {
            let active_prog = progress.as_ref().filter(|p| p.kind == kind);
            let is_running = active_prog.is_some();
            let res = results.get(&kind);
            let is_expanded = self.expanded_tests.contains(&kind);

            let detail_panel = res.filter(|_| is_expanded).map(|r| {
                let mut steps_col = div().flex().flex_col().gap(px(3.));
                for step in &r.what_was_tested {
                    steps_col = steps_col.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(format!("• {step}")),
                    );
                }

                div()
                    .w_full()
                    .min_w_0()
                    .mt(px(4.))
                    .p(px(12.))
                    .rounded(px(6.))
                    .bg(rgb(0x0E1117))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(format!("QUÉ SE PROBÓ ({} ms)", r.duration_ms)),
                            )
                            .child(steps_col),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::status_color(r.status))
                                    .child(format!("POR QUÉ DIO {}", r.status.label())),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(r.why_verdict.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::ACCENT_CYAN))
                                    .child("ACCIÓN RECOMENDADA"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(r.suggested_action.clone()),
                            ),
                    )
                    .when_some(
                        {
                            let recent = history.recent_for_kind(kind, 5);
                            (!recent.is_empty()).then_some(recent)
                        },
                        |el, recent| {
                            let mut hist_col = div().flex().flex_col().gap(px(2.));
                            for entry in recent {
                                let ts = entry
                                    .recorded_at
                                    .with_timezone(&chrono::Local)
                                    .format("%d/%m %H:%M")
                                    .to_string();
                                hist_col = hist_col.child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .justify_between()
                                        .text_size(px(11.))
                                        .child(div().text_color(rgb(theme::TEXT_MUTED)).child(ts))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(entry.primary_metric),
                                        ),
                                );
                            }
                            el.child(
                                div()
                                    .pt(px(6.))
                                    .border_t_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child("HISTORIAL RECIENTE (ÚLTIMAS 5 CORRIDAS)"),
                                    )
                                    .child(hist_col),
                            )
                        },
                    )
            });

            rows = rows.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(14.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(if is_running {
                        rgb(theme::ACCENT_CYAN)
                    } else {
                        rgb(theme::BORDER_HAIRLINE)
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(kind.title()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(if is_running {
                                                rgb(theme::ACCENT_CYAN)
                                            } else {
                                                rgb(theme::TEXT_SECONDARY)
                                            })
                                            .child(match active_prog {
                                                Some(p) => {
                                                    format!("{} ({}%)", p.stage, p.percent)
                                                }
                                                None => match res {
                                                    Some(r) => r.details.clone(),
                                                    None => kind.subtitle().to_string(),
                                                },
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(10.))
                                    .when_some(res, |el, r| {
                                        let delta = r.numeric_score.and_then(|cur| {
                                            previous_scores.get(&kind).and_then(|prev| {
                                                BenchmarkHistory::format_delta(
                                                    kind, prev.score, cur,
                                                )
                                            })
                                        });
                                        el.when_some(delta, |inner, (delta_txt, improved)| {
                                            inner.child(
                                                div()
                                                    .px(px(7.))
                                                    .py(px(3.))
                                                    .rounded(px(4.))
                                                    .bg(if improved {
                                                        rgb(0x0D2B22)
                                                    } else {
                                                        rgb(0x2E220B)
                                                    })
                                                    .text_size(px(11.))
                                                    .text_color(if improved {
                                                        rgb(theme::STATUS_PASS)
                                                    } else {
                                                        rgb(theme::STATUS_WARN)
                                                    })
                                                    .child(delta_txt),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(r.primary_metric.clone()),
                                        )
                                        .child(components::status_pill(r.status))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "detail-test-{kind:?}"
                                                )))
                                                .px(px(10.))
                                                .py(px(6.))
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .bg(rgb(theme::BG_CONTROL))
                                                .border_1()
                                                .border_color(if is_expanded {
                                                    rgb(theme::ACCENT_CYAN)
                                                } else {
                                                    rgb(theme::BORDER_HAIRLINE)
                                                })
                                                .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.toggle_test_detail(kind, cx);
                                                }))
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(rgb(theme::ACCENT_CYAN))
                                                        .child(if is_expanded {
                                                            "Ocultar"
                                                        } else {
                                                            "Ver detalle"
                                                        }),
                                                ),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("run-test-{kind:?}")))
                                            .px(px(12.))
                                            .py(px(7.))
                                            .rounded(px(5.))
                                            .cursor_pointer()
                                            .bg(rgb(theme::BG_CONTROL))
                                            .border_1()
                                            .border_color(rgb(theme::BORDER_HAIRLINE))
                                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.start_single_test(kind, cx);
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                                    .child(if is_running {
                                                        "Probando..."
                                                    } else {
                                                        "Ejecutar"
                                                    }),
                                            ),
                                    ),
                            ),
                    )
                    .when_some(active_prog, |el, p| {
                        el.child(components::progress_bar(
                            p.percent as f32,
                            rgb(theme::ACCENT_CYAN),
                        ))
                    })
                    .when_some(detail_panel, |el, panel| el.child(panel)),
            );
        }

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Pruebas Activas de Hardware"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child("Verifica estabilidad real de CPU, RAM, Disco, Red y Temporizador sin bloquear la ventana."),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id("mode-quick-btn")
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(if self.stress_mode == StressMode::Quick {
                                        rgb(theme::BG_CONTROL_HOVER)
                                    } else {
                                        rgb(theme::BG_CONTROL)
                                    })
                                    .border_1()
                                    .border_color(if self.stress_mode == StressMode::Quick {
                                        rgb(theme::ACCENT_CYAN)
                                    } else {
                                        rgb(theme::BORDER_HAIRLINE)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.stress_mode = StressMode::Quick;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(StressMode::Quick.label()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("mode-burnin-btn")
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(if self.stress_mode == StressMode::BurnIn {
                                        rgb(0x2E220B)
                                    } else {
                                        rgb(theme::BG_CONTROL)
                                    })
                                    .border_1()
                                    .border_color(if self.stress_mode == StressMode::BurnIn {
                                        rgb(theme::STATUS_WARN)
                                    } else {
                                        rgb(theme::BORDER_HAIRLINE)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.stress_mode = StressMode::BurnIn;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if self.stress_mode == StressMode::BurnIn {
                                                rgb(theme::STATUS_WARN)
                                            } else {
                                                rgb(theme::TEXT_SECONDARY)
                                            })
                                            .child(StressMode::BurnIn.label()),
                                    ),
                            )
                            .when(any_running, |el| {
                                el.child(
                                    div()
                                        .id("cancel-tests-btn")
                                        .px(px(14.))
                                        .py(px(9.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .bg(rgb(0x2F1215))
                                        .border_1()
                                        .border_color(rgb(theme::STATUS_FAIL))
                                        .hover(|s| s.bg(rgb(0x45191E)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_tests(cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::STATUS_FAIL))
                                                .child("Cancelar"),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .id("export-report-btn")
                                    .px(px(12.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_report(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Exportar .md"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("export-html-btn")
                                    .px(px(12.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_report_html(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::ACCENT_CYAN))
                                            .child("Reporte HTML/PDF"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("run-full-suite")
                                    .px(px(16.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::ACCENT_CYAN_BG))
                                    .border_1()
                                    .border_color(rgb(theme::ACCENT_CYAN))
                                    .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_full_suite(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(if suite_running {
                                                "Ejecutando suite..."
                                            } else {
                                                "Ejecutar suite completa"
                                            }),
                                    ),
                            ),
                    ),
            )
            .when(
                any_running && self.stress_mode == StressMode::BurnIn,
                |el| {
                    if let Some(snap) = hw {
                        let temp = snap
                            .max_temp_celsius
                            .map(|t| format!("{t:.1} °C"))
                            .unwrap_or_else(|| "N/D".into());
                        el.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .p(px(14.))
                                .rounded(px(8.))
                                .bg(rgb(theme::BG_PANEL))
                                .border_1()
                                .border_color(rgb(theme::STATUS_WARN))
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::STATUS_WARN))
                                                .child("Curva Térmica y Carga en Vivo (Burn-in 30 s)"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(format!(
                                                    "CPU {:.1}% · Temp máx.: {temp}",
                                                    snap.cpu_usage_percent
                                                )),
                                        ),
                                )
                                .child(components::telemetry_bars(
                                    &snap.cpu_history,
                                    rgb(theme::STATUS_WARN),
                                    56.0,
                                )),
                        )
                    } else {
                        el
                    }
                },
            )
            .child(rows)
            // Optional Heavy Workstation Suite (CPU Scaling + AI GEMM + 3D Raytracing + Compilation)
            .child(self.render_heavy_suite_panel(heavy_progress, heavy_report, cx))
            // Parallel DNS Benchmark & 1-click winner apply
            .child(self.render_dns_benchmark_panel(dns_results, dns_running, cx))
            // Interactive Peripherals (Mouse Polling Hz, Audio L/R, Monitor Dead Pixels, Keyboard)
            .child(self.render_peripherals_panel(cx))
    }

    fn render_heavy_suite_panel(
        &self,
        heavy_progress: &Option<HeavyProgress>,
        heavy_report: &Option<HeavyBenchmarkReport>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let running = heavy_progress.is_some();
        let mut stage_rows = div().w_full().min_w_0().flex().flex_col().gap(px(6.));
        if let Some(rep) = heavy_report {
            for st in &rep.stages {
                stage_rows = stage_rows.child(components::ledger_row(
                    format!("{} ({})", st.title, st.detail),
                    format!("{} · {} pts", st.primary_metric, st.score_points),
                ));
            }
        }

        div()
            .w_full()
            .min_w_0()
            .p(px(16.))
            .rounded(px(8.))
            .bg(rgb(theme::BG_PANEL))
            .border_1()
            .border_color(if running {
                rgb(theme::STATUS_WARN)
            } else {
                rgb(theme::BORDER_HAIRLINE)
            })
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Suite Pesada Opcional — Workstation Power Benchmark"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child("Prueba intensiva de CPU Single/Multi-Core (FP64), Inferencia IA (GEMM FP32 + INT8), Raytracing 3D (960x540) y Simulación de Compilación."),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .when_some(heavy_report.as_ref(), |el, rep| {
                                el.child(
                                    div()
                                        .px(px(10.))
                                        .py(px(5.))
                                        .rounded(px(5.))
                                        .bg(rgb(theme::ACCENT_CYAN_BG))
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(theme::ACCENT_CYAN))
                                        .child(format!("Power Score: {}", rep.total_power_score)),
                                )
                            })
                            .child(
                                div()
                                    .id("run-heavy-suite-btn")
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(0x2E220B))
                                    .border_1()
                                    .border_color(rgb(theme::STATUS_WARN))
                                    .hover(|s| s.bg(rgb(0x3D2E10)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_heavy_suite(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::STATUS_WARN))
                                            .child(if running {
                                                "Ejecutando carga intensa..."
                                            } else {
                                                "Ejecutar Suite Pesada"
                                            }),
                                    ),
                            ),
                    ),
            )
            .when_some(heavy_progress.as_ref(), |el, hp| {
                el.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme::STATUS_WARN))
                                .child(format!("{} ({}%)", hp.stage_label, hp.percent)),
                        )
                        .child(components::progress_bar(
                            hp.percent as f32,
                            rgb(theme::STATUS_WARN),
                        )),
                )
            })
            .when(heavy_report.is_some(), |el| el.child(stage_rows))
    }

    fn render_dns_benchmark_panel(
        &self,
        dns_results: &[DnsProviderResult],
        dns_running: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut rows = div().w_full().min_w_0().flex().flex_col();
        for (idx, item) in dns_results.iter().enumerate() {
            let servers = item.servers_csv.clone();
            let name = item.name.clone();
            let ms_label = item
                .avg_ms
                .map(|m| format!("{m:.1} ms"))
                .unwrap_or_else(|| "Sin respuesta".into());

            rows = rows.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if idx == 0 && item.reachable {
                                        rgb(theme::STATUS_PASS)
                                    } else {
                                        rgb(theme::TEXT_PRIMARY)
                                    })
                                    .child(format!(
                                        "{}. {} ({})",
                                        idx + 1,
                                        item.name,
                                        item.servers_csv
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(item.note.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if idx == 0 && item.reachable {
                                        rgb(theme::STATUS_PASS)
                                    } else {
                                        rgb(theme::TEXT_PRIMARY)
                                    })
                                    .child(ms_label),
                            )
                            .when(item.reachable, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("apply-dns-{idx}")))
                                        .px(px(10.))
                                        .py(px(5.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .bg(if idx == 0 {
                                            rgb(theme::ACCENT_CYAN_BG)
                                        } else {
                                            rgb(theme::BG_CONTROL)
                                        })
                                        .border_1()
                                        .border_color(if idx == 0 {
                                            rgb(theme::ACCENT_CYAN)
                                        } else {
                                            rgb(theme::BORDER_HAIRLINE)
                                        })
                                        .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.apply_dns_servers(
                                                servers.clone(),
                                                name.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(if idx == 0 {
                                                    "Aplicar ganador"
                                                } else {
                                                    "Aplicar"
                                                }),
                                        ),
                                )
                            }),
                    ),
            );
        }

        div()
            .w_full()
            .min_w_0()
            .p(px(16.))
            .rounded(px(8.))
            .bg(rgb(theme::BG_PANEL))
            .border_1()
            .border_color(rgb(theme::BORDER_HAIRLINE))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Benchmark Inteligente de DNS"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child("Compara Cloudflare, Google, Quad9, AdGuard y OpenDNS desde tu red y aplica el más rápido con backup automático."),
                            ),
                    )
                    .child(
                        div()
                            .id("run-dns-bench-btn")
                            .flex_shrink_0()
                            .px(px(14.))
                            .py(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::ACCENT_CYAN))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_dns_benchmark(cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::ACCENT_CYAN))
                                    .child(if dns_running {
                                        "Midiendo DNS..."
                                    } else {
                                        "Medir DNS más rápido"
                                    }),
                            ),
                    ),
            )
            .when(!dns_results.is_empty(), |el| el.child(rows))
    }

    fn render_peripherals_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let keys_preview = if self.last_keys.is_empty() {
            "Hacé clic en esta zona y presioná teclas para verificar respuesta...".to_string()
        } else {
            self.last_keys.join(" · ")
        };

        div()
            .w_full()
            .min_w_0()
            .p(px(16.))
            .rounded(px(8.))
            .bg(rgb(theme::BG_PANEL))
            .border_1()
            .border_color(rgb(theme::BORDER_HAIRLINE))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child("Test Interactivo de Periféricos (Mouse, Teclado, Monitor y Audio)"),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap(px(12.))
                    // Mouse polling rate pad
                    .child(
                        div()
                            .id("mouse-polling-pad")
                            .flex_1()
                            .min_w_0()
                            .p(px(12.))
                            .rounded(px(6.))
                            .bg(rgb(0x0E1117))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .on_mouse_move(cx.listener(|this, _ev: &MouseMoveEvent, _, cx| {
                                this.mouse_tracker.record_move();
                                cx.notify();
                            }))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Mouse Polling Rate"),
                                    )
                                    .child(
                                        div()
                                            .id("reset-mouse-hz")
                                            .cursor_pointer()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.mouse_tracker.reset();
                                                cx.notify();
                                            }))
                                            .child("Reset"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::ACCENT_CYAN))
                                    .child(format!(
                                        "{} Hz (pico {} Hz)",
                                        self.mouse_tracker.live_hz(),
                                        self.mouse_tracker.peak_hz
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child("Mové el mouse en círculos dentro de este recuadro."),
                            ),
                    )
                    // Keyboard tester
                    .child(
                        div()
                            .id("keyboard-test-pad")
                            .track_focus(&self.focus_handle)
                            .flex_1()
                            .min_w_0()
                            .p(px(12.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(rgb(0x0E1117))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.focus_handle.focus(window);
                                cx.notify();
                            }))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                let label = ev.keystroke.key.clone();
                                this.last_keys.push(label);
                                if this.last_keys.len() > 10 {
                                    this.last_keys.remove(0);
                                }
                                cx.notify();
                            }))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Teclado (detector de teclas)"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::STATUS_PASS))
                                    .child(keys_preview),
                            ),
                    ),
            )
            // Audio L/R + Monitor Dead Pixel Test buttons
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("audio-left-btn")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.play_audio(AudioChannel::Left, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Audio: Canal Izquierdo"),
                            ),
                    )
                    .child(
                        div()
                            .id("audio-right-btn")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.play_audio(AudioChannel::Right, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Audio: Canal Derecho"),
                            ),
                    )
                    .child(
                        div()
                            .id("audio-both-btn")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.play_audio(AudioChannel::Both, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Audio: Estéreo"),
                            ),
                    )
                    .child(
                        div()
                            .id("monitor-dead-pixel-btn")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::ACCENT_CYAN_BG))
                            .border_1()
                            .border_color(rgb(theme::ACCENT_CYAN))
                            .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.dead_pixel_stage = Some(0);
                                this.focus_handle.focus(window);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Monitor: Test de Píxeles Muertos"),
                            ),
                    ),
            )
    }

    fn render_profile_card(
        &self,
        profile: ProfileKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.config.active_profile == profile;
        div()
            .id(SharedString::from(format!("prof-{profile:?}")))
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(14.))
            .rounded(px(8.))
            .cursor_pointer()
            .bg(if active {
                rgb(theme::BG_CONTROL)
            } else {
                rgb(theme::BG_PANEL)
            })
            .border_1()
            .border_color(if active {
                rgb(theme::ACCENT_CYAN)
            } else {
                rgb(theme::BORDER_HAIRLINE)
            })
            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_profile(profile, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(if active {
                                rgb(theme::ACCENT_CYAN)
                            } else {
                                rgb(theme::TEXT_PRIMARY)
                            })
                            .child(profile.title()),
                    )
                    .when(active, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .bg(rgb(theme::ACCENT_CYAN_BG))
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme::ACCENT_CYAN))
                                .child("ACTIVO"),
                        )
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_SECONDARY))
                    .child(profile.description()),
            )
    }

    fn render_profiles(
        &self,
        system_state: &Option<SystemSettingsState>,
        system_loading: bool,
        applying: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 2x2 grid so all 4 profiles have generous room and never clip on any DPI.
        let profile_grid = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap(px(10.))
                    .child(self.render_profile_card(ProfileKind::LightOffice, cx))
                    .child(self.render_profile_card(ProfileKind::HeavyOffice, cx)),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap(px(10.))
                    .child(self.render_profile_card(ProfileKind::Developer, cx))
                    .child(self.render_profile_card(ProfileKind::Gamer, cx)),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(self.render_profile_card(ProfileKind::Custom, cx))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .id("export-custom-profile-btn")
                                    .px(px(12.))
                                    .py(px(7.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_custom_profile(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Exportar perfil .json"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("import-custom-profile-btn")
                                    .px(px(12.))
                                    .py(px(7.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.import_custom_profile(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::ACCENT_CYAN))
                                            .child("Importar perfil .json"),
                                    ),
                            ),
                    ),
            );

        let recommendations = self.evaluate_current(system_state);
        let plan = self.build_plan_for(system_state, &recommendations);
        let selected_count = plan.commands.len();

        let mut rec_rows = div().flex().flex_col().min_w_0();
        if recommendations.is_empty() {
            rec_rows = rec_rows.child(
                div()
                    .p(px(16.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_SECONDARY))
                    .child(if system_loading {
                        "Analizando configuración actual del sistema en segundo plano..."
                    } else {
                        "No se pudo leer el estado actual del sistema."
                    }),
            );
        } else {
            for rec in &recommendations {
                let key = rec.key;
                let checked = self.selected_keys.contains(&key);
                rec_rows = rec_rows.child(
                    div()
                        .id(SharedString::from(format!("rec-{key:?}")))
                        .flex()
                        .flex_row()
                        .min_w_0()
                        .items_center()
                        .justify_between()
                        .gap(px(14.))
                        .py(px(11.))
                        .px(px(14.))
                        .border_b_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .when(!rec.already_optimal, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(rgb(theme::BG_CONTROL)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_recommendation(key, cx);
                                }))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(12.))
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .w(px(16.))
                                        .h(px(16.))
                                        .flex_shrink_0()
                                        .rounded(px(3.))
                                        .border_1()
                                        .border_color(if rec.already_optimal {
                                            rgb(theme::STATUS_PASS)
                                        } else if checked {
                                            rgb(theme::ACCENT_CYAN)
                                        } else {
                                            rgb(theme::TEXT_MUTED)
                                        })
                                        .bg(if rec.already_optimal {
                                            rgb(0x0D2B22)
                                        } else if checked {
                                            rgb(theme::ACCENT_CYAN_BG)
                                        } else {
                                            rgb(theme::BG_CANVAS)
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .flex_wrap()
                                                .gap(px(8.))
                                                .items_center()
                                                .child(
                                                    div()
                                                        .text_size(px(13.))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                                        .child(rec.title.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(rgb(theme::TEXT_MUTED))
                                                        .child(format!(
                                                            "{} · {}",
                                                            rec.category,
                                                            rec.impact.label()
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_size(px(12.))
                                                .text_color(rgb(theme::TEXT_SECONDARY))
                                                .child(rec.rationale.clone()),
                                        ),
                                ),
                        )
                        .child({
                            let unsupported = rec.current_value.eq_ignore_ascii_case("n/a");
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .when(!unsupported, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child(rec.current_value.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child("->"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if rec.already_optimal {
                                                rgb(theme::STATUS_PASS)
                                            } else {
                                                rgb(theme::ACCENT_CYAN)
                                            })
                                            .child(rec.recommended_value.clone()),
                                    )
                                })
                                .when(unsupported, |el| {
                                    el.child(
                                        div()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(4.))
                                            .bg(rgb(0x141820))
                                            .border_1()
                                            .border_color(rgb(theme::BORDER_HAIRLINE))
                                            .text_size(px(11.))
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child("No soportado por este adaptador"),
                                    )
                                })
                                .when(self.config.active_profile == ProfileKind::Custom, |el| {
                                    el.child(
                                        div()
                                            .id(SharedString::from(format!("cycle-{key:?}")))
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .bg(rgb(theme::BG_CONTROL))
                                            .border_1()
                                            .border_color(rgb(theme::ACCENT_CYAN))
                                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.cycle_custom_setting(key, cx);
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(theme::ACCENT_CYAN))
                                                    .child("Cambiar"),
                                            ),
                                    )
                                })
                                .when(rec.already_optimal && !unsupported, |el| {
                                    el.child(components::status_pill(HealthStatus::Pass))
                                })
                        }),
                );
            }
        }

        let mut cmd_preview = div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(6.))
            .p(px(14.))
            .rounded(px(8.))
            .bg(rgb(0x0B0D11))
            .border_1()
            .border_color(rgb(theme::BORDER_HAIRLINE))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child("Vista previa de comandos exactos a ejecutar"),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(if plan.requires_elevation {
                                rgb(theme::STATUS_WARN)
                            } else {
                                rgb(theme::STATUS_PASS)
                            })
                            .child(if plan.requires_elevation {
                                "Pedirá autorización Admin / UAC (1 sola vez)"
                            } else {
                                "Sin privilegios de administrador"
                            }),
                    ),
            );

        if plan.commands.is_empty() {
            cmd_preview = cmd_preview.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child("Tu sistema ya cumple con las recomendaciones seleccionadas para este perfil."),
            );
        } else {
            for cmd in &plan.commands {
                cmd_preview = cmd_preview.child(
                    div()
                        .min_w_0()
                        .text_size(px(11.))
                        .text_color(rgb(theme::ACCENT_CYAN))
                        .child(format!("$ {}", cmd.command_preview)),
                );
            }
        }

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .pb(px(16.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Perfiles y Recomendaciones"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(if system_loading {
                                        "Leyendo configuración actual del sistema..."
                                    } else {
                                        "Elegí el perfil de uso, revisá las diferencias reales y aplicá con backup automático."
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id("refresh-profiles-btn")
                                    .px(px(12.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.request_system_refresh(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_SECONDARY))
                                            .child(if system_loading {
                                                "Leyendo..."
                                            } else {
                                                "Refrescar"
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("apply-selected-btn")
                                    .px(px(16.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(if selected_count > 0 && !applying {
                                        rgb(theme::ACCENT_CYAN_BG)
                                    } else {
                                        rgb(theme::BG_CONTROL)
                                    })
                                    .border_1()
                                    .border_color(if selected_count > 0 && !applying {
                                        rgb(theme::ACCENT_CYAN)
                                    } else {
                                        rgb(theme::BORDER_HAIRLINE)
                                    })
                                    .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply_selected(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(if applying {
                                                "Aplicando...".to_string()
                                            } else if selected_count > 0 {
                                                format!("Aplicar {selected_count} cambios (con backup)")
                                            } else {
                                                "Todo óptimo".to_string()
                                            }),
                                    ),
                            ),
                    ),
            )
            .child(profile_grid)
            .child(
                div()
                    .min_w_0()
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .child(rec_rows),
            )
            .child(cmd_preview)
    }

    fn render_maintenance(
        &self,
        startup_items: &[StartupItem],
        temp_caches: &[TempCacheTarget],
        loading: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut cache_rows = div().w_full().min_w_0().flex().flex_col().gap(px(8.));
        if temp_caches.is_empty() {
            cache_rows = cache_rows.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(if loading {
                        "Escaneando cachés temporales..."
                    } else {
                        "No se encontraron carpetas temporales escaneables."
                    }),
            );
        } else {
            for target in temp_caches {
                let clean_path = target.path.clone();
                let clean_label = target.label.clone();
                cache_rows = cache_rows.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                        .child(target.label.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(format!(
                                            "{} · {} archivos",
                                            target.path.display(),
                                            target.file_count
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(theme::ACCENT_CYAN))
                                        .child(format!("{:.1} MB", target.size_mb())),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("clean-{}", target.id)))
                                        .px(px(12.))
                                        .py(px(6.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .bg(rgb(theme::BG_CONTROL))
                                        .border_1()
                                        .border_color(rgb(theme::BORDER_HAIRLINE))
                                        .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.clean_temp_target(
                                                clean_path.clone(),
                                                clean_label.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child("Limpiar"),
                                        ),
                                ),
                        ),
                );
            }
        }

        let mut startup_rows = div().w_full().min_w_0().flex().flex_col();
        if startup_items.is_empty() {
            startup_rows = startup_rows.child(
                div()
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(if loading {
                        "Auditando programas de inicio..."
                    } else {
                        "No se detectaron entradas de inicio de usuario."
                    }),
            );
        } else {
            for item in startup_items {
                let item_id = item.id.clone();
                let next_enabled = !item.enabled;
                startup_rows = startup_rows.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .py(px(9.))
                        .border_b_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if item.enabled {
                                            rgb(theme::TEXT_PRIMARY)
                                        } else {
                                            rgb(theme::TEXT_MUTED)
                                        })
                                        .child(item.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(item.detail.clone()),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("startup-{}", item.id)))
                                .flex_shrink_0()
                                .px(px(12.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .cursor_pointer()
                                .bg(if item.enabled {
                                    rgb(theme::BG_CONTROL)
                                } else {
                                    rgb(theme::ACCENT_CYAN_BG)
                                })
                                .border_1()
                                .border_color(if item.enabled {
                                    rgb(theme::STATUS_WARN)
                                } else {
                                    rgb(theme::ACCENT_CYAN)
                                })
                                .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_startup_item(item_id.clone(), next_enabled, cx);
                                }))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if item.enabled {
                                            rgb(theme::STATUS_WARN)
                                        } else {
                                            rgb(theme::ACCENT_CYAN)
                                        })
                                        .child(if item.enabled {
                                            "Desactivar"
                                        } else {
                                            "Reactivar"
                                        }),
                                ),
                        ),
                );
            }
        }

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Mantenimiento y Arranque"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child("Auditá programas de inicio de forma reversible y liberá archivos temporales seguros (sin tocar archivos personales)."),
                            ),
                    )
                    .child(
                        div()
                            .id("rescan-maintenance-btn")
                            .flex_shrink_0()
                            .px(px(14.))
                            .py(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_maintenance(cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(if loading {
                                        "Escaneando..."
                                    } else {
                                        "Re-escanear"
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child("Limpieza segura de temporales"),
                    )
                    .child(cache_rows),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child("Programas al inicio (Startup Apps — reversible)"),
                    )
                    .child(startup_rows),
            )
    }

    fn render_snapshots(
        &self,
        system_state: &Option<SystemSettingsState>,
        snapshots: &[ConfigSnapshot],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let current_preview = match system_state {
            Some(s) => div()
                .w_full()
                .min_w_0()
                .p(px(16.))
                .rounded(px(8.))
                .bg(rgb(theme::BG_PANEL))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .child("Estado actual del sistema (lo que respalda cada snapshot)"),
                )
                .child(components::ledger_row(
                    "Plan de energía",
                    s.power_mode.clone(),
                ))
                .child(components::ledger_row(
                    "Suspensión en corriente (AC)",
                    format!("{} min", s.ac_sleep_minutes),
                ))
                .child(components::ledger_row(
                    "Interfaz de red / DNS",
                    format!("{} · {}", s.primary_network_service, s.dns_servers),
                ))
                .child(components::ledger_row(
                    "Red (ahorro / baja latencia)",
                    format!("{} / {}", s.network_power_saving, s.network_low_latency),
                ))
                .child(components::ledger_row(
                    "Game Mode / Prioridad",
                    format!("{} / {}", s.game_mode, s.foreground_priority),
                )),
            None => div()
                .w_full()
                .p(px(14.))
                .rounded(px(8.))
                .bg(rgb(theme::BG_PANEL))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .text_size(px(12.))
                .text_color(rgb(theme::TEXT_MUTED))
                .child("Leyendo estado actual del sistema..."),
        };

        let mut list = div().w_full().min_w_0().flex().flex_col().gap(px(10.));

        if snapshots.is_empty() {
            list = list.child(
                div()
                    .w_full()
                    .p(px(18.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_SECONDARY))
                    .child("Todavía no hay puntos de restauración guardados. Podés crear uno manual ahora con \"Crear snapshot ahora\" o se guardará uno automáticamente cada vez que apliques un perfil."),
            );
        } else {
            for snap in snapshots {
                let snap_clone = snap.clone();
                let snap_id_del = snap.id.clone();
                list = list.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .p(px(14.))
                        .rounded(px(8.))
                        .bg(rgb(theme::BG_PANEL))
                        .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                        .child(format!("{} · {}", snap.id, snap.profile_label)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(theme::TEXT_SECONDARY))
                                        .child(format!(
                                            "{} ajustes · Energía: {} · DNS: {} ({})",
                                            snap.applied_keys.len(),
                                            snap.previous_state.power_mode,
                                            snap.previous_state.dns_servers,
                                            snap.previous_state.primary_network_service
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_row()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("rb-{}", snap.id)))
                                        .px(px(12.))
                                        .py(px(7.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .bg(rgb(theme::BG_CONTROL))
                                        .border_1()
                                        .border_color(rgb(theme::STATUS_WARN))
                                        .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.rollback_snapshot(snap_clone.clone(), cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::STATUS_WARN))
                                                .child("Revertir"),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("del-{}", snap.id)))
                                        .px(px(10.))
                                        .py(px(7.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .bg(rgb(theme::BG_CONTROL))
                                        .border_1()
                                        .border_color(rgb(theme::BORDER_HAIRLINE))
                                        .hover(|s| s.bg(rgb(0x2F1215)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.delete_snapshot(snap_id_del.clone(), cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(rgb(theme::TEXT_SECONDARY))
                                                .child("Eliminar"),
                                        ),
                                ),
                        ),
                );
            }
        }

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Snapshots y Rollback"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child("Guardá puntos de restauración antes de optimizar para volver exactamente al estado anterior con 1 clic."),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id("open-snapshots-dir-btn")
                                    .px(px(12.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, _cx| {
                                        this.open_snapshots_folder();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Abrir carpeta"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("create-manual-snapshot-btn")
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::ACCENT_CYAN_BG))
                                    .border_1()
                                    .border_color(rgb(theme::ACCENT_CYAN))
                                    .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.create_manual_snapshot(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Crear snapshot ahora"),
                                    ),
                            ),
                    ),
            )
            .child(current_preview)
            .child(list)
    }

    fn render_disk_health(
        &self,
        disks: &[DiskSmartReport],
        loading: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let any_deep = disks.iter().any(|d| d.deep_smart_read);

        let mut drive_tabs = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.));
        for (idx, disk) in disks.iter().enumerate() {
            let selected = self.selected_disk_idx == idx;
            let letters = if disk.drive_letters.is_empty() {
                format!("Disco {}", disk.index)
            } else {
                disk.drive_letters.join(" ")
            };
            let temp_tag = disk
                .temperature_c
                .map(|t| format!("{t}°C"))
                .unwrap_or_else(|| "--°C".into());
            let health_tag = disk
                .health_percent
                .map(|p| format!("{p}%"))
                .unwrap_or_else(|| disk.health_status.label().to_string());

            drive_tabs = drive_tabs.child(
                div()
                    .id(SharedString::from(format!("smart-disk-tab-{idx}")))
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .bg(if selected {
                        rgb(theme::BG_CONTROL)
                    } else {
                        rgb(theme::BG_PANEL)
                    })
                    .border_1()
                    .border_color(if selected {
                        rgb(theme::ACCENT_CYAN)
                    } else {
                        rgb(theme::BORDER_HAIRLINE)
                    })
                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_disk_idx = idx;
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .w(px(8.))
                                    .h(px(8.))
                                    .rounded(px(4.))
                                    .bg(theme::status_color(disk.health_status)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(format!("{letters} · {health_tag} · {temp_tag}")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(format!("{} ({:.0} GB)", disk.model, disk.size_gb)),
                    ),
            );
        }

        let selected_disk = disks.get(self.selected_disk_idx).or_else(|| disks.first());

        let detail_body = match selected_disk {
            None => div()
                .w_full()
                .p(px(20.))
                .rounded(px(8.))
                .bg(rgb(theme::BG_PANEL))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .text_size(px(13.))
                .text_color(rgb(theme::TEXT_SECONDARY))
                .child(if loading {
                    "Escaneando discos físicos y sensores SMART..."
                } else {
                    "No se detectaron discos físicos. Probá presionar 'Refrescar'."
                })
                .into_any_element(),
            Some(disk) => {
                let letters_str = if disk.drive_letters.is_empty() {
                    format!("PhysicalDrive{}", disk.index)
                } else {
                    format!("{} (Disco {})", disk.drive_letters.join(", "), disk.index)
                };
                let temp_display = disk
                    .temperature_c
                    .map(|t| format!("{t} °C"))
                    .unwrap_or_else(|| "N/D".into());
                let temp_status = match disk.temperature_c {
                    Some(t) if t >= 65 => HealthStatus::Fail,
                    Some(t) if t >= 52 => HealthStatus::Warn,
                    _ => HealthStatus::Pass,
                };
                let extra_temps_str = if disk.extra_temps_c.is_empty() {
                    String::new()
                } else {
                    format!(
                        "Sensores: {}",
                        disk.extra_temps_c
                            .iter()
                            .map(|t| format!("{t}°C"))
                            .collect::<Vec<_>>()
                            .join(" / ")
                    )
                };
                let rot_str = match disk.rotation_rpm {
                    Some(rpm) if rpm > 0 => format!("{rpm} RPM"),
                    _ => format!("{} (Sin partes móviles)", disk.media_type),
                };

                let mut attr_rows = div().w_full().min_w_0().flex().flex_col();
                if disk.attributes.is_empty() {
                    attr_rows = attr_rows.child(
                        div()
                            .p(px(16.))
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(if cfg!(target_os = "windows") {
                                "Windows requiere privilegios de administrador para leer las tablas crudas NVMe / SMART (igual que CrystalDiskInfo). Hacé clic en \"Leer SMART completo (Admin)\" arriba para obtener temperatura, vida útil %, TBW, horas de encendido y todos los atributos."
                            } else {
                                "No se recibieron atributos SMART detallados para este volumen."
                            }),
                    );
                } else {
                    // Header row
                    attr_rows = attr_rows.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .px(px(12.))
                            .py(px(8.))
                            .bg(rgb(0x0E1117))
                            .border_b_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(div().w(px(36.)).flex_shrink_0().child("ID"))
                            .child(div().flex_1().min_w_0().child("ATRIBUTO SMART / NVME"))
                            .child(
                                div()
                                    .w(px(52.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child("ACTUAL"),
                            )
                            .child(div().w(px(52.)).flex_shrink_0().text_right().child("PEOR"))
                            .child(
                                div()
                                    .w(px(56.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child("UMBRAL"),
                            )
                            .child(
                                div()
                                    .w(px(105.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child("HEX CRUDO"),
                            )
                            .child(
                                div()
                                    .w(px(160.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child("VALOR"),
                            ),
                    );

                    for attr in &disk.attributes {
                        let opt_num =
                            |v: Option<u8>| v.map(|n| n.to_string()).unwrap_or_else(|| "—".into());
                        attr_rows = attr_rows.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.))
                                .px(px(12.))
                                .py(px(7.))
                                .border_b_1()
                                .border_color(rgb(theme::BORDER_HAIRLINE))
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .w(px(36.))
                                        .flex_shrink_0()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .w(px(7.))
                                                .h(px(7.))
                                                .rounded(px(4.))
                                                .bg(theme::status_color(attr.status)),
                                        )
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::ACCENT_CYAN))
                                                .child(attr.id.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                        .child(attr.name.clone()),
                                )
                                .child(
                                    div()
                                        .w(px(52.))
                                        .flex_shrink_0()
                                        .text_right()
                                        .text_color(rgb(theme::TEXT_SECONDARY))
                                        .child(opt_num(attr.current)),
                                )
                                .child(
                                    div()
                                        .w(px(52.))
                                        .flex_shrink_0()
                                        .text_right()
                                        .text_color(rgb(theme::TEXT_SECONDARY))
                                        .child(opt_num(attr.worst)),
                                )
                                .child(
                                    div()
                                        .w(px(56.))
                                        .flex_shrink_0()
                                        .text_right()
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(opt_num(attr.threshold)),
                                )
                                .child(
                                    div()
                                        .w(px(105.))
                                        .flex_shrink_0()
                                        .text_right()
                                        .text_size(px(11.))
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(attr.raw_hex.clone()),
                                )
                                .child(
                                    div()
                                        .w(px(160.))
                                        .flex_shrink_0()
                                        .text_right()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if attr.status == HealthStatus::Pass {
                                            rgb(theme::TEXT_PRIMARY)
                                        } else {
                                            theme::status_color(attr.status)
                                        })
                                        .child(attr.raw_display.clone()),
                                ),
                        );
                    }
                }

                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    // CrystalDiskInfo Hero: Health + Temperature left, full Identity & Counters right
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .gap(px(16.))
                            .child(
                                div()
                                    .w(px(230.))
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .p(px(16.))
                                            .rounded(px(8.))
                                            .bg(theme::status_bg(disk.health_status))
                                            .border_1()
                                            .border_color(theme::status_color(disk.health_status))
                                            .flex()
                                            .flex_col()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                                    .child("ESTADO DE SALUD"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(24.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme::status_color(
                                                        disk.health_status,
                                                    ))
                                                    .child(disk.health_label.clone()),
                                            )
                                            .when_some(disk.health_percent, |el, pct| {
                                                el.child(components::progress_bar(
                                                    pct as f32,
                                                    theme::status_color(disk.health_status),
                                                ))
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(theme::TEXT_MUTED))
                                                    .child(format!(
                                                        "SO: {} · {}",
                                                        disk.os_health,
                                                        if disk.deep_smart_read {
                                                            "SMART crudo verificado"
                                                        } else {
                                                            "Solo vista básica"
                                                        }
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .p(px(16.))
                                            .rounded(px(8.))
                                            .bg(rgb(theme::BG_PANEL))
                                            .border_1()
                                            .border_color(if disk.temperature_c.is_some() {
                                                theme::status_color(temp_status)
                                            } else {
                                                rgb(theme::BORDER_HAIRLINE)
                                            })
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.))
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                                    .child("TEMPERATURA"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(26.))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(if disk.temperature_c.is_some() {
                                                        theme::status_color(temp_status)
                                                    } else {
                                                        rgb(theme::TEXT_MUTED)
                                                    })
                                                    .child(temp_display),
                                            )
                                            .when(!extra_temps_str.is_empty(), |el| {
                                                el.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(rgb(theme::TEXT_MUTED))
                                                        .child(extra_temps_str),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .p(px(16.))
                                    .rounded(px(8.))
                                    .bg(rgb(theme::BG_PANEL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .pb(px(6.))
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(format!(
                                                "{} ({:.1} GB)",
                                                disk.model, disk.size_gb
                                            )),
                                    )
                                    .child(components::ledger_row("Unidades / Índice", letters_str))
                                    .child(components::ledger_row(
                                        "Interfaz / Tipo",
                                        format!("{} · {}", disk.interface, rot_str),
                                    ))
                                    .child(components::ledger_row(
                                        "Firmware / Serie",
                                        format!("{} · {}", disk.firmware, disk.serial),
                                    ))
                                    .child(components::ledger_row(
                                        "Horas encendido / Ciclos",
                                        format!(
                                            "{} · {} encendidos",
                                            disk.power_on_hours
                                                .map(smart::format_hours)
                                                .unwrap_or_else(|| "N/D".into()),
                                            disk.power_cycles
                                                .map(|c| c.to_string())
                                                .unwrap_or_else(|| "N/D".into())
                                        ),
                                    ))
                                    .child(components::ledger_row(
                                        "Total Leído / Escrito (TBW)",
                                        format!(
                                            "Leído {} · Escrito {}",
                                            disk.total_reads_gb
                                                .map(smart::format_data_volume_gb)
                                                .unwrap_or_else(|| "N/D".into()),
                                            disk.total_writes_gb
                                                .map(smart::format_data_volume_gb)
                                                .unwrap_or_else(|| "N/D".into())
                                        ),
                                    ))
                                    .child(components::ledger_row(
                                        "Desgaste / Repuestos / Errores",
                                        format!(
                                            "Desgaste {} · Spare {} · Errores medios/sectores: {}",
                                            disk.wear_used_pct
                                                .map(|w| format!("{w}%"))
                                                .unwrap_or_else(|| "N/D".into()),
                                            disk.available_spare_pct
                                                .map(|s| format!("{s}%"))
                                                .unwrap_or_else(|| "N/D".into()),
                                            disk.media_errors
                                                .or_else(|| {
                                                    Some(
                                                        disk.reallocated_sectors.unwrap_or(0)
                                                            + disk.pending_sectors.unwrap_or(0)
                                                            + disk
                                                                .uncorrectable_sectors
                                                                .unwrap_or(0),
                                                    )
                                                })
                                                .map(|e| e.to_string())
                                                .unwrap_or_else(|| "0".into())
                                        ),
                                    )),
                            ),
                    )
                    // Full SMART / NVMe Attribute Table
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .rounded(px(8.))
                            .bg(rgb(theme::BG_PANEL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px(px(14.))
                                    .py(px(10.))
                                    .border_b_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(format!(
                                        "Atributos SMART / NVMe ({} entradas)",
                                        disk.attributes.len()
                                    )),
                            )
                            .child(attr_rows),
                    )
                    .into_any_element()
            }
        };

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child("Salud de Discos (SMART / NVMe)"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child("Diagnóstico directo por IOCTL nativo NVMe/ATA: vida útil %, TBW, temperatura, horas encendido y tabla SMART completa."),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id("smart-refresh-btn")
                                    .px(px(12.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_smart_disks(false, cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(if loading {
                                                "Escaneando..."
                                            } else {
                                                "Refrescar"
                                            }),
                                    ),
                            )
                            .when(cfg!(target_os = "windows"), |el| {
                                el.child(
                                    div()
                                        .id("smart-deep-uac-btn")
                                        .px(px(14.))
                                        .py(px(8.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .bg(if !any_deep {
                                            rgb(theme::ACCENT_CYAN_BG)
                                        } else {
                                            rgb(theme::BG_CONTROL)
                                        })
                                        .border_1()
                                        .border_color(rgb(theme::ACCENT_CYAN))
                                        .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_smart_disks(true, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(if loading {
                                                    "Leyendo SMART..."
                                                } else if any_deep {
                                                    "Leer umbrales ATA (Admin)"
                                                } else {
                                                    "Leer SMART completo (Admin)"
                                                }),
                                        ),
                                )
                            }),
                    ),
            )
            .child(drive_tabs)
            .child(detail_body)
    }

    fn render_settings(
        &self,
        update_status: &Option<String>,
        available: &Option<UpdateInfo>,
        busy: bool,
        update_installed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let token_configured = self.config.effective_update_token().is_some();

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child("Actualizaciones y Configuración"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .child(components::ledger_row(
                        "Versión instalada",
                        format!("v{CURRENT_VERSION}"),
                    ))
                    .child(components::ledger_row(
                        "Repositorio de Releases",
                        updater::REPO_SLUG,
                    ))
                    .child(components::ledger_row(
                        "Binario objetivo",
                        updater::platform_binary_asset_name(),
                    ))
                    .child(components::ledger_row(
                        "Token de acceso privado (PAT)",
                        if token_configured {
                            "Configurado (listo para Releases privados)"
                        } else {
                            "No configurado"
                        },
                    ))
                    .child(components::ledger_row(
                        "Archivo de configuración",
                        AppConfig::config_path().display().to_string(),
                    ))
                    .when_some(update_status.clone(), |el, msg| {
                        el.child(
                            div()
                                .p(px(10.))
                                .rounded(px(6.))
                                .bg(rgb(0x0E1117))
                                .border_1()
                                .border_color(rgb(theme::BORDER_HAIRLINE))
                                .text_size(px(12.))
                                .text_color(rgb(theme::ACCENT_CYAN))
                                .child(msg),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .child(
                                div()
                                    .id("check-updates-btn")
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_update_check(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(if busy {
                                                "Verificando..."
                                            } else {
                                                "Buscar actualizaciones"
                                            }),
                                    ),
                            )
                            .when(available.is_some(), |el| {
                                el.child(
                                    div()
                                        .id("install-update-btn")
                                        .px(px(14.))
                                        .py(px(8.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .bg(rgb(theme::ACCENT_CYAN_BG))
                                        .border_1()
                                        .border_color(rgb(theme::ACCENT_CYAN))
                                        .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trigger_update_install(cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child("Descargar, verificar SHA-256 y actualizar"),
                                        ),
                                )
                            })
                            .when(update_installed, |el| {
                                el.child(
                                    div()
                                        .id("restart-after-update-btn")
                                        .px(px(14.))
                                        .py(px(8.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .bg(rgb(0x0D2B22))
                                        .border_1()
                                        .border_color(rgb(theme::STATUS_PASS))
                                        .hover(|s| s.bg(rgb(0x133E31)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.restart_app(cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::STATUS_PASS))
                                                .child("Reiniciar HardwareForge ahora"),
                                        ),
                                )
                            }),
                    ),
            )
    }
}

fn snapshot_prev_score(guard: &mut AsyncBridge, kind: TestKind) {
    if let Some(entry) = guard.test_results.get(&kind).and_then(|prev| {
        prev.numeric_score.map(|score| HistoryEntry {
            recorded_at: chrono::Utc::now(),
            kind,
            score,
            primary_metric: prev.primary_metric.clone(),
        })
    }) {
        guard.previous_scores.insert(kind, entry);
    }
}

fn persist_benchmark_result(result: &TestResult) {
    let mut history = BenchmarkHistory::load();
    history.record(result);
    let _ = history.save_to(&BenchmarkHistory::default_path());
}

fn spawn_system_state_refresh(
    adapter: Arc<dyn SystemAdapter>,
    optimizer: Arc<Optimizer>,
    bridge: Arc<Mutex<AsyncBridge>>,
) {
    thread::spawn(move || {
        let state = adapter.read_system_state().ok();
        let snaps = optimizer.list_snapshots().unwrap_or_default();
        if let Ok(mut guard) = bridge.lock() {
            if let Some(s) = state {
                guard.system_state = Some(s);
            }
            guard.snapshots = snaps;
            guard.system_loading = false;
        }
    });
}

impl Render for HardwareForgeApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Full-window solid color overlay for the interactive Dead-Pixel Monitor Test.
        if let Some(stage) = self.dead_pixel_stage {
            let colors: [(u32, &str, u32); 5] = [
                (
                    0x000000,
                    "Negro (1/5) — clic o Espacio para siguiente · Esc para salir",
                    0x94A3B8,
                ),
                (
                    0xFFFFFF,
                    "Blanco (2/5) — clic o Espacio para siguiente · Esc para salir",
                    0x1E293B,
                ),
                (
                    0xFF0000,
                    "Rojo (3/5) — clic o Espacio para siguiente · Esc para salir",
                    0xFFFFFF,
                ),
                (
                    0x00FF00,
                    "Verde (4/5) — clic o Espacio para siguiente · Esc para salir",
                    0x0F172A,
                ),
                (0x0000FF, "Azul (5/5) — clic o Esc para salir", 0xFFFFFF),
            ];
            let (bg_hex, label, fg_hex) = colors[stage % colors.len()];
            let next_stage = (stage + 1 < colors.len()).then_some(stage + 1);
            return div()
                .id("dead-pixel-overlay")
                .track_focus(&self.focus_handle)
                .size_full()
                .bg(rgb(bg_hex))
                .cursor_pointer()
                .flex()
                .items_end()
                .justify_center()
                .pb(px(32.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dead_pixel_stage = next_stage;
                    cx.notify();
                }))
                .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                    match ev.keystroke.key.as_str() {
                        "escape" => this.dead_pixel_stage = None,
                        "space" | "right" | "enter" => this.dead_pixel_stage = next_stage,
                        "left" if stage > 0 => this.dead_pixel_stage = Some(stage - 1),
                        _ => return,
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .px(px(16.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(fg_hex))
                        .child(label),
                )
                .into_any_element();
        }

        let b = self.bridge.lock().map(|g| g.clone()).unwrap_or_default();

        let content = match self.active_tab {
            ActiveTab::Dashboard => self
                .render_dashboard(
                    &b.latest_hardware,
                    &b.installed_sensor_app,
                    b.sensor_backend_busy,
                    cx,
                )
                .into_any_element(),
            ActiveTab::DiskHealth => self
                .render_disk_health(&b.smart_disks, b.smart_loading, cx)
                .into_any_element(),
            ActiveTab::Tests => self
                .render_tests(
                    &b.latest_hardware,
                    &b.test_results,
                    &b.previous_scores,
                    &b.benchmark_history,
                    &b.active_progress,
                    b.suite_running,
                    &b.heavy_progress,
                    &b.heavy_report,
                    &b.dns_results,
                    b.dns_running,
                    cx,
                )
                .into_any_element(),
            ActiveTab::Profiles => self
                .render_profiles(&b.system_state, b.system_loading, b.applying_changes, cx)
                .into_any_element(),
            ActiveTab::Maintenance => self
                .render_maintenance(&b.startup_items, &b.temp_caches, b.maintenance_loading, cx)
                .into_any_element(),
            ActiveTab::Snapshots => self
                .render_snapshots(&b.system_state, &b.snapshots, cx)
                .into_any_element(),
            ActiveTab::Settings => self
                .render_settings(
                    &b.update_status,
                    &b.available_update,
                    b.updater_busy,
                    b.update_installed,
                    cx,
                )
                .into_any_element(),
        };

        div()
            .flex()
            .flex_row()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(theme::BG_CANVAS))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .child(self.render_rail(&b.latest_hardware, b.available_update.is_some(), cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("main-scroll-workspace")
                            .size_full()
                            .overflow_y_scroll()
                            .p(px(24.))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(16.))
                                    .when_some(b.banner_message, |el, (msg, is_err)| {
                                        el.child(
                                            div()
                                                .w_full()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(12.))
                                                .p(px(12.))
                                                .rounded(px(6.))
                                                .bg(if is_err {
                                                    rgb(0x2F1215)
                                                } else {
                                                    rgb(0x0D2B22)
                                                })
                                                .border_1()
                                                .border_color(if is_err {
                                                    rgb(theme::STATUS_FAIL)
                                                } else {
                                                    rgb(theme::STATUS_PASS)
                                                })
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .text_size(px(12.))
                                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                                        .child(msg),
                                                )
                                                .child(
                                                    div()
                                                        .id("dismiss-banner-btn")
                                                        .flex_shrink_0()
                                                        .px(px(7.))
                                                        .py(px(2.))
                                                        .rounded(px(4.))
                                                        .cursor_pointer()
                                                        .text_size(px(12.))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(rgb(theme::TEXT_SECONDARY))
                                                        .hover(|s| {
                                                            s.bg(rgb(theme::BG_CONTROL_HOVER))
                                                        })
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            if let Ok(mut guard) =
                                                                this.bridge.lock()
                                                            {
                                                                guard.banner_message = None;
                                                            }
                                                            cx.notify();
                                                        }))
                                                        .child("×"),
                                                ),
                                        )
                                    })
                                    .child(content),
                            ),
                    ),
            )
            .into_any_element()
    }
}

/// Launches the native GPUI desktop window for HardwareForge.
pub fn run_gui() {
    gpui::Application::new().run(|cx: &mut App| {
        cx.activate(true);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("ctrl-q", Quit, None),
        ]);
        cx.set_menus(vec![Menu {
            name: SharedString::from("HardwareForge"),
            items: vec![MenuItem::action("Salir de HardwareForge", Quit)],
        }]);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = gpui::Bounds::centered(None, gpui::size(px(1220.), px(820.)), cx);
        let _ = cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(SharedString::from("HardwareForge")),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |_window, cx| cx.new(HardwareForgeApp::new),
        );
    });
}
