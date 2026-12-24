//! Left navigation rail, live Telemetry Dashboard, CPU sensor prompt, and CPU/RAM/GPU detail views.

use super::{ActiveTab, HardwareForgeApp, ProcessSort, TelemetryDetail, components, theme};
use crate::hardware::{self, HardwareSnapshot, SensorBackend, SessionPeaks};
use crate::i18n::{self, Locale};
use crate::updater::CURRENT_VERSION;
use gpui::{
    Context, FontWeight, IntoElement, KeyDownEvent, SharedString, div, img, prelude::*, px, rgb,
};
use std::path::Path;
use std::sync::Arc;

struct RecorderCopy {
    strip_title: &'static str,
    peak_cpu: &'static str,
    peak_temp: &'static str,
    peak_ram: &'static str,
    min_health: &'static str,
    reset_peaks: &'static str,
    record_csv: &'static str,
    stop_recording: &'static str,
    samples_unit: &'static str,
}

const fn recorder_copy(locale: Locale) -> RecorderCopy {
    match locale {
        Locale::Es => RecorderCopy {
            strip_title: "Picos de sesión",
            peak_cpu: "Pico CPU",
            peak_temp: "Pico Temp",
            peak_ram: "Pico RAM",
            min_health: "Salud mín.",
            reset_peaks: "Reiniciar picos",
            record_csv: "Grabar CSV",
            stop_recording: "Detener grabación",
            samples_unit: "muestras",
        },
        Locale::En => RecorderCopy {
            strip_title: "Session peaks",
            peak_cpu: "Peak CPU",
            peak_temp: "Peak Temp",
            peak_ram: "Peak RAM",
            min_health: "Min Health",
            reset_peaks: "Reset peaks",
            record_csv: "Record CSV",
            stop_recording: "Stop recording",
            samples_unit: "samples",
        },
        Locale::PtBr => RecorderCopy {
            strip_title: "Picos da sessão",
            peak_cpu: "Pico CPU",
            peak_temp: "Pico Temp",
            peak_ram: "Pico RAM",
            min_health: "Saúde mín.",
            reset_peaks: "Zerar picos",
            record_csv: "Gravar CSV",
            stop_recording: "Parar gravação",
            samples_unit: "amostras",
        },
    }
}

pub(super) fn format_recording_saved(locale: Locale, path: &Path, samples: u64) -> String {
    match locale {
        Locale::Es => format!(
            "Telemetría CSV guardada ({samples} muestras): {}",
            path.display()
        ),
        Locale::En => format!(
            "Telemetry CSV saved ({samples} samples): {}",
            path.display()
        ),
        Locale::PtBr => format!(
            "Telemetria CSV salva ({samples} amostras): {}",
            path.display()
        ),
    }
}

pub(super) fn format_recording_error(locale: Locale, err: &str) -> String {
    match locale {
        Locale::Es => format!("Error grabando telemetría CSV: {err}"),
        Locale::En => format!("Error recording telemetry CSV: {err}"),
        Locale::PtBr => format!("Erro ao gravar telemetria CSV: {err}"),
    }
}

impl HardwareForgeApp {
    pub(super) fn render_rail(
        &self,
        hw: &Option<HardwareSnapshot>,
        has_update: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);
        let mut nav = div().flex().flex_col().gap(px(4.));

        for (idx, tab) in ActiveTab::ALL.into_iter().enumerate() {
            let is_active = self.active_tab == tab;
            let show_dot = tab == ActiveTab::Settings && has_update;
            let shortcut_num = format!("{}", idx + 1);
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
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_tab(tab, window, cx);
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
                            .child(tab.label_for(locale)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .when(show_dot, |el| {
                                el.child(
                                    div()
                                        .w(px(7.))
                                        .h(px(7.))
                                        .rounded(px(4.))
                                        .bg(rgb(theme::ACCENT_CYAN)),
                                )
                            })
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(shortcut_num),
                            ),
                    ),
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
                                .child(c.rail_health_header),
                        )
                        .child(components::status_pill_for(snap.health_status, locale)),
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
                .child(c.rail_initializing_sensors),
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
                            .child(c.rail_selected_profile),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::ACCENT_CYAN))
                            .child(self.config.active_profile.title_for(locale)),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_dashboard(
        &self,
        hw: &Option<HardwareSnapshot>,
        peaks: &SessionPeaks,
        recording_active: bool,
        recording_samples: u64,
        installed_sensor: &Option<(SensorBackend, std::path::PathBuf)>,
        sensor_busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);
        let Some(snap) = hw else {
            return div()
                .p(px(24.))
                .text_color(rgb(theme::TEXT_SECONDARY))
                .child(c.dash_loading)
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
            .unwrap_or_else(|| c.na_short.into());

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
                                        "{:.1} {} / {:.0} GB ({:.0}%)",
                                        disk.available_gb,
                                        c.dash_gb_free,
                                        disk.total_gb,
                                        disk.used_percent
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
                                        "{} {} · {} ({} {} / {} {})",
                                        snap.os_name,
                                        snap.os_version,
                                        snap.cpu_brand,
                                        snap.physical_cores,
                                        c.dash_cores_physical,
                                        snap.logical_cores,
                                        c.dash_cores_logical
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(format!("{} {temp_label}", c.dash_max_temp)),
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
                                this.detail_focus.focus(window);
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
                                            .child(c.dash_cpu_card),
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
                                                "{} MHz · {} {}",
                                                snap.cpu_frequency_mhz,
                                                snap.logical_cores,
                                                c.dash_threads_unit
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(rgb(theme::ACCENT_CYAN))
                                            .child(c.dash_view_detail),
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
                                    .border_color(rgb(theme::SERIES_RAM))
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.telemetry_detail = Some(TelemetryDetail::Ram);
                                this.detail_focus.focus(window);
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
                                            .child(c.dash_ram_card),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(20.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::ram_usage_color(
                                                snap.ram_usage_percent,
                                            )))
                                            .child(format!(
                                                "{:.1} / {:.1} GB",
                                                snap.ram_used_gb, snap.ram_total_gb
                                            )),
                                    ),
                            )
                            .child(components::telemetry_bars(
                                &snap.ram_history,
                                rgb(theme::ram_usage_color(snap.ram_usage_percent)),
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
                                            .text_color(rgb(theme::SERIES_RAM))
                                            .child(c.dash_view_detail),
                                    ),
                            ),
                    )
                    .when_some(snap.gpu_live.as_ref(), |row, gpu| {
                        let gpu_col = theme::gpu_temp_color(gpu.temp_celsius);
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
                                        .border_color(rgb(theme::SERIES_GPU))
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.telemetry_detail = Some(TelemetryDetail::Gpu);
                                    this.detail_focus.focus(window);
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
                                                .child(c.dash_gpu_card),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(20.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(rgb(gpu_col))
                                                .child(format!(
                                                    "{}% · {:.0}°C",
                                                    gpu.usage_percent, gpu.temp_celsius
                                                )),
                                        ),
                                )
                                .child(components::telemetry_bars(
                                    &snap.gpu_history,
                                    rgb(gpu_col),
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
                                                .text_color(rgb(theme::SERIES_GPU))
                                                .child(c.dash_view_detail),
                                        ),
                                ),
                        )
                    }),
            )
            // Compact Session Peaks strip + Live CSV Recorder controls
            .child(self.render_session_peaks_strip(peaks, recording_active, recording_samples, cx))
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
                                    .child(c.dash_subsystems_title),
                            )
                            .child(components::ledger_row(
                                c.dash_row_gpu,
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
                                c.dash_row_power,
                                snap.extras.battery_summary.clone(),
                            ))
                            .child(components::ledger_row(
                                c.dash_row_storage_health,
                                snap.extras.disk_health_summary.clone(),
                            ))
                            .child(components::ledger_row(
                                c.dash_row_network_link,
                                snap.extras.link_speed_summary.clone(),
                            ))
                            .child(components::ledger_row(
                                c.dash_row_quick_diag,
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
                                    .child(c.dash_storage_net_title),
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
                                                .child(c.dash_high_usage),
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
                                            .child(c.dash_protected)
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
                                                        c.dash_btn_confirm
                                                    } else {
                                                        c.dash_btn_close_proc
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
                                    .child(c.dash_bottlenecks_title),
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
                                                    .child(c.dash_sort_ram),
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
                                                    .child(c.dash_sort_cpu),
                                            ),
                                    ),
                            ),
                    )
                    .child(proc_rows)
            })
            .into_any_element()
    }

    pub(super) fn render_cpu_sensor_prompt(
        &self,
        installed_sensor: &Option<(SensorBackend, std::path::PathBuf)>,
        sensor_busy: bool,
        allow_dismiss: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = i18n::copy(self.locale());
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
                                c.dash_sensor_launching
                            } else {
                                lbl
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
                                    c.dash_sensor_installing
                                } else {
                                    "LibreHardwareMonitor (winget)"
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
                    .child(c.dash_sensor_dismiss),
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
                            .child(c.dash_sensor_title),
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

    pub(super) fn render_telemetry_detail(
        &self,
        detail: TelemetryDetail,
        snap: &HardwareSnapshot,
        installed_sensor: &Option<(SensorBackend, std::path::PathBuf)>,
        sensor_busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = i18n::copy(self.locale());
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
                        this.detail_focus.focus(window);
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
                    cores_grid =
                        cores_grid.child(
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
                                        .child(div().text_color(rgb(theme::TEXT_MUTED)).child(
                                            format!("{} {idx}", c.dash_detail_thread_prefix),
                                        ))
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
                                c.dash_detail_cores_row,
                                format!(
                                    "{} {} / {} {}",
                                    snap.physical_cores,
                                    c.dash_cores_physical,
                                    snap.logical_cores,
                                    c.dash_cores_logical
                                ),
                            ))
                            .child(components::ledger_row(
                                c.dash_detail_freq_row,
                                format!("{} MHz", snap.cpu_frequency_mhz),
                            ))
                            .child(components::ledger_row(
                                c.dash_detail_cpu_temp_row,
                                cpu_temp_str,
                            )),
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
                                        "{} ({} {})",
                                        c.dash_detail_per_thread,
                                        snap.per_core_usage.len(),
                                        c.dash_threads_unit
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
                                    .child(c.dash_detail_top_cpu),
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
                                                "{} · {}",
                                                c.dash_detail_sys_mem, snap.extras.ram_details
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(24.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::ram_usage_color(
                                                snap.ram_usage_percent,
                                            )))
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
                                rgb(theme::ram_usage_color(snap.ram_usage_percent)),
                                108.0,
                            ))
                            .child(components::ledger_row(
                                c.dash_detail_avail_swap,
                                format!(
                                    "{free_gb:.1} {} · Swap {:.2} GB",
                                    c.dash_gb_free, snap.swap_used_gb
                                ),
                            ))
                            .child(components::ledger_row(
                                c.dash_detail_ram_temp_row,
                                ram_temp_str,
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
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(format!(
                                        "{} ({} DIMMs)",
                                        c.dash_detail_dimms_title,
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
                                    .child(c.dash_detail_top_ram),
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
                        .child(c.dash_detail_gpu_unavailable)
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
                                            .text_color(rgb(theme::gpu_temp_color(
                                                gpu.temp_celsius,
                                            )))
                                            .child(format!(
                                                "{}% · {:.1} °C",
                                                gpu.usage_percent, gpu.temp_celsius
                                            )),
                                    ),
                            )
                            .child(components::telemetry_bars(
                                &snap.gpu_history,
                                rgb(theme::gpu_temp_color(gpu.temp_celsius)),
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
                                    .child(c.dash_detail_gpu_live),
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
                                c.dash_detail_gpu_clocks,
                                format!("{} MHz / {} MHz", gpu.core_clock_mhz, gpu.mem_clock_mhz),
                            ))
                            .child(components::ledger_row(
                                c.dash_detail_gpu_power,
                                format!(
                                    "{:.1} W / {:.0} W ({power_pct:.0}%)",
                                    gpu.power_draw_w, gpu.power_limit_w
                                ),
                            ))
                            .child(components::progress_bar(power_pct, rgb(theme::STATUS_WARN)))
                            .child(components::ledger_row(
                                c.dash_detail_gpu_fans,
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
            .track_focus(&self.detail_focus)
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
                                    .child(c.dash_back_telemetry),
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
                                            .child(c.btn_close_esc),
                                    ),
                            ),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    fn render_session_peaks_strip(
        &self,
        peaks: &SessionPeaks,
        recording_active: bool,
        recording_samples: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);
        let rc = recorder_copy(locale);

        let peak_cpu_val = if peaks.samples > 0 {
            format!("{:.1}%", peaks.peak_cpu_percent)
        } else {
            c.na_short.into()
        };
        let peak_temp = peaks.peak_temp_c();
        let peak_temp_val = peak_temp
            .map(|t| format!("{t:.1} °C"))
            .unwrap_or_else(|| c.na_short.into());
        let peak_temp_color = match peak_temp {
            Some(t) if t >= 90.0 => theme::STATUS_FAIL,
            Some(t) if t >= 80.0 => theme::STATUS_WARN,
            _ => theme::TEXT_PRIMARY,
        };
        let peak_ram_val = if peaks.samples > 0 {
            format!("{:.1}%", peaks.peak_ram_percent)
        } else {
            c.na_short.into()
        };
        let peak_ram_color = if peaks.samples > 0 {
            theme::ram_usage_color(peaks.peak_ram_percent)
        } else {
            theme::TEXT_MUTED
        };
        let min_health_val = peaks
            .min_health_score
            .map(|s| format!("{s}/100"))
            .unwrap_or_else(|| c.na_short.into());
        let min_health_color = match peaks.min_health_score {
            Some(s) if s >= 85 => theme::STATUS_PASS,
            Some(s) if s >= 65 => theme::STATUS_WARN,
            Some(_) => theme::STATUS_FAIL,
            None => theme::TEXT_MUTED,
        };

        let metric_chip = |label: &'static str, value: String, color: u32| {
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(5.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(5.))
                .bg(rgb(0x0E1117))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(value),
                )
        };

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(16.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(rgb(theme::BG_PANEL))
            .border_1()
            .border_color(if recording_active {
                rgb(theme::STATUS_FAIL)
            } else {
                rgb(theme::BORDER_HAIRLINE)
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(rc.strip_title),
                    )
                    .child(metric_chip(
                        rc.peak_cpu,
                        peak_cpu_val,
                        if peaks.samples > 0 {
                            theme::ACCENT_CYAN
                        } else {
                            theme::TEXT_MUTED
                        },
                    ))
                    .child(metric_chip(rc.peak_temp, peak_temp_val, peak_temp_color))
                    .child(metric_chip(rc.peak_ram, peak_ram_val, peak_ram_color))
                    .child(metric_chip(rc.min_health, min_health_val, min_health_color)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .when(recording_active, |row| {
                        row.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(4.))
                                .bg(rgb(0x2F1215))
                                .border_1()
                                .border_color(rgb(theme::STATUS_FAIL))
                                .child(
                                    div()
                                        .w(px(6.))
                                        .h(px(6.))
                                        .rounded(px(3.))
                                        .bg(rgb(theme::STATUS_FAIL)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme::STATUS_FAIL))
                                        .child(format!(
                                            "REC · {} {}",
                                            recording_samples, rc.samples_unit
                                        )),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("btn-reset-peaks")
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reset_session_peaks(cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(rc.reset_peaks),
                            ),
                    )
                    .child(
                        div()
                            .id("btn-toggle-csv-recording")
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(if recording_active {
                                rgb(0x2F1215)
                            } else {
                                rgb(theme::ACCENT_CYAN_BG)
                            })
                            .border_1()
                            .border_color(if recording_active {
                                rgb(theme::STATUS_FAIL)
                            } else {
                                rgb(theme::ACCENT_CYAN)
                            })
                            .hover(move |s| {
                                s.bg(if recording_active {
                                    rgb(0x3F181C)
                                } else {
                                    rgb(theme::ACCENT_CYAN_HOVER)
                                })
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_csv_recording(cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if recording_active {
                                        rgb(theme::STATUS_FAIL)
                                    } else {
                                        rgb(theme::TEXT_PRIMARY)
                                    })
                                    .child(if recording_active {
                                        rc.stop_recording
                                    } else {
                                        rc.record_csv
                                    }),
                            ),
                    ),
            )
    }
}
