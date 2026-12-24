//! View rendering methods for [`HardwareForgeApp`].

use super::super::*;
use crate::ui::components;
use crate::ui::theme;

impl HardwareForgeApp {
    pub(in crate::ui) fn render_tests(
        &self,
        results: &HashMap<TestKind, TestResult>,
        previous_scores: &HashMap<TestKind, HistoryEntry>,
        progress: &Option<TestProgress>,
        suite_running: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let any_running = progress.is_some() || suite_running;
        let mut rows = div().flex().flex_col().gap(px(10.));

        for kind in TestKind::ALL {
            let active_prog = progress.as_ref().filter(|p| p.kind == kind);
            let is_running = active_prog.is_some();
            let res = results.get(&kind);
            let is_expanded = self.expanded_tests.contains(&kind);

            let detail_panel = res.filter(|_| is_expanded).map(|r| {
                let mut steps_col = div().flex().flex_col().gap(px(3.));
                for step in &r.what_was_tested {
                    steps_col = steps_col.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme::TEXT_SECONDARY))
                            .child(format!("• {step}")),
                    );
                }

                div()
                    .w_full()
                    .min_w_0()
                    .mt(px(4.))
                    .p(px(12.))
                    .rounded(px(6.))
                    .bg(rgb(0x0E1117))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(format!("QUÉ SE PROBÓ ({} ms)", r.duration_ms)),
                            )
                            .child(steps_col),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::status_color(r.status))
                                    .child(format!("POR QUÉ DIO {}", r.status.label())),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(r.why_verdict.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::ACCENT_CYAN))
                                    .child("ACCIÓN RECOMENDADA"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(r.suggested_action.clone()),
                            ),
                    )
            });

            rows = rows.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(14.))
                    .rounded(px(8.))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(if is_running {
                        rgb(theme::ACCENT_CYAN)
                    } else {
                        rgb(theme::BORDER_HAIRLINE)
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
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
                                            .child(kind.title()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(if is_running {
                                                rgb(theme::ACCENT_CYAN)
                                            } else {
                                                rgb(theme::TEXT_SECONDARY)
                                            })
                                            .child(match active_prog {
                                                Some(p) => {
                                                    format!("{} ({}%)", p.stage, p.percent)
                                                }
                                                None => match res {
                                                    Some(r) => r.details.clone(),
                                                    None => kind.subtitle().to_string(),
                                                },
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(10.))
                                    .when_some(res, |el, r| {
                                        let delta = r.numeric_score.and_then(|cur| {
                                            previous_scores.get(&kind).and_then(|prev| {
                                                BenchmarkHistory::format_delta(
                                                    kind, prev.score, cur,
                                                )
                                            })
                                        });
                                        el.when_some(delta, |inner, (delta_txt, improved)| {
                                            inner.child(
                                                div()
                                                    .px(px(7.))
                                                    .py(px(3.))
                                                    .rounded(px(4.))
                                                    .bg(if improved {
                                                        rgb(0x0D2B22)
                                                    } else {
                                                        rgb(0x2E220B)
                                                    })
                                                    .text_size(px(11.))
                                                    .text_color(if improved {
                                                        rgb(theme::STATUS_PASS)
                                                    } else {
                                                        rgb(theme::STATUS_WARN)
                                                    })
                                                    .child(delta_txt),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(r.primary_metric.clone()),
                                        )
                                        .child(components::status_pill(r.status))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "detail-test-{kind:?}"
                                                )))
                                                .px(px(10.))
                                                .py(px(6.))
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .bg(rgb(theme::BG_CONTROL))
                                                .border_1()
                                                .border_color(if is_expanded {
                                                    rgb(theme::ACCENT_CYAN)
                                                } else {
                                                    rgb(theme::BORDER_HAIRLINE)
                                                })
                                                .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.toggle_test_detail(kind, cx);
                                                }))
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(rgb(theme::ACCENT_CYAN))
                                                        .child(if is_expanded {
                                                            "Ocultar"
                                                        } else {
                                                            "Ver detalle"
                                                        }),
                                                ),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("run-test-{kind:?}")))
                                            .px(px(12.))
                                            .py(px(7.))
                                            .rounded(px(5.))
                                            .cursor_pointer()
                                            .bg(rgb(theme::BG_CONTROL))
                                            .border_1()
                                            .border_color(rgb(theme::BORDER_HAIRLINE))
                                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.start_single_test(kind, cx);
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                                    .child(if is_running {
                                                        "Probando..."
                                                    } else {
                                                        "Ejecutar"
                                                    }),
                                            ),
                                    ),
                            ),
                    )
                    .when_some(active_prog, |el, p| {
                        el.child(components::progress_bar(
                            p.percent as f32,
                            rgb(theme::ACCENT_CYAN),
                        ))
                    })
                    .when_some(detail_panel, |el, panel| el.child(panel)),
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
                                    .child("Pruebas Activas de Hardware"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child("Verifica estabilidad real de CPU, RAM, Disco, Red y Temporizador sin bloquear la ventana."),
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
                                    .id("mode-quick-btn")
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(if self.stress_mode == StressMode::Quick {
                                        rgb(theme::BG_CONTROL_HOVER)
                                    } else {
                                        rgb(theme::BG_CONTROL)
                                    })
                                    .border_1()
                                    .border_color(if self.stress_mode == StressMode::Quick {
                                        rgb(theme::ACCENT_CYAN)
                                    } else {
                                        rgb(theme::BORDER_HAIRLINE)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.stress_mode = StressMode::Quick;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(StressMode::Quick.label()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("mode-burnin-btn")
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(if self.stress_mode == StressMode::BurnIn {
                                        rgb(0x2E220B)
                                    } else {
                                        rgb(theme::BG_CONTROL)
                                    })
                                    .border_1()
                                    .border_color(if self.stress_mode == StressMode::BurnIn {
                                        rgb(theme::STATUS_WARN)
                                    } else {
                                        rgb(theme::BORDER_HAIRLINE)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.stress_mode = StressMode::BurnIn;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if self.stress_mode == StressMode::BurnIn {
                                                rgb(theme::STATUS_WARN)
                                            } else {
                                                rgb(theme::TEXT_SECONDARY)
                                            })
                                            .child(StressMode::BurnIn.label()),
                                    ),
                            )
                            .when(any_running, |el| {
                                el.child(
                                    div()
                                        .id("cancel-tests-btn")
                                        .px(px(14.))
                                        .py(px(9.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .bg(rgb(0x2F1215))
                                        .border_1()
                                        .border_color(rgb(theme::STATUS_FAIL))
                                        .hover(|s| s.bg(rgb(0x45191E)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_tests(cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::STATUS_FAIL))
                                                .child("Cancelar"),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .id("export-report-btn")
                                    .px(px(13.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_report(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Exportar .md"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("run-full-suite")
                                    .px(px(16.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::ACCENT_CYAN_BG))
                                    .border_1()
                                    .border_color(rgb(theme::ACCENT_CYAN))
                                    .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_full_suite(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(if suite_running {
                                                "Ejecutando suite..."
                                            } else {
                                                "Ejecutar suite completa"
                                            }),
                                    ),
                            ),
                    ),
            )
            .child(rows)
    }
}
