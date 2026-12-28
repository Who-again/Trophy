use gpui::{rgb, rgba, Rgba};

pub const BG_CANVAS: u32 = 0x1F1F1F;
pub const BG_SIDEBAR: u32 = 0x181818;
pub const BG_CARD: u32 = 0x252526;
pub const BG_CONTROL: u32 = 0x2D2D2D;
pub const BG_VIEWPORT: u32 = 0x121212;

pub const BORDER_SHELL: u32 = 0x2B2B2B;
pub const BORDER_DIV: u32 = 0x333333;
pub const BORDER_CONTROL: u32 = 0x3C3C3C;

pub const TEXT_PRIMARY: u32 = 0xE5E5E5;
pub const TEXT_LABEL: u32 = 0xCCCCCC;
pub const TEXT_SECONDARY: u32 = 0x9D9D9D;
pub const TEXT_MUTED: u32 = 0x767676;

pub const ACCENT_BLUE: u32 = 0x0078D4;
pub const ACCENT_BLUE_TEXT: u32 = 0x3794FF;
pub const DISCORD_BLURPLE: u32 = 0x5865F2;
pub const SAVED_GOLD: u32 = 0xCCA700;
pub const SAVED_GOLD_TEXT: u32 = 0xE5C07B;
pub const DANGER_RED: u32 = 0xF14C4C;
pub const SUCCESS_GREEN: u32 = 0x3FB950;

pub const FONT_UI: &str = "Noto Sans";
pub const FONT_MONO: &str = "Adwaita Mono";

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

    #[test]
    fn theme_matches_figcraft_spec() {
        assert_eq!(BG_CANVAS, 0x1F1F1F);
        assert_eq!(BG_SIDEBAR, 0x181818);
        assert_eq!(BG_CARD, 0x252526);
        assert_eq!(BG_CONTROL, 0x2D2D2D);
        assert_eq!(BG_VIEWPORT, 0x121212);

        assert_eq!(BORDER_SHELL, 0x2B2B2B);
        assert_eq!(BORDER_DIV, 0x333333);
        assert_eq!(BORDER_CONTROL, 0x3C3C3C);

        assert_eq!(TEXT_PRIMARY, 0xE5E5E5);
        assert_eq!(TEXT_LABEL, 0xCCCCCC);
        assert_eq!(TEXT_SECONDARY, 0x9D9D9D);
        assert_eq!(TEXT_MUTED, 0x767676);

        assert_eq!(ACCENT_BLUE, 0x0078D4);
        assert_eq!(ACCENT_BLUE_TEXT, 0x3794FF);
        assert_eq!(DISCORD_BLURPLE, 0x5865F2);
        assert_eq!(SAVED_GOLD, 0xCCA700);
        assert_eq!(SAVED_GOLD_TEXT, 0xE5C07B);
        assert_eq!(DANGER_RED, 0xF14C4C);
        assert_eq!(SUCCESS_GREEN, 0x3FB950);

        assert_eq!(FONT_UI, "Noto Sans");
        assert_eq!(FONT_MONO, "Adwaita Mono");
    }
}
