//! Draws the clock faces and the clock pictures (Beach, Night, Campfire, Forest) into a pixel
//! buffer with tiny-skia. Text is drawn from Segoe UI Variable's glyph outlines (ab_glyph), so
//! it can be filled or outlined (Neon). Same shapes and sizes as the C# app's ClockView.

use super::look::Palette;
use ab_glyph::{Font, FontVec, OutlineCurve, VariableFont};
use chrono::{DateTime, Local, Timelike};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point, RadialGradient, Rect, Shader, SpreadMode, Stroke, Transform,
};

pub const FACES: [&str; 9] = ["DIGITAL", "ANALOG", "FLIP", "MINIMAL", "NEON", "LED", "RINGS", "WORDS", "AMP"];
pub const FACE_LABELS: [&str; 9] = ["Digital", "Analog", "Flip", "Minimal", "Neon", "LED", "Rings", "Words", "Amp"];
pub const INKS: [&str; 8] = ["THEME", "WHITE", "AMBER", "RED", "PINK", "VIOLET", "CYAN", "LIME"];

pub fn ink_color(name: &str) -> Option<u32> {
    Some(match name {
        "WHITE" => 0xFFF4F4F4,
        "AMBER" => 0xFFFFB74D,
        "RED" => 0xFFFF5A5A,
        "PINK" => 0xFFF48FB1,
        "VIOLET" => 0xFFB39DDB,
        "CYAN" => 0xFF4DD0E1,
        "LIME" => 0xFFC5E86C,
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scene {
    None,
    Beach,
    Night,
    Campfire,
    Forest,
    Christmas,
    Halloween,
    Sea,
    Amp,
}

/// The clock pictures: name, scene and the clock area's colours. Seasonal ones and the
/// code-only one are in this list too; `scenes()` leaves out what isn't available now.
pub fn all_scenes() -> [(&'static str, Scene, Palette); 8] {
    use super::look::palette as p;
    [
        (crate::core::season::AMP, Scene::Amp, p("Retro Amp clock", 0xFF2D2D42, 0x59000000, 0x40000000, 0xFF00E800, 0xFFD8C27A, 0xFF00E800, 0xFF06140A, true)),
        ("Beach", Scene::Beach, p("Beach", 0xFF1E2A4A, 0x59000000, 0x33FFFFFF, 0xFFFFF8F0, 0xFFEBD9C8, 0xFFFFD166, 0xFF2A1A10, true)),
        ("Night", Scene::Night, p("Night", 0xFF070B1E, 0x40000000, 0x26FFFFFF, 0xFFEEF2FF, 0xFFA3AED4, 0xFFA9C7FF, 0xFF0A1030, true)),
        ("Campfire", Scene::Campfire, p("Campfire", 0xFF0B0705, 0x40000000, 0x26FFFFFF, 0xFFFFF1E6, 0xFFD1AE95, 0xFFFF8A3D, 0xFF1A0D05, true)),
        ("Forest", Scene::Forest, p("Forest", 0xFF0B1A14, 0x40000000, 0x22FFFFFF, 0xFFECF5EE, 0xFFA2BDAB, 0xFF9BD77A, 0xFF0B1A14, true)),
        ("Christmas", Scene::Christmas, p("Christmas", 0xFF0A1630, 0x40000000, 0x26FFFFFF, 0xFFF7F9FF, 0xFFC0CCE0, 0xFFE8484D, 0xFFFFFFFF, true)),
        ("Halloween", Scene::Halloween, p("Halloween", 0xFF1A0B2E, 0x40000000, 0x26FFFFFF, 0xFFFFF2E6, 0xFFD3B8C9, 0xFFFF8A2A, 0xFF1A0B05, true)),
        (crate::core::season::SEA, Scene::Sea, p("Under the sea", 0xFF0A4766, 0x40000000, 0x26FFFFFF, 0xFFEFFBFF, 0xFFA9D6E3, 0xFF5FE0D2, 0xFF04222A, true)),
    ]
}

/// The clock pictures that can be picked now (seasonal ones in their month, the code-only one
/// once unlocked).
pub fn scenes() -> Vec<(&'static str, Scene, Palette)> {
    use crate::core::season::{in_season, sea_unlocked, SEA};
    let sea = sea_unlocked();
    all_scenes().into_iter().filter(|s| in_season(s.0) && (s.0 != SEA || sea)).collect()
}

/// The clock area's picture and colours for the saved clock_scene (or the theme's).
pub fn clock_palette(scene_name: &str, theme: &Palette) -> (Scene, Palette) {
    all_scenes().into_iter().find(|s| s.0 == scene_name).map(|s| (s.1, s.2)).unwrap_or((Scene::None, *theme))
}

// ---- Colours ----------------------------------------------------------------------------------

pub(super) fn c(argb: u32) -> Color {
    Color::from_rgba8((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, (argb >> 24) as u8)
}
pub(super) fn ca(argb: u32, alpha: u8) -> Color {
    c((argb & 0x00FF_FFFF) | ((alpha as u32) << 24))
}
pub(super) fn solid(col: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(col);
    p.anti_alias = true;
    p
}
pub(super) fn shader_paint(s: Shader<'static>) -> Paint<'static> {
    Paint { shader: s, anti_alias: true, ..Default::default() }
}
pub(super) fn vgrad(y0: f32, y1: f32, stops: &[(f32, u32)]) -> Shader<'static> {
    let st = stops.iter().map(|(a, col)| GradientStop::new(*a, c(*col))).collect();
    LinearGradient::new(Point::from_xy(0.0, y0), Point::from_xy(0.0, y1.max(y0 + 0.5)), st, SpreadMode::Pad, Transform::identity()).unwrap_or(Shader::SolidColor(c(stops[0].1)))
}
pub(super) fn glow(x: f32, y: f32, r: f32, stops: &[(f32, u32)]) -> Shader<'static> {
    let st = stops.iter().map(|(a, col)| GradientStop::new(*a, c(*col))).collect();
    RadialGradient::new(Point::from_xy(x, y), Point::from_xy(x, y), r.max(0.5), st, SpreadMode::Pad, Transform::identity()).unwrap_or(Shader::SolidColor(c(stops[0].1)))
}
pub(super) fn circle(x: f32, y: f32, r: f32) -> Option<Path> {
    PathBuilder::from_circle(x, y, r.max(0.1))
}
pub(super) fn fill(pix: &mut Pixmap, path: &Path, paint: &Paint, t: Transform) {
    pix.fill_path(path, paint, FillRule::Winding, t, None);
}
pub(super) fn dot(pix: &mut Pixmap, x: f32, y: f32, r: f32, col: Color, t: Transform) {
    if let Some(p) = circle(x, y, r) {
        fill(pix, &p, &solid(col), t);
    }
}
pub(super) fn line(pix: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, col: Color, round: bool, t: Transform) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(p) = pb.finish() {
        let s = Stroke { width, line_cap: if round { LineCap::Round } else { LineCap::Butt }, ..Default::default() };
        pix.stroke_path(&p, &solid(col), &s, t, None);
    }
}
pub(super) fn rect(pix: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, paint: &Paint, t: Transform) {
    // As a path: tiny-skia's own fill_rect can trip over very thin rectangles (e.g. the 1.4 px
    // bar of the skip sign at 100% scale) and stop the thread.
    if let Some(r) = Rect::from_xywh(x, y, w.max(0.1), h.max(0.1)) {
        fill(pix, &PathBuilder::from_rect(r), paint, t);
    }
}
pub(super) fn round_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = 0.5523 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

// ---- Text ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Thin,
    Light,
    Normal,
    Semi,
    Bold,
    Mono,
    MonoBold,
}

pub struct Fonts {
    thin: FontVec,
    light: FontVec,
    normal: FontVec,
    semi: FontVec,
    bold: FontVec,
    mono: Option<FontVec>,
    mono_bold: Option<FontVec>,
}

impl Fonts {
    pub fn load() -> Option<Fonts> {
        let dir = std::path::Path::new(&std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into())).join("Fonts");
        let make = |wght: f32| -> Option<FontVec> {
            for name in ["SegUIVar.ttf", "segoeui.ttf"] {
                if let Ok(bytes) = std::fs::read(dir.join(name)) {
                    if let Ok(mut f) = FontVec::try_from_vec(bytes) {
                        f.set_variation(b"wght", wght);
                        f.set_variation(b"opsz", 36.0);
                        return Some(f);
                    }
                }
            }
            None
        };
        let mono = |name: &str| std::fs::read(dir.join(name)).ok().and_then(|b| FontVec::try_from_vec(b).ok());
        Some(Fonts { thin: make(200.0)?, light: make(300.0)?, normal: make(400.0)?, semi: make(600.0)?, bold: make(700.0)?, mono: mono("consola.ttf"), mono_bold: mono("consolab.ttf") })
    }
    fn font(&self, w: Weight) -> &FontVec {
        match w {
            Weight::Thin => &self.thin,
            Weight::Light => &self.light,
            Weight::Normal => &self.normal,
            Weight::Semi => &self.semi,
            Weight::Bold => &self.bold,
            Weight::Mono => self.mono.as_ref().unwrap_or(&self.normal),
            Weight::MonoBold => self.mono_bold.as_ref().or(self.mono.as_ref()).unwrap_or(&self.bold),
        }
    }
}

/// Text laid out at a size: its outline (at 0,0 = top-left), width, height and baseline.
pub struct Text {
    path: Option<Path>,
    pub width: f32,
    pub height: f32,
    pub baseline: f32,
}

pub fn text(fonts: &Fonts, s: &str, size: f32, w: Weight) -> Text {
    let f = fonts.font(w);
    let upem = f.units_per_em().unwrap_or(1000.0);
    let k = size / upem;
    let ascent = f.ascent_unscaled() * k;
    let descent = f.descent_unscaled() * k;
    let mut pb = PathBuilder::new();
    let mut x = 0.0f32;
    let mut prev = None;
    for ch in s.chars() {
        let id = f.glyph_id(ch);
        if let Some(p) = prev {
            x += f.kern_unscaled(p, id) * k;
        }
        if let Some(o) = f.outline(id) {
            let mut last: Option<(f32, f32)> = None;
            let tp = |p: ab_glyph::Point| (x + p.x * k, ascent - p.y * k);
            for cv in &o.curves {
                let (p0, rest): ((f32, f32), Vec<(f32, f32)>) = match cv {
                    OutlineCurve::Line(a, b) => (tp(*a), vec![tp(*b)]),
                    OutlineCurve::Quad(a, b, c2) => (tp(*a), vec![tp(*b), tp(*c2)]),
                    OutlineCurve::Cubic(a, b, c2, d) => (tp(*a), vec![tp(*b), tp(*c2), tp(*d)]),
                };
                if last.map_or(true, |l| (l.0 - p0.0).abs() > 0.01 || (l.1 - p0.1).abs() > 0.01) {
                    if last.is_some() {
                        pb.close();
                    }
                    pb.move_to(p0.0, p0.1);
                }
                match rest.len() {
                    1 => pb.line_to(rest[0].0, rest[0].1),
                    2 => pb.quad_to(rest[0].0, rest[0].1, rest[1].0, rest[1].1),
                    _ => pb.cubic_to(rest[0].0, rest[0].1, rest[1].0, rest[1].1, rest[2].0, rest[2].1),
                }
                last = rest.last().copied();
            }
            if last.is_some() {
                pb.close();
            }
        }
        x += f.h_advance_unscaled(id) * k;
        prev = Some(id);
    }
    Text { path: pb.finish(), width: x, height: ascent - descent, baseline: ascent }
}

/// The width of s at size (no outline built).
pub fn measure(fonts: &Fonts, s: &str, size: f32, w: Weight) -> f32 {
    let f = fonts.font(w);
    let k = size / f.units_per_em().unwrap_or(1000.0);
    let mut x = 0.0;
    let mut prev = None;
    for ch in s.chars() {
        let id = f.glyph_id(ch);
        if let Some(p) = prev {
            x += f.kern_unscaled(p, id) * k;
        }
        x += f.h_advance_unscaled(id) * k;
        prev = Some(id);
    }
    x
}

/// Text cut with "…" to fit max_w (max_w <= 0: no limit).
pub fn fit(fonts: &Fonts, s: &str, size: f32, w: Weight, max_w: f32) -> Text {
    if max_w <= 0.0 || measure(fonts, s, size, w) <= max_w {
        return text(fonts, s, size, w);
    }
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let t: String = chars[..mid].iter().collect::<String>().trim_end().to_string() + "…";
        if measure(fonts, &t, size, w) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let t: String = chars[..lo].iter().collect::<String>().trim_end().to_string() + "…";
    text(fonts, &t, size, w)
}

pub(super) fn draw_text(pix: &mut Pixmap, t: &Text, x: f32, y: f32, col: Color, base: Transform) {
    if let Some(p) = &t.path {
        fill(pix, p, &solid(col), base.pre_translate(x, y));
    }
}

pub(super) fn stroke_text(pix: &mut Pixmap, t: &Text, x: f32, y: f32, col: Color, width: f32, base: Transform) {
    if let Some(p) = &t.path {
        let s = Stroke { width, line_join: LineJoin::Round, line_cap: LineCap::Round, ..Default::default() };
        pix.stroke_path(p, &solid(col), &s, base.pre_translate(x, y), None);
    }
}

// ---- Liquid glass (the big clock during party mode) -----------------------------------------

/// One piece of text as liquid glass at x, y: a soft shadow, a see-through frosted body with a
/// bright band across the top (like light on a curved glass surface), and a light rim.
fn glass_text(pix: &mut Pixmap, t: &Text, x: f32, y: f32, s: f32) {
    let Some(p) = &t.path else { return };
    let at = Transform::from_translate(x, y);
    // A soft shadow around the glass, a little below it, so it lifts off the lights. Only the
    // edges get it: the inside stays clear so the lights shine through.
    for (k, al) in [(0.05, 0x12u32), (0.028, 0x1C), (0.014, 0x26)] {
        let sh = Stroke { width: s * k, line_join: LineJoin::Round, ..Default::default() };
        pix.stroke_path(p, &solid(c(al << 24)), &sh, at.pre_translate(0.0, s * 0.03), None);
    }
    // The frosted body: bright at the top, a sharp edge just above the middle, a faint glow below.
    let h = t.height.max(1.0);
    let body = vgrad(0.0, h, &[(0.0, 0x8CFF_FFFF), (0.42, 0x4AFF_FFFF), (0.47, 0x1EFF_FFFF), (0.85, 0x22FF_FFFF), (1.0, 0x40FF_FFFF)]);
    fill(pix, p, &shader_paint(body), at);
    // The rim: bright at the top, fading lower down.
    let rim = vgrad(0.0, h, &[(0.0, 0xF0FF_FFFF), (0.5, 0x90FF_FFFF), (1.0, 0x50FF_FFFF)]);
    let st = Stroke { width: (s * 0.014).max(1.2), line_join: LineJoin::Round, ..Default::default() };
    pix.stroke_path(p, &shader_paint(rim), &st, at, None);
}

/// The big clock in liquid glass: hours and minutes, with the seconds small beside them.
pub fn draw_glass(pix: &mut Pixmap, fonts: &Fonts, now: DateTime<Local>, use_24h: bool) {
    let (w, h) = (pix.width() as f32, pix.height() as f32);
    if w < 4.0 || h < 4.0 {
        return;
    }
    let hm = if use_24h { now.format("%H:%M").to_string() } else { now.format("%-I:%M").to_string() };
    let sec = now.format("%S").to_string();
    let s = (w / (hm.len() as f32 * 0.6 + 0.7)).min(h / 1.12);
    let big = text(fonts, &hm, s, Weight::Bold);
    let small = text(fonts, &sec, s * 0.28, Weight::Bold);
    let cw = big.width + s * 0.08 + small.width;
    let x = (w - cw) / 2.0;
    let y = (h - big.height) / 2.0;
    glass_text(pix, &big, x, y, s);
    glass_text(pix, &small, x + big.width + s * 0.08, y + big.baseline - small.baseline, s * 0.4);
}

// ---- Faces --------------------------------------------------------------------------------------

/// Remembers what the Flip face showed, to animate digits that change.
#[derive(Default)]
pub struct FlipState {
    shown: [char; 8],
    at: [Option<std::time::Instant>; 8],
}

pub struct FaceArgs<'a> {
    pub face: &'a str,
    pub ink: &'a str,
    pub pal: &'a Palette,
    pub now: DateTime<Local>,
    pub use_24h: bool,
    /// Centre the clock (big clock) instead of putting it at the left.
    pub centered: bool,
    /// Slide-in after a face change: 0..1 (1 = done) and direction.
    pub slide: f32,
    pub slide_dir: f32,
}

struct Ink {
    text: u32,
    accent: u32,
    muted: u32,
    surface: u32,
    bg: u32,
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Draws one face filling w × h. Returns true while something is moving (draw again soon).
pub fn draw_face(pix: &mut Pixmap, fonts: &Fonts, flip: &mut FlipState, a: &FaceArgs) -> bool {
    let (w, h) = (pix.width() as f32, pix.height() as f32);
    if w < 4.0 || h < 4.0 {
        return false;
    }
    let p = a.pal;
    let ink = match ink_color(a.ink) {
        Some(col) => Ink { text: col, accent: (col & 0x00FF_FFFF) | 0xD900_0000, muted: p.muted, surface: p.surface, bg: p.bg },
        None => Ink { text: p.text, accent: p.accent, muted: p.muted, surface: p.surface, bg: p.bg },
    };
    let now = a.now;
    let hm = if a.use_24h { now.format("%H:%M").to_string() } else { now.format("%-I:%M").to_string() };
    let sec = now.format("%S").to_string();
    let ampm = if a.use_24h { String::new() } else { now.format("%p").to_string() };
    let mut moving = false;
    // Slide in after a face change: draw into a layer, then put it down moved and faded.
    let sliding = a.slide < 1.0;
    let mut layer = if sliding { Pixmap::new(pix.width(), pix.height()) } else { None };
    {
        let target: &mut Pixmap = match layer.as_mut() {
            Some(l) => l,
            None => pix,
        };
        let t = Transform::identity();
        let x0 = |cw: f32| if a.centered { (w - cw) / 2.0 } else { 0.0 };
        match a.face {
            "MINIMAL" => {
                let s = (w / (hm.len() as f32 * 0.56 + 0.5)).min(h / 1.05);
                let big = text(fonts, &hm, s, Weight::Thin);
                let am = (!ampm.is_empty()).then(|| text(fonts, &format!(" {ampm}"), s * 0.18, Weight::Light));
                let x = x0(big.width + am.as_ref().map_or(0.0, |m| m.width));
                let y = (h - big.height) / 2.0;
                draw_text(target, &big, x, y, c(ink.text), t);
                if let Some(m) = am {
                    draw_text(target, &m, x + big.width, y + big.baseline - m.baseline, c(ink.muted), t);
                }
            }
            "NEON" => {
                let s = (w / (hm.len() as f32 * 0.62 + 0.5)).min(h / 1.1);
                let ft = text(fonts, &hm, s, Weight::Bold);
                let tail_s = format!(" {sec}{}", if ampm.is_empty() { String::new() } else { format!(" {ampm}") });
                let tail = text(fonts, &tail_s, s * 0.22, Weight::Bold);
                let x = x0(ft.width + tail.width);
                let y = (h - ft.height) / 2.0;
                let stroke = (s * 0.035).max(2.0);
                for (k, al) in [(7.0, 0.08), (4.0, 0.16), (2.2, 0.3)] {
                    stroke_text(target, &ft, x, y, ca(ink.accent, (al * 255.0) as u8), stroke * k, t);
                }
                stroke_text(target, &ft, x, y, c(ink.accent), stroke, t);
                draw_text(target, &tail, x + ft.width, y + ft.baseline - tail.baseline, c(ink.text), t);
            }
            "AMP" => amp_face(target, ink_color(a.ink), w, h, &hm, now.second(), &ampm, a.centered),
            "LED" => led(target, fonts, &ink, w, h, &hm, &ampm, a.centered),
            "RINGS" => {
                let size = w.min(h);
                let ox = if a.centered { (w - size) / 2.0 } else { 0.0 };
                let (cx, cy) = (ox + size / 2.0, (h - size) / 2.0 + size / 2.0);
                let stroke = size * 0.075;
                let (hh, mm, ss) = (now.hour() as f32, now.minute() as f32, now.second() as f32);
                let vals = [((hh % 12.0 + mm / 60.0) / 12.0, c(ink.accent)), ((mm + ss / 60.0) / 60.0, c(ink.text)), (ss / 60.0, ca(ink.accent, 140))];
                for (i, (frac, col)) in vals.iter().enumerate() {
                    let rad = size / 2.0 - stroke / 2.0 - i as f32 * stroke * 1.35;
                    if let Some(cp) = circle(cx, cy, rad) {
                        target.stroke_path(&cp, &solid(ca(ink.text, 20)), &Stroke { width: stroke, ..Default::default() }, t, None);
                    }
                    arc(target, cx, cy, rad, *frac, stroke, *col);
                }
                let ft = text(fonts, &hm, size * 0.17, Weight::Bold);
                draw_text(target, &ft, cx - ft.width / 2.0, cy - ft.height / 2.0, c(ink.text), t);
            }
            "WORDS" => {
                let (wa, wb) = time_in_words(now.hour() as i32, now.minute() as i32);
                let longest = wa.len().max(wb.len()).max(5) as f32;
                let s = (w / (longest * 0.55)).min(h / 2.5);
                let oc = wb == "o'clock";
                let ta = text(fonts, &wa, s, if oc { Weight::Bold } else { Weight::Light });
                let tb = text(fonts, &wb, s, if oc { Weight::Light } else { Weight::Bold });
                let y = (h - s * 2.2) / 2.0;
                draw_text(target, &ta, x0(ta.width), y, c(if oc { ink.text } else { ink.muted }), t);
                draw_text(target, &tb, x0(tb.width), y + s * 1.1, c(if oc { ink.muted } else { ink.text }), t);
            }
            "FLIP" => moving |= flip_face(target, fonts, flip, &ink, w, h, &hm, &ampm, a.centered),
            "ANALOG" => {
                let size = w.min(h);
                let ox = if a.centered { (w - size) / 2.0 } else { 0.0 };
                analog(target, &ink, size, ox, (h - size) / 2.0, now);
            }
            _ => {
                // DIGITAL
                let s = (w / (hm.len() as f32 * 0.6 + 0.7)).min(h / 1.08);
                let big = text(fonts, &hm, s, Weight::Bold);
                let small = text(fonts, &sec, s * 0.28, Weight::Normal);
                let am = (!ampm.is_empty()).then(|| text(fonts, &ampm, s * 0.2, Weight::Normal));
                let cw = big.width + s * 0.08 + small.width.max(am.as_ref().map_or(0.0, |m| m.width));
                let x = x0(cw);
                let y = (h - big.height) / 2.0;
                draw_text(target, &big, x, y, c(ink.text), t);
                let bx = x + big.width + s * 0.08;
                let base_y = y + big.baseline;
                draw_text(target, &small, bx, base_y - small.baseline, c(ink.accent), t);
                if let Some(m) = am {
                    draw_text(target, &m, bx, base_y - small.baseline - m.height, c(ink.muted), t);
                }
            }
        }
    }
    if let Some(l) = layer {
        let k = 1.0 - ease(a.slide);
        let paint = tiny_skia::PixmapPaint { opacity: 1.0 - k, ..Default::default() };
        pix.draw_pixmap((a.slide_dir * w * 0.25 * k) as i32, 0, l.as_ref(), &paint, Transform::identity(), None);
        moving = true;
    }
    moving
}

fn arc(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, frac: f32, width: f32, col: Color) {
    if frac <= 0.001 {
        return;
    }
    let s = Stroke { width, line_cap: if frac >= 0.999 { LineCap::Butt } else { LineCap::Round }, ..Default::default() };
    let steps = (96.0 * frac).ceil().max(2.0) as i32;
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let a = frac.min(1.0) * std::f32::consts::TAU * i as f32 / steps as f32 - std::f32::consts::FRAC_PI_2;
        let (x, y) = (cx + a.cos() * r, cy + a.sin() * r);
        if i == 0 {
            pb.move_to(x, y)
        } else {
            pb.line_to(x, y)
        }
    }
    if let Some(p) = pb.finish() {
        pix.stroke_path(&p, &solid(col), &s, Transform::identity(), None);
    }
}

/// The Retro Amp player's display: its big green digits, the seconds as a row of bars, and the
/// seconds as a number. Its black screen keeps it easy to read on any background picture.
#[allow(clippy::too_many_arguments)]
fn amp_face(pix: &mut Pixmap, col: Option<u32>, w: f32, h: f32, hm: &str, sec: u32, ampm: &str, centered: bool) {
    use super::ampdraw as ad;
    let id = Transform::identity();
    let (gw, gh) = (68.0, 35.0);
    // The big clock leaves room to see the background picture. Whole steps keep the edges clean.
    let room = if centered { 0.8 } else { 1.0 };
    let u = (w * room / gw).min(h * room / gh);
    let u = if u >= 2.0 { u.floor() } else { u };
    let (ox, oy) = (if centered { ((w - gw * u) / 2.0).floor() } else { 0.0 }, ((h - gh * u) / 2.0).floor());
    let mut r = |x: f32, y: f32, rw: f32, rh: f32, cl: u32| rect(pix, ox + x * u, oy + y * u, rw * u, rh * u, &solid(c(cl)), id);
    // The sunken screen.
    r(0.0, 0.0, gw, gh, 0xFF12121C);
    r(gw - 1.0, 0.0, 1.0, gh, 0xFF6C6C8C);
    r(0.0, gh - 1.0, gw, 1.0, 0xFF6C6C8C);
    r(1.0, 1.0, gw - 2.0, gh - 2.0, 0xFF000000);
    let ink = col.unwrap_or(ad::GREEN);
    // Hours and minutes (a one-digit hour leaves its first place empty).
    let digits: Vec<i64> = hm.chars().filter_map(|ch| ch.to_digit(10)).map(i64::from).collect();
    let skip = 4 - digits.len().min(4);
    for (i, n) in digits.iter().enumerate() {
        let x = 7.0 + [0.0, 12.0, 30.0, 42.0][(i + skip).min(3)];
        for (k, s) in ad::SEGMENTS.iter().enumerate() {
            if ad::lit(*n, k) {
                r(x + s[0] as f32, 6.0 + s[1] as f32, s[2] as f32, s[3] as f32, ink);
            }
        }
    }
    r(31.0, 9.0, 2.0, 2.0, ink);
    r(31.0, 14.0, 2.0, 2.0, ink);
    // Under them: the seconds, and AM or PM.
    let mut write = |s: &str, x: f32, cl: u32| {
        for (i, ch) in s.chars().enumerate() {
            for (row, bits) in ad::glyph(ch).unwrap_or([0; 5]).iter().enumerate() {
                for k in 0..5 {
                    if (bits >> (4 - k)) & 1 == 1 {
                        r(x + (i * 5 + k) as f32, 24.0 + row as f32, 1.0, 1.0, cl);
                    }
                }
            }
        }
    };
    write(&format!("{sec:02}"), 52.0, ink);
    let from = if ampm.is_empty() { 7.0 } else { 20.0 };
    if !ampm.is_empty() {
        write(&ampm.to_uppercase(), 7.0, ad::GOLD);
    }
    let n = ((49.0 - from) / 2.0) as u32;
    for i in 0..n {
        let on = (i + 1) * 60 <= sec * n;
        let cl = if !on { 0xFF182129 } else if col.is_some() { ink } else if i * 10 >= n * 8 { 0xFFEF3110 } else if i * 10 >= n * 6 { 0xFFD6B521 } else { 0xFF29CE10 };
        r(from + i as f32 * 2.0, 24.0, 1.0, 5.0, cl);
    }
}

const LED_DIGITS: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
];

fn led(pix: &mut Pixmap, fonts: &Fonts, ink: &Ink, w: f32, h: f32, hm: &str, ampm: &str, centered: bool) {
    let t = Transform::identity();
    let units = hm.chars().map(|ch| if ch == ':' { 3.0 } else { 6.0 }).sum::<f32>() - 1.0;
    let ampm_w = if ampm.is_empty() { 0.0 } else { 4.5 };
    let pt = (w / (units + ampm_w)).min(h / 7.4);
    let r = pt * 0.38;
    let x0 = if centered { (w - pt * (units + ampm_w)) / 2.0 } else { 0.0 };
    let y0 = (h - pt * 7.0) / 2.0;
    let mut x = x0;
    for ch in hm.chars() {
        if ch == ':' {
            for row in [2.0, 4.0] {
                dot(pix, x + pt * 0.5, y0 + pt * (row + 0.5), r, c(ink.accent), t);
            }
            x += pt * 3.0;
            continue;
        }
        let rows = LED_DIGITS[ch.to_digit(10).unwrap_or(0) as usize];
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                let on = (bits >> (4 - col)) & 1 == 1;
                dot(pix, x + pt * (col as f32 + 0.5), y0 + pt * (row as f32 + 0.5), r, if on { c(ink.text) } else { ca(ink.text, 18) }, t);
            }
        }
        x += pt * 6.0;
    }
    if !ampm.is_empty() {
        let am = text(fonts, ampm, pt * 1.6, Weight::Bold);
        draw_text(pix, &am, x - pt + pt * 0.6, y0 + pt * 7.0 - am.height, c(ink.accent), t);
    }
}

#[allow(clippy::too_many_arguments)]
fn flip_face(pix: &mut Pixmap, fonts: &Fonts, st: &mut FlipState, ink: &Ink, w: f32, h: f32, hm: &str, ampm: &str, centered: bool) -> bool {
    let per = 4.0 * 0.74 + 0.4 + 5.0 * 0.06 + if ampm.is_empty() { 0.0 } else { 0.75 };
    let s = (w / per).min(h / 1.28);
    let (cw, chh) = (s * 0.74, s * 1.22);
    let gap = cw * 0.08;
    let total: f32 = hm.chars().map(|ch| if ch == ':' { s * 0.32 } else { cw }).sum::<f32>() + gap * (hm.chars().count() as f32 - 1.0) + if ampm.is_empty() { 0.0 } else { s * 0.75 };
    let mut x = if centered { (w - total) / 2.0 } else { 0.0 };
    let y = (h - chh) / 2.0;
    let mut animating = false;
    for (i, ch) in hm.chars().enumerate().take(8) {
        if ch == ':' {
            let colon = text(fonts, ":", s * 0.8, Weight::Bold);
            draw_text(pix, &colon, x + (s * 0.32 - colon.width) / 2.0, y + (chh - colon.height) / 2.0, c(ink.muted), Transform::identity());
            x += s * 0.32 + gap;
            continue;
        }
        if st.shown[i] != ch {
            if st.shown[i] != '\0' {
                st.at[i] = Some(std::time::Instant::now());
            }
            st.shown[i] = ch;
        }
        let k = st.at[i].map_or(1.0, |t0| ease(t0.elapsed().as_secs_f32() * 1000.0 / 450.0));
        if k < 1.0 {
            animating = true;
        }
        let (mx, my) = (x + cw / 2.0, y + chh / 2.0);
        let tr = Transform::from_translate(mx, my).pre_scale(1.0, k.max(0.02)).pre_translate(-mx, -my);
        if let Some(card) = round_rect(x, y, cw, chh, cw * 0.14) {
            fill(pix, &card, &solid(c(ink.surface)), tr);
        }
        let d = text(fonts, &ch.to_string(), s, Weight::Bold);
        draw_text(pix, &d, x + (cw - d.width) / 2.0, y + (chh - d.height) / 2.0, c(ink.text), tr);
        rect(pix, x, y + chh / 2.0 - (chh * 0.01).max(1.0), cw, (chh * 0.02).max(1.0), &solid(ca(ink.bg, 217)), tr);
        x += cw + gap;
    }
    if !ampm.is_empty() {
        let am = text(fonts, ampm, s * 0.3, Weight::Normal);
        draw_text(pix, &am, x + cw * 0.1, y + (chh - am.height) / 2.0, c(ink.muted), Transform::identity());
    }
    animating
}

fn analog(pix: &mut Pixmap, ink: &Ink, size: f32, ox: f32, oy: f32, t: DateTime<Local>) {
    let id = Transform::identity();
    let r = size / 2.0;
    let (cx, cy) = (ox + r, oy + r);
    if let Some(face) = circle(cx, cy, r - r * 0.0125) {
        fill(pix, &face, &solid(ca(ink.surface, ((ink.surface >> 24) * 140 / 255) as u8)), id);
        pix.stroke_path(&face, &solid(ca(ink.muted, 90)), &Stroke { width: r * 0.025, ..Default::default() }, id, None);
    }
    for i in 0..60 {
        let a = ((i as f32) * 6.0 - 90.0).to_radians();
        let big = i % 5 == 0;
        let (outer, inner) = (r * 0.92, r * if big { 0.78 } else { 0.86 });
        line(pix, cx + a.cos() * inner, cy + a.sin() * inner, cx + a.cos() * outer, cy + a.sin() * outer, r * if big { 0.035 } else { 0.015 }, if big { c(ink.text) } else { ca(ink.muted, 153) }, true, id);
    }
    let hand = |pix: &mut Pixmap, turns: f32, len: f32, width: f32, col: Color, tail: f32| {
        let a = (turns * 360.0 - 90.0).to_radians();
        line(pix, cx - a.cos() * r * tail, cy - a.sin() * r * tail, cx + a.cos() * r * len, cy + a.sin() * r * len, r * width, col, true, id);
    };
    let sec = t.second() as f32 + t.nanosecond().min(999_999_999) as f32 / 1e9;
    let min = t.minute() as f32 + sec / 60.0;
    let hour = (t.hour() % 12) as f32 + min / 60.0;
    hand(pix, hour / 12.0, 0.5, 0.065, c(ink.text), 0.12);
    hand(pix, min / 60.0, 0.74, 0.045, c(ink.text), 0.12);
    hand(pix, t.second() as f32 / 60.0, 0.82, 0.018, c(ink.accent), 0.2);
    dot(pix, cx, cy, r * 0.05, c(ink.accent), id);
}

/// "quarter past ten": the time in words, to the nearest five minutes.
pub fn time_in_words(hour24: i32, minute: i32) -> (String, String) {
    let names = ["twelve", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven"];
    let mut m = (minute + 2) / 5 * 5;
    let mut h = hour24;
    if m == 60 {
        m = 0;
        h += 1;
    }
    let next = names[((h + 1) % 12) as usize].to_string();
    let cur = names[(h % 12) as usize].to_string();
    let (a, b) = match m {
        0 => (cur, "o'clock".to_string()),
        5 => ("five past".into(), cur),
        10 => ("ten past".into(), cur),
        15 => ("quarter past".into(), cur),
        20 => ("twenty past".into(), cur),
        25 => ("twenty-five past".into(), cur),
        30 => ("half past".into(), cur),
        35 => ("twenty-five to".into(), next),
        40 => ("twenty to".into(), next),
        45 => ("quarter to".into(), next),
        50 => ("ten to".into(), next),
        _ => ("five to".into(), next),
    };
    (a, b)
}

// ---- Scenes -------------------------------------------------------------------------------------

/// Paints the clock area's background: its picture, or the plain colour (rail colour when `rail`).
pub fn draw_scene(pix: &mut Pixmap, scene: Scene, p: &Palette, use_rail: bool) {
    let (w, h) = (pix.width() as f32, pix.height() as f32);
    let id = Transform::identity();
    pix.fill(c(if scene == Scene::None && use_rail { p.rail } else { p.bg }));
    let m = w.min(h);
    let moon = if w > h * 2.0 { (w * 0.64, h * 0.32) } else { (w * 0.9, h * 0.09) };
    match scene {
        Scene::None => {}
        // About as big as the skin's own windows.
        Scene::Amp => super::ampdraw::clock_window(pix, (m / 200.0).round() as i32),
        Scene::Beach => {
            let horizon = h * 0.62;
            rect(pix, 0.0, 0.0, w, horizon, &shader_paint(vgrad(0.0, horizon, &[(0.0, 0xFF1B2747), (0.45, 0xFF5B4677), (0.8, 0xFFC9705A), (1.0, 0xFFF2A65A)])), id);
            let (sx, sy) = (w * 0.72, horizon);
            if let Some(g) = circle(sx, sy, m * 0.45) {
                fill(pix, &g, &shader_paint(glow(sx, sy, m * 0.45, &[(0.0, 0x88FFC27A), (1.0, 0x00FFC27A)])), id);
            }
            dot(pix, sx, sy, m * 0.11, c(0xFFFFC98A), id);
            rect(pix, 0.0, horizon, w, h * 0.82 - horizon, &shader_paint(vgrad(horizon, h * 0.82, &[(0.0, 0xFF2A5A73), (1.0, 0xFF173A50)])), id);
            let mut pb = PathBuilder::new();
            pb.move_to(0.0, h * 0.84);
            pb.quad_to(w * 0.3, h * 0.79, w * 0.6, h * 0.83);
            pb.quad_to(w * 0.85, h * 0.86, w, h * 0.81);
            pb.line_to(w, h);
            pb.line_to(0.0, h);
            pb.close();
            if let Some(sand) = pb.finish() {
                fill(pix, &sand, &shader_paint(vgrad(h * 0.79, h, &[(0.0, 0xFF4A3A2E), (1.0, 0xFF2A211D)])), id);
            }
        }
        Scene::Night => {
            let sky = || shader_paint(vgrad(0.0, h, &[(0.0, 0xFF050816), (0.5, 0xFF0D1433), (1.0, 0xFF1C2656)]));
            rect(pix, 0.0, 0.0, w, h, &sky(), id);
            let mr = m * if w > h * 2.0 { 0.13 } else { 0.045 };
            if let Some(g) = circle(moon.0, moon.1, mr * 3.5) {
                fill(pix, &g, &shader_paint(glow(moon.0, moon.1, mr * 3.5, &[(0.0, 0x33C9D6FF), (1.0, 0x00C9D6FF)])), id);
            }
            dot(pix, moon.0, moon.1, mr, c(0xE6E9EDFF), id);
            // The bite out of the moon: paint the sky back over it.
            if let Some(b) = circle(moon.0 + mr * 0.5, moon.1 - mr * 0.25, mr * 0.9) {
                fill(pix, &b, &sky(), id);
            }
        }
        Scene::Campfire => {
            let (fx, fy) = (w * 0.5, h * 1.02);
            rect(pix, 0.0, 0.0, w, h, &shader_paint(glow(fx, fy, w.max(h) * 0.8, &[(0.0, 0x99FF7A1A), (0.35, 0x55B33A0A), (0.75, 0x1A5A1A05), (1.0, 0x00000000)])), id);
            let ly = h * 0.985;
            line(pix, w * 0.38, ly, w * 0.62, ly - m * 0.05, m * 0.035, c(0xFF2A160C), false, id);
            line(pix, w * 0.62, ly, w * 0.38, ly - m * 0.05, m * 0.035, c(0xFF331B0E), false, id);
        }
        Scene::Forest => {
            rect(pix, 0.0, 0.0, w, h, &shader_paint(vgrad(0.0, h, &[(0.0, 0xFF0B1F2A), (0.5, 0xFF12302A), (1.0, 0xFF0B1A14)])), id);
            let mr = m * if w > h * 2.0 { 0.11 } else { 0.04 };
            if let Some(g) = circle(moon.0, moon.1, mr * 5.5) {
                fill(pix, &g, &shader_paint(glow(moon.0, moon.1, mr * 5.5, &[(0.0, 0x33E8F5D8), (1.0, 0x00E8F5D8)])), id);
            }
            dot(pix, moon.0, moon.1, mr, c(0xB3E8F5D8), id);
            let mut pines = |seed: u64, base_y: f32, tall: f32, color: u32, count: i32| {
                let mut r = fastrand::Rng::with_seed(seed);
                let mut pb = PathBuilder::new();
                for i in 0..=count {
                    let x = w * i as f32 / count as f32 + (r.f32() - 0.5) * w / count as f32;
                    let th = h * tall * (0.6 + r.f32() * 0.5);
                    let tw = th * 0.38;
                    for tier in 0..3 {
                        let top = base_y - th + th * tier as f32 * 0.28;
                        let bottom = top + th * 0.5;
                        let half = tw * (0.45 + tier as f32 * 0.28) / 2.0;
                        pb.move_to(x, top);
                        pb.line_to(x + half, bottom);
                        pb.line_to(x - half, bottom);
                        pb.close();
                    }
                }
                if let Some(path) = pb.finish() {
                    fill(pix, &path, &solid(c(color)), id);
                }
                rect(pix, 0.0, base_y - h * 0.02, w, h - base_y + h * 0.02, &solid(c(color)), id);
            };
            pines(11, h * 0.86, 0.32, 0xFF0F2A20, 14);
            pines(5, h * 0.95, 0.38, 0xFF07140F, 10);
        }
        Scene::Christmas => {
            rect(pix, 0.0, 0.0, w, h, &shader_paint(vgrad(0.0, h, &[(0.0, 0xFF060F26), (0.55, 0xFF14294F), (1.0, 0xFF2A4775)])), id);
            let mr = m * if w > h * 2.0 { 0.11 } else { 0.04 };
            if let Some(g) = circle(moon.0, moon.1, mr * 4.0) {
                fill(pix, &g, &shader_paint(glow(moon.0, moon.1, mr * 4.0, &[(0.0, 0x33DDE8FF), (1.0, 0x00DDE8FF)])), id);
            }
            dot(pix, moon.0, moon.1, mr, c(0xF0F2F6FF), id);
            // Snowy hills, far and near.
            let hill = |pix: &mut Pixmap, y: f32, a: f32, top: u32, bottom: u32| {
                let mut pb = PathBuilder::new();
                pb.move_to(0.0, y);
                pb.quad_to(w * 0.25, y - h * a, w * 0.5, y - h * a * 0.3);
                pb.quad_to(w * 0.75, y + h * a * 0.4, w, y - h * a * 0.6);
                pb.line_to(w, h);
                pb.line_to(0.0, h);
                pb.close();
                if let Some(p) = pb.finish() {
                    fill(pix, &p, &shader_paint(vgrad(y - h * a, h, &[(0.0, top), (1.0, bottom)])), id);
                }
            };
            hill(pix, h * 0.80, 0.06, 0xFF9DB0CC, 0xFF6F84A6);
            // The Christmas tree.
            let (tx, base, th) = xmas_tree(w, h);
            rect(pix, tx - th * 0.05, base - th * 0.12, th * 0.1, th * 0.12, &solid(c(0xFF4A2E1C)), id);
            let mut pb = PathBuilder::new();
            for tier in 0..4 {
                let ft = tier as f32;
                let top = base - th + th * ft * 0.2;
                let bottom = top + th * 0.36;
                let half = th * (0.16 + ft * 0.07);
                pb.move_to(tx, top);
                pb.line_to(tx + half, bottom);
                pb.line_to(tx - half, bottom);
                pb.close();
            }
            if let Some(p) = pb.finish() {
                fill(pix, &p, &shader_paint(vgrad(base - th, base, &[(0.0, 0xFF1F6B45), (1.0, 0xFF0E3B26)])), id);
            }
            // In the shade, so the date stays easy to read on it.
            hill(pix, h * 0.94, 0.04, 0xFF8EA3C4, 0xFF5D7092);
        }
        Scene::Halloween => {
            rect(pix, 0.0, 0.0, w, h, &shader_paint(vgrad(0.0, h, &[(0.0, 0xFF140826), (0.55, 0xFF381446), (1.0, 0xFF7A3226)])), id);
            let mr = m * if w > h * 2.0 { 0.16 } else { 0.09 };
            let mc = (moon.0.min(w - mr * 1.3), moon.1.max(mr * 1.4));
            if let Some(g) = circle(mc.0, mc.1, mr * 3.0) {
                fill(pix, &g, &shader_paint(glow(mc.0, mc.1, mr * 3.0, &[(0.0, 0x55FFB54A), (1.0, 0x00FFB54A)])), id);
            }
            dot(pix, mc.0, mc.1, mr, c(0xFFFFC46B), id);
            dot(pix, mc.0 - mr * 0.3, mc.1 - mr * 0.2, mr * 0.18, c(0x22A0521A), id);
            dot(pix, mc.0 + mr * 0.35, mc.1 + mr * 0.3, mr * 0.12, c(0x22A0521A), id);
            // Hills and a bare tree, as dark shapes.
            let mut pb = PathBuilder::new();
            pb.move_to(0.0, h * 0.86);
            pb.quad_to(w * 0.3, h * 0.78, w * 0.55, h * 0.85);
            pb.quad_to(w * 0.8, h * 0.9, w, h * 0.83);
            pb.line_to(w, h);
            pb.line_to(0.0, h);
            pb.close();
            if let Some(p) = pb.finish() {
                fill(pix, &p, &solid(c(0xFF120A16)), id);
            }
            let (bx, by, bh) = (w * 0.14, h * 0.86, (h * 0.42).min(w * 0.7));
            let dark = c(0xFF120A16);
            line(pix, bx, by, bx + bh * 0.04, by - bh, bh * 0.05, dark, true, id);
            let mut r = fastrand::Rng::with_seed(13);
            for i in 0..7 {
                let k = 0.35 + i as f32 * 0.09;
                let (x0, y0) = (bx + bh * 0.04 * k, by - bh * k);
                let side = if i % 2 == 0 { 1.0 } else { -1.0 };
                let len = bh * (0.38 - k * 0.22) * (0.8 + r.f32() * 0.4);
                let (x1, y1) = (x0 + side * len, y0 - len * 0.55);
                line(pix, x0, y0, x1, y1, bh * 0.018, dark, true, id);
                line(pix, x0 + (x1 - x0) * 0.6, y0 + (y1 - y0) * 0.6, x1 + side * len * 0.1, y1 - len * 0.45, bh * 0.01, dark, true, id);
            }
            // Pumpkins (their faces glow in the moving layer).
            for (x, y, s) in pumpkins(w, h) {
                pumpkin(pix, x, y, s);
            }
        }
        Scene::Sea => {
            rect(pix, 0.0, 0.0, w, h, &shader_paint(vgrad(0.0, h, &[(0.0, 0xFF1590A8), (0.45, 0xFF0B5878), (1.0, 0xFF062642)])), id);
            // Sand, rocks and coral along the bottom.
            let mut pb = PathBuilder::new();
            pb.move_to(0.0, h * 0.9);
            pb.quad_to(w * 0.35, h * 0.85, w * 0.6, h * 0.9);
            pb.quad_to(w * 0.85, h * 0.94, w, h * 0.88);
            pb.line_to(w, h);
            pb.line_to(0.0, h);
            pb.close();
            if let Some(p) = pb.finish() {
                fill(pix, &p, &shader_paint(vgrad(h * 0.85, h, &[(0.0, 0xFFC9B07A), (1.0, 0xFF7E6A48)])), id);
            }
            let s = m * 0.07;
            ellipse(pix, w * 0.82, h * 0.9, s * 1.6, s * 0.9, &solid(c(0xFF3D4B5C)));
            ellipse(pix, w * 0.1, h * 0.92, s * 1.1, s * 0.6, &solid(c(0xFF465569)));
            // Coral: branching pink and orange fans.
            let coral = |pix: &mut Pixmap, x: f32, y: f32, size: f32, col: u32, seed: u64| {
                let mut r = fastrand::Rng::with_seed(seed);
                for _ in 0..7 {
                    let a = -std::f32::consts::FRAC_PI_2 + (r.f32() - 0.5) * 1.6;
                    let len = size * (0.6 + r.f32() * 0.5);
                    let (x1, y1) = (x + a.cos() * len, y + a.sin() * len);
                    line(pix, x, y, x1, y1, size * 0.12, c(col), true, id);
                    dot(pix, x1, y1, size * 0.09, c(col), id);
                }
            };
            coral(pix, w * 0.3, h * 0.9, m * 0.09, 0xFFFF7A8A, 4);
            coral(pix, w * 0.68, h * 0.91, m * 0.07, 0xFFFFA04D, 9);
            coral(pix, w * 0.92, h * 0.87, m * 0.06, 0xFFC77DFF, 2);
            // A starfish on the sand.
            star(pix, w * 0.5, h * 0.93, m * 0.03, m * 0.012, 0.3, &solid(c(0xFFFF8F5A)));
        }
    }
}

/// Does this picture have moving parts (drawn by `draw_scene_anim`)?
pub fn scene_moves(scene: Scene) -> bool {
    !matches!(scene, Scene::None | Scene::Amp)
}

/// The moving parts repeat exactly every this many seconds, so they can be drawn once as a
/// loop of frames and played back over and over (much cheaper than drawing every frame).
pub const LOOP_SECS: f32 = 6.0;

/// A wave speed (radians a second) nudged to the nearest one that fits the loop a whole number
/// of times, so the last frame leads smoothly into the first.
fn lw(lp: bool, f: f32) -> f32 {
    if !lp {
        return f;
    }
    let base = std::f32::consts::TAU / LOOP_SECS;
    (f / base).round().max(1.0) * base
}

/// A repeating 0..1 value from a seed and a time (for particles that loop). The speed is nudged
/// so it repeats a whole number of times in the loop.
fn cycle(lp: bool, seed: f32, t: f32, speed: f32) -> f32 {
    let sp = if lp { (speed * LOOP_SECS).round().max(1.0) / LOOP_SECS } else { speed };
    (seed + t * sp).rem_euclid(1.0)
}

/// The moving parts of a picture at time `t` (seconds), drawn over `draw_scene`'s still parts:
/// light on the water, twinkling and shooting stars, flames and rising embers, mist and fireflies.
/// With `lp` everything repeats every `LOOP_SECS` (for the stored loop); without it, nothing repeats.
pub fn draw_scene_anim(pix: &mut Pixmap, scene: Scene, t: f32, lp: bool) {
    let (w, h) = (pix.width() as f32, pix.height() as f32);
    let id = Transform::identity();
    let m = w.min(h);
    let t = if lp { t.rem_euclid(LOOP_SECS) } else { t };
    let moon = if w > h * 2.0 { (w * 0.64, h * 0.32) } else { (w * 0.9, h * 0.09) };
    match scene {
        Scene::None | Scene::Amp => {}
        Scene::Beach => {
            let horizon = h * 0.62;
            let sx = w * 0.72;
            let sea = h * 0.82 - horizon;
            // The sun's path on the water: rippling lines.
            for i in 0..6 {
                let fi = i as f32;
                let y = horizon + sea * (fi + 0.6) / 6.0 + (t * lw(lp, 1.1) + fi).sin() * m * 0.002;
                let half = m * (0.10 - fi * 0.012) * (1.0 + 0.18 * (t * lw(lp, 1.4) + fi * 1.7).sin());
                let dx = (t * lw(lp, 0.7) + fi * 2.1).sin() * m * 0.012;
                let a = (85.0 + 34.0 * (t * lw(lp, 2.0) + fi).sin()) as u8;
                line(pix, sx - half + dx, y, sx + half + dx, y, m * 0.008, ca(0xFFFFC98A, a), false, id);
            }
            // Glints on the sea, swaying a little and sparkling.
            let mut r = fastrand::Rng::with_seed(21);
            for _ in 0..26 {
                let (sx0, sy, sp, ph) = (r.f32(), r.f32(), 0.01 + r.f32() * 0.02, r.f32() * 6.28);
                let x = sx0 * w + (t * lw(lp, 1.0) + ph).sin() * m * 0.015;
                let y = horizon + sea * (0.08 + sy * 0.9);
                let a = ((t * lw(lp, 1.5 + sp * 40.0) + ph).sin() * 0.5 + 0.5).powi(3);
                let len = m * (0.006 + sy * 0.012);
                line(pix, x - len, y, x + len, y, m * 0.003, ca(0xFFFFE2B8, (a * 170.0) as u8), false, id);
            }
        }
        Scene::Night => {
            let mr = m * if w > h * 2.0 { 0.13 } else { 0.045 };
            let mut r = fastrand::Rng::with_seed(7);
            for _ in 0..110 {
                let (x, y) = (r.f32() * w, r.f32() * h * 0.9);
                let base = 0.2 + r.f32() * 0.65;
                let size = m * (0.0015 + r.f32() * 0.0035);
                let (sp, ph) = (0.6 + r.f32() * 2.2, r.f32() * 6.28);
                if (x - moon.0).hypot(y - moon.1) < mr * 1.3 {
                    continue;
                }
                let a = base * (0.55 + 0.45 * (t * lw(lp, sp) + ph).sin());
                dot(pix, x, y, size, Color::from_rgba8(255, 255, 255, (a * 255.0) as u8), id);
            }
            // A shooting star (0.9 s long): once a loop, or when drawn live every 9 s somewhere new.
            let (n, k) = if lp { (0.0, (t - 2.0) / 0.9) } else { ((t / 9.0).floor(), (t - (t / 9.0).floor() * 9.0) / 0.9) };
            if (0.0..1.0).contains(&k) {
                let mut r = fastrand::Rng::with_seed(100 + n as u64);
                let (x0, y0) = (w * (0.1 + r.f32() * 0.5), h * (0.05 + r.f32() * 0.3));
                let (dx, dy) = (m * 0.5, m * 0.22);
                let head = (x0 + dx * k, y0 + dy * k);
                let tail = (head.0 - dx * 0.25, head.1 - dy * 0.25);
                let a = ((1.0 - k) * (k * 5.0).min(1.0) * 230.0) as u8;
                let shader = LinearGradient::new(
                    Point::from_xy(tail.0, tail.1),
                    Point::from_xy(head.0, head.1),
                    vec![GradientStop::new(0.0, ca(0xFFFFFFFF, 0)), GradientStop::new(1.0, ca(0xFFFFFFFF, a))],
                    SpreadMode::Pad,
                    Transform::identity(),
                )
                .unwrap_or(Shader::SolidColor(ca(0xFFFFFFFF, a)));
                let mut pb = PathBuilder::new();
                pb.move_to(tail.0, tail.1);
                pb.line_to(head.0, head.1);
                if let Some(path) = pb.finish() {
                    let st = Stroke { width: (m * 0.004).max(1.0), line_cap: LineCap::Round, ..Default::default() };
                    pix.stroke_path(&path, &shader_paint(shader), &st, id, None);
                }
            }
        }
        Scene::Campfire => {
            let (fx, fy) = (w * 0.5, h * 1.02);
            // The fire's light flickers.
            let flick = (0.5 + 0.25 * (t * lw(lp, 7.3)).sin() + 0.15 * (t * lw(lp, 13.1) + 1.0).sin() + 0.1 * (t * lw(lp, 3.1)).sin()).max(0.0);
            let a = (48.0 * flick) as u32;
            let gr = w.max(h) * 0.6;
            if let Some(g) = circle(fx, fy, gr) {
                fill(pix, &g, &shader_paint(glow(fx, fy, gr, &[(0.0, (a << 24) | 0xFF8A2A), (1.0, 0x00FF8A2A)])), id);
            }
            // Flames over the logs.
            let ly = h * 0.985;
            for i in 0..5 {
                let fi = i as f32;
                let x = fx + (fi - 2.0) * (w * 0.035).min(m * 0.05) + (t * lw(lp, 3.0) + fi).sin() * m * 0.006;
                let fh = m * (0.07 + 0.03 * (t * lw(lp, 5.0 + fi) + fi * 2.0).sin() + if i == 2 { 0.04 } else { 0.0 });
                let fw = (w * 0.03).min(m * 0.045).max(m * 0.028);
                let lean = (t * lw(lp, 2.3) + fi * 1.3).sin() * m * 0.012;
                let mut pb = PathBuilder::new();
                pb.move_to(x - fw, ly);
                pb.quad_to(x - fw * 0.9, ly - fh * 0.55, x + lean, ly - fh);
                pb.quad_to(x + fw * 0.9, ly - fh * 0.55, x + fw, ly);
                pb.close();
                if let Some(path) = pb.finish() {
                    let g = vgrad(ly - fh, ly, &[(0.0, 0x00FFD27A), (0.35, 0xCCFFB347), (1.0, 0xFFFF5A12)]);
                    fill(pix, &path, &shader_paint(g), id);
                }
            }
            // The logs again, in front of the flames.
            line(pix, w * 0.38, ly, w * 0.62, ly - m * 0.05, m * 0.035, c(0xFF2A160C), false, id);
            line(pix, w * 0.62, ly, w * 0.38, ly - m * 0.05, m * 0.035, c(0xFF331B0E), false, id);
            // Embers rising and fading (each takes the loop's length, or half, to rise).
            let mut r = fastrand::Rng::with_seed(3);
            for _ in 0..55 {
                let (x0, y0, sp, ph) = (r.f32(), r.f32(), 0.12 + r.f32() * 0.25, r.f32() * 6.28);
                let warm = if r.bool() { 0xFFFFB347 } else { 0xFFFF6A1A };
                let size = m * (0.002 + r.f32() * 0.004);
                let k = cycle(lp, y0, t, sp);
                let x = w * (0.35 + x0 * 0.3) + (k * 6.0 + ph + t * lw(lp, 1.0)).sin() * m * 0.04 * k + (x0 - 0.5) * w * 0.4 * k;
                let y = h * (1.0 - k * 0.8);
                let a = ((1.0 - k) * (k * 8.0).min(1.0) * (0.6 + 0.4 * (t * lw(lp, 9.0) + ph).sin()) * 230.0) as u8;
                dot(pix, x, y, size, ca(warm, a), id);
            }
        }
        Scene::Forest => {
            // Mist swaying between the trees: soft wide ellipses (circles squashed to a quarter).
            let sq = Transform::from_scale(1.0, 0.25);
            for i in 0..3 {
                let fi = i as f32;
                let x = (fi / 3.0 * 1.2 - 0.1 + (t * lw(lp, 1.0) + fi * 2.1).sin() * 0.06) * w;
                let y = h * (0.78 + fi * 0.05) / 0.25;
                let rr = w * 0.35;
                if let Some(g) = circle(x, y, rr) {
                    fill(pix, &g, &shader_paint(glow(x, y, rr, &[(0.0, 0x1EBFD8C8), (1.0, 0x00BFD8C8)])), sq);
                }
            }
            // Fireflies wandering and blinking.
            let mut r = fastrand::Rng::with_seed(17);
            for _ in 0..22 {
                let (x0, y0, sp, ph) = (r.f32(), r.f32(), 0.2 + r.f32() * 0.4, r.f32() * 6.28);
                let x = w * x0 + (t * lw(lp, 1.0) + ph).sin() * m * 0.05 + (t * lw(lp, 2.0) + ph * 2.0).cos() * m * 0.02;
                let y = h * (0.55 + y0 * 0.4) + (t * lw(lp, 1.0) + ph * 1.5).cos() * m * 0.03;
                let blink = ((t * lw(lp, 1.0 + sp * 2.0) + ph).sin() * 0.5 + 0.5).powi(2);
                let gr = m * 0.012;
                if let Some(g) = circle(x, y, gr) {
                    fill(pix, &g, &shader_paint(glow(x, y, gr, &[(0.0, (((blink * 150.0) as u32) << 24) | 0xD8FF8A), (1.0, 0x00D8FF8A)])), id);
                }
                dot(pix, x, y, m * 0.0025, ca(0xFFF2FFC8, (blink * 255.0) as u8), id);
            }
        }
        Scene::Christmas => {
            // The star on top shines, and the tree's lights twinkle.
            let (tx, base, th) = xmas_tree(w, h);
            let pulse = 0.75 + 0.25 * (t * lw(lp, 2.0)).sin();
            let sy = base - th;
            if let Some(g) = circle(tx, sy, th * 0.16) {
                fill(pix, &g, &shader_paint(glow(tx, sy, th * 0.16, &[(0.0, (((pulse * 120.0) as u32) << 24) | 0xFFE27A), (1.0, 0x00FFE27A)])), id);
            }
            star(pix, tx, sy, th * 0.06, th * 0.025, 0.0, &solid(c(0xFFFFD84D)));
            let colors = [0xFFFF4D4D, 0xFFFFD34D, 0xFF4DA6FF, 0xFF6BFF8A, 0xFFFF8AD8];
            let mut r = fastrand::Rng::with_seed(31);
            for i in 0..34 {
                let v = 0.14 + r.f32() * 0.8;
                let half = th * (0.16 + v * 0.26);
                let x = tx + (r.f32() * 2.0 - 1.0) * half * 0.8 * v.min(1.0);
                let y = sy + v * th * 0.88;
                let ph = r.f32() * 6.28;
                let a = 0.35 + 0.65 * ((t * lw(lp, 1.5 + (i % 3) as f32) + ph).sin() * 0.5 + 0.5);
                let col = colors[i % colors.len()];
                let gr = th * 0.025;
                if let Some(g) = circle(x, y, gr) {
                    fill(pix, &g, &shader_paint(glow(x, y, gr, &[(0.0, (((a * 140.0) as u32) << 24) | (col & 0xFFFFFF)), (1.0, col & 0xFFFFFF)])), id);
                }
                dot(pix, x, y, th * 0.008, ca(col, (a * 255.0) as u8), id);
            }
            // Falling snow.
            let mut r = fastrand::Rng::with_seed(8);
            for _ in 0..140 {
                let (x0, y0, sp, ph) = (r.f32(), r.f32(), 0.08 + r.f32() * 0.12, r.f32() * 6.28);
                let size = m * (0.002 + r.f32() * 0.005);
                let k = cycle(lp, y0, t, sp);
                let x = x0 * w + (t * lw(lp, 0.8) + ph).sin() * m * 0.025;
                let y = -0.03 * h + k * h * 1.06;
                dot(pix, x, y, size, ca(0xFFFFFFFF, (150.0 + 90.0 * (size / (m * 0.007))) as u8), id);
            }
        }
        Scene::Halloween => {
            // The pumpkins' faces flicker like candles inside.
            for (i, (x, y, s)) in pumpkins(w, h).into_iter().enumerate() {
                let f = (0.65 + 0.2 * (t * lw(lp, 7.0) + i as f32).sin() + 0.15 * (t * lw(lp, 12.0) + i as f32 * 2.0).sin()).clamp(0.0, 1.0);
                if let Some(g) = circle(x, y, s * 2.2) {
                    fill(pix, &g, &shader_paint(glow(x, y, s * 2.2, &[(0.0, (((f * 70.0) as u32) << 24) | 0xFFA030), (1.0, 0x00FFA030)])), id);
                }
                let face = ca(0xFFFFE07A, (f * 255.0) as u8);
                let tri = |pix: &mut Pixmap, a: (f32, f32), b: (f32, f32), cc: (f32, f32)| {
                    let mut pb = PathBuilder::new();
                    pb.move_to(a.0, a.1);
                    pb.line_to(b.0, b.1);
                    pb.line_to(cc.0, cc.1);
                    pb.close();
                    if let Some(p) = pb.finish() {
                        fill(pix, &p, &solid(face), id);
                    }
                };
                tri(pix, (x - s * 0.45, y - s * 0.05), (x - s * 0.15, y - s * 0.05), (x - s * 0.3, y - s * 0.35));
                tri(pix, (x + s * 0.15, y - s * 0.05), (x + s * 0.45, y - s * 0.05), (x + s * 0.3, y - s * 0.35));
                let mut pb = PathBuilder::new();
                pb.move_to(x - s * 0.5, y + s * 0.15);
                pb.line_to(x - s * 0.25, y + s * 0.3);
                pb.line_to(x - s * 0.1, y + s * 0.18);
                pb.line_to(x + s * 0.1, y + s * 0.32);
                pb.line_to(x + s * 0.28, y + s * 0.18);
                pb.line_to(x + s * 0.5, y + s * 0.15);
                pb.quad_to(x, y + s * 0.62, x - s * 0.5, y + s * 0.15);
                pb.close();
                if let Some(p) = pb.finish() {
                    fill(pix, &p, &solid(face), id);
                }
            }
            // Bats flapping across the sky.
            let mut r = fastrand::Rng::with_seed(5);
            for i in 0..7 {
                let (y0, sp, ph) = (r.f32(), 0.06 + r.f32() * 0.07, r.f32());
                let dir = if i % 3 == 0 { -1.0 } else { 1.0 };
                let k = cycle(lp, ph, t, sp);
                let x = if dir > 0.0 { -0.1 * w + k * 1.2 * w } else { 1.1 * w - k * 1.2 * w };
                let y = h * (0.08 + y0 * 0.45) + (t * lw(lp, 1.3) + ph * 6.0).sin() * m * 0.03;
                let s = m * (0.025 + r.f32() * 0.02);
                let flap = (t * lw(lp, 9.0 + i as f32) + ph * 6.0).sin();
                bat(pix, x, y, s, flap);
            }
        }
        Scene::Sea => {
            // Sunlight rays from the surface, swaying.
            for i in 0..5 {
                let fi = i as f32;
                let cx = w * (0.1 + fi * 0.21) + (t * lw(lp, 0.5) + fi * 1.7).sin() * w * 0.03;
                let spread = w * 0.06;
                let mut pb = PathBuilder::new();
                pb.move_to(cx - spread * 0.4, 0.0);
                pb.line_to(cx + spread * 0.4, 0.0);
                pb.line_to(cx + spread * 1.6 + w * 0.08, h * 0.85);
                pb.line_to(cx - spread * 0.2 + w * 0.08, h * 0.85);
                pb.close();
                let a = (22.0 + 14.0 * (t * lw(lp, 0.9) + fi).sin()) as u32;
                if let Some(p) = pb.finish() {
                    fill(pix, &p, &shader_paint(vgrad(0.0, h * 0.85, &[(0.0, (a << 24) | 0xDFFBFF), (1.0, 0x00DFFBFF)])), id);
                }
            }
            // Seaweed swaying.
            let mut r = fastrand::Rng::with_seed(19);
            for i in 0..9 {
                let x0 = w * (0.04 + i as f32 * 0.115 + (r.f32() - 0.5) * 0.05);
                let tall = h * (0.16 + r.f32() * 0.16);
                let ph = r.f32() * 6.28;
                let base = h * (0.9 + r.f32() * 0.04);
                let col = if i % 2 == 0 { 0xFF2E9E5B } else { 0xFF4FB86A };
                let segs = 8;
                let mut prev = (x0, base);
                for sgi in 1..=segs {
                    let k = sgi as f32 / segs as f32;
                    let x = x0 + (t * lw(lp, 1.2) + ph + k * 2.5).sin() * m * 0.03 * k;
                    let y = base - tall * k;
                    line(pix, prev.0, prev.1, x, y, m * 0.014 * (1.2 - k * 0.7), c(col), true, id);
                    prev = (x, y);
                }
            }
            // Fish swimming by.
            let kinds = [(0xFFFF8A2A, 0xFFFFFFFF), (0xFF3A7BFF, 0xFFFFD84D), (0xFFFFD84D, 0xFF2A2A2A), (0xFFFF5D8F, 0xFFFFE0EA), (0xFF5FE0D2, 0xFF0E4D57), (0xFFB57BFF, 0xFFFFFFFF)];
            let mut r = fastrand::Rng::with_seed(23);
            for i in 0..8 {
                let (y0, sp, ph) = (r.f32(), 0.05 + r.f32() * 0.06, r.f32());
                let dir = if i % 2 == 0 { 1.0 } else { -1.0 };
                let k = cycle(lp, ph, t, sp);
                let x = if dir > 0.0 { -0.12 * w + k * 1.24 * w } else { 1.12 * w - k * 1.24 * w };
                let y = h * (0.12 + y0 * 0.62) + (t * lw(lp, 1.0) + ph * 6.0).sin() * m * 0.015;
                let s = m * (0.03 + r.f32() * 0.025);
                let (body, stripe) = kinds[i % kinds.len()];
                fish(pix, x, y, s, dir, body, stripe, (t * lw(lp, 6.0) + ph * 6.0).sin());
            }
            // Bubbles rising and wobbling.
            let mut r = fastrand::Rng::with_seed(29);
            for _ in 0..40 {
                let (x0, y0, sp, ph) = (r.f32(), r.f32(), 0.1 + r.f32() * 0.15, r.f32() * 6.28);
                let size = m * (0.004 + r.f32() * 0.01);
                let k = cycle(lp, y0, t, sp);
                let x = x0 * w + (t * lw(lp, 2.0) + ph).sin() * m * 0.01;
                let y = h * (0.95 - k * 1.0);
                let a = ((1.0 - k) * 0.6 + 0.3).min(1.0);
                if let Some(p) = circle(x, y, size) {
                    let st = Stroke { width: (size * 0.25).max(1.0), ..Default::default() };
                    pix.stroke_path(&p, &solid(ca(0xFFE6FBFF, (a * 200.0) as u8)), &st, id, None);
                }
                dot(pix, x - size * 0.35, y - size * 0.35, size * 0.25, ca(0xFFFFFFFF, (a * 220.0) as u8), id);
            }
        }
    }
}

// ---- Pieces of the seasonal pictures -----------------------------------------------------------

/// An ellipse centred on (x, y).
fn ellipse(pix: &mut Pixmap, x: f32, y: f32, rx: f32, ry: f32, paint: &Paint) {
    if let Some(p) = circle(0.0, 0.0, 1.0) {
        fill(pix, &p, paint, Transform::from_row(rx, 0.0, 0.0, ry, x, y));
    }
}

/// A five-pointed star (outer and inner radius, turned by `rot` radians).
fn star(pix: &mut Pixmap, x: f32, y: f32, outer: f32, inner: f32, rot: f32, paint: &Paint) {
    let mut pb = PathBuilder::new();
    for i in 0..10 {
        let a = -std::f32::consts::FRAC_PI_2 + rot + i as f32 * std::f32::consts::PI / 5.0;
        let rr = if i % 2 == 0 { outer } else { inner };
        let (px, py) = (x + a.cos() * rr, y + a.sin() * rr);
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    pb.close();
    if let Some(p) = pb.finish() {
        fill(pix, &p, paint, Transform::identity());
    }
}

/// Where the Christmas tree stands: its middle, its foot and its height.
fn xmas_tree(w: f32, h: f32) -> (f32, f32, f32) {
    let th = (h * 0.42).min(w * 0.62);
    (w * 0.76, h * 0.93, th)
}

/// The pumpkins' places and sizes.
fn pumpkins(w: f32, h: f32) -> [(f32, f32, f32); 3] {
    let s = (w.min(h) * 0.07).max(8.0);
    [(w * 0.62, h * 0.9, s), (w * 0.78, h * 0.92, s * 0.75), (w * 0.9, h * 0.89, s * 0.55)]
}

fn pumpkin(pix: &mut Pixmap, x: f32, y: f32, s: f32) {
    line(pix, x, y - s * 0.7, x + s * 0.12, y - s * 0.98, s * 0.14, c(0xFF3D5A1E), true, Transform::identity());
    ellipse(pix, x - s * 0.42, y, s * 0.55, s * 0.72, &solid(c(0xFFD9611A)));
    ellipse(pix, x + s * 0.42, y, s * 0.55, s * 0.72, &solid(c(0xFFD9611A)));
    ellipse(pix, x, y, s * 0.6, s * 0.78, &solid(c(0xFFF07A24)));
}

/// A bat; `flap` from -1 to 1 moves the wings.
fn bat(pix: &mut Pixmap, x: f32, y: f32, s: f32, flap: f32) {
    let col = solid(c(0xFF0D0712));
    for side in [-1.0f32, 1.0] {
        let mut pb = PathBuilder::new();
        pb.move_to(x, y + s * 0.08);
        pb.line_to(x + side * s * 0.45, y - s * 0.45 * flap);
        pb.line_to(x + side * s, y - s * 0.12 * flap);
        pb.line_to(x + side * s * 0.72, y + s * 0.12);
        pb.line_to(x + side * s * 0.4, y + s * 0.05);
        pb.close();
        if let Some(p) = pb.finish() {
            fill(pix, &p, &col, Transform::identity());
        }
    }
    ellipse(pix, x, y + s * 0.05, s * 0.14, s * 0.22, &col);
}

/// A fish facing `dir` (1 right, -1 left), with a stripe; `wag` moves the tail.
#[allow(clippy::too_many_arguments)]
fn fish(pix: &mut Pixmap, x: f32, y: f32, s: f32, dir: f32, body: u32, stripe: u32, wag: f32) {
    let id = Transform::identity();
    let mut pb = PathBuilder::new();
    let tx = x - dir * s * 0.8;
    pb.move_to(tx, y);
    pb.line_to(x - dir * s * 1.45, y - s * (0.5 + 0.12 * wag));
    pb.line_to(x - dir * s * 1.45, y + s * (0.5 - 0.12 * wag));
    pb.close();
    if let Some(p) = pb.finish() {
        fill(pix, &p, &solid(c(body)), id);
    }
    ellipse(pix, x, y, s, s * 0.55, &solid(c(body)));
    line(pix, x - dir * s * 0.1, y - s * 0.48, x - dir * s * 0.1, y + s * 0.48, s * 0.16, ca(stripe, 220), false, id);
    dot(pix, x + dir * s * 0.55, y - s * 0.12, s * 0.12, c(0xFFFFFFFF), id);
    dot(pix, x + dir * s * 0.58, y - s * 0.12, s * 0.06, c(0xFF101010), id);
}

/// A small round swatch of a scene or theme (for menus).
pub fn swatch(scene: Scene, p: &Palette, size: u32) -> Option<Pixmap> {
    let mut pix = Pixmap::new(size, size)?;
    let mut inner = Pixmap::new(size, size)?;
    draw_scene(&mut inner, scene, p, false);
    draw_scene_anim(&mut inner, scene, 0.0, true);
    let s = size as f32;
    if scene == Scene::None {
        dot(&mut inner, s / 2.0, s / 2.0, s * 0.32, c(p.surface), Transform::identity());
        dot(&mut inner, s / 2.0, s / 2.0, s * 0.18, c(p.accent), Transform::identity());
    }
    let pat = tiny_skia::Pattern::new(inner.as_ref(), SpreadMode::Pad, tiny_skia::FilterQuality::Nearest, 1.0, Transform::identity());
    if let Some(cp) = circle(s / 2.0, s / 2.0, s / 2.0) {
        fill(&mut pix, &cp, &Paint { shader: pat, anti_alias: true, ..Default::default() }, Transform::identity());
    }
    Some(pix)
}
