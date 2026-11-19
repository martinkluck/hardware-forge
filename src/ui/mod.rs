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
                        if tab == ActiveTab::Profiles || tab == ActiveTab::Snapshots {
                            this.request_system_refresh(cx);
                        } else if tab == ActiveTab::Maintenance {
                            this.refresh_maintenance(cx);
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
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(snap) = hw else {
            return div()
                .p(px(24.))
                .text_color(rgb(theme::TEXT_SECONDARY))
                .child("Leyendo telemetría de hardware...");
        };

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
                                    .child(format!("{} ({})", disk.mount_point, disk.name)),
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
            // Primary dual oscilloscope strip: CPU & RAM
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
                            .gap(px(10.))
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
                                            .child(format!("{:.1}%", snap.cpu_usage_percent)),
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
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(format!(
                                        "Frecuencia base/actual: {} MHz · {} hilos activos",
                                        snap.cpu_frequency_mhz, snap.logical_cores
                                    )),
                            ),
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
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(format!(
                                        "Uso {:.1}% · Swap {:.2} GB · {}",
                                        snap.ram_usage_percent,
                                        snap.swap_used_gb,
                                        snap.extras.ram_details
                                    )),
                            ),
                    ),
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
                                snap.extras.gpu_summary.clone(),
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
            // Top resource-consuming processes panel
            .child({
                let procs = match self.process_sort {
                    ProcessSort::Ram => &snap.top_processes_ram,
                    ProcessSort::Cpu => &snap.top_processes_cpu,
                };
                let mut proc_rows = div().w_full().min_w_0().flex().flex_col();
                for p in procs {
                    proc_rows = proc_rows.child(components::ledger_row(
                        format!("{} (PID {})", p.name, p.pid),
                        format!("{:.0} MB RAM · {:.1}% CPU", p.memory_mb, p.cpu_percent),
                    ));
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
    }

    fn render_tests(
        &self,
        results: &HashMap<TestKind, TestResult>,
        previous_scores: &HashMap<TestKind, HistoryEntry>,
        progress: &Option<TestProgress>,
        suite_running: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let any_running = progress.is_some() || suite_running;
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
                                    .px(px(13.))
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
            .child(rows)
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
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(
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
                                .when(rec.already_optimal, |el| {
                                    el.child(components::status_pill(HealthStatus::Pass))
                                }),
                        ),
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
                            .id("apply-selected-btn")
                            .flex_shrink_0()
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

    fn render_settings(
        &self,
        update_status: &Option<String>,
        available: &Option<UpdateInfo>,
        busy: bool,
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
                            }),
                    ),
            )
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

/// Launches the native GPUI desktop window for HardwareForge.
pub fn run_gui() {
    gpui::Application::new().run(|cx: &mut App| {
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
