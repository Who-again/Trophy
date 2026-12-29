use std::cell::Cell;

use gpui::{rgb, rgba, Rgba};
use trophy_core::models::ThemeConfig;

pub const DISCORD_BLURPLE: u32 = 0x5865F2;
pub const SAVED_GOLD: u32 = 0xCCA700;
pub const SAVED_GOLD_TEXT: u32 = 0xE5C07B;
pub const DANGER_RED: u32 = 0xF14C4C;
pub const SUCCESS_GREEN: u32 = 0x3FB950;

pub const FONT_UI: &str = "Noto Sans";
pub const FONT_MONO: &str = "Adwaita Mono";

const LIGHT_LUMINANCE_THRESHOLD: f32 = 0.45;
const SAVED_GOLD_ON_LIGHT: u32 = 0x8A6500;
const DARK_ON_ACCENT: u32 = 0x121212;
const LIGHT_ON_ACCENT: u32 = 0xFFFFFF;
const VSCODE_DARK_CANVAS: u32 = 0x1F1F1F;
const VSCODE_DARK_ACCENT: u32 = 0x0078D4;
const VSCODE_DARK_ACCENT_TEXT: u32 = 0x3794FF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceInk {
    pub primary: u32,
    pub label: u32,
    pub secondary: u32,
    pub muted: u32,
    pub saved_text: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub bg_canvas: u32,
    pub bg_sidebar: u32,
    pub bg_card: u32,
    pub bg_control: u32,
    pub bg_viewport: u32,
    pub border_shell: u32,
    pub border_div: u32,
    pub border_control: u32,
    pub text_primary: u32,
    pub text_label: u32,
    pub text_secondary: u32,
    pub text_muted: u32,
    pub accent: u32,
    pub accent_text: u32,
    pub on_accent: u32,
    pub is_light: bool,
}

impl ThemePalette {
    pub const fn vscode_dark() -> Self {
        Self {
            bg_canvas: VSCODE_DARK_CANVAS,
            bg_sidebar: 0x181818,
            bg_card: 0x252526,
            bg_control: 0x2D2D2D,
            bg_viewport: 0x121212,
            border_shell: 0x2B2B2B,
            border_div: 0x333333,
            border_control: 0x3C3C3C,
            text_primary: 0xE5E5E5,
            text_label: 0xCCCCCC,
            text_secondary: 0x9D9D9D,
            text_muted: 0x767676,
            accent: VSCODE_DARK_ACCENT,
            accent_text: VSCODE_DARK_ACCENT_TEXT,
            on_accent: LIGHT_ON_ACCENT,
            is_light: false,
        }
    }

    pub fn ink_on(surface_hex: u32) -> SurfaceInk {
        let surface = surface_hex & 0xFFFFFF;
        if surface == VSCODE_DARK_CANVAS
            || surface == 0x181818
            || surface == 0x252526
            || surface == 0x2D2D2D
        {
            return SurfaceInk {
                primary: 0xE5E5E5,
                label: 0xCCCCCC,
                secondary: 0x9D9D9D,
                muted: 0x767676,
                saved_text: SAVED_GOLD_TEXT,
            };
        }

        if relative_luminance(surface) > LIGHT_LUMINANCE_THRESHOLD {
            SurfaceInk {
                primary: ensure_min_contrast(0x1A1A1A, surface, 4.5),
                label: ensure_min_contrast(0x333333, surface, 4.5),
                secondary: ensure_min_contrast(0x555555, surface, 3.0),
                muted: ensure_min_contrast(0x737373, surface, 2.5),
                saved_text: ensure_min_contrast(SAVED_GOLD_ON_LIGHT, surface, 4.5),
            }
        } else {
            SurfaceInk {
                primary: ensure_min_contrast(0xE5E5E5, surface, 4.5),
                label: ensure_min_contrast(0xCCCCCC, surface, 4.5),
                secondary: ensure_min_contrast(0x9D9D9D, surface, 3.0),
                muted: ensure_min_contrast(0x767676, surface, 2.0),
                saved_text: ensure_min_contrast(SAVED_GOLD_TEXT, surface, 4.5),
            }
        }
    }

    pub fn canvas_ink(self) -> SurfaceInk {
        Self::ink_on(self.bg_canvas)
    }

    pub fn sidebar_ink(self) -> SurfaceInk {
        Self::ink_on(self.bg_sidebar)
    }

    pub fn card_ink(self) -> SurfaceInk {
        Self::ink_on(self.bg_card)
    }

    pub fn control_ink(self) -> SurfaceInk {
        Self::ink_on(self.bg_control)
    }

    pub fn accent_text_on(self, surface_hex: u32) -> u32 {
        derive_accent_text(self.accent, surface_hex & 0xFFFFFF)
    }
}

thread_local! {
    static ACTIVE_PALETTE: Cell<ThemePalette> = const { Cell::new(ThemePalette::vscode_dark()) };
}

pub fn active() -> ThemePalette {
    ACTIVE_PALETTE.with(Cell::get)
}

pub fn set_active(palette: ThemePalette) {
    ACTIVE_PALETTE.with(|cell| cell.set(palette));
}

pub fn derive_palette(config: &ThemeConfig) -> ThemePalette {
    let base = config.surface_base & 0xFFFFFF;
    let accent = config.accent & 0xFFFFFF;
    let base_is_light = relative_luminance(base) > LIGHT_LUMINANCE_THRESHOLD;

    let (default_canvas, default_sidebar, default_card, default_control) =
        if base == VSCODE_DARK_CANVAS {
            (VSCODE_DARK_CANVAS, 0x181818, 0x252526, 0x2D2D2D)
        } else if base_is_light {
            (
                base,
                mix_rgb(base, 0x000000, 0.05),
                mix_rgb(base, 0xFFFFFF, 0.8),
                mix_rgb(base, 0x000000, 0.03),
            )
        } else {
            (
                base,
                mix_rgb(base, 0x000000, 0.23),
                mix_rgb(base, 0xFFFFFF, 0.028),
                mix_rgb(base, 0xFFFFFF, 0.062),
            )
        };

    let bg_canvas = config
        .canvas_override
        .map(|c| c & 0xFFFFFF)
        .unwrap_or(default_canvas);
    let bg_sidebar = config
        .sidebar_override
        .map(|c| c & 0xFFFFFF)
        .unwrap_or(default_sidebar);
    let bg_card = config
        .card_override
        .map(|c| c & 0xFFFFFF)
        .unwrap_or(default_card);
    let bg_control = config
        .control_override
        .map(|c| c & 0xFFFFFF)
        .unwrap_or(default_control);
    let bg_viewport = 0x121212;

    let is_light = relative_luminance(bg_canvas) > LIGHT_LUMINANCE_THRESHOLD;
    let (border_shell, border_div, border_control) = if bg_canvas == VSCODE_DARK_CANVAS {
        (0x2B2B2B, 0x333333, 0x3C3C3C)
    } else if is_light {
        (
            mix_rgb(bg_canvas, 0x000000, 0.10),
            mix_rgb(bg_canvas, 0x000000, 0.15),
            mix_rgb(bg_canvas, 0x000000, 0.20),
        )
    } else {
        (
            mix_rgb(bg_canvas, 0xFFFFFF, 0.055),
            mix_rgb(bg_canvas, 0xFFFFFF, 0.09),
            mix_rgb(bg_canvas, 0xFFFFFF, 0.13),
        )
    };

    let canvas_ink = ThemePalette::ink_on(bg_canvas);
    let accent_text = derive_accent_text(accent, bg_canvas);
    let on_accent = compute_on_accent(accent);

    ThemePalette {
        bg_canvas,
        bg_sidebar,
        bg_card,
        bg_control,
        bg_viewport,
        border_shell,
        border_div,
        border_control,
        text_primary: canvas_ink.primary,
        text_label: canvas_ink.label,
        text_secondary: canvas_ink.secondary,
        text_muted: canvas_ink.muted,
        accent,
        accent_text,
        on_accent,
        is_light,
    }
}

fn compute_on_accent(accent: u32) -> u32 {
    if contrast_ratio(LIGHT_ON_ACCENT, accent) >= 4.5 {
        LIGHT_ON_ACCENT
    } else if contrast_ratio(DARK_ON_ACCENT, accent) >= contrast_ratio(LIGHT_ON_ACCENT, accent) {
        DARK_ON_ACCENT
    } else {
        LIGHT_ON_ACCENT
    }
}

fn derive_accent_text(accent: u32, surface: u32) -> u32 {
    if accent == VSCODE_DARK_ACCENT
        && relative_luminance(surface) <= LIGHT_LUMINANCE_THRESHOLD
        && contrast_ratio(VSCODE_DARK_ACCENT_TEXT, surface) >= 4.5
    {
        return VSCODE_DARK_ACCENT_TEXT;
    }
    ensure_min_contrast(accent, surface, 4.5)
}

pub fn status_text_on(fg: u32, bg: u32) -> u32 {
    ensure_min_contrast(fg, bg, 4.5)
}

pub fn blend_over(fg: u32, bg: u32, alpha: f32) -> u32 {
    mix_rgb(bg & 0xFFFFFF, fg & 0xFFFFFF, alpha)
}

pub fn ensure_min_contrast(fg: u32, bg: u32, min_ratio: f32) -> u32 {
    let fg = fg & 0xFFFFFF;
    let bg = bg & 0xFFFFFF;
    if contrast_ratio(fg, bg) >= min_ratio {
        return fg;
    }
    let target = if contrast_ratio(0xFFFFFF, bg) >= contrast_ratio(0x000000, bg) {
        0xFFFFFF
    } else {
        0x000000
    };
    for step in 1..=20 {
        let candidate = mix_rgb(fg, target, step as f32 * 0.05);
        if contrast_ratio(candidate, bg) >= min_ratio {
            return candidate;
        }
    }
    target
}

fn mix_rgb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |shift: u32| -> u32 {
        let ca = ((a >> shift) & 0xFF) as f32;
        let cb = ((b >> shift) & 0xFF) as f32;
        (ca + (cb - ca) * t).round().clamp(0.0, 255.0) as u32
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

pub fn relative_luminance(hex: u32) -> f32 {
    let lin = |shift: u32| -> f32 {
        let c = ((hex >> shift) & 0xFF) as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
}

pub fn contrast_ratio(a: u32, b: u32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn rgb_to_hsv(hex: u32) -> (f32, f32, f32) {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;

    let h = if delta <= f32::EPSILON {
        0.0
    } else if (max - r).abs() <= f32::EPSILON {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() <= f32::EPSILON {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let s = if max <= f32::EPSILON { 0.0 } else { delta / max };
    (h, s, max)
}

pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - (((h / 60.0).rem_euclid(2.0)) - 1.0).abs());
    let m = v - c;

    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };

    let to_byte = |f: f32| ((f + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    (to_byte(r1) << 16) | (to_byte(g1) << 8) | to_byte(b1)
}

pub fn parse_hex_color(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

pub fn format_hex_color(hex: u32) -> String {
    format!("#{:06X}", hex & 0xFFFFFF)
}

pub fn generate_shades(hex: u32) -> [u32; 5] {
    let base = hex & 0xFFFFFF;
    [
        mix_rgb(base, 0x000000, 0.36),
        mix_rgb(base, 0x000000, 0.18),
        base,
        mix_rgb(base, 0xFFFFFF, 0.18),
        mix_rgb(base, 0xFFFFFF, 0.36),
    ]
}

pub fn color(hex: u32) -> Rgba {
    rgb(hex)
}

pub fn with_alpha(hex: u32, alpha: f32) -> Rgba {
    let alpha_byte = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    rgba((hex << 8) | alpha_byte)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trophy_core::models::{BuiltInTheme, ThemeConfig};

    #[test]
    fn default_vscode_dark_matches_exact_hex_spec() {
        let p = derive_palette(&BuiltInTheme::VsCodeDark.default_config());
        assert_eq!(p.bg_canvas, 0x1F1F1F);
        assert_eq!(p.bg_sidebar, 0x181818);
        assert_eq!(p.bg_card, 0x252526);
        assert_eq!(p.bg_control, 0x2D2D2D);
        assert_eq!(p.bg_viewport, 0x121212);

        assert_eq!(p.border_shell, 0x2B2B2B);
        assert_eq!(p.border_div, 0x333333);
        assert_eq!(p.border_control, 0x3C3C3C);

        assert_eq!(p.text_primary, 0xE5E5E5);
        assert_eq!(p.text_label, 0xCCCCCC);
        assert_eq!(p.text_secondary, 0x9D9D9D);
        assert_eq!(p.text_muted, 0x767676);

        assert_eq!(p.accent, 0x0078D4);
        assert_eq!(p.accent_text, 0x3794FF);
        assert_eq!(p.on_accent, 0xFFFFFF);
        assert!(!p.is_light);

        assert_eq!(DISCORD_BLURPLE, 0x5865F2);
        assert_eq!(SAVED_GOLD, 0xCCA700);
        assert_eq!(SAVED_GOLD_TEXT, 0xE5C07B);
        assert_eq!(DANGER_RED, 0xF14C4C);
        assert_eq!(SUCCESS_GREEN, 0x3FB950);

        assert_eq!(FONT_UI, "Noto Sans");
        assert_eq!(FONT_MONO, "Adwaita Mono");
    }

    #[test]
    fn derive_palette_ensures_readable_contrast_on_light_and_dark_surfaces() {
        let surfaces = [0x000000, 0x1F1F1F, 0xFFFFFF, 0xFFFF00, 0x00FFAA];
        let accents = [0x0078D4, 0x111111, 0xEEEEEE];
        for surface_base in surfaces {
            for accent in accents {
                let p = derive_palette(&ThemeConfig {
                    surface_base,
                    accent,
                    ..ThemeConfig::default()
                });
                assert!(
                    contrast_ratio(p.text_primary, p.bg_canvas) >= 4.5,
                    "text_primary {:#08x} on bg_canvas {:#08x} had contrast {:.2}",
                    p.text_primary,
                    p.bg_canvas,
                    contrast_ratio(p.text_primary, p.bg_canvas)
                );
                assert!(
                    contrast_ratio(p.accent_text, p.bg_canvas) >= 3.0,
                    "accent_text {:#08x} on bg_canvas {:#08x} had contrast {:.2}",
                    p.accent_text,
                    p.bg_canvas,
                    contrast_ratio(p.accent_text, p.bg_canvas)
                );
            }
        }
    }

    #[test]
    fn on_accent_flips_for_bright_and_dark_accents() {
        let cases = [
            (0x0078D4, 0xFFFFFF),
            (0x111111, 0xFFFFFF),
            (0x89B4FA, 0x121212),
            (0x38BDF8, 0x121212),
            (0xFFEE00, 0x121212),
            (0xFFFFFF, 0x121212),
        ];
        for (accent, expected_on) in cases {
            let p = derive_palette(&ThemeConfig {
                accent,
                ..ThemeConfig::default()
            });
            assert_eq!(
                p.on_accent, expected_on,
                "accent {accent:#08x} expected on_accent {expected_on:#08x}, got {:#08x}",
                p.on_accent
            );
            assert!(
                contrast_ratio(p.on_accent, p.accent) >= 4.5,
                "on_accent {:#08x} on accent {accent:#08x} had contrast {:.2}",
                p.on_accent,
                contrast_ratio(p.on_accent, p.accent)
            );
        }
    }

    #[test]
    fn ink_on_handles_mixed_dark_and_light_surface_overrides() {
        let dark_with_white_sidebar = derive_palette(&ThemeConfig {
            surface_base: 0x1F1F1F,
            sidebar_override: Some(0xFFFFFF),
            ..ThemeConfig::default()
        });
        assert!(!dark_with_white_sidebar.is_light);
        let c_ink = dark_with_white_sidebar.canvas_ink();
        let s_ink = dark_with_white_sidebar.sidebar_ink();
        assert!(contrast_ratio(c_ink.primary, dark_with_white_sidebar.bg_canvas) >= 4.5);
        assert_eq!(c_ink.saved_text, SAVED_GOLD_TEXT);
        assert!(contrast_ratio(s_ink.primary, dark_with_white_sidebar.bg_sidebar) >= 4.5);
        assert!(contrast_ratio(s_ink.saved_text, dark_with_white_sidebar.bg_sidebar) >= 4.5);
        assert_ne!(s_ink.saved_text, SAVED_GOLD_TEXT);
        assert_eq!(s_ink.saved_text, 0x8A6500);

        let light_with_dark_sidebar = derive_palette(&ThemeConfig {
            surface_base: 0xF5F5F5,
            sidebar_override: Some(0x12151E),
            ..ThemeConfig::default()
        });
        assert!(light_with_dark_sidebar.is_light);
        let lc_ink = light_with_dark_sidebar.canvas_ink();
        let ls_ink = light_with_dark_sidebar.sidebar_ink();
        assert!(contrast_ratio(lc_ink.primary, light_with_dark_sidebar.bg_canvas) >= 4.5);
        assert!(contrast_ratio(lc_ink.saved_text, light_with_dark_sidebar.bg_canvas) >= 4.5);
        assert!(contrast_ratio(ls_ink.primary, light_with_dark_sidebar.bg_sidebar) >= 4.5);
        assert_eq!(ls_ink.saved_text, SAVED_GOLD_TEXT);
    }

    #[test]
    fn saved_text_has_readable_contrast_on_light_and_dark_cards() {
        for preset in [BuiltInTheme::VsCodeDark, BuiltInTheme::LightModern] {
            let p = derive_palette(&preset.default_config());
            let card_ink = p.card_ink();
            assert!(
                contrast_ratio(card_ink.saved_text, p.bg_card) >= 4.5,
                "{preset:?}: saved_text {:#08x} on bg_card {:#08x} had contrast {:.2}",
                card_ink.saved_text,
                p.bg_card,
                contrast_ratio(card_ink.saved_text, p.bg_card)
            );
        }
    }

    #[test]
    fn light_modern_status_and_gold_tint_contrast_meet_aa() {
        let p = derive_palette(&BuiltInTheme::LightModern.default_config());
        let canvas_ink = p.canvas_ink();

        for (name, fg, bg) in [
            (
                "SUCCESS_GREEN autosave pill",
                SUCCESS_GREEN,
                blend_over(SUCCESS_GREEN, p.bg_canvas, 0.14),
            ),
            (
                "DANGER_RED autosave pill",
                DANGER_RED,
                blend_over(DANGER_RED, p.bg_canvas, 0.14),
            ),
            (
                "DANGER_RED player export banner",
                DANGER_RED,
                blend_over(DANGER_RED, p.bg_card, 0.14),
            ),
            (
                "DANGER_RED player compression error",
                DANGER_RED,
                blend_over(DANGER_RED, p.bg_card, 0.12),
            ),
            (
                "bulk-save-btn resting 0.18",
                canvas_ink.saved_text,
                blend_over(SAVED_GOLD, p.bg_canvas, 0.18),
            ),
            (
                "bulk-save-btn hover 0.28",
                canvas_ink.saved_text,
                blend_over(SAVED_GOLD, p.bg_canvas, 0.28),
            ),
        ] {
            let adjusted = status_text_on(fg, bg);
            let ratio = contrast_ratio(adjusted, bg);
            assert!(
                ratio >= 4.5,
                "{name}: adjusted {adjusted:#08x} on {bg:#08x} had contrast {ratio:.2}"
            );
        }
    }

    #[test]
    fn derive_palette_respects_individual_surface_overrides() {
        let base = derive_palette(&BuiltInTheme::VsCodeDark.default_config());
        let overridden = derive_palette(&ThemeConfig {
            sidebar_override: Some(0x12151E),
            ..BuiltInTheme::VsCodeDark.default_config()
        });
        assert_eq!(overridden.bg_sidebar, 0x12151E);
        assert_eq!(overridden.bg_canvas, base.bg_canvas);
        assert_eq!(overridden.bg_card, base.bg_card);
        assert_eq!(overridden.bg_control, base.bg_control);
    }

    #[test]
    fn hsv_rgb_and_hex_round_trips() {
        let (h, s, v) = rgb_to_hsv(0x0078D4);
        let back = hsv_to_rgb(h, s, v);
        for shift in [16, 8, 0] {
            let a = (0x0078D4 >> shift) & 0xFF;
            let b = ((back >> shift) & 0xFF) as i32;
            assert!((a - b).abs() <= 1, "channel diff too big: {a} vs {b}");
        }
        assert_eq!(parse_hex_color("#0078d4"), Some(0x0078D4));
        assert_eq!(parse_hex_color("0078D4"), Some(0x0078D4));
        assert_eq!(parse_hex_color("bad"), None);
        assert_eq!(format_hex_color(0x0078D4), "#0078D4");
        assert_eq!(generate_shades(0x0078D4)[2], 0x0078D4);
    }
}
