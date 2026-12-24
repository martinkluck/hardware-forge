//! CrystalDiskInfo-grade SMART / NVMe physical disk health diagnostics view.

use super::{HardwareForgeApp, components, theme};
use crate::hardware::HealthStatus;
use crate::hardware::smart::{self, DiskSmartReport};
use crate::i18n;
use gpui::{Context, FontWeight, IntoElement, SharedString, div, prelude::*, px, rgb};

impl HardwareForgeApp {
    pub(super) fn render_disk_health(
        &self,
        disks: &[DiskSmartReport],
        loading: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);
        let any_deep = disks.iter().any(|d| d.deep_smart_read);
        let active_idx = self.selected_disk_idx.min(disks.len().saturating_sub(1));

        let mut drive_tabs = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.));
        for (idx, disk) in disks.iter().enumerate() {
            let selected = active_idx == idx;
            let letters = if disk.drive_letters.is_empty() {
                format!("{} {}", c.disks_disk_prefix, disk.index)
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
                .unwrap_or_else(|| disk.health_status.label_for(locale).to_string());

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

        let selected_disk = disks.get(active_idx);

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
                    c.disks_scanning_msg
                } else {
                    c.disks_empty_msg
                })
                .into_any_element(),
            Some(disk) => {
                let letters_str = if disk.drive_letters.is_empty() {
                    format!("PhysicalDrive{}", disk.index)
                } else {
                    format!(
                        "{} ({} {})",
                        disk.drive_letters.join(", "),
                        c.disks_disk_prefix,
                        disk.index
                    )
                };
                let temp_display = disk
                    .temperature_c
                    .map(|t| format!("{t} °C"))
                    .unwrap_or_else(|| c.na_short.into());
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
                    _ => format!("{} ({})", disk.media_type, c.disks_no_moving_parts),
                };

                let mut attr_rows = div().w_full().min_w_0().flex().flex_col();
                if disk.attributes.is_empty() {
                    attr_rows = attr_rows.child(
                        div()
                            .p(px(16.))
                            .text_size(px(12.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(if cfg!(target_os = "windows") {
                                c.disks_uac_hint
                            } else {
                                c.disks_no_attrs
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
                            .child(div().flex_1().min_w_0().child(c.disks_col_attr))
                            .child(
                                div()
                                    .w(px(52.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child(c.disks_col_current),
                            )
                            .child(
                                div()
                                    .w(px(52.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child(c.disks_col_worst),
                            )
                            .child(
                                div()
                                    .w(px(56.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child(c.disks_col_threshold),
                            )
                            .child(
                                div()
                                    .w(px(105.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child(c.disks_col_raw_hex),
                            )
                            .child(
                                div()
                                    .w(px(160.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .child(c.disks_col_value),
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
                                                    .child(c.disks_health_status),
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
                                                        "OS: {} · {}",
                                                        disk.os_health,
                                                        if disk.deep_smart_read {
                                                            c.disks_smart_verified
                                                        } else {
                                                            c.disks_basic_view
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
                                                    .child(c.disks_temp_label),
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
                                    .child(components::ledger_row(c.disks_row_drives, letters_str))
                                    .child(components::ledger_row(
                                        c.disks_row_interface,
                                        format!("{} · {}", disk.interface, rot_str),
                                    ))
                                    .child(components::ledger_row(
                                        c.disks_row_firmware,
                                        format!("{} · {}", disk.firmware, disk.serial),
                                    ))
                                    .child(components::ledger_row(
                                        c.disks_row_power_on,
                                        format!(
                                            "{} · {}",
                                            disk.power_on_hours
                                                .map(smart::format_hours)
                                                .unwrap_or_else(|| c.na_short.into()),
                                            disk.power_cycles
                                                .map(|cnt| cnt.to_string())
                                                .unwrap_or_else(|| c.na_short.into())
                                        ),
                                    ))
                                    .child(components::ledger_row(
                                        c.disks_row_tbw,
                                        format!(
                                            "{} / {}",
                                            disk.total_reads_gb
                                                .map(smart::format_data_volume_gb)
                                                .unwrap_or_else(|| c.na_short.into()),
                                            disk.total_writes_gb
                                                .map(smart::format_data_volume_gb)
                                                .unwrap_or_else(|| c.na_short.into())
                                        ),
                                    ))
                                    .child(components::ledger_row(
                                        c.disks_row_wear,
                                        format!(
                                            "{} · Spare {} · Err: {}",
                                            disk.wear_used_pct
                                                .map(|w| format!("{w}%"))
                                                .unwrap_or_else(|| c.na_short.into()),
                                            disk.available_spare_pct
                                                .map(|s| format!("{s}%"))
                                                .unwrap_or_else(|| c.na_short.into()),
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
                                        "{} ({} {})",
                                        c.disks_attrs_title,
                                        disk.attributes.len(),
                                        c.disks_entries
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
                                    .child(c.disks_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(c.disks_subtitle),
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
                                                c.disks_btn_scanning
                                            } else {
                                                c.disks_btn_refresh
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
                                                    c.disks_btn_reading_smart
                                                } else if any_deep {
                                                    c.disks_btn_read_ata
                                                } else {
                                                    c.disks_btn_read_full
                                                }),
                                        ),
                                )
                            }),
                    ),
            )
            .child(drive_tabs)
            .child(detail_body)
    }
}
