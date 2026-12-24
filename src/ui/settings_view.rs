//! Auto-updater status, language switcher, visual theme toggle, config portability,
//! GitHub PAT configuration, and release installation view.

use super::{HardwareForgeApp, theme};
use crate::config::AppConfig;
use crate::i18n::{self, Locale};
use crate::ui::theme::{ThemeMode, ThemePalette};
use crate::updater::{self, CURRENT_VERSION, UpdateInfo};
use gpui::{Context, FontWeight, IntoElement, SharedString, div, prelude::*, px, rgb};

/// Localized strings for theme and config portability controls in `settings_view`.
/// Kept local to avoid touching `src/i18n/mod.rs`.
pub(super) struct SettingsExtraCopy {
    pub theme_title: &'static str,
    pub theme_subtitle: &'static str,
    pub theme_dark: &'static str,
    pub theme_light: &'static str,
    pub portability_title: &'static str,
    pub portability_subtitle: &'static str,
    pub btn_export_config: &'static str,
    pub btn_import_config: &'static str,
    pub banner_export_ok: &'static str,
    pub banner_export_err: &'static str,
    pub banner_import_ok: &'static str,
    pub banner_import_not_found: &'static str,
    pub banner_import_err: &'static str,
}

pub(super) const fn settings_extra_copy(locale: Locale) -> SettingsExtraCopy {
    match locale {
        Locale::Es => SettingsExtraCopy {
            theme_title: "Tema visual",
            theme_subtitle: "Alterna entre modo Oscuro y Claro con contraste WCAG AA al instante.",
            theme_dark: "Oscuro",
            theme_light: "Claro",
            portability_title: "Portabilidad de configuración (.json)",
            portability_subtitle: "Exporta o importa tus preferencias y perfil personalizado desde Escritorio/Documentos. Nunca incluye tu GitHub PAT.",
            btn_export_config: "Exportar config (.json)",
            btn_import_config: "Importar última config",
            banner_export_ok: "Configuración exportada (sin GitHub PAT) en",
            banner_export_err: "Error exportando configuración",
            banner_import_ok: "Configuración importada (GitHub PAT preservado) desde",
            banner_import_not_found: "No se encontró ningún archivo HardwareForge-Config-*.json o HardwareForge-Config.json en Escritorio ni Documentos.",
            banner_import_err: "No se pudo importar configuración desde",
        },
        Locale::En => SettingsExtraCopy {
            theme_title: "Visual Theme",
            theme_subtitle: "Switch instantly between WCAG AA Dark and Light palettes.",
            theme_dark: "Dark",
            theme_light: "Light",
            portability_title: "Config Portability (.json)",
            portability_subtitle: "Export or import your preferences and custom profile from Desktop/Documents. Your GitHub PAT is never exported.",
            btn_export_config: "Export config (.json)",
            btn_import_config: "Import latest config",
            banner_export_ok: "Configuration exported (GitHub PAT excluded) to",
            banner_export_err: "Failed to export configuration",
            banner_import_ok: "Configuration imported (GitHub PAT preserved) from",
            banner_import_not_found: "No HardwareForge-Config-*.json or HardwareForge-Config.json file found in Desktop or Documents.",
            banner_import_err: "Failed to import configuration from",
        },
        Locale::PtBr => SettingsExtraCopy {
            theme_title: "Tema visual",
            theme_subtitle: "Alterne instantaneamente entre os modos Escuro e Claro com contraste WCAG AA.",
            theme_dark: "Escuro",
            theme_light: "Claro",
            portability_title: "Portabilidade de configuração (.json)",
            portability_subtitle: "Exporte ou importe suas preferências e perfil personalizado da Área de Trabalho/Documentos. O GitHub PAT nunca é exportado.",
            btn_export_config: "Exportar config (.json)",
            btn_import_config: "Importar última config",
            banner_export_ok: "Configuração exportada (sem GitHub PAT) em",
            banner_export_err: "Erro ao exportar configuração",
            banner_import_ok: "Configuração importada (GitHub PAT preservado) de",
            banner_import_not_found: "Nenhum arquivo HardwareForge-Config-*.json ou HardwareForge-Config.json encontrado na Área de Trabalho ou Documentos.",
            banner_import_err: "Não foi possível importar configuração de",
        },
    }
}

fn themed_ledger_row(
    label: impl Into<String>,
    value: impl Into<String>,
    palette: ThemePalette,
) -> impl IntoElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .justify_between()
        .items_start()
        .gap(px(16.))
        .py(px(8.))
        .border_b_1()
        .border_color(rgb(palette.border_hairline))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(12.))
                .text_color(rgb(palette.text_secondary))
                .child(label.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(palette.text_primary))
                .child(value.into()),
        )
}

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
        let extra = settings_extra_copy(locale);
        let palette = self.theme_palette();
        let current_theme = self.config.theme;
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
                        rgb(palette.accent_cyan_bg)
                    } else {
                        rgb(palette.bg_control)
                    })
                    .border_1()
                    .border_color(if active {
                        rgb(palette.accent_cyan)
                    } else {
                        rgb(palette.border_hairline)
                    })
                    .hover(move |s| {
                        s.bg(if active {
                            rgb(palette.accent_cyan_hover)
                        } else {
                            rgb(palette.bg_control_hover)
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
                                rgb(palette.accent_cyan)
                            } else {
                                rgb(palette.text_primary)
                            })
                            .child(loc.native_name()),
                    ),
            );
        }

        let mut theme_buttons = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.));

        for (mode, id_suffix, label) in [
            (ThemeMode::Dark, "dark", extra.theme_dark),
            (ThemeMode::Light, "light", extra.theme_light),
        ] {
            let active = current_theme == mode;
            theme_buttons = theme_buttons.child(
                div()
                    .id(SharedString::from(format!("theme-btn-{id_suffix}")))
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(if active {
                        rgb(palette.accent_cyan_bg)
                    } else {
                        rgb(palette.bg_control)
                    })
                    .border_1()
                    .border_color(if active {
                        rgb(palette.accent_cyan)
                    } else {
                        rgb(palette.border_hairline)
                    })
                    .hover(move |s| {
                        s.bg(if active {
                            rgb(palette.accent_cyan_hover)
                        } else {
                            rgb(palette.bg_control_hover)
                        })
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_theme(mode, cx);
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
                                rgb(palette.accent_cyan)
                            } else {
                                rgb(palette.text_primary)
                            })
                            .child(label),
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
                    .text_color(rgb(palette.text_primary))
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
                    .bg(rgb(palette.bg_panel))
                    .border_1()
                    .border_color(rgb(palette.border_hairline))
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
                                    .text_color(rgb(palette.text_primary))
                                    .child(c.settings_lang_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.text_secondary))
                                    .child(c.settings_lang_subtitle),
                            ),
                    )
                    .child(lang_buttons),
            )
            // Instant Dark / Light visual theme selector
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
                    .bg(rgb(palette.bg_panel))
                    .border_1()
                    .border_color(rgb(palette.border_hairline))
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
                                    .text_color(rgb(palette.text_primary))
                                    .child(extra.theme_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.text_secondary))
                                    .child(extra.theme_subtitle),
                            ),
                    )
                    .child(theme_buttons),
            )
            // Config JSON Export / Import (strictly excludes github_token)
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
                    .bg(rgb(palette.bg_panel))
                    .border_1()
                    .border_color(rgb(palette.border_hairline))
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
                                    .text_color(rgb(palette.text_primary))
                                    .child(extra.portability_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.text_secondary))
                                    .child(extra.portability_subtitle),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .id("export-config-json-btn")
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(palette.accent_cyan_bg))
                                    .border_1()
                                    .border_color(rgb(palette.accent_cyan))
                                    .hover(move |s| s.bg(rgb(palette.accent_cyan_hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_config_json(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(palette.accent_cyan))
                                            .child(extra.btn_export_config),
                                    ),
                            )
                            .child(
                                div()
                                    .id("import-config-json-btn")
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(palette.bg_control))
                                    .border_1()
                                    .border_color(rgb(palette.border_hairline))
                                    .hover(move |s| s.bg(rgb(palette.bg_control_hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.import_config_json(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(palette.text_primary))
                                            .child(extra.btn_import_config),
                                    ),
                            ),
                    ),
            )
            // Updater & configuration details card
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(rgb(palette.bg_panel))
                    .border_1()
                    .border_color(rgb(palette.border_hairline))
                    .child(themed_ledger_row(
                        c.settings_row_version,
                        format!("v{CURRENT_VERSION}"),
                        palette,
                    ))
                    .child(themed_ledger_row(
                        c.settings_row_repo,
                        updater::REPO_SLUG,
                        palette,
                    ))
                    .child(themed_ledger_row(
                        c.settings_row_binary,
                        updater::platform_binary_asset_name(),
                        palette,
                    ))
                    .child(themed_ledger_row(
                        c.settings_row_pat,
                        if token_configured {
                            c.settings_pat_configured
                        } else {
                            c.settings_pat_missing
                        },
                        palette,
                    ))
                    .child(themed_ledger_row(
                        c.settings_row_config_file,
                        AppConfig::config_path()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| c.settings_unavailable.into()),
                        palette,
                    ))
                    .when_some(update_status.clone(), |el, msg| {
                        el.child(
                            div()
                                .p(px(10.))
                                .rounded(px(6.))
                                .bg(rgb(palette.bg_canvas))
                                .border_1()
                                .border_color(rgb(palette.border_hairline))
                                .text_size(px(12.))
                                .text_color(rgb(palette.accent_cyan))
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
                                    .bg(rgb(palette.bg_control))
                                    .border_1()
                                    .border_color(rgb(palette.border_hairline))
                                    .hover(move |s| s.bg(rgb(palette.bg_control_hover)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_update_check(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(palette.text_primary))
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
                                        .bg(rgb(palette.accent_cyan_bg))
                                        .border_1()
                                        .border_color(rgb(palette.accent_cyan))
                                        .hover(move |s| s.bg(rgb(palette.accent_cyan_hover)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.trigger_update_install(cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(palette.text_primary))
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
                                        .bg(rgb(palette.status_pass_bg))
                                        .border_1()
                                        .border_color(rgb(theme::STATUS_PASS))
                                        .hover(move |s| s.bg(rgb(palette.bg_control_hover)))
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
