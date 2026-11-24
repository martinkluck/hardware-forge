//! Startup application manager and safe temporary cache cleaner.

use super::{HardwareForgeApp, theme};
use crate::maintenance::{StartupItem, TempCacheTarget};
use gpui::{Context, FontWeight, IntoElement, SharedString, div, prelude::*, px, rgb};

impl HardwareForgeApp {
    pub(super) fn render_maintenance(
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
}
