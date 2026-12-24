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
mod dashboard;
mod disks_view;
mod maintenance_view;
mod profiles_view;
mod settings_view;
mod snapshots_view;
mod tests_view;
pub mod theme;

use crate::benchmarks::dns::{self, DnsProviderResult};
use crate::benchmarks::heavy::{self, HeavyBenchmarkReport, HeavyProgress};
use crate::benchmarks::history::{BenchmarkHistory, HistoryEntry};
use crate::benchmarks::peripherals::{self, AudioChannel, MousePollingTracker};
use crate::benchmarks::{self, StressMode, TestKind, TestProgress, TestResult};
use crate::config::AppConfig;
use crate::hardware::smart::{self, DiskSmartReport};
use crate::hardware::{
    self, HardwareSnapshot, SensorBackend, SessionPeaks, TelemetryCollector, TelemetryCsvRecorder,
};
use crate::i18n::{self, Locale};
use crate::maintenance::{
    self, StartupItem, SystemRepairAction, SystemRepairResult, TempCacheTarget,
};
use crate::optimizer::{ConfigSnapshot, Optimizer};
use crate::platform::{self, ExecutionPlan, SettingKey, SystemAdapter, SystemSettingsState};
use crate::profiles::{self, CustomProfileSettings, ProfileKind, Recommendation};
use crate::updater::{self, UpdateCheckOutcome, UpdateInfo};
use gpui::{
    App, Context, FocusHandle, FontWeight, Image, ImageFormat, IntoElement, KeyBinding,
    KeyDownEvent, Menu, MenuItem, SharedString, Window, actions, div, prelude::*, px, rgb,
};

actions!(hardware_forge, [Quit]);
use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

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

    pub fn label_for(self, locale: Locale) -> &'static str {
        let c = i18n::copy(locale);
        match self {
            Self::Dashboard => c.nav_dashboard,
            Self::DiskHealth => c.nav_disk_health,
            Self::Tests => c.nav_tests,
            Self::Profiles => c.nav_profiles,
            Self::Maintenance => c.nav_maintenance,
            Self::Snapshots => c.nav_snapshots,
            Self::Settings => c.nav_settings,
        }
    }

    pub fn label(self) -> &'static str {
        self.label_for(Locale::Es)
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

/// Control messages sent from the GPUI thread to the 1 Hz background telemetry thread.
enum TelemetryCommand {
    ResetPeaks,
    StartRecording { locale: Locale },
    StopRecording { locale: Locale },
}

/// Shared state bridged between background worker threads and the GPUI main view.
#[derive(Clone, Default)]
struct AsyncBridge {
    latest_hardware: Option<HardwareSnapshot>,
    session_peaks: SessionPeaks,
    recording_active: bool,
    recording_samples: u64,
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
    repair_running: Option<SystemRepairAction>,
    last_repair_result: Option<SystemRepairResult>,
    update_status: Option<String>,
    available_update: Option<UpdateInfo>,
    updater_busy: bool,
    update_installed: bool,
    installed_sensor_app: Option<(SensorBackend, std::path::PathBuf)>,
    sensor_backend_busy: bool,
    banner_message: Option<(String, bool)>, // (text, is_error)
}

/// Shared mutex + lock-free atomic version counter so `Render::render` never locks
/// or clones `AsyncBridge` on steady-state frames when background state hasn't changed.
#[derive(Clone)]
struct SharedBridge {
    inner: Arc<Mutex<AsyncBridge>>,
    version: Arc<AtomicU64>,
}

struct BridgeGuard<'a> {
    guard: MutexGuard<'a, AsyncBridge>,
    version: &'a AtomicU64,
    dirty: bool,
}

impl Deref for BridgeGuard<'_> {
    type Target = AsyncBridge;
    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for BridgeGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.dirty = true;
        &mut self.guard
    }
}

impl Drop for BridgeGuard<'_> {
    fn drop(&mut self) {
        if self.dirty {
            self.version.fetch_add(1, Ordering::Release);
        }
    }
}

impl SharedBridge {
    fn new(state: AsyncBridge) -> Self {
        Self {
            inner: Arc::new(Mutex::new(state)),
            version: Arc::new(AtomicU64::new(1)),
        }
    }

    fn lock(&self) -> Result<BridgeGuard<'_>, PoisonError<MutexGuard<'_, AsyncBridge>>> {
        self.inner.lock().map(|guard| BridgeGuard {
            guard,
            version: &self.version,
            dirty: false,
        })
    }

    fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }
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
    last_mouse_notify: Instant,
    last_keys: Vec<String>,
    dead_pixel_stage: Option<usize>,
    root_focus: FocusHandle,
    detail_focus: FocusHandle,
    keyboard_pad_focus: FocusHandle,
    dead_pixel_focus: FocusHandle,
    adapter: Arc<dyn SystemAdapter>,
    optimizer: Arc<Optimizer>,
    config: AppConfig,
    logo_image: Arc<Image>,
    selected_keys: HashSet<SettingKey>,
    expanded_tests: HashSet<TestKind>,
    selection_initialized: bool,
    bridge: SharedBridge,
    cached_bridge: Arc<AsyncBridge>,
    cached_version: u64,
    telemetry_tx: Sender<TelemetryCommand>,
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
        let initial_bridge_state = AsyncBridge {
            system_loading: true,
            snapshots: initial_snapshots,
            previous_scores: initial_history.latest_by_kind(),
            benchmark_history: initial_history,
            installed_sensor_app,
            ..Default::default()
        };
        let cached_bridge = Arc::new(initial_bridge_state.clone());
        let bridge = SharedBridge::new(initial_bridge_state);
        let cached_version = bridge.version();

        // 1. Background OS settings read (never blocks window startup on Windows/macOS).
        spawn_system_state_refresh(Arc::clone(&adapter), Arc::clone(&optimizer), bridge.clone());

        // 2. Dedicated 1 Hz hardware telemetry thread (refreshes slow extras like battery/link every 30s
        //    and handles session peaks + live CSV recording off the UI thread).
        let tel_bridge = bridge.clone();
        let tel_adapter = Arc::clone(&adapter);
        let (telemetry_tx, telemetry_rx) = mpsc::channel::<TelemetryCommand>();
        thread::spawn(move || {
            let extras = tel_adapter.read_hardware_extras();
            let mut collector = TelemetryCollector::new(extras);
            let mut peaks = SessionPeaks::default();
            let mut recorder: Option<TelemetryCsvRecorder> = None;
            let mut recording_locale = Locale::Es;
            let mut tick = 0u32;
            let mut next_sample_at = Instant::now();

            loop {
                if Instant::now() >= next_sample_at {
                    tick = tick.wrapping_add(1);
                    if tick.is_multiple_of(30) {
                        collector.set_extras(tel_adapter.read_hardware_extras());
                    }
                    let snap = collector.sample();
                    peaks.update(&snap);

                    let mut rec_err: Option<String> = None;
                    if let Some(rec) = recorder.as_mut()
                        && let Err(err) = rec.record(&snap)
                    {
                        rec_err = Some(err.to_string());
                        recorder = None;
                    }

                    if let Ok(mut guard) = tel_bridge.lock() {
                        guard.latest_hardware = Some(snap);
                        guard.session_peaks = peaks.clone();
                        guard.recording_active = recorder.is_some();
                        guard.recording_samples = recorder
                            .as_ref()
                            .map_or(0, TelemetryCsvRecorder::samples_written);
                        if let Some(err) = rec_err {
                            guard.banner_message = Some((
                                dashboard::format_recording_error(recording_locale, &err),
                                true,
                            ));
                        }
                    }
                    next_sample_at = Instant::now() + Duration::from_secs(1);
                }

                let wait = next_sample_at.saturating_duration_since(Instant::now());
                match telemetry_rx.recv_timeout(wait) {
                    Ok(TelemetryCommand::ResetPeaks) => {
                        peaks.reset();
                        if let Ok(mut guard) = tel_bridge.lock() {
                            guard.session_peaks = peaks.clone();
                        }
                    }
                    Ok(TelemetryCommand::StartRecording { locale }) => {
                        if recorder.is_none() {
                            recording_locale = locale;
                            match TelemetryCsvRecorder::start_default() {
                                Ok(rec) => {
                                    recorder = Some(rec);
                                    if let Ok(mut guard) = tel_bridge.lock() {
                                        guard.recording_active = true;
                                        guard.recording_samples = 0;
                                    }
                                }
                                Err(err) => {
                                    if let Ok(mut guard) = tel_bridge.lock() {
                                        guard.recording_active = false;
                                        guard.recording_samples = 0;
                                        guard.banner_message = Some((
                                            dashboard::format_recording_error(
                                                locale,
                                                &err.to_string(),
                                            ),
                                            true,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    Ok(TelemetryCommand::StopRecording { locale }) => {
                        if let Some(rec) = recorder.take() {
                            let samples = rec.samples_written();
                            let res = rec.finish();
                            if let Ok(mut guard) = tel_bridge.lock() {
                                guard.recording_active = false;
                                guard.recording_samples = 0;
                                match res {
                                    Ok(path) => {
                                        guard.banner_message = Some((
                                            dashboard::format_recording_saved(
                                                locale, &path, samples,
                                            ),
                                            false,
                                        ));
                                    }
                                    Err(err) => {
                                        guard.banner_message = Some((
                                            dashboard::format_recording_error(
                                                locale,
                                                &err.to_string(),
                                            ),
                                            true,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        // 3. Silent startup update check when enabled and token is available.
        if config.auto_check_updates {
            let token = config.effective_update_token();
            let upd_bridge = bridge.clone();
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

        // 4. Event-gated adaptive UI refresh loop: checks the lock-free atomic version
        //    and only notifies GPUI when background state actually changed.
        let tick_bridge = bridge.clone();
        cx.spawn(async move |this, cx| {
            let mut last_notified = tick_bridge.version();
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
                            || g.updater_busy
                            || g.maintenance_loading
                            || g.repair_running.is_some()
                    })
                    .unwrap_or(false);
                let interval = if fast {
                    Duration::from_millis(150)
                } else {
                    Duration::from_millis(400)
                };
                cx.background_executor().timer(interval).await;
                let current_v = tick_bridge.version();
                if current_v != last_notified {
                    last_notified = current_v;
                    let updated = this.update(cx, |view, cx| {
                        view.sync_initial_selection();
                        cx.notify();
                    });
                    if updated.is_err() {
                        break;
                    }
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
            last_mouse_notify: Instant::now(),
            last_keys: Vec::new(),
            dead_pixel_stage: None,
            root_focus: cx.focus_handle(),
            detail_focus: cx.focus_handle(),
            keyboard_pad_focus: cx.focus_handle(),
            dead_pixel_focus: cx.focus_handle(),
            adapter,
            optimizer,
            config,
            logo_image,
            selected_keys: HashSet::new(),
            expanded_tests: HashSet::new(),
            selection_initialized: false,
            bridge,
            cached_bridge,
            cached_version,
            telemetry_tx,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn reset_session_peaks(&mut self, cx: &mut Context<Self>) {
        let _ = self.telemetry_tx.send(TelemetryCommand::ResetPeaks);
        cx.notify();
    }

    pub(super) fn toggle_csv_recording(&mut self, cx: &mut Context<Self>) {
        let locale = self.locale();
        let active = self
            .bridge
            .lock()
            .map(|g| g.recording_active)
            .unwrap_or(false);
        let cmd = if active {
            TelemetryCommand::StopRecording { locale }
        } else {
            TelemetryCommand::StartRecording { locale }
        };
        let _ = self.telemetry_tx.send(cmd);
        cx.notify();
    }

    pub(super) fn locale(&self) -> Locale {
        self.config.effective_locale()
    }

    pub(super) fn theme_palette(&self) -> theme::ThemePalette {
        theme::ThemePalette::for_mode(self.config.theme)
    }

    pub(super) fn set_language(&mut self, locale: Locale, cx: &mut Context<Self>) {
        self.config.language = Some(locale);
        let _ = self.config.save();
        cx.notify();
    }

    pub(super) fn set_theme(&mut self, mode: theme::ThemeMode, cx: &mut Context<Self>) {
        self.config.theme = mode;
        let _ = self.config.save();
        cx.notify();
    }

    pub(super) fn export_config_json(&mut self, cx: &mut Context<Self>) {
        let extra = settings_view::settings_extra_copy(self.locale());
        match self.config.export_portable_json() {
            Ok(path) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((
                        format!("{}: {}", extra.banner_export_ok, path.display()),
                        false,
                    ));
                }
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message =
                        Some((format!("{}: {err}", extra.banner_export_err), true));
                }
            }
        }
        cx.notify();
    }

    pub(super) fn import_config_json(&mut self, cx: &mut Context<Self>) {
        let extra = settings_view::settings_extra_copy(self.locale());
        let Some(path) = AppConfig::find_latest_portable_config() else {
            if let Ok(mut guard) = self.bridge.lock() {
                guard.banner_message = Some((extra.banner_import_not_found.into(), true));
            }
            cx.notify();
            return;
        };
        match self.config.import_portable_json_preserving_token(&path) {
            Ok(imported) => {
                self.config = imported;
                let _ = self.config.save();
                if let Some(state) = self.bridge.lock().ok().and_then(|g| g.system_state.clone()) {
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
                let updated_extra = settings_view::settings_extra_copy(self.locale());
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((
                        format!("{}: {}", updated_extra.banner_import_ok, path.display()),
                        false,
                    ));
                }
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((
                        format!("{} '{}': {err}", extra.banner_import_err, path.display()),
                        true,
                    ));
                }
            }
        }
        cx.notify();
    }

    /// Refreshes `cached_bridge` only when `bridge.version()` changed (zero lock/clone on steady frames).
    fn bridge_snapshot(&mut self) -> Arc<AsyncBridge> {
        let v = self.bridge.version();
        if v != self.cached_version
            && let Ok(guard) = self.bridge.lock()
        {
            self.cached_bridge = Arc::new(guard.clone());
            self.cached_version = v;
        }
        Arc::clone(&self.cached_bridge)
    }

    /// Switches active navigation tab cleanly (used by both rail clicks and Cmd/Ctrl+1..7).
    pub(super) fn switch_tab(
        &mut self,
        tab: ActiveTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_tab = tab;
        self.telemetry_detail = None;
        self.confirm_kill_pid = None;
        if let Ok(mut guard) = self.bridge.lock() {
            guard.banner_message = None;
        }
        if tab == ActiveTab::Profiles || tab == ActiveTab::Snapshots {
            self.request_system_refresh(cx);
        } else if tab == ActiveTab::Maintenance {
            self.refresh_maintenance(cx);
        } else if tab == ActiveTab::DiskHealth {
            let empty = self
                .bridge
                .lock()
                .map(|g| g.smart_disks.is_empty())
                .unwrap_or(true);
            if empty {
                self.refresh_smart_disks(false, cx);
            }
        }
        self.root_focus.focus(window);
        cx.notify();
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

    pub(super) fn select_profile(&mut self, profile: ProfileKind, cx: &mut Context<Self>) {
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

    pub(super) fn request_system_refresh(&mut self, cx: &mut Context<Self>) {
        if let Ok(mut guard) = self.bridge.lock() {
            if guard.system_loading {
                return;
            }
            guard.system_loading = true;
        }
        spawn_system_state_refresh(
            Arc::clone(&self.adapter),
            Arc::clone(&self.optimizer),
            self.bridge.clone(),
        );
        cx.notify();
    }

    pub(super) fn toggle_recommendation(&mut self, key: SettingKey, cx: &mut Context<Self>) {
        if !self.selected_keys.remove(&key) {
            self.selected_keys.insert(key);
        }
        cx.notify();
    }

    pub(super) fn evaluate_current(
        &self,
        state: &Option<SystemSettingsState>,
    ) -> Vec<Recommendation> {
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

    pub(super) fn build_plan_for(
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
        self.adapter.build_apply_plan(&changes)
    }

    pub(super) fn apply_selected(&mut self, cx: &mut Context<Self>) {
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
        let bridge = self.bridge.clone();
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
        let bridge = self.bridge.clone();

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

    pub(super) fn start_single_test(&mut self, kind: TestKind, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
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
            let prog_bridge = bridge.clone();
            let result = benchmarks::run_test(kind, mode, &cancel, move |pct, stage| {
                if let Ok(mut guard) = prog_bridge.lock() {
                    guard.active_progress = Some(TestProgress {
                        kind,
                        percent: pct,
                        stage: stage.to_string(),
                    });
                }
            });
            let history_snapshot = if let Ok(mut guard) = bridge.lock() {
                guard.benchmark_history.record(&result);
                let hist = guard.benchmark_history.clone();
                guard.test_results.insert(kind, result);
                guard.active_progress = None;
                Some(hist)
            } else {
                None
            };
            if let Some(hist) = history_snapshot
                && let Err(err) = hist.save_to(&BenchmarkHistory::default_path())
            {
                eprintln!("[HardwareForge] Error guardando benchmark-history.json: {err}");
            }
        });
        cx.notify();
    }

    pub(super) fn start_full_suite(&mut self, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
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
                let prog_bridge = bridge.clone();
                let result = benchmarks::run_test(kind, mode, &cancel, move |pct, stage| {
                    if let Ok(mut guard) = prog_bridge.lock() {
                        guard.active_progress = Some(TestProgress {
                            kind,
                            percent: pct,
                            stage: stage.to_string(),
                        });
                    }
                });
                let history_snapshot = if let Ok(mut guard) = bridge.lock() {
                    guard.benchmark_history.record(&result);
                    let hist = guard.benchmark_history.clone();
                    guard.test_results.insert(kind, result);
                    Some(hist)
                } else {
                    None
                };
                if let Some(hist) = history_snapshot
                    && let Err(err) = hist.save_to(&BenchmarkHistory::default_path())
                {
                    eprintln!("[HardwareForge] Error guardando benchmark-history.json: {err}");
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
        let bridge = self.bridge.clone();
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
        let bridge = self.bridge.clone();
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
        let bridge = self.bridge.clone();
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
        let bridge = self.bridge.clone();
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

    pub(super) fn toggle_startup_item(&mut self, id: String, enable: bool, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        if let Ok(mut guard) = bridge.lock() {
            if guard.maintenance_loading {
                return;
            }
            guard.maintenance_loading = true;
        }
        thread::spawn(move || {
            let res = maintenance::set_startup_item_enabled(&id, enable);
            let items = maintenance::list_startup_items();
            if let Ok(mut guard) = bridge.lock() {
                guard.startup_items = items;
                guard.maintenance_loading = false;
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

    pub(super) fn clean_temp_target(
        &mut self,
        path: std::path::PathBuf,
        label: String,
        cx: &mut Context<Self>,
    ) {
        let bridge = self.bridge.clone();
        if let Ok(mut guard) = bridge.lock() {
            if guard.maintenance_loading {
                return;
            }
            guard.maintenance_loading = true;
        }
        thread::spawn(move || {
            let res = maintenance::clean_temp_dir(&path);
            let caches = maintenance::scan_temp_caches();
            if let Ok(mut guard) = bridge.lock() {
                guard.temp_caches = caches;
                guard.maintenance_loading = false;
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

    pub(super) fn run_system_repair(&mut self, action: SystemRepairAction, cx: &mut Context<Self>) {
        let bridge = self.bridge.clone();
        if let Ok(mut guard) = bridge.lock() {
            if guard.repair_running.is_some() {
                return;
            }
            guard.repair_running = Some(action);
            guard.banner_message = Some((
                format!(
                    "Ejecutando '{}'... (aceptá el diálogo de administrador si aparece).",
                    action.title()
                ),
                false,
            ));
        }
        thread::spawn(move || {
            let result = maintenance::run_system_repair(action);
            let refreshed_caches = if action == SystemRepairAction::WindowsUpdateReset {
                Some(maintenance::scan_temp_caches())
            } else {
                None
            };
            if let Ok(mut guard) = bridge.lock() {
                guard.repair_running = None;
                if let Some(caches) = refreshed_caches {
                    guard.temp_caches = caches;
                }
                guard.banner_message = Some((result.summary.clone(), !result.succeeded));
                guard.last_repair_result = Some(result);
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
        let _ = crate::platform::open_in_file_manager(&dir);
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

    pub(super) fn import_custom_profile(&mut self, cx: &mut Context<Self>) {
        let base = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .unwrap_or_else(std::env::temp_dir);
        let path = base.join("hardware-forge-profile.json");
        let res = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|raw| {
                serde_json::from_str::<CustomProfileSettings>(&raw).map_err(anyhow::Error::from)
            })
            .and_then(|imported| {
                imported.validate()?;
                Ok(imported)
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
        let bridge = self.bridge.clone();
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
            let prog_bridge = bridge.clone();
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
        let bridge = self.bridge.clone();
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
        let bridge = self.bridge.clone();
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
        let locale = self.locale();
        match benchmarks::export_report_html_localized(
            hw.as_ref(),
            &results,
            heavy.as_ref(),
            locale,
        ) {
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
        let locale = self.locale();
        match benchmarks::export_report_markdown_localized(hw.as_ref(), &results, locale) {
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
        let bridge = self.bridge.clone();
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

        let bridge = self.bridge.clone();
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

fn spawn_system_state_refresh(
    adapter: Arc<dyn SystemAdapter>,
    optimizer: Arc<Optimizer>,
    bridge: SharedBridge,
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
            let c = i18n::copy(self.locale());
            let colors: [(u32, &str, u32); 5] = [
                (0x000000, c.dead_pixel_black, 0x94A3B8),
                (0xFFFFFF, c.dead_pixel_white, 0x1E293B),
                (0xFF0000, c.dead_pixel_red, 0xFFFFFF),
                (0x00FF00, c.dead_pixel_green, 0x0F172A),
                (0x0000FF, c.dead_pixel_blue, 0xFFFFFF),
            ];
            let (bg_hex, label, fg_hex) = colors[stage % colors.len()];
            let next_stage = (stage + 1 < colors.len()).then_some(stage + 1);
            return div()
                .id("dead-pixel-overlay")
                .track_focus(&self.dead_pixel_focus)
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

        let b = self.bridge_snapshot();

        let content = match self.active_tab {
            ActiveTab::Dashboard => self
                .render_dashboard(
                    &b.latest_hardware,
                    &b.session_peaks,
                    b.recording_active,
                    b.recording_samples,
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
                .render_profiles(
                    &b.system_state,
                    b.system_loading,
                    b.applying_changes,
                    b.repair_running,
                    cx,
                )
                .into_any_element(),
            ActiveTab::Maintenance => self
                .render_maintenance(
                    &b.startup_items,
                    &b.temp_caches,
                    b.maintenance_loading,
                    b.repair_running,
                    &b.last_repair_result,
                    cx,
                )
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

        let palette = self.theme_palette();

        div()
            .id("hardware-forge-root")
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let mods = &ev.keystroke.modifiers;
                if mods.platform || mods.control {
                    let target = match ev.keystroke.key.as_str() {
                        "1" => Some(ActiveTab::Dashboard),
                        "2" => Some(ActiveTab::DiskHealth),
                        "3" => Some(ActiveTab::Tests),
                        "4" => Some(ActiveTab::Profiles),
                        "5" => Some(ActiveTab::Maintenance),
                        "6" => Some(ActiveTab::Snapshots),
                        "7" => Some(ActiveTab::Settings),
                        _ => None,
                    };
                    if let Some(tab) = target {
                        this.switch_tab(tab, window, cx);
                    }
                } else if ev.keystroke.key == "escape" && this.telemetry_detail.is_some() {
                    this.telemetry_detail = None;
                    cx.notify();
                }
            }))
            .flex()
            .flex_row()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(palette.bg_canvas))
            .text_color(rgb(palette.text_primary))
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
                                    .when_some(b.banner_message.as_ref(), |el, (msg, is_err)| {
                                        let is_err = *is_err;
                                        let msg = msg.clone();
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
                                                    rgb(palette.status_fail_bg)
                                                } else {
                                                    rgb(palette.status_pass_bg)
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
                                                        .text_color(rgb(palette.text_primary))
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
                                                        .text_color(rgb(palette.text_secondary))
                                                        .hover(move |s| {
                                                            s.bg(rgb(palette.bg_control_hover))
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
        let boot_locale = AppConfig::load().effective_locale();
        let boot_copy = i18n::copy(boot_locale);
        cx.set_menus(vec![Menu {
            name: SharedString::from("HardwareForge"),
            items: vec![MenuItem::action(boot_copy.menu_quit, Quit)],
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
