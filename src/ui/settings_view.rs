//! Auto-updater status, language switcher, GitHub PAT configuration, and release installation view.

use super::{HardwareForgeApp, components, theme};
use crate::config::AppConfig;
use crate::i18n::{self, Locale};
use crate::updater::{self, CURRENT_VERSION, UpdateInfo};
use gpui::{Context, FontWeight, IntoElement, SharedString, div, prelude::*, px, rgb};

impl HardwareForgeApp {
    pub(super) fn render_settings(
        &self,
        update_status: &Option<String>,
        available: &Option<UpdateInfo>,
        busy: bool,
        update_installed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);
        let token_configured = self.config.effective_update_token().is_some();

        let mut lang_buttons = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.));

        for loc in Locale::ALL {
            let active = locale == loc;
            lang_buttons = lang_buttons.child(
                div()
                    .id(SharedString::from(format!("lang-btn-{}", loc.code())))
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(6.))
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
                    .hover(|s| {
                        s.bg(if active {
                            rgb(theme::ACCENT_CYAN_HOVER)
                        } else {
                            rgb(theme::BG_CONTROL_HOVER)
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_language(loc, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                rgb(theme::ACCENT_CYAN)
                            } else {
                                rgb(theme::TEXT_PRIMARY)
                            })
                            .child(loc.native_name()),
                    ),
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
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child(c.settings_title),
            )
            // Instant 3-way language selector (Español · English · Português (BR))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.))
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.settings_lang_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(c.settings_lang_subtitle),
                            ),
                    )
                    .child(lang_buttons),
            )
            // Updater & configuration details card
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
                        c.settings_row_version,
                        format!("v{CURRENT_VERSION}"),
                    ))
                    .child(components::ledger_row(
                        c.settings_row_repo,
                        updater::REPO_SLUG,
                    ))
                    .child(components::ledger_row(
                        c.settings_row_binary,
                        updater::platform_binary_asset_name(),
                    ))
                    .child(components::ledger_row(
                        c.settings_row_pat,
                        if token_configured {
                            c.settings_pat_configured
                        } else {
                            c.settings_pat_missing
                        },
                    ))
                    .child(components::ledger_row(
                        c.settings_row_config_file,
                        AppConfig::config_path()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| c.settings_unavailable.into()),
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
                                                c.settings_btn_checking
                                            } else {
                                                c.settings_btn_check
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
                                                .child(c.settings_btn_install),
                                        ),
                                )
                            })
                            .when(update_installed, |el| {
                                el.child(
                                    div()
                                        .id("restart-after-update-btn")
                                        .px(px(14.))
                                        .py(px(8.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .bg(rgb(0x0D2B22))
                                        .border_1()
                                        .border_color(rgb(theme::STATUS_PASS))
                                        .hover(|s| s.bg(rgb(0x133E31)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.restart_app(cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::STATUS_PASS))
                                                .child(c.settings_btn_restart),
                                        ),
                                )
                            }),
                    ),
            )
    }
}
