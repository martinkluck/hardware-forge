//! Visual design tokens for HardwareForge's "Precision Telemetry Instrument" UI.
//!
//! High-contrast dark graphite surfaces with hairline `1px` structural borders,
//! surgical cyan accent, and strict semantic colors (emerald/amber/coral).

use crate::hardware::HealthStatus;
use gpui::{Rgba, rgb};
use serde::{Deserialize, Serialize};

/// Supported visual theme modes for HardwareForge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    #[serde(alias = "Dark")]
    Dark,
    #[serde(alias = "Light")]
    Light,
}

impl ThemeMode {
    /// All supported theme modes in display order.
    pub const ALL: [ThemeMode; 2] = [Self::Dark, Self::Light];
}

/// High-contrast WCAG AA color palette resolved for a [`ThemeMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub bg_canvas: u32,
    pub bg_rail: u32,
    pub bg_panel: u32,
    pub bg_control: u32,
    pub bg_control_hover: u32,
    pub border_hairline: u32,
    pub border_active: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub text_muted: u32,
    pub accent_cyan: u32,
    pub accent_cyan_bg: u32,
    pub accent_cyan_hover: u32,
    pub status_pass_bg: u32,
    pub status_warn_bg: u32,
    pub status_fail_bg: u32,
}

impl ThemePalette {
    /// Returns the WCAG AA color palette for the requested [`ThemeMode`].
    pub const fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                bg_canvas: BG_CANVAS,
                bg_rail: BG_RAIL,
                bg_panel: BG_PANEL,
                bg_control: BG_CONTROL,
                bg_control_hover: BG_CONTROL_HOVER,
                border_hairline: BORDER_HAIRLINE,
                border_active: BORDER_ACTIVE,
                text_primary: TEXT_PRIMARY,
                text_secondary: TEXT_SECONDARY,
                text_muted: 0x7B8BA0, // >= 5.0:1 WCAG AA against BG_PANEL (0x151921)
                accent_cyan: ACCENT_CYAN,
                accent_cyan_bg: ACCENT_CYAN_BG,
                accent_cyan_hover: ACCENT_CYAN_HOVER,
                status_pass_bg: 0x0D2B22,
                status_warn_bg: 0x2E220B,
                status_fail_bg: 0x2F1215,
            },
            ThemeMode::Light => Self {
                bg_canvas: 0xF4F6F9,
                bg_rail: 0xEBF0F5,
                bg_panel: 0xFFFFFF,
                bg_control: 0xEEF2F6,
                bg_control_hover: 0xE2E8F0,
                border_hairline: 0xCBD5E1,
                border_active: 0x0E7490,
                text_primary: 0x0F172A,
                text_secondary: 0x334155,
                text_muted: 0x475569,
                accent_cyan: 0x0E7490,
                accent_cyan_bg: 0xE0F2FE,
                accent_cyan_hover: 0xBAE6FD,
                status_pass_bg: 0xDCFCE7,
                status_warn_bg: 0xFEF3C7,
                status_fail_bg: 0xFEE2E2,
            },
        }
    }

    /// Maps a [`HealthStatus`] to its theme-appropriate tinted background.
    pub fn status_bg(self, status: HealthStatus) -> Rgba {
        match status {
            HealthStatus::Pass => rgb(self.status_pass_bg),
            HealthStatus::Warn => rgb(self.status_warn_bg),
            HealthStatus::Fail => rgb(self.status_fail_bg),
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn relative_luminance(hex: u32) -> f64 {
        let to_linear = |channel: u8| {
            let s = f64::from(channel) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        let r = to_linear(((hex >> 16) & 0xFF) as u8);
        let g = to_linear(((hex >> 8) & 0xFF) as u8);
        let b = to_linear((hex & 0xFF) as u8);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast_ratio(fg: u32, bg: u32) -> f64 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn dark_and_light_palettes_have_distinct_polarity_and_wcag_aa_contrast() {
        let dark = ThemePalette::for_mode(ThemeMode::Dark);
        let light = ThemePalette::for_mode(ThemeMode::Light);

        // Dark mode has dark canvas + light text; Light mode has light canvas + dark text.
        assert!(relative_luminance(dark.bg_canvas) < 0.1);
        assert!(relative_luminance(dark.text_primary) > 0.8);
        assert!(relative_luminance(light.bg_canvas) > 0.85);
        assert!(relative_luminance(light.text_primary) < 0.05);
        assert_ne!(dark.bg_canvas, light.bg_canvas);
        assert_ne!(dark.bg_panel, light.bg_panel);
        assert_ne!(dark.text_primary, light.text_primary);

        // WCAG AA (>= 4.5:1) for primary, secondary, muted, and accent text on panel surface.
        for palette in [dark, light] {
            assert!(contrast_ratio(palette.text_primary, palette.bg_panel) >= 12.0);
            assert!(contrast_ratio(palette.text_secondary, palette.bg_panel) >= 6.0);
            assert!(contrast_ratio(palette.text_muted, palette.bg_panel) >= 4.5);
            assert!(contrast_ratio(palette.accent_cyan, palette.bg_panel) >= 4.5);
            assert!(contrast_ratio(palette.accent_cyan, palette.accent_cyan_bg) >= 4.5);
        }
    }

    #[test]
    fn theme_mode_defaults_to_dark_and_round_trips_json() {
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
        for mode in ThemeMode::ALL {
            let json = serde_json::to_string(&mode).expect("serialize ThemeMode");
            let parsed: ThemeMode = serde_json::from_str(&json).expect("deserialize ThemeMode");
            assert_eq!(parsed, mode);
        }
        // PascalCase aliases also deserialize cleanly.
        assert_eq!(
            serde_json::from_str::<ThemeMode>("\"Light\"").unwrap(),
            ThemeMode::Light
        );
        assert_eq!(
            serde_json::from_str::<ThemeMode>("\"Dark\"").unwrap(),
            ThemeMode::Dark
        );
    }
}
