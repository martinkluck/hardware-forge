//! Reusable low-level GPUI precision components.
//!
//! Built directly on GPUI layout primitives for sharp rendering, crisp hairline
//! separation, and zero generic widget bloat.

use crate::hardware::HealthStatus;
use crate::i18n::Locale;
use crate::ui::theme;
use gpui::{FontWeight, IntoElement, Rgba, div, prelude::*, px, rgb};

/// Renders a crisp status badge with a geometric indicator dot in Spanish.
pub fn status_pill(status: HealthStatus) -> impl IntoElement {
    status_pill_for(status, Locale::Es)
}

/// Renders a crisp status badge with a geometric indicator dot localized for `locale`.
pub fn status_pill_for(status: HealthStatus, locale: Locale) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(8.))
        .py(px(3.))
        .rounded(px(4.))
        .bg(theme::status_bg(status))
        .border_1()
        .border_color(theme::status_color(status))
        .child(
            div()
                .w(px(6.))
                .h(px(6.))
                .rounded(px(3.))
                .bg(theme::status_color(status)),
        )
        .child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::status_color(status))
                .child(status.label_for(locale)),
        )
}

/// Renders a horizontal precision utilization bar (`0.0..=100.0`).
pub fn progress_bar(percent: f32, fill_color: Rgba) -> impl IntoElement {
    let clamped = percent.clamp(0.0, 100.0);
    div()
        .w_full()
        .h(px(4.))
        .rounded(px(2.))
        .bg(rgb(0x1E2430))
        .child(
            div()
                .h_full()
                .rounded(px(2.))
                .bg(fill_color)
                .w(gpui::relative(clamped / 100.0)),
        )
}

/// Renders a GPU-accelerated oscilloscope bar strip from historical percentage samples.
pub fn telemetry_bars(samples: &[f32], accent: Rgba, height_px: f32) -> impl IntoElement {
    const VISIBLE_BARS: usize = 36;
    let mut row = div()
        .flex()
        .flex_row()
        .items_end()
        .gap(px(2.))
        .h(px(height_px))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(4.))
        .py(px(4.))
        .rounded(px(4.))
        .bg(rgb(0x0E1117))
        .border_1()
        .border_color(rgb(theme::BORDER_HAIRLINE));

    let pad = VISIBLE_BARS.saturating_sub(samples.len());
    for _ in 0..pad {
        row = row.child(
            div()
                .flex_1()
                .min_w(px(2.))
                .h(px(2.))
                .rounded(px(1.))
                .bg(rgb(0x1C222D)),
        );
    }

    let start = samples.len().saturating_sub(VISIBLE_BARS);
    for &val in &samples[start..] {
        let bar_h = ((val.clamp(2.0, 100.0) / 100.0) * (height_px - 10.0)).max(2.0);
        row = row.child(
            div()
                .flex_1()
                .min_w(px(2.))
                .h(px(bar_h))
                .rounded(px(1.))
                .bg(accent),
        );
    }

    row
}

/// Renders a clean key-value row separated by a bottom hairline divider.
pub fn ledger_row(label: impl Into<String>, value: impl Into<String>) -> impl IntoElement {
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
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(12.))
                .text_color(rgb(theme::TEXT_SECONDARY))
                .child(label.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::TEXT_PRIMARY))
                .child(value.into()),
        )
}
