//! Automatic pre-apply snapshots and 1-click rollback history view.

use super::{HardwareForgeApp, components, theme};
use crate::i18n::{self, Locale};
use crate::optimizer::ConfigSnapshot;
use crate::platform::{SettingKey, SystemSettingsState, open_in_file_manager};
use gpui::{Context, FontWeight, IntoElement, SharedString, div, prelude::*, px, rgb};

fn reveal_snapshot_label(locale: Locale) -> &'static str {
    match locale {
        Locale::Es => "Revelar",
        Locale::En => "Reveal",
        Locale::PtBr => "Mostrar",
    }
}

impl HardwareForgeApp {
    pub(super) fn render_snapshots(
        &self,
        system_state: &Option<SystemSettingsState>,
        snapshots: &[ConfigSnapshot],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);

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
                        .child(c.snaps_current_title),
                )
                .child(components::ledger_row(
                    SettingKey::PowerMode.title_for(locale),
                    s.power_mode.clone(),
                ))
                .child(components::ledger_row(
                    SettingKey::AcSleepMinutes.title_for(locale),
                    format!("{} min", s.ac_sleep_minutes),
                ))
                .child(components::ledger_row(
                    c.snaps_row_net_dns,
                    format!("{} · {}", s.primary_network_service, s.dns_servers),
                ))
                .child(components::ledger_row(
                    c.snaps_row_net_opts,
                    format!("{} / {}", s.network_power_saving, s.network_low_latency),
                ))
                .child(components::ledger_row(
                    c.snaps_row_game_prio,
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
                .child(c.snaps_loading),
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
                    .child(c.snaps_empty),
            );
        } else {
            for snap in snapshots {
                let snap_clone = snap.clone();
                let snap_id_del = snap.id.clone();
                let snap_file_path = self
                    .optimizer
                    .snapshots_dir()
                    .join(format!("{}.json", snap.id));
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
                                            "{} {} · {}: {} · DNS: {} ({})",
                                            snap.applied_keys.len(),
                                            c.snaps_settings_unit,
                                            c.snaps_power_label,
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
                                        .id(SharedString::from(format!("reveal-{}", snap.id)))
                                        .px(px(10.))
                                        .py(px(7.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .bg(rgb(theme::BG_CONTROL))
                                        .border_1()
                                        .border_color(rgb(theme::BORDER_HAIRLINE))
                                        .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                        .on_click(cx.listener(move |_this, _, _, _cx| {
                                            let _ = open_in_file_manager(&snap_file_path);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(rgb(theme::TEXT_SECONDARY))
                                                .child(reveal_snapshot_label(locale)),
                                        ),
                                )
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
                                                .child(c.snaps_btn_revert),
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
                                                .child(c.snaps_btn_delete),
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
                                    .child(c.snaps_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(c.snaps_subtitle),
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
                                            .child(c.snaps_btn_open_folder),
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
                                            .child(c.snaps_btn_create),
                                    ),
                            ),
                    ),
            )
            .child(current_preview)
            .child(list)
    }
}
