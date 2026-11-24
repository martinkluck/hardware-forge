//! Visual design tokens for HardwareForge's "Precision Telemetry Instrument" UI.
//!
//! High-contrast dark graphite surfaces with hairline `1px` structural borders,
//! surgical cyan accent, and strict semantic colors (emerald/amber/coral).

use crate::hardware::HealthStatus;
use gpui::{Rgba, rgb};

/// Base application canvas.
pub const BG_CANVAS: u32 = 0x0D0F12;
/// Left navigation rail surface.
pub const BG_RAIL: u32 = 0x11141A;
/// Primary operational panel surface.
pub const BG_PANEL: u32 = 0x151921;
/// Interactive control / button resting surface.
pub const BG_CONTROL: u32 = 0x1C222D;
/// Interactive control hover surface.
pub const BG_CONTROL_HOVER: u32 = 0x252D3B;
/// Subtle hairline structural border.
pub const BORDER_HAIRLINE: u32 = 0x252C38;
/// Highlighted border for active selection.
pub const BORDER_ACTIVE: u32 = 0x22D3EE;

/// Primary high-contrast foreground text (>= 12:1 against BG_PANEL).
pub const TEXT_PRIMARY: u32 = 0xF1F5F9;
/// Secondary descriptive text (>= 6:1 against BG_PANEL).
pub const TEXT_SECONDARY: u32 = 0x94A3B8;
/// Muted metadata / unit labels (>= 4.5:1 against BG_PANEL).
pub const TEXT_MUTED: u32 = 0x6E7D91;

/// Technical cyan accent for primary actions and active states.
pub const ACCENT_CYAN: u32 = 0x22D3EE;
/// Deep cyan tint for primary button background.
pub const ACCENT_CYAN_BG: u32 = 0x0E3A46;
/// Hover tint for primary button.
pub const ACCENT_CYAN_HOVER: u32 = 0x145060;

/// Neutral technical chart series accents (distinct from PASS/WARN/FAIL health states).
pub const SERIES_RAM: u32 = 0x38BDF8;
pub const SERIES_GPU: u32 = 0xA78BFA;

/// Semantic PASS / Optimal green.
pub const STATUS_PASS: u32 = 0x10B981;
/// Semantic WARN / Attention amber.
pub const STATUS_WARN: u32 = 0xF59E0B;
/// Semantic FAIL / Critical coral.
pub const STATUS_FAIL: u32 = 0xEF4444;

/// Semantic color for RAM usage percentage (neutral series under 80%, warn >=80%, fail >=90%).
pub fn ram_usage_color(percent: f32) -> u32 {
    if percent >= 90.0 {
        STATUS_FAIL
    } else if percent >= 80.0 {
        STATUS_WARN
    } else {
        SERIES_RAM
    }
}

/// Semantic color for GPU temperature (neutral series under 75°C, warn >=75°C, fail >=85°C).
pub fn gpu_temp_color(temp_c: f32) -> u32 {
    if temp_c >= 85.0 {
        STATUS_FAIL
    } else if temp_c >= 75.0 {
        STATUS_WARN
    } else {
        SERIES_GPU
    }
}

/// Maps a [`HealthStatus`] to its semantic foreground color.
pub fn status_color(status: HealthStatus) -> Rgba {
    match status {
        HealthStatus::Pass => rgb(STATUS_PASS),
        HealthStatus::Warn => rgb(STATUS_WARN),
        HealthStatus::Fail => rgb(STATUS_FAIL),
    }
}

/// Maps a [`HealthStatus`] to a subtle tinted background.
pub fn status_bg(status: HealthStatus) -> Rgba {
    match status {
        HealthStatus::Pass => rgb(0x0D2B22),
        HealthStatus::Warn => rgb(0x2E220B),
        HealthStatus::Fail => rgb(0x2F1215),
    }
}
