//! Colour themes (the same as the phone's and the C# app's).

use crate::Theme;
use slint::Color;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub name: &'static str,
    pub bg: u32,
    pub rail: u32,
    pub surface: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub dark: bool,
}

const fn p(name: &'static str, bg: u32, rail: u32, surface: u32, text: u32, muted: u32, accent: u32, on_accent: u32, dark: bool) -> Palette {
    Palette { name, bg, rail, surface, text, muted, accent, on_accent, dark }
}

pub const THEMES: [Palette; 6] = [
    p("Ember", 0xFF111214, 0xFF1A1B1F, 0xFF22242A, 0xFFF3F1EC, 0xFFA9A6A0, 0xFFF28C38, 0xFF111214, true),
    p("Ocean", 0xFF0E1218, 0xFF151B24, 0xFF1D2530, 0xFFEEF2F7, 0xFF9AA6B5, 0xFF5AA9F2, 0xFF0E1218, true),
    p("Mint", 0xFF0F1412, 0xFF16201B, 0xFF1E2A24, 0xFFEFF5F1, 0xFF9DB0A6, 0xFF7BD389, 0xFF0F1412, true),
    p("Rose", 0xFF151012, 0xFF20171A, 0xFF2A1F23, 0xFFF7EFF1, 0xFFB4A0A6, 0xFFF27BA0, 0xFF151012, true),
    p("OLED", 0xFF000000, 0xFF000000, 0xFF141414, 0xFFFFFFFF, 0xFF9E9E9E, 0xFFF2C14E, 0xFF000000, true),
    p("Paper", 0xFFF4F2EE, 0xFFE9E6E0, 0xFFFFFFFF, 0xFF16181D, 0xFF5A5E66, 0xFFC2410C, 0xFFFFFFFF, false),
];

pub fn named(n: &str) -> Palette {
    THEMES.iter().copied().find(|t| t.name == n).unwrap_or(THEMES[0])
}

fn c(argb: u32) -> Color {
    Color::from_argb_encoded(argb)
}

/// Sets the window's colours to the theme called name.
pub fn apply(t: &Theme<'_>, name: &str) {
    let p = named(name);
    t.set_bg(c(p.bg));
    t.set_rail(c(p.rail));
    t.set_surface(c(p.surface));
    t.set_text(c(p.text));
    t.set_muted(c(p.muted));
    t.set_accent(c(p.accent));
    t.set_on_accent(c(p.on_accent));
    t.set_dark(p.dark);
}
