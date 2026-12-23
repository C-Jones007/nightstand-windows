//! Draws the skins (Retro Amp, Click Wheel, Turntable, Cherry Blossom) with tiny-skia: the same
//! shapes, sizes and colours as the C# app's Skins.cs. Buttons are Slint parts on top
//! (ui/skins.slint); this draws the rest. All sizes here are in logical pixels.

use super::clockdraw::{c, ca, circle, dot, draw_text, fill, fit, line, rect, round_rect, solid, shader_paint, text, vgrad, glow, Fonts, Text, Weight};
use super::look::Palette;
use tiny_skia::{
    FilterQuality, GradientStop, LineCap, LinearGradient, Paint, PathBuilder, Pattern, Pixmap, PixmapPaint, Point, Rect, Shader, SpreadMode, Stroke, Transform,
};

/// What the skin shows about the song.
pub struct Song<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub is_playing: bool,
    pub play_when_ready: bool,
    pub pos_ms: i64,
    pub dur_ms: i64,
    pub index: i32,
    pub count: i32,
    pub liked: bool,
    /// Songs from the current one on: (artist, title).
    pub queue: &'a [(String, String)],
    pub queue_start: usize,
    /// How many rows the song lists are scrolled down.
    pub scroll: usize,
}

impl Song<'_> {
    pub fn frac(&self) -> f32 {
        if self.dur_ms > 0 {
            (self.pos_ms as f32 / self.dur_ms as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// The surface to draw on: the pixmap, the scale (logical → physical) and the fonts.
pub struct Ctx<'a> {
    pub pix: &'a mut Pixmap,
    pub t: Transform,
    pub k: f32,
    pub fonts: &'a Fonts,
    pub cover: Option<&'a Pixmap>,
    pub pal: Palette,
    /// What to draw: ALL, or BASE (parts that stay still, kept between frames) and TOP (the
    /// moving parts, drawn each frame over a copy of the base).
    pub layer: u8,
}

pub const ALL: u8 = 0;
pub const BASE: u8 = 1;
pub const TOP: u8 = 2;

impl Ctx<'_> {
    pub(super) fn base(&self) -> bool {
        self.layer != TOP
    }
    pub(super) fn top(&self) -> bool {
        self.layer != BASE
    }
}

/// Clickable places the skin drew (logical pixels).
#[derive(Default, Clone, Copy)]
pub struct Hits {
    pub seek: Option<(f32, f32, f32, f32)>,
    pub wheel: Option<(f32, f32, f32)>,
    /// The song list: click a row to jump to that song, turn the mouse wheel over it to scroll.
    pub list: Option<ListHit>,
    /// The amps' equalizer window.
    pub eq: Option<EqHit>,
    /// Winamp: the time (played or left), the picture of the sound, and the scroll bar.
    pub time: Option<(f32, f32, f32, f32)>,
    pub vis: Option<(f32, f32, f32, f32)>,
    pub bar: Option<(f32, f32, f32, f32)>,
    /// Winamp's own buttons on the full-screen clock: previous, play / pause, next, like.
    pub keys: Option<[(f32, f32, f32, f32); 4]>,
}

/// Where an amp skin drew its equalizer: its buttons (x, y, w, h) and the sliders.
#[derive(Default, Clone, Copy)]
pub struct EqHit {
    pub on: (f32, f32, f32, f32),
    pub preset: (f32, f32, f32, f32),
    pub reset: (f32, f32, f32, f32),
    /// The preamp slider.
    pub pre: (f32, f32, f32, f32),
    /// Left edge of the first slider, each slider's width, and the top and height of their travel.
    pub x0: f32,
    pub band_w: f32,
    pub y0: f32,
    pub h: f32,
}

impl EqHit {
    /// The band under x, if (x, y) is on the sliders.
    pub fn band_at(&self, x: f32, y: f32) -> Option<usize> {
        let b = ((x - self.x0) / self.band_w).floor();
        (b >= 0.0 && b < 10.0 && y >= self.y0 - 6.0 && y <= self.y0 + self.h + 6.0).then_some(b as usize)
    }
    /// The level (dB) for a slider held at height y.
    pub fn db_at(&self, y: f32) -> f32 {
        let r = crate::audio::eq::RANGE_DB;
        let v = (0.5 - (y - self.y0) / self.h.max(1.0)) * 2.0 * r;
        (v.clamp(-r, r) * 2.0).round() / 2.0
    }
}

pub fn inside(r: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3
}

/// Where a skin drew its song list (logical pixels).
#[derive(Default, Clone, Copy)]
pub struct ListHit {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Where the first row starts, and each row's height.
    pub row_y: f32,
    pub row_h: f32,
    pub rows: usize,
    /// Place in the queue (0 = the current song) of the first row shown.
    pub first: usize,
    /// Songs at the start of the queue the list never shows (1: it starts after the current song).
    pub skip: usize,
}

pub fn mmss(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

// ---- Small helpers --------------------------------------------------------------------------

/// A simple steady random sequence (the same each frame for the same seed).
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn lgrad(x0: f32, y0: f32, x1: f32, y1: f32, stops: &[(f32, u32)]) -> Shader<'static> {
    let st = stops.iter().map(|(a, col)| GradientStop::new(*a, c(*col))).collect();
    LinearGradient::new(Point::from_xy(x0, y0), Point::from_xy(x1 + 0.01, y1 + 0.01), st, SpreadMode::Pad, Transform::identity()).unwrap_or(Shader::SolidColor(c(stops[0].1)))
}

pub(super) fn fill_rect(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32, col: tiny_skia::Color) {
    rect(cx.pix, x, y, w, h, &solid(col), cx.t);
}

pub(super) fn fill_round(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32, r: f32, paint: &Paint) {
    if let Some(p) = round_rect(x, y, w, h, r) {
        fill(cx.pix, &p, paint, cx.t);
    }
}

pub(super) fn stroke_round(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32, r: f32, col: tiny_skia::Color, width: f32) {
    if let Some(p) = round_rect(x, y, w, h, r) {
        cx.pix.stroke_path(&p, &solid(col), &Stroke { width, ..Default::default() }, cx.t, None);
    }
}

fn stroke_rect(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32, col: tiny_skia::Color, width: f32) {
    if let Some(r) = Rect::from_xywh(x, y, w.max(0.1), h.max(0.1)) {
        let p = PathBuilder::from_rect(r);
        cx.pix.stroke_path(&p, &solid(col), &Stroke { width, ..Default::default() }, cx.t, None);
    }
}

pub(super) fn ring(cx: &mut Ctx, x: f32, y: f32, r: f32, col: tiny_skia::Color, width: f32) {
    if let Some(p) = circle(x, y, r) {
        cx.pix.stroke_path(&p, &solid(col), &Stroke { width, ..Default::default() }, cx.t, None);
    }
}

pub(super) fn put(cx: &mut Ctx, t: &Text, x: f32, y: f32, col: tiny_skia::Color) {
    draw_text(cx.pix, t, x, y, col, cx.t);
}

pub(super) fn txt(cx: &Ctx, s: &str, size: f32, w: Weight, max_w: f32) -> Text {
    if max_w > 0.0 {
        fit(cx.fonts, s, size, w, max_w)
    } else {
        text(cx.fonts, s, size.max(1.0), w)
    }
}

/// Draws f into the rectangle only (anything outside is cut off).
pub(super) fn clipped(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32, f: impl FnOnce(&mut Ctx)) {
    let k = cx.k;
    let (px, py) = ((x * k).floor().max(0.0), (y * k).floor().max(0.0));
    let (pw, ph) = (((x + w) * k).ceil() - px, ((y + h) * k).ceil() - py);
    if pw < 1.0 || ph < 1.0 {
        return;
    }
    let Some(mut sub) = Pixmap::new(pw as u32, ph as u32) else { return };
    {
        let mut inner = Ctx { pix: &mut sub, t: Transform::from_scale(k, k).post_translate(-px, -py), k, fonts: cx.fonts, cover: cx.cover, pal: cx.pal, layer: cx.layer };
        f(&mut inner);
    }
    cx.pix.draw_pixmap(px as i32, py as i32, sub.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
}

/// The song's cover cropped to fill the rectangle (a note if there is none).
pub(super) fn draw_cover(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32, radius: f32) {
    let Some(path) = round_rect(x, y, w, h, radius) else { return };
    fill(cx.pix, &path, &solid(c(cx.pal.surface)), cx.t);
    if let Some(img) = cx.cover {
        let k = (w / img.width() as f32).max(h / img.height() as f32);
        let (cw, ch) = (img.width() as f32 * k, img.height() as f32 * k);
        let pt = Transform::from_translate(x + (w - cw) / 2.0, y + (h - ch) / 2.0).pre_scale(k, k);
        let paint = Paint { shader: Pattern::new(img.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, pt), anti_alias: true, ..Default::default() };
        fill(cx.pix, &path, &paint, cx.t);
    } else {
        note(cx, x + w / 2.0, y + h / 2.0, h * 0.3, c(cx.pal.muted));
    }
}

/// A music note about size tall, centred on x, y.
pub(super) fn note(cx: &mut Ctx, x: f32, y: f32, size: f32, col: tiny_skia::Color) {
    let r = size * 0.2;
    dot(cx.pix, x - r * 0.6, y + size * 0.3, r, col, cx.t);
    line(cx.pix, x - r * 0.6 + r * 0.9, y + size * 0.3, x - r * 0.6 + r * 0.9, y - size * 0.45, size * 0.08, col, false, cx.t);
    line(cx.pix, x - r * 0.6 + r * 0.9, y - size * 0.45, x + size * 0.35, y - size * 0.25, size * 0.08, col, true, cx.t);
}

/// Play (a triangle) or pause (two bars), size tall, left edge at x, centred on y.
pub(super) fn play_glyph(cx: &mut Ctx, x: f32, y: f32, size: f32, playing: bool, col: tiny_skia::Color) {
    if playing {
        let mut pb = PathBuilder::new();
        pb.move_to(x, y - size / 2.0);
        pb.line_to(x + size * 0.85, y);
        pb.line_to(x, y + size / 2.0);
        pb.close();
        if let Some(p) = pb.finish() {
            fill(cx.pix, &p, &solid(col), cx.t);
        }
    } else {
        fill_rect(cx, x, y - size / 2.0, size * 0.3, size, col);
        fill_rect(cx, x + size * 0.5, y - size / 2.0, size * 0.3, size, col);
    }
}

/// Skip back (dir -1) or forward (dir 1): two triangles and a bar, centred on x, y.
pub(super) fn skip_glyph(cx: &mut Ctx, x: f32, y: f32, size: f32, dir: f32, col: tiny_skia::Color) {
    let h = size / 2.0;
    let mut pb = PathBuilder::new();
    for off in [-size * 0.45, 0.0] {
        let x0 = x + off * dir;
        pb.move_to(x0, y - h);
        pb.line_to(x0 + size * 0.45 * dir, y);
        pb.line_to(x0, y + h);
        pb.close();
    }
    if let Some(p) = pb.finish() {
        fill(cx.pix, &p, &solid(col), cx.t);
    }
    let bx = if dir > 0.0 { x + size * 0.45 } else { x - size * 0.45 - size * 0.1 };
    fill_rect(cx, bx, y - h, size * 0.1, size, col);
}

pub(super) fn heart(cx: &mut Ctx, x: f32, y: f32, s: f32, col: tiny_skia::Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(x + s / 2.0, y + s * 0.95);
    pb.cubic_to(x - s * 0.1, y + s * 0.5, x, y - s * 0.05, x + s * 0.27, y + s * 0.05);
    pb.cubic_to(x + s * 0.4, y + s * 0.1, x + s * 0.47, y + s * 0.2, x + s / 2.0, y + s * 0.28);
    pb.cubic_to(x + s * 0.53, y + s * 0.2, x + s * 0.6, y + s * 0.1, x + s * 0.73, y + s * 0.05);
    pb.cubic_to(x + s, y - s * 0.05, x + s * 1.1, y + s * 0.5, x + s / 2.0, y + s * 0.95);
    pb.close();
    if let Some(p) = pb.finish() {
        fill(cx.pix, &p, &solid(col), cx.t);
    }
}

fn stroke_quad(cx: &mut Ctx, pts: [(f32, f32); 3], col: tiny_skia::Color, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    pb.quad_to(pts[1].0, pts[1].1, pts[2].0, pts[2].1);
    if let Some(p) = pb.finish() {
        cx.pix.stroke_path(&p, &solid(col), &Stroke { width, line_cap: LineCap::Round, ..Default::default() }, cx.t, None);
    }
}

fn oval(cx: &mut Ctx, x: f32, y: f32, rx: f32, ry: f32, rot_deg: f32, col: tiny_skia::Color) {
    if let Some(r) = Rect::from_xywh(x - rx, y - ry, rx * 2.0, ry * 2.0) {
        if let Some(p) = PathBuilder::from_oval(r) {
            fill(cx.pix, &p, &solid(col), cx.t.pre_concat(Transform::from_rotate_at(rot_deg, x, y)));
        }
    }
}

// ---- Retro Amp --------------------------------------------------------------------------------

const GREEN: u32 = 0xFF2BE36B;
const DIM: u32 = 0xFF1C4A2C;
const GOLD: u32 = 0xFFD8C57A;

fn amp_window(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32, title: &str) {
    rect(cx.pix, x, y, w, h, &shader_paint(vgrad(y, y + h, &[(0.0, 0xFF3E3E56), (1.0, 0xFF26263A)])), cx.t);
    fill_rect(cx, x, y, w, 1.5, ca(0xFFFFFFFF, 0x88));
    fill_rect(cx, x, y, 1.5, h, ca(0xFFFFFFFF, 0x88));
    fill_rect(cx, x, y + h - 1.5, w, 1.5, ca(0xFF000000, 0xAA));
    fill_rect(cx, x + w - 1.5, y, 1.5, h, ca(0xFF000000, 0xAA));
    for i in 0..4 {
        let ly = y + 4.0 + 14.0 * (0.2 + 0.2 * i as f32);
        line(cx.pix, x + 4.0, ly, x + w - 4.0, ly, 1.0, ca(GOLD, 140), false, cx.t);
    }
    let t = txt(cx, title, 9.5, Weight::MonoBold, 0.0);
    let tx = x + (w - t.width) / 2.0;
    fill_rect(cx, tx - 6.0, y + 4.0, t.width + 12.0, 14.0, c(0xFF33334A));
    put(cx, &t, tx, y + 4.0 + (14.0 - t.height) / 2.0, c(GOLD));
}

/// A grey Retro Amp button with a short label (lit: green text).
fn amp_btn(cx: &mut Ctx, r: (f32, f32, f32, f32), label: &str, lit: bool) {
    let (x, y, w, h) = r;
    rect(cx.pix, x, y, w, h, &shader_paint(vgrad(y, y + h, &[(0.0, 0xFFD6D6E2), (1.0, 0xFF9696AA)])), cx.t);
    fill_rect(cx, x, y, w, 1.0, ca(0xFFFFFFFF, 0xCC));
    fill_rect(cx, x, y, 1.0, h, ca(0xFFFFFFFF, 0xCC));
    fill_rect(cx, x, y + h - 1.0, w, 1.0, ca(0xFF000000, 0xAA));
    fill_rect(cx, x + w - 1.0, y, 1.0, h, ca(0xFF000000, 0xAA));
    let t = txt(cx, label, 10.0, Weight::MonoBold, w - 8.0);
    put(cx, &t, x + (w - t.width) / 2.0, y + (h - t.height) / 2.0, c(if lit { 0xFF0E8A3A } else { 0xFF1A1A24 }));
}

/// The Retro Amp's equalizer window: ON, the preset (click for the next), FLAT, and ten band
/// sliders to drag. The frame is still (base); the settings are drawn each time (top).
fn amp_eq(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32) -> EqHit {
    use crate::audio::eq;
    let by = y + 26.0;
    let on = (x + 10.0, by, 40.0, 18.0);
    let reset = (x + w - 56.0, by, 46.0, 18.0);
    let preset = (x + 56.0, by, (w - 56.0 - 62.0).max(20.0), 18.0);
    let (gx, gy, gw) = (x + 10.0, by + 26.0, w - 20.0);
    let gh = (y + h - 10.0 - gy).max(40.0);
    let sh = gh - 18.0 - 14.0;
    let bw = gw / 10.0;
    let hit = EqHit { on, preset, reset, x0: gx, band_w: bw, y0: gy + 8.0, h: sh, ..Default::default() };
    if cx.base() {
        amp_window(cx, x, y, w, h, "EQUALIZER");
        fill_rect(cx, gx, gy, gw, gh, c(0xFF000000));
        stroke_rect(cx, gx, gy, gw, gh, ca(0xFF000000, 0xAA), 1.0);
        for (i, l) in eq::FREQ_LABELS.iter().enumerate() {
            let t = txt(cx, l, 9.5, Weight::Mono, 0.0);
            put(cx, &t, gx + bw * i as f32 + (bw - t.width) / 2.0, gy + gh - t.height - 3.0, c(GOLD));
        }
        let mid = hit.y0 + sh / 2.0;
        for yy in [hit.y0, mid, hit.y0 + sh] {
            fill_rect(cx, gx + 2.0, yy, gw - 4.0, 1.0, c(DIM));
        }
        for i in 0..10 {
            let mx = gx + bw * (i as f32 + 0.5);
            fill_rect(cx, mx - 2.0, hit.y0, 4.0, sh, c(0xFF1A1A26));
        }
    }
    if cx.top() {
        let e = eq::get();
        amp_btn(cx, on, "ON", e.on);
        amp_btn(cx, preset, &e.preset.to_uppercase(), e.on);
        amp_btn(cx, reset, "FLAT", false);
        let mid = hit.y0 + sh / 2.0;
        for (i, v) in e.bands.iter().enumerate() {
            let mx = gx + bw * (i as f32 + 0.5);
            let ky = hit.y0 + sh * (0.5 - v / (2.0 * eq::RANGE_DB));
            let col = if e.on { GREEN } else { 0xFF3A6A4A };
            let (top, bot) = if ky < mid { (ky, mid) } else { (mid, ky) };
            fill_rect(cx, mx - 2.0, top, 4.0, (bot - top).max(1.0), c(col));
            let kw = (bw - 6.0).min(18.0);
            rect(cx.pix, mx - kw / 2.0, ky - 4.0, kw, 8.0, &shader_paint(vgrad(ky - 4.0, ky + 4.0, &[(0.0, 0xFFF0E09A), (1.0, 0xFFA89448)])), cx.t);
            stroke_rect(cx, mx - kw / 2.0, ky - 4.0, kw, 8.0, ca(0xFF000000, 0xAA), 1.0);
        }
    }
    hit
}

pub fn amp(cx: &mut Ctx, full_w: f32, h: f32, s: &Song, levels: &[f32], peaks: &[f32], t_anim: f64) -> Hits {
    let mut hits = Hits::default();
    // Wide enough: the player and the equalizer side by side; the song list under both.
    let split = full_w >= 560.0;
    let w = if split { ((full_w - 6.0) * 0.56).floor() } else { full_w };
    let main_h = (h * 0.62).max(200.0);
    let (lx, ly, lw, lh) = (10.0, 24.0, w - 20.0, main_h - 70.0);
    if cx.base() {
        amp_window(cx, 0.0, 0.0, w, main_h, "NIGHTSTAND AMP");
        fill_rect(cx, lx, ly, lw, lh, c(0xFF000000));
        stroke_rect(cx, lx, ly, lw, lh, ca(0xFF000000, 0xAA), 1.0);
    }
    // Time and play state.
    let time = txt(cx, &mmss(s.pos_ms), (lh * 0.42).min(64.0), Weight::MonoBold, 0.0);
    let sy = ly + 12.0 + time.height + 8.0;
    if !cx.top() {
    } else if s.is_playing {
        put(cx, &time, lx + 14.0, ly + 10.0, c(GREEN));

        play_glyph(cx, lx + 14.0, sy, 11.0, true, c(GREEN));
    } else if s.play_when_ready {
        put(cx, &time, lx + 14.0, ly + 10.0, c(GREEN));
        for i in 0..3 {
            dot(cx.pix, lx + 16.0 + i as f32 * 5.0, sy + 4.0, 1.4, c(GREEN), cx.t);
        }
    } else {
        put(cx, &time, lx + 14.0, ly + 10.0, c(GREEN));
        play_glyph(cx, lx + 14.0, sy, 11.0, false, c(GREEN));
    }
    // Scrolling title.
    let (ix, iy, iw) = (lx + time.width + 34.0, ly + 10.0, (lw - time.width - 48.0).max(10.0));
    let marquee = format!(
        "{}{}{}{} ***  ",
        if s.index >= 0 { format!("{}. ", s.index + 1) } else { String::new() },
        s.artist,
        if s.artist.is_empty() { "" } else { " - " },
        s.title
    );
    let mt = txt(cx, &marquee, 15.0, Weight::Mono, 0.0);
    let off = if mt.width > iw { ((t_anim * 40.0) % mt.width as f64) as f32 } else { 0.0 };
    if cx.top() {
        clipped(cx, ix, iy, iw, 22.0, |cx| {
            put(cx, &mt, ix - off, iy + 2.0, c(GREEN));
            if mt.width > iw {
                put(cx, &mt, ix - off + mt.width, iy + 2.0, c(GREEN));
            }
        });
    }
    if cx.base() {
        let kbps = txt(cx, "128 kbps   44 kHz   stereo", 11.0, Weight::Mono, 0.0);
        put(cx, &kbps, ix, iy + 22.0 + 4.0, c(DIM));
    }
    // Bars: the whole width of the display under the time (no empty corner under it).
    let by = (sy + 22.0).max(iy + 22.0 + 24.0);
    let (bx, bwid) = (lx + 14.0, lw - 28.0);
    let bottom = ly + lh - 24.0;
    let bh_all = (bottom - by).max(20.0);
    let bw = bwid / levels.len() as f32;
    for i in 0..if cx.top() { levels.len() } else { 0 } {
        let bh = bh_all * levels[i];
        let x = bx + i as f32 * bw + 1.0;
        let segs = (bh / 4.0) as i32;
        for sg in 0..segs {
            let y = bottom - (sg + 1) as f32 * 4.0;
            let k = sg as f32 / (bh_all / 4.0).max(1.0);
            let col = if k > 0.8 { 0xFFE34B2B } else if k > 0.55 { 0xFFE3C82B } else { GREEN };
            fill_rect(cx, x, y, bw - 2.0, 3.0, c(col));
        }
        fill_rect(cx, x, bottom - bh_all * peaks[i] - 2.0, bw - 2.0, 2.0, c(GOLD));
    }
    // Seek groove.
    let (sx, sy, sw) = (10.0, ly + lh + 12.0, w - 20.0);
    hits.seek = Some((sx, sy, sw, 18.0));
    if cx.base() {
        fill_rect(cx, sx, sy + 6.0, sw, 6.0, c(0xFF1A1A26));
        stroke_rect(cx, sx, sy + 6.0, sw, 6.0, ca(0xFFFFFFFF, 0x88), 1.0);
        let dur = txt(cx, &if s.dur_ms > 0 { mmss(s.dur_ms) } else { "--:--".into() }, 11.0, Weight::Mono, 0.0);
        put(cx, &dur, w - 10.0 - dur.width, ly + lh - dur.height - 4.0, c(GOLD));
    }
    if cx.top() {
        let tx = sx + sw * s.frac();
        rect(cx.pix, tx - 12.0, sy, 24.0, 18.0, &shader_paint(vgrad(sy, sy + 18.0, &[(0.0, 0xFFF0E09A), (1.0, 0xFFA89448)])), cx.t);
        stroke_rect(cx, tx - 12.0, sy, 24.0, 18.0, ca(0xFF000000, 0xAA), 1.0);
    }

    if split {
        hits.eq = Some(amp_eq(cx, w + 6.0, 0.0, full_w - w - 6.0, main_h));
    }
    let w = full_w;

    // Playlist window: the songs coming up.
    let top = main_h + 8.0;
    // The buttons are on the bottom player bar now, so the list goes down to the bottom.
    let lh2 = (h - top - 4.0).max(60.0);
    if lh2 < 70.0 {
        return hits;
    }
    let (nx, ny, nw, nh) = (8.0, top + 22.0, w - 16.0, lh2 - 30.0);
    let rows = (nh / 18.0) as usize;
    let first = s.scroll.min(s.queue.len().saturating_sub(1));
    hits.list = Some(ListHit { x: nx, y: ny, w: nw, h: nh, row_y: ny + 2.0, row_h: 18.0, rows, first, skip: 0 });
    if !cx.base() {
        return hits;
    }
    amp_window(cx, 0.0, top, w, lh2, "PLAYLIST");
    fill_rect(cx, nx, ny, nw, nh, c(0xFF000000));
    clipped(cx, nx, ny, nw, nh, |cx| {
        for (i, (artist, title)) in s.queue.iter().skip(first).take(rows).enumerate() {
            let at = first + i;
            if at == 0 {
                fill_rect(cx, nx, ny + 2.0 + i as f32 * 18.0, nw, 18.0, c(0xFF0000C6));
            }
            let line_s = format!("{}. {} - {}", s.queue_start + at + 1, artist, title);
            let t = txt(cx, &line_s, 13.0, Weight::Mono, nw - 12.0);
            put(cx, &t, nx + 6.0, ny + 4.0 + i as f32 * 18.0, c(if at == 0 { 0xFFFFFFFF } else { GREEN }));
        }
    });
    // A small scroll bar when there are more songs than rows.
    let total = s.queue.len();
    if total > rows && rows > 0 {
        let th = (nh * rows as f32 / total as f32).max(14.0);
        let ty = ny + (nh - th) * first as f32 / (total - rows).max(1) as f32;
        fill_rect(cx, nx + nw - 4.0, ty.min(ny + nh - th), 3.0, th, c(DIM));
    }
    hits
}

// ---- Click Wheel ------------------------------------------------------------------------------

pub fn wheel(cx: &mut Ctx, w: f32, h: f32, s: &Song) -> Hits {
    let bh = (h - 30.0).min(w * 0.9);
    let bw = (w - 40.0).min(bh * 1.55);
    let (bx, by) = ((w - bw) / 2.0, (h - bh) / 2.0);
    fill_round(cx, bx, by, bw, bh, 28.0, &shader_paint(vgrad(by, by + bh, &[(0.0, 0xFFF2F2F4), (1.0, 0xFFC9CACF)])));
    stroke_round(cx, bx, by, bw, bh, 28.0, c(0xFF8E8F96), 1.5);
    // Screen on the left.
    let (sx, sy, sw, sh) = (bx + 22.0, by + 22.0, bw * 0.52, bh - 44.0);
    fill_round(cx, sx - 4.0, sy - 4.0, sw + 8.0, sh + 8.0, 8.0, &solid(c(0xFF1C1D21)));
    fill_round(cx, sx, sy, sw, sh, 4.0, &shader_paint(vgrad(sy, sy + sh, &[(0.0, 0xFFEEF2F7), (1.0, 0xFFC9D4E0)])));
    // Header bar.
    rect(cx.pix, sx, sy, sw, 22.0, &shader_paint(vgrad(sy, sy + 22.0, &[(0.0, 0xFFFAFAFC), (1.0, 0xFFB8C2CE)])), cx.t);
    let hd = txt(cx, "Now Playing", 12.0, Weight::Semi, 0.0);
    put(cx, &hd, sx + (sw - hd.width) / 2.0, sy + 5.0, c(0xFF202026));
    play_glyph(cx, sx + 8.0, sy + 11.0, 9.0, s.is_playing, c(0xFF2060B0));
    fill_rect(cx, sw + sx - 30.0, sy + 6.0, 20.0, 10.0, c(0xFF4CC24C));
    stroke_rect(cx, sw + sx - 30.0, sy + 6.0, 20.0, 10.0, c(0xFF303030), 1.0);
    // Cover and text.
    let cs = (sh * 0.5).min(sw * 0.42);
    let (cx0, cy0) = (sx + 14.0, sy + 34.0);
    draw_cover(cx, cx0, cy0, cs, cs, 3.0);
    let tx = cx0 + cs + 12.0;
    let tw = sx + sw - tx - 10.0;
    let t = txt(cx, s.title, 15.0, Weight::Bold, tw);
    put(cx, &t, tx, cy0 + 6.0, c(0xFF101014));
    let a = txt(cx, s.artist, 13.0, Weight::Normal, tw);
    put(cx, &a, tx, cy0 + 28.0, c(0xFF40444C));
    if s.count > 0 {
        let n = txt(cx, &format!("{} of {}", s.index + 1, s.count), 12.0, Weight::Normal, 0.0);
        put(cx, &n, tx, cy0 + 48.0, c(0xFF606670));
    }
    if s.liked {
        heart(cx, tx, cy0 + cs - 18.0, 14.0, c(0xFFD03050));
    }
    // Progress.
    let (px, py, pw) = (sx + 14.0, sy + sh - 34.0, sw - 28.0);
    // The screen under the cover: the songs coming up, as a list.
    let ly = cy0 + cs + 14.0;
    let look = ListLook { card: Some(ca(0xFFFFFFFF, 120)), head: c(0xFF2060B0), title: c(0xFF15161A), artist: c(0xFF5A606A), line: ca(0xFF8A94A2, 90), row_h: 28.0, pad: 10.0 };
    let list = up_next(cx, sx + 8.0, ly, sw - 16.0, py - 12.0 - ly, s, &look);
    fill_round(cx, px, py, pw, 9.0, 4.0, &solid(c(0xFFFFFFFF)));
    stroke_round(cx, px, py, pw, 9.0, 4.0, c(0xFF707884), 1.0);
    if s.frac() > 0.0 {
        fill_round(cx, px, py, pw * s.frac(), 9.0, 4.0, &shader_paint(vgrad(py, py + 9.0, &[(0.0, 0xFF8CC4FF), (1.0, 0xFF2A6ED0)])));
    }
    let el = txt(cx, &mmss(s.pos_ms), 11.0, Weight::Normal, 0.0);
    put(cx, &el, px, py + 12.0, c(0xFF303036));
    let rem = txt(cx, &if s.dur_ms > 0 { format!("-{}", mmss(s.dur_ms - s.pos_ms)) } else { "--:--".into() }, 11.0, Weight::Normal, 0.0);
    put(cx, &rem, px + pw - rem.width, py + 12.0, c(0xFF303036));
    // The wheel on the right.
    let (ax, aw) = (sx + sw + 12.0, bx + bw - (sx + sw) - 12.0);
    let r = aw.min(bh) * 0.42;
    let (wx, wy) = (ax + aw / 2.0, by + bh / 2.0);
    if let Some(p) = circle(wx, wy, r) {
        fill(cx.pix, &p, &shader_paint(glow(wx, wy, r, &[(0.0, 0xFFFDFDFE), (1.0, 0xFFDADBE0)])), cx.t);
    }
    ring(cx, wx, wy, r, c(0xFFA6A8B0), 1.5);
    if let Some(p) = circle(wx, wy, r * 0.36) {
        fill(cx.pix, &p, &shader_paint(vgrad(wy - r * 0.36, wy + r * 0.36, &[(0.0, 0xFFE4E5EA), (1.0, 0xFFFAFAFC)])), cx.t);
    }
    ring(cx, wx, wy, r * 0.36, c(0xFFA6A8B0), 1.0);
    let lab = c(0xFF9A9CA6);
    let menu = txt(cx, "MENU", r * 0.13, Weight::Bold, 0.0);
    put(cx, &menu, wx - menu.width / 2.0, wy - r * 0.7 - menu.height / 2.0, lab);
    skip_glyph(cx, wx - r * 0.7, wy, r * 0.11, -1.0, lab);
    skip_glyph(cx, wx + r * 0.7, wy, r * 0.11, 1.0, lab);
    let g = r * 0.09;
    play_glyph(cx, wx - g * 1.2, wy + r * 0.7, g, true, lab);
    play_glyph(cx, wx + g * 0.15, wy + r * 0.7, g, false, lab);
    Hits { seek: None, wheel: Some((wx, wy, r)), list, ..Default::default() }
}

// ---- Turntable --------------------------------------------------------------------------------

// The tone arm, in record radii from the record's centre: where it turns and how long it is.
const ARM_PIVOT: (f32, f32) = (1.28, -0.82);
const ARM_LEN: f32 = 1.32;
/// The arm's angle (degrees past straight down) when it rests off the record.
pub const VINYL_ARM_REST: f32 = 8.0;
/// Where the needle starts (the outer groove) and stops (just outside the cover, which is 0.38 r).
pub const VINYL_OUTER: f32 = 0.96;
pub const VINYL_LABEL_EDGE: f32 = 0.41;

/// The arm angle that puts the needle `dist` record radii from the record's centre.
pub fn vinyl_arm_angle(dist: f32) -> f32 {
    // |pivot + len·u − centre| = dist  →  D·u = (dist² − |D|² − len²) / (2·len), with D = pivot.
    let (dx, dy) = ARM_PIVOT;
    let dl = (dx * dx + dy * dy).sqrt();
    let k = (dist * dist - dl * dl - ARM_LEN * ARM_LEN) / (2.0 * ARM_LEN);
    let off = (k / dl).clamp(-1.0, 1.0).acos().to_degrees();
    let phi = dy.atan2(dx).to_degrees();
    // u is at (90 + angle) degrees; take the answer that swings in from the resting side.
    [phi + off, phi - off, phi + off + 360.0, phi - off + 360.0]
        .into_iter()
        .map(|a| a - 90.0)
        .min_by(|a, b| (a - 30.0).abs().total_cmp(&(b - 30.0).abs()))
        .unwrap_or(VINYL_ARM_REST)
}

pub fn vinyl(cx: &mut Ctx, w: f32, h: f32, s: &Song, spin: f32, arm: f32) -> Hits {
    let mut list: Option<ListHit> = None;
    let (x0, y0, pw, ph) = (16.0, 16.0, w - 32.0, h - 32.0);
    let r = (ph * 0.4).min(pw * 0.24);
    let (px, py) = (x0 + r + 30.0, y0 + ph * 0.46);
    if cx.base() {
    fill_round(cx, x0, y0, pw, ph, 18.0, &shader_paint(lgrad(x0, y0, x0 + pw, y0 + ph, &[(0.0, 0xFF5A3A22), (0.5, 0xFF3A2415), (1.0, 0xFF4A2E1B)])));
    stroke_round(cx, x0, y0, pw, ph, 18.0, c(0xFF22140C), 2.0);
    let mut rnd = Rng::new(4);
    for _ in 0..26 {
        let y = y0 + rnd.next() * ph;
        let wd = 1.0 + rnd.next() * 2.0;
        let dy = rnd.next() * 8.0 - 4.0;
        line(cx.pix, x0 + 10.0, y, x0 + pw - 10.0, y + dy, wd, ca(0xFF000000, 22), false, cx.t);
    }
    // Platter and record.
    dot(cx.pix, px, py, r + 8.0, c(0xFF9A9CA2), cx.t);
    dot(cx.pix, px, py, r, c(0xFF0E0E10), cx.t);
    let mut g = 0.42;
    while g < 0.98 {
        ring(cx, px, py, r * g, ca(0xFFFFFFFF, 28), 0.8);
        g += 0.035;
    }
    }
    // The cover as the label, turning.
    let lr = r * 0.38;
    if !cx.top() {
    } else if let Some(path) = circle(px, py, lr) {
        let spun = cx.t.pre_concat(Transform::from_rotate_at(spin, px, py));
        fill(cx.pix, &path, &solid(c(cx.pal.surface)), spun);
        if let Some(img) = cx.cover {
            let k = (lr * 2.0 / img.width() as f32).max(lr * 2.0 / img.height() as f32);
            let (cw, ch) = (img.width() as f32 * k, img.height() as f32 * k);
            let pt = Transform::from_translate(px - cw / 2.0, py - ch / 2.0).pre_scale(k, k);
            let paint = Paint { shader: Pattern::new(img.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, pt), anti_alias: true, ..Default::default() };
            fill(cx.pix, &path, &paint, spun);
        } else {
            let m = c(cx.pal.muted);
            let saved = cx.t;
            cx.t = spun;
            note(cx, px, py, lr * 0.6, m);
            cx.t = saved;
        }
    }
    // Shine that stays put while the record turns (kept with the still parts, under the label).
    if !cx.base() {
    } else if let Some(p) = circle(px, py, r) {
        fill(cx.pix, &p, &shader_paint(glow(px - r * 0.4, py - r * 0.4, r, &[(0.0, 0x28FFFFFF), (1.0, 0x00FFFFFF)])), cx.t);
    }
    if cx.top() {
        dot(cx.pix, px, py, r * 0.03, c(0xFFD0D0D6), cx.t);
    }
    // Tonearm at the angle skins.rs eased it to (see vinyl_arm_angle).
    let (vx, vy) = (px + r * ARM_PIVOT.0, py + r * ARM_PIVOT.1);
    let ang = arm;
    let len = r * ARM_LEN;
    let a = (90.0 + ang).to_radians();
    let (tx, ty) = (vx + a.cos() * len, vy + a.sin() * len);
    if cx.top() {
        dot(cx.pix, vx, vy, r * 0.12, c(0xFF7A7C84), cx.t);
        ring(cx, vx, vy, r * 0.12, c(0xFF303034), 1.5);
        line(cx.pix, vx, vy, tx, ty, r * 0.035, c(0xFFC8CAD0), true, cx.t);
    }
    let head = cx.t.pre_concat(Transform::from_rotate_at(ang, tx, ty));
    if cx.top() {
    rect(cx.pix, tx - r * 0.05, ty - r * 0.02, r * 0.1, r * 0.13, &solid(c(0xFF2A2A2E)), head);
    }
    // Song text on the right.
    let tx = vx + r * 0.3;
    let tw = x0 + pw - tx - 24.0;
    if tw > 80.0 {
        let p = cx.pal;
        if cx.base() {
            let t = txt(cx, s.title, 24.0, Weight::Bold, tw);
            put(cx, &t, tx, y0 + 74.0, c(p.text));
            let a = txt(cx, s.artist, 16.0, Weight::Normal, tw);
            put(cx, &a, tx, y0 + 106.0, c(p.muted));
        }
        if cx.top() {
        let tm = format!("{} / {}", mmss(s.pos_ms), if s.dur_ms > 0 { mmss(s.dur_ms) } else { "--:--".into() });
        let tt = txt(cx, &tm, 13.0, Weight::Mono, 0.0);
        put(cx, &tt, tx, y0 + 134.0, c(p.muted));
        }
        // The empty wood under the name: the songs coming up (above the buttons).
        if cx.base() {
            let (ly, lw) = (y0 + 172.0, tw + 8.0);
            let lh = (h - 16.0 - 22.0 - 18.0) - ly;
            let look = ListLook { card: Some(ca(0xFF000000, 70)), head: c(0xFFE0B27A), title: c(0xFFF3E6D6), artist: c(0xFFB89E86), line: ca(0xFFFFFFFF, 22), row_h: 30.0, pad: 14.0 };
            list = up_next(cx, tx - 14.0, ly, lw, lh, s, &look);
        }
    }
    Hits { list, ..Default::default() }
}

// ---- Cherry Blossom ---------------------------------------------------------------------------

pub fn cherry(cx: &mut Ctx, w: f32, h: f32, s: &Song, t_anim: f64) -> Hits {
    let mut list: Option<ListHit> = None;
    let m = w.min(h);
    let cs = (h * 0.36).min(w * 0.4);
    let (cx0, cy0) = ((w - cs) / 2.0, h * 0.14);
    let p = cx.pal;
    if cx.base() {
    rect(cx.pix, 0.0, 0.0, w, h, &shader_paint(vgrad(0.0, h, &[(0.0, 0xFF2A1B3E), (0.55, 0xFF5C2E5A), (1.0, 0xFFC25E78)])), cx.t);
    let m = w.min(h);
    let bark = c(0xFF2A161C);
    stroke_quad(cx, [(-10.0, h * 0.12), (w * 0.2, h * 0.05), (w * 0.36, h * 0.2)], bark, m * 0.025);
    stroke_quad(cx, [(w * 0.16, h * 0.1), (w * 0.22, h * 0.24), (w * 0.18, h * 0.34)], bark, m * 0.01);
    stroke_quad(cx, [(w + 10.0, h * 0.3), (w * 0.82, h * 0.2), (w * 0.68, h * 0.08)], bark, m * 0.025);
    stroke_quad(cx, [(w * 0.86, h * 0.25), (w * 0.8, h * 0.4), (w * 0.84, h * 0.5)], bark, m * 0.01);
    let mut r = Rng::new(9);
    let mut blossoms = |cx: &mut Ctx, bx: f32, by: f32, spread: f32, n: usize| {
        for _ in 0..n {
            let x = bx + (r.next() - 0.5) * spread;
            let y = by + (r.next() - 0.5) * spread * 0.6;
            let sz = m * (0.012 + r.next() * 0.014);
            let col = if r.next() < 0.33 { 0xFFFFD6E6 } else { 0xFFFF9EC4 };
            for k in 0..5 {
                let a = (k as f32 * 72.0).to_radians();
                dot(cx.pix, x + a.cos() * sz * 0.6, y + a.sin() * sz * 0.6, sz * 0.55, ca(col, 230), cx.t);
            }
            dot(cx.pix, x, y, sz * 0.22, c(0xFFFFE89A), cx.t);
        }
    };
    blossoms(cx, w * 0.2, h * 0.11, m * 0.4, 16);
    blossoms(cx, w * 0.33, h * 0.2, m * 0.2, 8);
    blossoms(cx, w * 0.78, h * 0.18, m * 0.4, 16);
    blossoms(cx, w * 0.85, h * 0.45, m * 0.2, 7);
    // Cover with a pink frame, title and seek.
    fill_round(cx, cx0 - 5.0, cy0 - 5.0, cs + 10.0, cs + 10.0, 20.0, &solid(ca(0xFFFF9EC4, 217)));
    draw_cover(cx, cx0, cy0, cs, cs, 16.0);
    let t = txt(cx, s.title, 22.0, Weight::Bold, w - 80.0);
    put(cx, &t, (w - t.width) / 2.0, cy0 + cs + 20.0, c(p.text));
    let a = txt(cx, s.artist, 15.0, Weight::Normal, w - 80.0);
    put(cx, &a, (w - a.width) / 2.0, cy0 + cs + 50.0, c(p.muted));
    }
    let (sx, sy, sw) = (w * 0.15, cy0 + cs + 78.0, w * 0.7);
    if cx.base() {
        fill_round(cx, sx, sy + 6.0, sw, 4.0, 2.0, &solid(ca(0xFFFFFFFF, 70)));
        // Between the time bar and the buttons: the songs coming up.
        let ly = sy + 38.0;
        let lh = (h - 18.0 - 14.0) - ly;
        let look = ListLook { card: Some(ca(0xFF2A1B3E, 120)), head: c(0xFFFFD6E6), title: c(0xFFFFF4F8), artist: ca(0xFFFFE0EC, 190), line: ca(0xFFFFFFFF, 30), row_h: 26.0, pad: 12.0 };
        list = up_next(cx, sx, ly, sw, lh, s, &look);
    }
    if !cx.top() {
        return Hits { seek: Some((sx, sy, sw, 16.0)), wheel: None, list, ..Default::default() };
    }
    if s.frac() > 0.0 {
        fill_round(cx, sx, sy + 6.0, sw * s.frac(), 4.0, 2.0, &solid(c(p.accent)));
    }
    dot(cx.pix, sx + sw * s.frac(), sy + 8.0, 7.0, c(0xFFFFD6E6), cx.t);
    let el = txt(cx, &mmss(s.pos_ms), 11.0, Weight::Normal, 0.0);
    put(cx, &el, sx, sy + 20.0, c(p.muted));
    let d = txt(cx, &if s.dur_ms > 0 { mmss(s.dur_ms) } else { "--:--".into() }, 11.0, Weight::Normal, 0.0);
    put(cx, &d, sx + sw - d.width, sy + 20.0, c(p.muted));
    // Falling petals (still while paused).
    let mut pr = Rng::new(21);
    let t = t_anim as f32;
    for i in 0..26 {
        let x0 = pr.next();
        let speed = 0.05 + pr.next() * 0.07;
        let off = pr.next();
        let sway = 0.6 + pr.next();
        let spin_v = 40.0 + pr.next() * 120.0;
        let fall = ((t * speed + off) % 1.0) * 1.15 - 0.08;
        let x = x0 * w + (t * sway + i as f32).sin() * w * 0.05;
        let y = fall * h;
        let col = if i % 3 == 0 { 0xFFFFD6E6 } else { 0xFFFF9EC4 };
        oval(cx, x, y, m * 0.015, m * 0.009, t * spin_v + i as f32 * 37.0, ca(col, 217));
    }
    Hits { seek: Some((sx, sy, sw, 16.0)), wheel: None, list, ..Default::default() }
}


// ---- Up next ----------------------------------------------------------------------------------

/// How an "Up next" list looks in a skin.
pub(super) struct ListLook {
    /// Card behind the list (None = no card).
    pub card: Option<tiny_skia::Color>,
    pub head: tiny_skia::Color,
    pub title: tiny_skia::Color,
    pub artist: tiny_skia::Color,
    pub line: tiny_skia::Color,
    pub row_h: f32,
    pub pad: f32,
}

/// The songs after the current one, in the box x, y, w, h (fills what fits; nothing if the box
/// is too small or nothing comes next). The song number is shown when known.
pub(super) fn up_next(cx: &mut Ctx, x: f32, y: f32, w: f32, h: f32, s: &Song, look: &ListLook) -> Option<ListHit> {
    let rows_fit = ((h - look.pad * 2.0 - 26.0) / look.row_h).floor() as usize;
    let after = s.queue.len().saturating_sub(1);
    let first = 1 + s.scroll.min(after.saturating_sub(1));
    let next: Vec<&(String, String)> = s.queue.iter().skip(first).take(rows_fit).collect();
    if w < 160.0 || rows_fit < 2 || next.is_empty() {
        return None;
    }
    // The card as tall as its rows (always the full height when the list scrolls).
    let shown = if after > rows_fit { rows_fit } else { next.len() };
    let used_h = look.pad * 2.0 + 26.0 + shown as f32 * look.row_h;
    let (ix, iw) = (x + look.pad, w - look.pad * 2.0);
    let row_y = y + look.pad + 26.0;
    let hit = ListHit { x, y, w, h: used_h, row_y, row_h: look.row_h, rows: rows_fit, first, skip: 1 };
    // Drawn with the still parts (it changes only when the song or the scroll changes).
    if !cx.base() {
        return Some(hit);
    }
    if let Some(card) = look.card {
        fill_round(cx, x, y, w, used_h, 10.0, &solid(card));
    }
    let head = txt(cx, if after > rows_fit { "UP NEXT  (scroll for more)" } else { "UP NEXT" }, 11.0, Weight::Bold, 0.0);
    put(cx, &head, ix, y + look.pad, look.head);
    if after > rows_fit {
        let th = ((shown as f32 * look.row_h) * rows_fit as f32 / after as f32).max(12.0);
        let span = shown as f32 * look.row_h - th;
        let ty = row_y + span * (first - 1) as f32 / (after - rows_fit).max(1) as f32;
        fill_rect(cx, x + w - 5.0, ty.min(row_y + span), 3.0, th, look.line);
    }
    clipped(cx, x, y, w, used_h, |cx| {
        for (i, (artist, title)) in next.iter().enumerate() {
            let ry = row_y + i as f32 * look.row_h;
            if i > 0 {
                fill_rect(cx, ix, ry - 0.5, iw, 1.0, look.line);
            }
            let num = txt(cx, &format!("{}", s.queue_start + first + i + 1), 12.0, Weight::Mono, 0.0);
            let nw = 26.0;
            put(cx, &num, ix, ry + (look.row_h - num.height) / 2.0, look.artist);
            // Title, then the artist after it in the softer colour.
            let t = txt(cx, title, 13.5, Weight::Semi, iw - nw);
            put(cx, &t, ix + nw, ry + (look.row_h - t.height) / 2.0, look.title);
            let left = iw - nw - t.width - 10.0;
            if left > 40.0 && !artist.is_empty() {
                let a = txt(cx, artist, 12.5, Weight::Normal, left);
                put(cx, &a, ix + nw + t.width + 10.0, ry + (look.row_h - a.height) / 2.0 + 0.5, look.artist);
            }
        }
    });
    Some(hit)
}

// ---- Redeemed skins ---------------------------------------------------------------------------

/// How a redeemed skin looks: its picture, the cover's border colour and its moving effect.
pub struct ExtraLook<'a> {
    pub image: Option<&'a Pixmap>,
    pub border: u32,
    pub effect: &'a str,
    pub colors: &'a [u32],
}

pub fn extra(cx: &mut Ctx, w: f32, h: f32, s: &Song, x: &ExtraLook, t_anim: f64) -> Hits {
    let mut list: Option<ListHit> = None;
    let p = cx.pal;
    if cx.base() {
    if let Some(frame) = round_rect(0.0, 0.0, w, h, 20.0) {
        fill(cx.pix, &frame, &solid(c(p.surface)), cx.t);
        if let Some(img) = x.image {
            let k = (w / img.width() as f32).max(h / img.height() as f32);
            let (iw, ih) = (img.width() as f32 * k, img.height() as f32 * k);
            let pt = Transform::from_translate((w - iw) / 2.0, (h - ih) / 2.0).pre_scale(k, k);
            let paint = Paint { shader: Pattern::new(img.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, pt), anti_alias: true, ..Default::default() };
            fill(cx.pix, &frame, &paint, cx.t);
        }
    }
    let a = (w * 0.5).min(h * 0.42);
    let (cx0, cy0) = ((w - a) / 2.0, h * 0.12);
    draw_cover(cx, cx0, cy0, a, a, 18.0);
    stroke_round(cx, cx0, cy0, a, a, 18.0, c(x.border), 4.0);
    fill_rect(cx, 0.0, cy0 + a + 8.0, w, 66.0, ca(p.bg, 140));
    let tt = txt(cx, s.title, 22.0, Weight::Bold, w - 80.0);
    put(cx, &tt, (w - tt.width) / 2.0, cy0 + a + 18.0, c(p.text));
    let at = txt(cx, s.artist, 15.0, Weight::Normal, w - 80.0);
    put(cx, &at, (w - at.width) / 2.0, cy0 + a + 48.0, c(p.muted));
    // Under the name, above the buttons: the songs coming up.
    let ly = cy0 + a + 86.0;
    let lh = (h - 18.0 - 14.0) - ly;
    let look = ListLook { card: Some(ca(p.bg, 170)), head: c(p.accent), title: c(p.text), artist: c(p.muted), line: ca(p.text, 30), row_h: 26.0, pad: 12.0 };
    list = up_next(cx, w * 0.15, ly, w * 0.7, lh, s, &look);
    }
    if !cx.top() {
        return Hits { list, ..Default::default() };
    }
    let m = w.min(h);
    let seed = x.effect.bytes().fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
    let mut r = Rng::new(seed);
    let count = if x.effect == "sparkles" { 18 } else { 24 };
    let t = t_anim as f32;
    if x.effect == "none" || x.colors.is_empty() {
        return Hits { list, ..Default::default() };
    }
    for i in 0..count {
        let x0 = r.next();
        let speed = 0.05 + r.next() * 0.07;
        let off = r.next();
        let sway = 0.6 + r.next();
        let spin = 40.0 + r.next() * 120.0;
        let col = x.colors[i % x.colors.len()];
        let fall = ((t * speed + off) % 1.0) * 1.15 - 0.08;
        let px = x0 * w + (t * sway + i as f32).sin() * w * 0.05;
        match x.effect {
            "snow" => {
                let rr = m * (0.006 + r.next() * 0.008);
                dot(cx.pix, px, fall * h, rr, ca(col, 217), cx.t);
            }
            "bubbles" => {
                let rr = m * (0.01 + r.next() * 0.015);
                ring(cx, px, (1.0 - fall) * h, rr, ca(col, 178), m * 0.004);
            }
            "sparkles" => {
                let (sx, sy) = (x0 * w, r.next() * h);
                let al = (t * (2.0 + sway) + i as f32 * 1.7).sin() * 0.5 + 0.5;
                let sz = m * (0.01 + 0.012 * al);
                let colr = ca(col, (al * 255.0) as u8);
                line(cx.pix, sx - sz, sy, sx + sz, sy, m * 0.004, colr, true, cx.t);
                line(cx.pix, sx, sy - sz, sx, sy + sz, m * 0.004, colr, true, cx.t);
            }
            _ => oval(cx, px, fall * h, m * 0.015, m * 0.009, t * spin + i as f32 * 37.0, ca(col, 217)),
        }
    }
    Hits { list, ..Default::default() }
}
