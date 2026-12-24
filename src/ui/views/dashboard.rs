//! View rendering methods for [`HardwareForgeApp`].

use super::super::*;
use crate::ui::components;
use crate::ui::theme;

impl HardwareForgeApp {
    pub(in crate::ui) fn render_dashboard(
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
}
