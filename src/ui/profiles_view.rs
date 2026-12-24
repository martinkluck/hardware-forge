//! Performance profile selector cards, live diff table, and auditable command preview.

use super::{HardwareForgeApp, components, theme};
use crate::hardware::HealthStatus;
use crate::i18n;
use crate::maintenance::SystemRepairAction;
use crate::platform::SystemSettingsState;
use crate::profiles::ProfileKind;
use gpui::{Context, FontWeight, IntoElement, SharedString, div, prelude::*, px, rgb};

impl HardwareForgeApp {
    pub(super) fn render_profile_card(
        &self,
        profile: ProfileKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);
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
                            .child(profile.title_for(locale)),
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
                                .child(c.profiles_active_badge),
                        )
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_SECONDARY))
                    .child(profile.description_for(locale)),
            )
    }

    pub(super) fn render_profiles(
        &self,
        system_state: &Option<SystemSettingsState>,
        system_loading: bool,
        applying: bool,
        repair_running: Option<SystemRepairAction>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);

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
                                            .child(c.profiles_export_json),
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
                                            .child(c.profiles_import_json),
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
                        c.profiles_analyzing
                    } else {
                        c.profiles_read_error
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
                                                        .child(rec.key.title_for(locale)),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(rgb(theme::TEXT_MUTED))
                                                        .child(format!(
                                                            "{} · {}",
                                                            rec.key.category_for(locale),
                                                            rec.impact.label_for(locale)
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
                                            .child(c.profiles_unsupported),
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
                                                    .child(c.profiles_btn_change),
                                            ),
                                    )
                                })
                                .when(rec.already_optimal && !unsupported, |el| {
                                    el.child(components::status_pill_for(
                                        HealthStatus::Pass,
                                        locale,
                                    ))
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
                            .child(c.profiles_cmd_preview_title),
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
                                c.profiles_cmd_needs_admin
                            } else {
                                c.profiles_cmd_no_admin
                            }),
                    ),
            );

        if plan.commands.is_empty() {
            cmd_preview = cmd_preview.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(c.profiles_cmd_empty),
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
                                    .child(c.profiles_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(if system_loading {
                                        c.profiles_loading_sub
                                    } else {
                                        c.profiles_subtitle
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
                                    .id("create-os-restore-point-btn")
                                    .px(px(12.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_system_repair(
                                            SystemRepairAction::CreateRestorePoint,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(
                                                if repair_running
                                                    == Some(SystemRepairAction::CreateRestorePoint)
                                                {
                                                    c.profiles_creating_backup
                                                } else {
                                                    c.profiles_restore_point_btn
                                                },
                                            ),
                                    ),
                            )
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
                                                c.profiles_reading
                                            } else {
                                                c.disks_btn_refresh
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
                                                c.profiles_applying.to_string()
                                            } else if selected_count > 0 {
                                                format!(
                                                    "{} {selected_count} {}",
                                                    c.profiles_apply_prefix,
                                                    c.profiles_apply_suffix
                                                )
                                            } else {
                                                c.profiles_all_optimal.to_string()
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
}
