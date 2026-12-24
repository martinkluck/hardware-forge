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
mod views;

use crate::benchmarks::history::{BenchmarkHistory, HistoryEntry};
use crate::benchmarks::{self, StressMode, TestKind, TestProgress, TestResult};
use crate::config::AppConfig;
use crate::hardware::{HardwareSnapshot, HealthStatus, TelemetryCollector};
use crate::maintenance::{self, StartupItem, TempCacheTarget};
use crate::optimizer::{ConfigSnapshot, Optimizer};
use crate::platform::{self, ExecutionPlan, SettingKey, SystemAdapter, SystemSettingsState};
use crate::profiles::{self, ProfileKind, Recommendation};
use crate::updater::{self, CURRENT_VERSION, UpdateCheckOutcome, UpdateInfo};
use gpui::{
    App, Context, FontWeight, Image, ImageFormat, IntoElement, SharedString, Window, div, img,
    prelude::*, px, rgb,
};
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
    Tests,
    Profiles,
    Maintenance,
    Snapshots,
    Settings,
}

impl ActiveTab {
    const ALL: [ActiveTab; 6] = [
        Self::Dashboard,
        Self::Tests,
        Self::Profiles,
        Self::Maintenance,
        Self::Snapshots,
        Self::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Telemetría",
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

/// Shared state bridged between background worker threads and the GPUI main view.
#[derive(Default)]
struct AsyncBridge {
    latest_hardware: Option<HardwareSnapshot>,
    system_state: Option<SystemSettingsState>,
    system_loading: bool,
    applying_changes: bool,
    snapshots: Vec<ConfigSnapshot>,
    test_results: HashMap<TestKind, TestResult>,
    previous_scores: HashMap<TestKind, HistoryEntry>,
    active_progress: Option<TestProgress>,
    suite_running: bool,
    startup_items: Vec<StartupItem>,
    temp_caches: Vec<TempCacheTarget>,
    maintenance_loading: bool,
    update_status: Option<String>,
    available_update: Option<UpdateInfo>,
    updater_busy: bool,
    banner_message: Option<(String, bool)>, // (text, is_error)
}

/// Root GPUI view entity for HardwareForge.
pub struct HardwareForgeApp {
    active_tab: ActiveTab,
    process_sort: ProcessSort,
    stress_mode: StressMode,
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
        let bridge = Arc::new(Mutex::new(AsyncBridge {
            system_loading: true,
            snapshots: initial_snapshots,
            previous_scores: initial_history.latest_by_kind(),
            ..Default::default()
        }));

        // 1. Background OS settings read (never blocks window startup on Windows/macOS).
        spawn_system_state_refresh(
            Arc::clone(&adapter),
            Arc::clone(&optimizer),
            Arc::clone(&bridge),
        );

        // 2. Dedicated 1 Hz hardware telemetry thread (refreshes HardwareExtras every 20s).
        let tel_bridge = Arc::clone(&bridge);
        let tel_adapter = Arc::clone(&adapter);
        thread::spawn(move || {
            let extras = tel_adapter.read_hardware_extras();
            let mut collector = TelemetryCollector::new(extras);
            let mut tick: u64 = 0;
            loop {
                tick = tick.wrapping_add(1);
                if tick.is_multiple_of(20) {
                    let refreshed_extras = tel_adapter.read_hardware_extras();
                    collector.update_extras(refreshed_extras);
                }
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
                    .map(|g| g.active_progress.is_some() || g.system_loading || g.applying_changes)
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
            process_sort: ProcessSort::Ram,
            stress_mode: StressMode::Quick,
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
            let recs = profiles::evaluate_profile(self.config.active_profile, &state);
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
            let recs = profiles::evaluate_profile(profile, &state);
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
            .map(|s| profiles::evaluate_profile(self.config.active_profile, s))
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
        let recs = profiles::evaluate_profile(self.config.active_profile, &state);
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
        if let Ok(mut guard) = self.bridge.lock()
            && let Some(prog) = &mut guard.active_progress
        {
            prog.stage = "Cancelando...".into();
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
                            "Actualización v{} instalada y verificada. Reiniciá HardwareForge para usarla.",
                            info.latest_version
                        ));
                        guard.available_update = None;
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
        let (
            hw,
            system_state,
            system_loading,
            applying,
            snapshots,
            test_results,
            previous_scores,
            active_progress,
            suite_running,
            startup_items,
            temp_caches,
            maintenance_loading,
            update_status,
            available,
            busy,
            banner,
        ) = match self.bridge.lock() {
            Ok(g) => (
                g.latest_hardware.clone(),
                g.system_state.clone(),
                g.system_loading,
                g.applying_changes,
                g.snapshots.clone(),
                g.test_results.clone(),
                g.previous_scores.clone(),
                g.active_progress.clone(),
                g.suite_running,
                g.startup_items.clone(),
                g.temp_caches.clone(),
                g.maintenance_loading,
                g.update_status.clone(),
                g.available_update.clone(),
                g.updater_busy,
                g.banner_message.clone(),
            ),
            Err(_) => (
                None,
                None,
                false,
                false,
                Vec::new(),
                HashMap::new(),
                HashMap::new(),
                None,
                false,
                Vec::new(),
                Vec::new(),
                false,
                None,
                None,
                false,
                None,
            ),
        };

        let content = match self.active_tab {
            ActiveTab::Dashboard => self.render_dashboard(&hw, cx).into_any_element(),
            ActiveTab::Tests => self
                .render_tests(
                    &test_results,
                    &previous_scores,
                    &active_progress,
                    suite_running,
                    cx,
                )
                .into_any_element(),
            ActiveTab::Profiles => self
                .render_profiles(&system_state, system_loading, applying, cx)
                .into_any_element(),
            ActiveTab::Maintenance => self
                .render_maintenance(&startup_items, &temp_caches, maintenance_loading, cx)
                .into_any_element(),
            ActiveTab::Snapshots => self
                .render_snapshots(&system_state, &snapshots, cx)
                .into_any_element(),
            ActiveTab::Settings => self
                .render_settings(&update_status, &available, busy, cx)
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
            .child(self.render_rail(&hw, available.is_some(), cx))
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
                                    .when_some(banner, |el, (msg, is_err)| {
                                        el.child(
                                            div()
                                                .w_full()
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
                                                .text_size(px(12.))
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(msg),
                                        )
                                    })
                                    .child(content),
                            ),
                    ),
            )
    }
}

gpui::actions!(hardware_forge, [QuitApp]);

/// Launches the native GPUI desktop window for HardwareForge.
pub fn run_gui() {
    gpui::Application::new().run(|cx: &mut App| {
        cx.on_action(|_: &QuitApp, cx| cx.quit());
        #[cfg(target_os = "macos")]
        {
            cx.bind_keys([gpui::KeyBinding::new("cmd-q", QuitApp, None)]);
            cx.set_menus(vec![gpui::Menu {
                name: "HardwareForge".into(),
                items: vec![gpui::MenuItem::action("Salir de HardwareForge", QuitApp)],
            }]);
        }
        #[cfg(target_os = "windows")]
        {
            cx.bind_keys([gpui::KeyBinding::new("ctrl-q", QuitApp, None)]);
        }

        let bounds = gpui::Bounds::centered(None, gpui::size(px(1220.), px(820.)), cx);
        let _ = cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                window_min_size: Some(gpui::size(px(980.), px(680.))),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(SharedString::from("HardwareForge")),
                    appears_transparent: false,
                    traffic_light_position: None,
                }),
                ..Default::default()
            },
            |_window, cx| cx.new(HardwareForgeApp::new),
        );
        cx.activate(true);
    });
}
