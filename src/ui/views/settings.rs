//! View rendering methods for [`HardwareForgeApp`].

use super::super::*;
use crate::ui::components;
use crate::ui::theme;

impl HardwareForgeApp {
    pub(in crate::ui) fn render_settings(
        &self,
        update_status: &Option<String>,
        available: &Option<UpdateInfo>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let token_configured = self.config.effective_update_token().is_some();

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
