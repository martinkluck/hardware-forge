//! GPUI application root and operational views for HardwareForge.
//!
//! Organizes the interface into a fixed left navigation rail and five focused
//! workspaces:
//! 1. **Telemetría**: live hardware status, oscilloscope strips, and inventory.
//! 2. **Tests de Hardware**: active stress & integrity diagnostics.
//! 3. **Perfiles**: Light Office, Heavy Office, and Gamer diff + command preview.
//! 4. **Snapshots**: automatic pre-apply backups with 1-click rollback.
//! 5. **Actualizaciones**: private GitHub Releases updater with SHA-256 verification.

pub mod components;
pub mod theme;

use crate::benchmarks::{self, TestKind, TestResult};
use crate::config::AppConfig;
use crate::hardware::{HardwareSnapshot, HealthStatus, TelemetryCollector};
use crate::optimizer::{ConfigSnapshot, Optimizer};
use crate::platform::{self, ExecutionPlan, SettingKey, SystemAdapter, SystemSettingsState};
use crate::profiles::{self, ProfileKind, Recommendation};
use crate::updater::{self, CURRENT_VERSION, UpdateCheckOutcome, UpdateInfo};
use gpui::{App, Context, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px, rgb};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Active navigation view in the left rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Dashboard,
    Tests,
    Profiles,
    Snapshots,
    Settings,
}

impl ActiveTab {
    const ALL: [ActiveTab; 5] = [
        Self::Dashboard,
        Self::Tests,
        Self::Profiles,
        Self::Snapshots,
        Self::Settings,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Telemetría",
            Self::Tests => "Tests de Hardware",
            Self::Profiles => "Perfiles y Optimización",
            Self::Snapshots => "Snapshots y Rollback",
            Self::Settings => "Actualizaciones",
        }
    }
}

/// Shared state bridged between background worker threads and the GPUI main view.
#[derive(Default)]
struct AsyncBridge {
    latest_hardware: Option<HardwareSnapshot>,
    test_results: HashMap<TestKind, TestResult>,
    running_test: Option<TestKind>,
    suite_running: bool,
    update_status: Option<String>,
    available_update: Option<UpdateInfo>,
    updater_busy: bool,
    banner_message: Option<(String, bool)>, // (text, is_error)
}

/// Root GPUI view entity for HardwareForge.
pub struct HardwareForgeApp {
    active_tab: ActiveTab,
    adapter: Arc<dyn SystemAdapter>,
    optimizer: Arc<Optimizer>,
    config: AppConfig,
    system_state: Option<SystemSettingsState>,
    recommendations: Vec<Recommendation>,
    selected_keys: HashSet<SettingKey>,
    snapshots: Vec<ConfigSnapshot>,
    bridge: Arc<Mutex<AsyncBridge>>,
    cancel_flag: Arc<AtomicBool>,
}

impl HardwareForgeApp {
    /// Initializes HardwareForge, reads initial OS state, and spawns the 1 Hz
    /// hardware telemetry collector.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let adapter: Arc<dyn SystemAdapter> = Arc::from(platform::native_adapter());
        let optimizer = Arc::new(Optimizer::default_store());
        let config = AppConfig::load();
        let system_state = adapter.read_system_state().ok();
        let recommendations = system_state
            .as_ref()
            .map(|s| profiles::evaluate_profile(config.active_profile, s))
            .unwrap_or_default();
        let selected_keys: HashSet<SettingKey> = recommendations
            .iter()
            .filter(|r| !r.already_optimal)
            .map(|r| r.key)
            .collect();
        let snapshots = optimizer.list_snapshots().unwrap_or_default();

        let bridge = Arc::new(Mutex::new(AsyncBridge::default()));

        // Spawn dedicated telemetry sampling thread (1 Hz) so sysinfo never blocks UI.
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

        // Trigger a silent update check on startup if enabled and token is available.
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

        // Periodic UI refresh timer on the GPUI executor to pull fresh telemetry/test updates.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let updated = this.update(cx, |_view, cx| {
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
            adapter,
            optimizer,
            config,
            system_state,
            recommendations,
            selected_keys,
            snapshots,
            bridge,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    fn select_profile(&mut self, profile: ProfileKind, cx: &mut Context<Self>) {
        self.config.active_profile = profile;
        let _ = self.config.save();
        self.refresh_profile_diff();
        cx.notify();
    }

    fn refresh_profile_diff(&mut self) {
        self.system_state = self.adapter.read_system_state().ok();
        self.recommendations = self
            .system_state
            .as_ref()
            .map(|s| profiles::evaluate_profile(self.config.active_profile, s))
            .unwrap_or_default();
        self.selected_keys = self
            .recommendations
            .iter()
            .filter(|r| !r.already_optimal)
            .map(|r| r.key)
            .collect();
        self.snapshots = self.optimizer.list_snapshots().unwrap_or_default();
    }

    fn toggle_recommendation(&mut self, key: SettingKey, cx: &mut Context<Self>) {
        if !self.selected_keys.remove(&key) {
            self.selected_keys.insert(key);
        }
        cx.notify();
    }

    fn current_plan(&self) -> ExecutionPlan {
        let Some(state) = &self.system_state else {
            return ExecutionPlan {
                commands: Vec::new(),
                requires_elevation: false,
            };
        };
        let changes: Vec<_> = self
            .recommendations
            .iter()
            .filter(|r| !r.already_optimal && self.selected_keys.contains(&r.key))
            .map(|r| r.to_change(&state.primary_network_service))
            .collect();
        self.optimizer.preview_plan(self.adapter.as_ref(), &changes)
    }

    fn apply_selected(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.system_state.clone() else {
            return;
        };
        let changes: Vec<_> = self
            .recommendations
            .iter()
            .filter(|r| !r.already_optimal && self.selected_keys.contains(&r.key))
            .map(|r| r.to_change(&state.primary_network_service))
            .collect();
        if changes.is_empty() {
            return;
        }

        match self.optimizer.apply_changes(
            self.adapter.as_ref(),
            self.config.active_profile,
            &state,
            &changes,
        ) {
            Ok((snap, report)) => {
                if let Ok(mut guard) = self.bridge.lock() {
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
                self.refresh_profile_diff();
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((format!("Error aplicando cambios: {err}"), true));
                }
            }
        }
        cx.notify();
    }

    fn rollback_snapshot(&mut self, snapshot: ConfigSnapshot, cx: &mut Context<Self>) {
        let Some(current) = self.system_state.clone() else {
            return;
        };
        match self
            .optimizer
            .rollback_snapshot(self.adapter.as_ref(), &snapshot, &current)
        {
            Ok(report) => {
                if let Ok(mut guard) = self.bridge.lock() {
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
                self.refresh_profile_diff();
            }
            Err(err) => {
                if let Ok(mut guard) = self.bridge.lock() {
                    guard.banner_message = Some((format!("Error en rollback: {err}"), true));
                }
            }
        }
        cx.notify();
    }

    fn start_single_test(&mut self, kind: TestKind, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let cancel = Arc::clone(&self.cancel_flag);
        cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut guard) = bridge.lock() {
            if guard.running_test.is_some() {
                return;
            }
            guard.running_test = Some(kind);
        }
        thread::spawn(move || {
            let result = benchmarks::run_test(kind, &cancel);
            if let Ok(mut guard) = bridge.lock() {
                guard.test_results.insert(kind, result);
                guard.running_test = None;
            }
        });
        cx.notify();
    }

    fn start_full_suite(&mut self, cx: &mut Context<Self>) {
        let bridge = Arc::clone(&self.bridge);
        let cancel = Arc::clone(&self.cancel_flag);
        cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut guard) = bridge.lock() {
            if guard.running_test.is_some() || guard.suite_running {
                return;
            }
            guard.suite_running = true;
        }
        thread::spawn(move || {
            for kind in TestKind::ALL {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                if let Ok(mut guard) = bridge.lock() {
                    guard.running_test = Some(kind);
                }
                let result = benchmarks::run_test(kind, &cancel);
                if let Ok(mut guard) = bridge.lock() {
                    guard.test_results.insert(kind, result);
                }
            }
            if let Ok(mut guard) = bridge.lock() {
                guard.running_test = None;
                guard.suite_running = false;
            }
        });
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
                            this.refresh_profile_diff();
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
            .w(px(236.))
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
                            .flex_col()
                            .gap(px(2.))
                            .px(px(4.))
                            .child(
                                div()
                                    .text_size(px(17.))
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

    fn render_dashboard(&self, hw: &Option<HardwareSnapshot>) -> impl IntoElement {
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
                            .flex()
                            .flex_row()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(format!("{} ({})", disk.mount_point, disk.name)),
                            )
                            .child(
                                div()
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
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_end()
                    .child(
                        div()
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
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(format!("Temperatura máx.: {temp_label}")),
                    ),
            )
            // Primary dual oscilloscope strip: CPU & RAM
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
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
            // Asymmetric operational ledger: Hardware inventory + Storage/Network
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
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
    }

    fn render_tests(
        &self,
        results: &HashMap<TestKind, TestResult>,
        running: Option<TestKind>,
        suite_running: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut rows = div().flex().flex_col().gap(px(10.));

        for kind in TestKind::ALL {
            let is_running = running == Some(kind);
            let res = results.get(&kind);

            rows = rows.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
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
                            .flex_1()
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
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(match res {
                                        Some(r) => r.details.clone(),
                                        None => kind.subtitle().to_string(),
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(12.))
                            .when_some(res, |el, r| {
                                el.child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                        .child(r.primary_metric.clone()),
                                )
                                .child(components::status_pill(r.status))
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
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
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
                                    .child("Verifica estabilidad real de CPU, RAM, Disco, Red y Temporizador."),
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
                                        "Ejecutando suite completa..."
                                    } else {
                                        "Ejecutar suite completa"
                                    }),
                            ),
                    ),
            )
            .child(rows)
    }

    fn render_profiles(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut profile_selector = div().flex().flex_row().gap(px(12.));
        for profile in ProfileKind::ALL {
            let active = self.config.active_profile == profile;
            profile_selector = profile_selector.child(
                div()
                    .id(SharedString::from(format!("prof-{profile:?}")))
                    .flex_1()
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
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(if active {
                                rgb(theme::ACCENT_CYAN)
                            } else {
                                rgb(theme::TEXT_PRIMARY)
                            })
                            .child(profile.title()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(profile.description()),
                    ),
            );
        }

        let mut rec_rows = div().flex().flex_col();
        for rec in &self.recommendations {
            let key = rec.key;
            let checked = self.selected_keys.contains(&key);
            rec_rows = rec_rows.child(
                div()
                    .id(SharedString::from(format!("rec-{key:?}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(14.))
                    .py(px(11.))
                    .px(px(12.))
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
                            .child(
                                div()
                                    .w(px(16.))
                                    .h(px(16.))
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
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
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
                                            .text_size(px(12.))
                                            .text_color(rgb(theme::TEXT_SECONDARY))
                                            .child(rec.rationale.clone()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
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

        let plan = self.current_plan();
        let selected_count = plan.commands.len();

        let mut cmd_preview = div()
            .flex()
            .flex_col()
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
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child("Vista previa de comandos exactos a ejecutar"),
                    )
                    .child(
                        div()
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
                        .text_size(px(11.))
                        .text_color(rgb(theme::ACCENT_CYAN))
                        .child(format!("$ {}", cmd.command_preview)),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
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
                                    .child("Elegí el perfil de uso, revisá las diferencias reales y aplicá con backup automático."),
                            ),
                    )
                    .child(
                        div()
                            .id("apply-selected-btn")
                            .px(px(16.))
                            .py(px(9.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(if selected_count > 0 {
                                rgb(theme::ACCENT_CYAN_BG)
                            } else {
                                rgb(theme::BG_CONTROL)
                            })
                            .border_1()
                            .border_color(if selected_count > 0 {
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
                                    .child(if selected_count > 0 {
                                        format!("Aplicar {selected_count} cambios (con backup)")
                                    } else {
                                        "Todo óptimo".to_string()
                                    }),
                            ),
                    ),
            )
            .child(profile_selector)
            .child(
                div()
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .child(rec_rows),
            )
            .child(cmd_preview)
    }

    fn render_snapshots(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap(px(10.));

        if self.snapshots.is_empty() {
            list = list.child(
                div()
                    .p(px(20.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .text_size(px(13.))
                    .text_color(rgb(theme::TEXT_SECONDARY))
                    .child("Todavía no hay snapshots guardados. Cada vez que apliques un perfil, HardwareForge guardará automáticamente el estado previo acá para revertir con 1 clic."),
            );
        } else {
            for snap in &self.snapshots {
                let snap_clone = snap.clone();
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .items_center()
                        .p(px(14.))
                        .rounded(px(8.))
                        .bg(rgb(theme::BG_PANEL))
                        .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                        .child(format!(
                                            "{} · Perfil {}",
                                            snap.id, snap.profile_label
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(theme::TEXT_SECONDARY))
                                        .child(format!(
                                            "{} ajustes respaldados · Red: {} · Energía previa: {}",
                                            snap.applied_keys.len(),
                                            snap.previous_state.primary_network_service,
                                            snap.previous_state.power_mode
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("rb-{}", snap.id)))
                                .px(px(14.))
                                .py(px(8.))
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
                                        .child("Revertir snapshot"),
                                ),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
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
                            .child(format!(
                                "Carpeta local de backups: {}",
                                self.optimizer.snapshots_dir().display()
                            )),
                    ),
            )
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

impl Render for HardwareForgeApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (hw, test_results, running_test, suite_running, update_status, available, busy, banner) =
            match self.bridge.lock() {
                Ok(g) => (
                    g.latest_hardware.clone(),
                    g.test_results.clone(),
                    g.running_test,
                    g.suite_running,
                    g.update_status.clone(),
                    g.available_update.clone(),
                    g.updater_busy,
                    g.banner_message.clone(),
                ),
                Err(_) => (None, HashMap::new(), None, false, None, None, false, None),
            };

        let content = match self.active_tab {
            ActiveTab::Dashboard => self.render_dashboard(&hw).into_any_element(),
            ActiveTab::Tests => self
                .render_tests(&test_results, running_test, suite_running, cx)
                .into_any_element(),
            ActiveTab::Profiles => self.render_profiles(cx).into_any_element(),
            ActiveTab::Snapshots => self.render_snapshots(cx).into_any_element(),
            ActiveTab::Settings => self
                .render_settings(&update_status, &available, busy, cx)
                .into_any_element(),
        };

        div()
            .flex()
            .flex_row()
            .size_full()
            .bg(rgb(theme::BG_CANVAS))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .child(self.render_rail(&hw, available.is_some(), cx))
            .child(
                div()
                    .id("main-scroll-workspace")
                    .flex_1()
                    .h_full()
                    .overflow_y_scroll()
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .when_some(banner, |el, (msg, is_err)| {
                        el.child(
                            div()
                                .p(px(12.))
                                .rounded(px(6.))
                                .bg(if is_err { rgb(0x2F1215) } else { rgb(0x0D2B22) })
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
            )
    }
}

/// Launches the native GPUI desktop window for HardwareForge.
pub fn run_gui() {
    gpui::Application::new().run(|cx: &mut App| {
        let bounds = gpui::Bounds::centered(None, gpui::size(px(1180.), px(780.)), cx);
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
