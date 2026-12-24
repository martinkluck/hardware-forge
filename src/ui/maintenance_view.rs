//! Startup application manager, safe temporary cache cleaner, and 1-click System Repair tools.

use super::{HardwareForgeApp, theme};
use crate::i18n;
use crate::maintenance::{StartupItem, SystemRepairAction, SystemRepairResult, TempCacheTarget};
use gpui::{Context, FontWeight, IntoElement, SharedString, div, prelude::*, px, rgb};

impl HardwareForgeApp {
    pub(super) fn render_maintenance(
        &self,
        startup_items: &[StartupItem],
        temp_caches: &[TempCacheTarget],
        loading: bool,
        repair_running: Option<SystemRepairAction>,
        last_repair: &Option<SystemRepairResult>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);

        let mut cache_rows = div().w_full().min_w_0().flex().flex_col().gap(px(8.));
        if temp_caches.is_empty() {
            cache_rows = cache_rows.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(if loading {
                        c.maint_temp_scanning
                    } else {
                        c.maint_temp_empty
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
                                            "{} · {} {}",
                                            target.path.display(),
                                            target.file_count,
                                            c.maint_files_unit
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
                                                .child(c.maint_btn_clean),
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
                        c.maint_startup_scanning
                    } else {
                        c.maint_startup_empty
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
                                            c.maint_btn_disable
                                        } else {
                                            c.maint_btn_enable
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
                                    .child(c.maint_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(c.maint_subtitle),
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
                                        c.disks_btn_scanning
                                    } else {
                                        c.maint_btn_rescan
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
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.maint_repair_title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(c.maint_repair_subtitle),
                            ),
                    )
                    .child({
                        let mut repair_rows =
                            div().w_full().min_w_0().flex().flex_col().gap(px(8.));
                        for action in SystemRepairAction::ALL {
                            let supported = action.supported_on_current_os();
                            let is_running = repair_running == Some(action);
                            let busy_other = repair_running.is_some() && !is_running;
                            repair_rows = repair_rows.child(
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
                                                    .child(action.title_for(locale)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(rgb(theme::TEXT_MUTED))
                                                    .child(action.description_for(locale)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("repair-{action:?}")))
                                            .flex_shrink_0()
                                            .px(px(12.))
                                            .py(px(6.))
                                            .rounded(px(5.))
                                            .when(supported && !busy_other, |el| {
                                                el.cursor_pointer()
                                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.run_system_repair(action, cx);
                                                    }))
                                            })
                                            .bg(if is_running {
                                                rgb(theme::ACCENT_CYAN_BG)
                                            } else {
                                                rgb(theme::BG_CONTROL)
                                            })
                                            .border_1()
                                            .border_color(if is_running {
                                                rgb(theme::ACCENT_CYAN)
                                            } else {
                                                rgb(theme::BORDER_HAIRLINE)
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if !supported || busy_other {
                                                        rgb(theme::TEXT_MUTED)
                                                    } else if is_running {
                                                        rgb(theme::ACCENT_CYAN)
                                                    } else {
                                                        rgb(theme::TEXT_PRIMARY)
                                                    })
                                                    .child(if !supported {
                                                        c.maint_only_windows
                                                    } else if is_running {
                                                        c.maint_running
                                                    } else {
                                                        c.tests_btn_run
                                                    }),
                                            ),
                                    ),
                            );
                        }
                        repair_rows
                    })
                    .when_some(last_repair.as_ref(), |el, res| {
                        let preview_log: String = res
                            .output_log
                            .lines()
                            .rev()
                            .take(12)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<Vec<_>>()
                            .join("\n");
                        el.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .p(px(12.))
                                .rounded(px(6.))
                                .bg(rgb(0x0B0D11))
                                .border_1()
                                .border_color(if res.succeeded {
                                    rgb(theme::STATUS_PASS)
                                } else {
                                    rgb(theme::STATUS_FAIL)
                                })
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if res.succeeded {
                                            rgb(theme::STATUS_PASS)
                                        } else {
                                            rgb(theme::STATUS_FAIL)
                                        })
                                        .child(format!(
                                            "{} ({:.1} s)",
                                            res.summary,
                                            res.duration_ms as f64 / 1000.0
                                        )),
                                )
                                .when(!preview_log.trim().is_empty(), |box_el| {
                                    box_el.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme::TEXT_SECONDARY))
                                            .child(preview_log),
                                    )
                                }),
                        )
                    }),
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
                            .child(c.maint_temp_title),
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
                            .child(c.maint_startup_title),
                    )
                    .child(startup_rows),
            )
    }
}
