//! Active hardware stress tests, Heavy Workstation Suite, DNS benchmark, and interactive peripherals.

use super::{HardwareForgeApp, components, theme};
use crate::benchmarks::dns::DnsProviderResult;
use crate::benchmarks::heavy::{HeavyBenchmarkReport, HeavyProgress};
use crate::benchmarks::history::{BenchmarkHistory, HistoryEntry};
use crate::benchmarks::peripherals::AudioChannel;
use crate::benchmarks::{StressMode, TestKind, TestProgress, TestResult};
use crate::hardware::HardwareSnapshot;
use crate::i18n;
use gpui::{
    Context, FontWeight, IntoElement, KeyDownEvent, MouseMoveEvent, SharedString, div, prelude::*,
    px, rgb,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

impl HardwareForgeApp {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_tests(
        &self,
        hw: &Option<HardwareSnapshot>,
        results: &HashMap<TestKind, TestResult>,
        previous_scores: &HashMap<TestKind, HistoryEntry>,
        history: &BenchmarkHistory,
        progress: &Option<TestProgress>,
        suite_running: bool,
        heavy_progress: &Option<HeavyProgress>,
        heavy_report: &Option<HeavyBenchmarkReport>,
        dns_results: &[DnsProviderResult],
        dns_running: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locale = self.locale();
        let c = i18n::copy(locale);
        let any_running = progress.is_some() || suite_running || heavy_progress.is_some();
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
                                    .child(format!(
                                        "{} ({} ms)",
                                        c.tests_what_tested, r.duration_ms
                                    )),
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
                                    .child(format!(
                                        "{} {}",
                                        c.tests_why_verdict,
                                        r.status.label_for(locale)
                                    )),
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
                                    .child(c.tests_suggested_action),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(r.suggested_action.clone()),
                            ),
                    )
                    .when_some(
                        {
                            let recent = history.recent_for_kind(kind, 5);
                            (!recent.is_empty()).then_some(recent)
                        },
                        |el, recent| {
                            let mut hist_col = div().flex().flex_col().gap(px(2.));
                            for entry in recent {
                                let ts = entry
                                    .recorded_at
                                    .with_timezone(&chrono::Local)
                                    .format("%d/%m %H:%M")
                                    .to_string();
                                hist_col = hist_col.child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .justify_between()
                                        .text_size(px(11.))
                                        .child(div().text_color(rgb(theme::TEXT_MUTED)).child(ts))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(entry.primary_metric),
                                        ),
                                );
                            }
                            el.child(
                                div()
                                    .pt(px(6.))
                                    .border_t_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child(c.tests_recent_history),
                                    )
                                    .child(hist_col),
                            )
                        },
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
                                            .child(kind.title_for(locale)),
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
                                                    None => kind.subtitle_for(locale).to_string(),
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
                                        .child(components::status_pill_for(r.status, locale))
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
                                                            c.tests_btn_hide
                                                        } else {
                                                            c.tests_btn_detail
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
                                                        c.tests_btn_running
                                                    } else {
                                                        c.tests_btn_run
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
                                    .child(c.tests_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(c.tests_subtitle),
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
                                            .child(StressMode::Quick.label_for(locale)),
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
                                            .child(StressMode::BurnIn.label_for(locale)),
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
                                                .child(c.tests_btn_cancel),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .id("export-report-btn")
                                    .px(px(12.))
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
                                            .child(c.tests_btn_export_md),
                                    ),
                            )
                            .child(
                                div()
                                    .id("export-html-btn")
                                    .px(px(12.))
                                    .py(px(9.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(theme::BG_CONTROL))
                                    .border_1()
                                    .border_color(rgb(theme::BORDER_HAIRLINE))
                                    .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_report_html(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::ACCENT_CYAN))
                                            .child(c.tests_btn_export_html),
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
                                                c.tests_btn_running_suite
                                            } else {
                                                c.tests_btn_run_suite
                                            }),
                                    ),
                            ),
                    ),
            )
            .when(
                any_running && self.stress_mode == StressMode::BurnIn,
                |el| {
                    if let Some(snap) = hw {
                        let temp = snap
                            .max_temp_celsius
                            .map(|t| format!("{t:.1} °C"))
                            .unwrap_or_else(|| "N/D".into());
                        el.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .p(px(14.))
                                .rounded(px(8.))
                                .bg(rgb(theme::BG_PANEL))
                                .border_1()
                                .border_color(rgb(theme::STATUS_WARN))
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_row()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::STATUS_WARN))
                                                .child(c.tests_burnin_curve),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(format!(
                                                    "CPU {:.1}% · Temp máx.: {temp}",
                                                    snap.cpu_usage_percent
                                                )),
                                        ),
                                )
                                .child(components::telemetry_bars(
                                    &snap.cpu_history,
                                    rgb(theme::STATUS_WARN),
                                    56.0,
                                )),
                        )
                    } else {
                        el
                    }
                },
            )
            .child(rows)
            // Optional Heavy Workstation Suite (CPU Scaling + AI GEMM + 3D Raytracing + Compilation)
            .child(self.render_heavy_suite_panel(heavy_progress, heavy_report, cx))
            // Parallel DNS Benchmark & 1-click winner apply
            .child(self.render_dns_benchmark_panel(dns_results, dns_running, cx))
            // Interactive Peripherals (Mouse Polling Hz, Audio L/R, Monitor Dead Pixels, Keyboard)
            .child(self.render_peripherals_panel(cx))
    }

    pub(super) fn render_heavy_suite_panel(
        &self,
        heavy_progress: &Option<HeavyProgress>,
        heavy_report: &Option<HeavyBenchmarkReport>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = i18n::copy(self.locale());
        let running = heavy_progress.is_some();
        let mut stage_rows = div().w_full().min_w_0().flex().flex_col().gap(px(6.));
        if let Some(rep) = heavy_report {
            for st in &rep.stages {
                stage_rows = stage_rows.child(components::ledger_row(
                    format!("{} ({})", st.title, st.detail),
                    format!("{} · {} pts", st.primary_metric, st.score_points),
                ));
            }
        }

        div()
            .w_full()
            .min_w_0()
            .p(px(16.))
            .rounded(px(8.))
            .bg(rgb(theme::BG_PANEL))
            .border_1()
            .border_color(if running {
                rgb(theme::STATUS_WARN)
            } else {
                rgb(theme::BORDER_HAIRLINE)
            })
            .flex()
            .flex_col()
            .gap(px(12.))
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
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.tests_heavy_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(c.tests_heavy_subtitle),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .when_some(heavy_report.as_ref(), |el, rep| {
                                el.child(
                                    div()
                                        .px(px(10.))
                                        .py(px(5.))
                                        .rounded(px(5.))
                                        .bg(rgb(theme::ACCENT_CYAN_BG))
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(theme::ACCENT_CYAN))
                                        .child(format!("Power Score: {}", rep.total_power_score)),
                                )
                            })
                            .child(
                                div()
                                    .id("run-heavy-suite-btn")
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .bg(rgb(0x2E220B))
                                    .border_1()
                                    .border_color(rgb(theme::STATUS_WARN))
                                    .hover(|s| s.bg(rgb(0x3D2E10)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_heavy_suite(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::STATUS_WARN))
                                            .child(if running {
                                                c.tests_heavy_running
                                            } else {
                                                c.tests_heavy_btn
                                            }),
                                    ),
                            ),
                    ),
            )
            .when_some(heavy_progress.as_ref(), |el, hp| {
                el.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme::STATUS_WARN))
                                .child(format!("{} ({}%)", hp.stage_label, hp.percent)),
                        )
                        .child(components::progress_bar(
                            hp.percent as f32,
                            rgb(theme::STATUS_WARN),
                        )),
                )
            })
            .when(heavy_report.is_some(), |el| el.child(stage_rows))
    }

    pub(super) fn render_dns_benchmark_panel(
        &self,
        dns_results: &[DnsProviderResult],
        dns_running: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = i18n::copy(self.locale());
        let mut rows = div().w_full().min_w_0().flex().flex_col();
        for (idx, item) in dns_results.iter().enumerate() {
            let servers = item.servers_csv.clone();
            let name = item.name.clone();
            let ms_label = item
                .avg_ms
                .map(|m| format!("{m:.1} ms"))
                .unwrap_or_else(|| c.tests_dns_no_response.into());

            rows = rows.child(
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
                                    .text_color(if idx == 0 && item.reachable {
                                        rgb(theme::STATUS_PASS)
                                    } else {
                                        rgb(theme::TEXT_PRIMARY)
                                    })
                                    .child(format!(
                                        "{}. {} ({})",
                                        idx + 1,
                                        item.name,
                                        item.servers_csv
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(item.note.clone()),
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
                                    .text_color(if idx == 0 && item.reachable {
                                        rgb(theme::STATUS_PASS)
                                    } else {
                                        rgb(theme::TEXT_PRIMARY)
                                    })
                                    .child(ms_label),
                            )
                            .when(item.reachable, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("apply-dns-{idx}")))
                                        .px(px(10.))
                                        .py(px(5.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .bg(if idx == 0 {
                                            rgb(theme::ACCENT_CYAN_BG)
                                        } else {
                                            rgb(theme::BG_CONTROL)
                                        })
                                        .border_1()
                                        .border_color(if idx == 0 {
                                            rgb(theme::ACCENT_CYAN)
                                        } else {
                                            rgb(theme::BORDER_HAIRLINE)
                                        })
                                        .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.apply_dns_servers(
                                                servers.clone(),
                                                name.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::TEXT_PRIMARY))
                                                .child(if idx == 0 {
                                                    c.tests_dns_apply_winner
                                                } else {
                                                    c.tests_dns_apply
                                                }),
                                        ),
                                )
                            }),
                    ),
            );
        }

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
                    .w_full()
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
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.tests_dns_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_SECONDARY))
                                    .child(c.tests_dns_subtitle),
                            ),
                    )
                    .child(
                        div()
                            .id("run-dns-bench-btn")
                            .flex_shrink_0()
                            .px(px(14.))
                            .py(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::ACCENT_CYAN))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_dns_benchmark(cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::ACCENT_CYAN))
                                    .child(if dns_running {
                                        c.tests_dns_running
                                    } else {
                                        c.tests_dns_btn
                                    }),
                            ),
                    ),
            )
            .when(!dns_results.is_empty(), |el| el.child(rows))
    }

    pub(super) fn render_peripherals_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = i18n::copy(self.locale());
        let keys_preview = if self.last_keys.is_empty() {
            c.tests_periph_kb_hint.to_string()
        } else {
            self.last_keys.join(" · ")
        };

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
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(theme::TEXT_PRIMARY))
                    .child(c.tests_periph_title),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap(px(12.))
                    // Mouse polling rate pad
                    .child(
                        div()
                            .id("mouse-polling-pad")
                            .flex_1()
                            .min_w_0()
                            .p(px(12.))
                            .rounded(px(6.))
                            .bg(rgb(0x0E1117))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .on_mouse_move(cx.listener(|this, _ev: &MouseMoveEvent, _, cx| {
                                this.mouse_tracker.record_move();
                                if this.last_mouse_notify.elapsed() >= Duration::from_millis(33) {
                                    this.last_mouse_notify = Instant::now();
                                    cx.notify();
                                }
                            }))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child("Mouse Polling Rate"),
                                    )
                                    .child(
                                        div()
                                            .id("reset-mouse-hz")
                                            .cursor_pointer()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.mouse_tracker.reset();
                                                cx.notify();
                                            }))
                                            .child("Reset"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::ACCENT_CYAN))
                                    .child(format!(
                                        "{} Hz ({} {} Hz)",
                                        self.mouse_tracker.live_hz(),
                                        c.tests_periph_peak,
                                        self.mouse_tracker.peak_hz
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(c.tests_periph_mouse_hint),
                            ),
                    )
                    // Keyboard tester
                    .child(
                        div()
                            .id("keyboard-test-pad")
                            .track_focus(&self.keyboard_pad_focus)
                            .flex_1()
                            .min_w_0()
                            .p(px(12.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(rgb(0x0E1117))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.keyboard_pad_focus.focus(window);
                                cx.notify();
                            }))
                            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                let label = ev.keystroke.key.clone();
                                this.last_keys.push(label);
                                if this.last_keys.len() > 10 {
                                    this.last_keys.remove(0);
                                }
                                cx.notify();
                            }))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.tests_periph_kb_title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::STATUS_PASS))
                                    .child(keys_preview),
                            ),
                    ),
            )
            // Audio L/R + Monitor Dead Pixel Test buttons
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("audio-left-btn")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.play_audio(AudioChannel::Left, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.tests_periph_audio_left),
                            ),
                    )
                    .child(
                        div()
                            .id("audio-right-btn")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.play_audio(AudioChannel::Right, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.tests_periph_audio_right),
                            ),
                    )
                    .child(
                        div()
                            .id("audio-both-btn")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::BG_CONTROL))
                            .border_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .hover(|s| s.bg(rgb(theme::BG_CONTROL_HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.play_audio(AudioChannel::Both, cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.tests_periph_audio_both),
                            ),
                    )
                    .child(
                        div()
                            .id("monitor-dead-pixel-btn")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(rgb(theme::ACCENT_CYAN_BG))
                            .border_1()
                            .border_color(rgb(theme::ACCENT_CYAN))
                            .hover(|s| s.bg(rgb(theme::ACCENT_CYAN_HOVER)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.dead_pixel_stage = Some(0);
                                this.dead_pixel_focus.focus(window);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(c.tests_periph_dead_pixel),
                            ),
                    ),
            )
    }
}
