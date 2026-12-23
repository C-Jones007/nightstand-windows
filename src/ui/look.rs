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

pub const fn palette(name: &'static str, bg: u32, rail: u32, surface: u32, text: u32, muted: u32, accent: u32, on_accent: u32, dark: bool) -> Palette {
    Palette { name, bg, rail, surface, text, muted, accent, on_accent, dark }
}
use palette as p;

pub const THEMES: [Palette; 6] = [
    p("Ember", 0xFF111214, 0xFF1A1B1F, 0xFF22242A, 0xFFF3F1EC, 0xFFA9A6A0, 0xFFF28C38, 0xFF111214, true),
    p("Ocean", 0xFF0E1218, 0xFF151B24, 0xFF1D2530, 0xFFEEF2F7, 0xFF9AA6B5, 0xFF5AA9F2, 0xFF0E1218, true),
    p("Mint", 0xFF0F1412, 0xFF16201B, 0xFF1E2A24, 0xFFEFF5F1, 0xFF9DB0A6, 0xFF7BD389, 0xFF0F1412, true),
    p("Rose", 0xFF151012, 0xFF20171A, 0xFF2A1F23, 0xFFF7EFF1, 0xFFB4A0A6, 0xFFF27BA0, 0xFF151012, true),
    p("OLED", 0xFF000000, 0xFF000000, 0xFF141414, 0xFFFFFFFF, 0xFF9E9E9E, 0xFFF2C14E, 0xFF000000, true),
    p("Paper", 0xFFF4F2EE, 0xFFE9E6E0, 0xFFFFFFFF, 0xFF16181D, 0xFF5A5E66, 0xFFC2410C, 0xFFFFFFFF, false),
];

/// Colour themes only offered in their month (see core::season).
pub const SEASONAL: [Palette; 2] = [
    p("Christmas", 0xFF0F1A14, 0xFF16241C, 0xFF1F3127, 0xFFF7F3EA, 0xFFB7C4B3, 0xFFE0393E, 0xFFFFFFFF, true),
    p("Halloween", 0xFF140E18, 0xFF1D1422, 0xFF2A1D30, 0xFFF6EEE6, 0xFFB8A6B8, 0xFFFF7A1A, 0xFF140E18, true),
];

/// The colour themes that can be picked now (the seasonal ones only in their month).
pub fn themes() -> Vec<Palette> {
    THEMES.iter().chain(SEASONAL.iter().filter(|t| crate::core::season::in_season(t.name))).copied().collect()
}

pub fn named(n: &str) -> Palette {
    if let Some(id) = n.strip_prefix("x:") {
        if let Some(x) = crate::core::extras::extras().theme(id) {
            return extra_palette(&x);
        }
    }
    THEMES.iter().chain(SEASONAL.iter()).copied().find(|t| t.name == n).unwrap_or(THEMES[0])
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

/// A skin: id, name, what it is, and its own colours (None uses the theme's).
pub struct SkinInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub blurb: &'static str,
    pub palette: Option<Palette>,
}

pub const SKINS: [SkinInfo; 6] = [
    SkinInfo { id: "NONE", label: "None", blurb: "The normal player.", palette: None },
    SkinInfo { id: "AMP", label: "Retro Amp", blurb: "A late-'90s desktop music player: grey panels, a green screen and dancing bars.", palette: Some(p("Retro Amp", 0xFF16161E, 0xFF23232F, 0xFF33334A, 0xFFDCDCE6, 0xFF8C8CA6, 0xFF2BE36B, 0xFF06140A, true)) },
    SkinInfo { id: "WINAMP", label: "Winamp - Beta", blurb: "The classic desktop player in sharp pixels: player, equalizer and playlist. Settings and the full-screen clock match.", palette: Some(p("Winamp", 0xFF16161E, 0xFF23232F, 0xFF33334A, 0xFFFFFFFF, 0xFFD8C27A, 0xFF00E800, 0xFF06140A, true)) },
    SkinInfo { id: "WHEEL", label: "Click Wheel", blurb: "An old pocket music player. Scroll on the wheel to move through the song, click it to control the music.", palette: Some(p("Click Wheel", 0xFF141416, 0xFF1E1E21, 0xFF2C2C30, 0xFFEDEDF0, 0xFF9A9AA2, 0xFF5AA0F0, 0xFF0B1A2E, true)) },
    SkinInfo { id: "VINYL", label: "Turntable", blurb: "A record player: the cover spins on the record and the arm follows the song.", palette: Some(p("Turntable", 0xFF150F0B, 0xFF21170F, 0xFF31231A, 0xFFF5E9DA, 0xFFBFA68E, 0xFFD9A441, 0xFF1A120D, true)) },
    SkinInfo { id: "CHERRY", label: "Cherry Blossom", blurb: "A cherry tree at dusk. Pink blossoms frame the cover and petals drift down while music plays.", palette: Some(p("Cherry Blossom", 0xFF1C1320, 0xFF2A1B2E, 0xFF3A2639, 0xFFFFF0F5, 0xFFD9B3C6, 0xFFFF9EC4, 0xFF2A1020, true)) },
];

pub fn skin_label(id: &str) -> &'static str {
    SKINS.iter().find(|s| s.id == id).map(|s| s.label).unwrap_or("None")
}

pub fn color(argb: u32) -> Color {
    c(argb)
}

/// Names of redeemed items, kept for the life of the app (a palette holds a &'static str).
fn intern(s: &str) -> &'static str {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static NAMES: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    let mut g = NAMES.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(v) = m.get(s) {
        return v;
    }
    let v: &'static str = Box::leak(s.to_string().into_boxed_str());
    m.insert(s.to_string(), v);
    v
}

/// The colours of a redeemed theme or skin.
pub fn extra_palette(item: &crate::core::extras::Item) -> Palette {
    use crate::core::extras::hex_color;
    let j = item.json.get("palette");
    let d = THEMES[0];
    let get = |k: &str, f: u32| hex_color(j.and_then(|j| j.get(k))).unwrap_or(f);
    let bg = get("bg", d.bg);
    let lum = ((bg >> 16) & 255) as f32 * 0.299 + ((bg >> 8) & 255) as f32 * 0.587 + (bg & 255) as f32 * 0.114;
    p(intern(&item.name), bg, get("rail", d.rail), get("surface", d.surface), get("text", d.text), get("muted", d.muted), get("accent", d.accent), get("onAccent", d.on_accent), lum < 128.0)
}

/// A skin's label, with redeemed ones starred.
pub fn skin_label_any(id: &str) -> String {
    if let Some(x) = id.strip_prefix("x:") {
        return format!("★ {}", crate::core::extras::extras().skin(x).map(|i| i.name).unwrap_or_else(|| "Special".into()));
    }
    skin_label(id).to_string()
}
