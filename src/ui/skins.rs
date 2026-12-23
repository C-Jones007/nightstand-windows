//! The skins on the Playing page: picks the skin, draws it (skindraw) about 30 times a second
//! while something moves, loads the cover for it, and handles clicks, drags and the wheel.

use super::ampdraw::{self as ad, BARS};
use super::clockdraw::Fonts;
use super::look::{self, Palette, SKINS};
use super::skindraw::{self as sd, Ctx, Hits, Song};
use crate::audio::levels;
use crate::audio::player::player;
use crate::core::engine::engine;
use crate::{AppWindow, SkinState};
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedString, VecModel, SharedPixelBuffer, Timer, TimerMode, Weak};
use std::cell::RefCell;
use std::sync::Arc;
use super::worker::Job;
use std::time::{Duration, Instant};
use tiny_skia::{Pixmap, Transform};

#[derive(Default)]
struct St {
    fonts: Option<Arc<Fonts>>,
    /// The still parts of the skin, drawn once (see skindraw::BASE), and what they show.
    base: Option<(String, Pixmap, Option<sd::ListHit>)>,
    /// How many rows the skin's song list is scrolled down (back to the top when the song changes).
    scroll: usize,
    /// The picture being drawn on a drawing thread.
    job: Job<Option<Drawn>>,
    cover_job: Job<(String, Option<Pixmap>)>,
    fonts_tried: bool,
    /// Logical sizes of the drawing: on the Playing page, and with the full-screen clock.
    sizes: [(f32, f32); 2],
    /// The last picture was for the full-screen clock.
    big: bool,
    /// What the Winamp's clock shows.
    clock_key: String,
    t: f64,
    last: Option<Instant>,
    levels: [f32; BARS],
    peaks: [f32; BARS],
    /// Winamp: the picture of the sound (0 bars, 1 line, 2 off), time left instead of played,
    /// a short message in place of the title, and holding the list's scroll bar.
    vis: u8,
    left: bool,
    msg: Option<(String, Instant)>,
    bar_drag: bool,
    spin: f32,
    /// The tone arm angle (degrees), its speed, and the platter speed (degrees a second).
    arm: f32,
    arm_vel: f32,
    spin_speed: f32,
    /// The turntable is still moving (keep drawing).
    moving: bool,
    cover_url: Option<String>,
    cover: Option<Arc<Pixmap>>,
    cover_checked: Option<Instant>,
    queue: Vec<(String, String)>,
    queue_ids: Vec<String>,
    queue_key: (i32, i32),
    hits: Hits,
    drag: Option<f32>,
    /// The Winamp equalizer band being dragged (PRE = the preamp).
    eq_drag: Option<usize>,
    /// Keep drawing until then (things settling after a pause).
    settle_until: Option<Instant>,
    key: String,
    /// The redeemed skin's look (id, picture, border, effect, colours).
    extra: Option<Extra>,
}

/// A picture drawn on a drawing thread, ready to show.
struct Drawn {
    big: bool,
    buf: SharedPixelBuffer<Rgba8Pixel>,
    hits: Hits,
    base: Option<(String, Pixmap, Option<sd::ListHit>)>,
    secs: f64,
}

struct Extra {
    id: String,
    image: Option<Arc<Pixmap>>,
    image_wanted: bool,
    border: u32,
    effect: String,
    colors: Vec<u32>,
    pal: Palette,
}

/// A redeemed skin's picture fetched from the web (id, bytes).
static WEB_IMAGE: std::sync::Mutex<Option<(String, Vec<u8>)>> = std::sync::Mutex::new(None);

fn make_extra(id: &str) -> Option<Extra> {
    use crate::core::extras::{extras, hex_color, image_bytes};
    let item = extras().skin(id)?;
    let pal = look::extra_palette(&item);
    let skin = item.json.get("skin");
    let get = |k: &str| skin.and_then(|s| s.get(k));
    let src = get("image").and_then(|v| v.as_str()).map(str::to_string);
    let mut image = None;
    let mut wanted = false;
    if let Some(src) = src {
        if src.starts_with("http") {
            wanted = true;
            let id = id.to_string();
            std::thread::spawn(move || {
                if let Some(b) = image_bytes(&engine().http, Some(&src)) {
                    *WEB_IMAGE.lock().unwrap() = Some((id, b));
                }
            });
        } else {
            image = image_bytes(&engine().http, Some(&src)).and_then(|b| decode_pixmap(&b, 1600)).map(Arc::new);
        }
    }
    let colors: Vec<u32> = get("effectColors").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|c| hex_color(Some(c))).collect()).unwrap_or_default();
    Some(Extra {
        id: id.to_string(),
        image,
        image_wanted: wanted,
        border: hex_color(get("coverBorder")).unwrap_or(pal.accent),
        effect: get("effect").and_then(|v| v.as_str()).unwrap_or("none").to_string(),
        colors: if colors.is_empty() { vec![pal.accent] } else { colors },
        pal,
    })
}

thread_local! {
    static PERF: RefCell<(u32, f64)> = const { RefCell::new((0, 0.0)) };
    static ST: RefCell<St> = RefCell::new(St { arm: f32::NAN, ..Default::default() });
    static TIMER: Timer = Timer::default();
}

fn kind() -> String {
    let s = engine().skin.get();
    if let Some(id) = s.strip_prefix("x:") {
        let have = crate::core::extras::extras().items.with(|l| l.iter().any(|x| x.kind == "skin" && x.id == id));
        return if have { s } else { String::new() };
    }
    if SKINS.iter().any(|k| k.id == s && k.id != "NONE") {
        s
    } else {
        String::new()
    }
}

fn palette(kind: &str) -> Palette {
    if let Some(x) = kind.strip_prefix("x:").and_then(|id| crate::core::extras::extras().skin(id)) {
        return look::extra_palette(&x);
    }
    SKINS.iter().find(|k| k.id == kind).and_then(|k| k.palette).unwrap_or_else(|| look::named(&engine().theme.get()))
}

/// The preamp's slider, as a band number.
const PRE: usize = 10;

/// Shows a short message in the Winamp's display.
fn say(m: String) {
    ST.with(|s| s.borrow_mut().msg = Some((m, Instant::now() + Duration::from_millis(2000))));
}

fn set_band(b: usize, v: f32) {
    use crate::audio::eq;
    eq::change_live(|q| {
        if b == PRE {
            // The preamp set by hand works in the advanced view, without the automatic one.
            q.preamp_db = v;
            q.auto_preamp = false;
            q.advanced = true;
        } else {
            q.bands[b] = v;
            q.preset = "Custom".into();
        }
        q.on = true;
    });
    let name = if b == PRE { "PREAMP".to_string() } else { format!("{}HZ", eq::FREQ_LABELS[b].to_uppercase()) };
    say(format!("EQ: {name} {v:+.1} DB"));
}

/// Scrolls the song list to where the scroll bar is held.
fn drag_bar(bar: (f32, f32, f32, f32), rows: usize, y: f32) {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let max = s.queue.len().saturating_sub(rows) as f32;
        s.scroll = (((y - bar.1) / bar.3.max(1.0)).clamp(0.0, 1.0) * max).round() as usize;
    });
}

fn seek_frac(f: f32) {
    let d = player().now.with(|n| n.duration_ms);
    if d > 0 {
        player().seek_to((f.clamp(0.0, 1.0) as f64 * d as f64) as i64);
    }
}

fn frac() -> f32 {
    player().now.with(|n| if n.duration_ms > 0 { (n.position_ms as f32 / n.duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 })
}

pub fn wire(ui: &AppWindow) {
    let ss = ui.global::<SkinState>();
    ss.on_resized(|big, w, h| ST.with(|s| s.borrow_mut().sizes[big as usize] = (w, h)));
    ss.on_wheel(|dy, x, y| {
        // Over the song list: scroll it (3 rows a step).
        let list = ST.with(|s| s.borrow().hits.list);
        if let Some(l) = list.filter(|l| x >= l.x && x <= l.x + l.w && y >= l.y && y <= l.y + l.h) {
            ST.with(|s| {
                let mut s = s.borrow_mut();
                let max = s.queue.len().saturating_sub(l.skip + l.rows);
                s.scroll = if dy > 0.0 { s.scroll.saturating_sub(3) } else { (s.scroll + 3).min(max) };
            });
            wake();
            return;
        }
        let d = player().now.with(|n| n.duration_ms).max(1) as f32;
        seek_frac(frac() + if dy > 0.0 { 5000.0 } else { -5000.0 } / d);
        wake();
    });
    ss.on_stop(|| {
        std::thread::spawn(|| {
            player().pause();
            player().seek_to(0);
        });
    });
    let weak = ui.as_weak();
    ss.on_pointer(move |what, x, y| {
        let Some(ui) = weak.upgrade() else { return };
        pointer(&ui, what, x, y);
        wake();
    });
    // The Winamp's buttons and frames in the side bar and the bottom bar.
    ss.on_amp_part(|name, w, h, scale, value, on, down| {
        let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
        if pw == 0 || ph == 0 || pw > 8192 || ph > 8192 {
            return Image::default();
        }
        let Some(mut pix) = Pixmap::new(pw, ph) else { return Image::default() };
        ad::part(&mut pix, scale, &name, value, on, down);
        Image::from_rgba8_premultiplied(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(pix.data(), pw, ph))
    });
    let names: Vec<SharedString> = crate::audio::eq::PRESETS.iter().map(|p| p.0.into()).collect();
    ss.set_presets(ModelRc::new(VecModel::from(names)));
    let weak = ui.as_weak();
    ss.on_pick_preset(move |i| {
        let Some((name, bands)) = crate::audio::eq::PRESETS.get(i as usize) else { return };
        crate::audio::eq::change(|q| {
            q.preset = name.to_string();
            q.bands = *bands;
            q.on = true;
        });
        say(format!("EQUALIZER: {}", name.to_uppercase()));
        if let Some(ui) = weak.upgrade() {
            ui.global::<SkinState>().set_presets_open(false);
            super::equalizer::refresh(&ui, true);
        }
        wake();
    });
    show_kind(ui);
    let weak = ui.as_weak();
    engine().skin.on_change(move |_| {
        let w = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                show_kind(&ui);
            }
        });
    });
    engine().liked.on_change(|_| {
        let _ = slint::invoke_from_event_loop(wake);
    });
    let weak = ui.as_weak();
    TIMER.with(|t| t.start(TimerMode::Repeated, Duration::from_millis(33), move || tick(&weak)));
}

/// Draw again for a moment (after a click or a change).
fn wake() {
    ST.with(|s| s.borrow_mut().settle_until = Some(Instant::now() + Duration::from_millis(2200)));
}

fn show_kind(ui: &AppWindow) {
    let k = kind();
    let ss = ui.global::<SkinState>();
    let p = palette(&k);
    ss.set_surface(look::color(p.surface));
    ss.set_text(look::color(p.text));
    ss.set_accent(look::color(p.accent));
    ss.set_on_accent(look::color(p.on_accent));
    ss.set_scale(ui.window().scale_factor());
    ss.set_presets_open(false);
    ss.set_kind(if k.starts_with("x:") { "EXTRA".into() } else { k.clone().into() });
    ST.with(|s| s.borrow_mut().extra = None);
    ST.with(|s| s.borrow_mut().key.clear());
    wake();
}

fn pointer(ui: &AppWindow, what: i32, x: f32, y: f32) {
    let k = kind();
    let hits = ST.with(|s| s.borrow().hits);
    match what {
        0 => {
            // The Winamp equalizer: its buttons and band sliders.
            if let Some(e) = hits.eq {
                use crate::audio::eq;
                if sd::inside(e.on, x, y) {
                    eq::change(|q| q.on = !q.on);
                    say(format!("EQUALIZER: {}", if eq::get().on { "ON" } else { "OFF" }));
                    return;
                }
                if sd::inside(e.preset, x, y) {
                    if k == "AMP" {
                        // The Retro Amp: the next preset.
                        eq::change(|q| {
                            let at = eq::PRESETS.iter().position(|(n, _)| *n == q.preset).map(|i| (i + 1) % eq::PRESETS.len()).unwrap_or(0);
                            q.preset = eq::PRESETS[at].0.to_string();
                            q.bands = eq::PRESETS[at].1;
                            q.on = true;
                        });
                        return;
                    }
                    // Opens the list of presets under the button.
                    let ss = ui.global::<SkinState>();
                    let now = eq::get().preset;
                    ss.set_preset_at(eq::PRESETS.iter().position(|(n, _)| *n == now).map_or(-1, |i| i as i32));
                    ss.set_presets_x(e.preset.0 + e.preset.2);
                    ss.set_presets_y(e.preset.1 + e.preset.3);
                    ss.set_presets_open(true);
                    return;
                }
                if sd::inside(e.reset, x, y) {
                    eq::change(|q| {
                        q.preset = "Flat".into();
                        q.bands = [0.0; 10];
                        // Back to the automatic preamp too (0 dB when every band is flat).
                        if k == "WINAMP" {
                            q.auto_preamp = true;
                        }
                    });
                    say("EQUALIZER: FLAT".into());
                    return;
                }
                if let Some(b) = if sd::inside(e.pre, x, y) { Some(PRE) } else { e.band_at(x, y) } {
                    set_band(b, e.db_at(y));
                    ST.with(|s| s.borrow_mut().eq_drag = Some(b));
                    return;
                }
            }
            if let Some(i) = hits.keys.and_then(|k| k.iter().position(|r| sd::inside(*r, x, y))) {
                match i {
                    0 => ui.invoke_prev(),
                    1 => ui.invoke_play_pause(),
                    2 => ui.invoke_next(),
                    _ => ui.invoke_toggle_like(),
                }
                return;
            }
            if hits.time.is_some_and(|r| sd::inside(r, x, y)) {
                ST.with(|s| {
                    let mut s = s.borrow_mut();
                    s.left = !s.left;
                });
                return;
            }
            if hits.vis.is_some_and(|r| sd::inside(r, x, y)) {
                ST.with(|s| {
                    let mut s = s.borrow_mut();
                    s.vis = (s.vis + 1) % 3;
                });
                return;
            }
            if let (Some(b), Some(l)) = (hits.bar, hits.list) {
                if sd::inside((b.0, l.y, b.2, l.h), x, y) {
                    ST.with(|s| s.borrow_mut().bar_drag = true);
                    drag_bar(b, l.rows, y);
                    return;
                }
            }
            // A song in the list: play it now.
            if let Some(l) = hits.list {
                if x >= l.x && x <= l.x + l.w && y >= l.row_y && y < l.row_y + l.rows as f32 * l.row_h {
                    let at = l.first + ((y - l.row_y) / l.row_h) as usize;
                    let len = ST.with(|s| s.borrow().queue.len());
                    if at < len {
                        ST.with(|s| s.borrow_mut().scroll = 0);
                        ui.invoke_jump(at as i32);
                    }
                    return;
                }
            }
            if let Some((sx, sy, sw, sh)) = hits.seek {
                if x >= sx && x <= sx + sw && y >= sy && y <= sy + sh {
                    seek_frac((x - sx) / sw);
                    return;
                }
            }
            if let (Some((cx, cy, r)), "WHEEL") = (hits.wheel, k.as_str()) {
                let (dx, dy) = (x - cx, y - cy);
                let d = (dx * dx + dy * dy).sqrt();
                if d > r {
                    return;
                }
                if d < r * 0.36 {
                    ui.invoke_play_pause();
                    return;
                }
                // Turning the ring: hold and drag around to seek; a click on a label presses it.
                ST.with(|s| s.borrow_mut().drag = Some(dy.atan2(dx)));
                if dy.abs() > dx.abs() {
                    if dy < 0.0 {
                        ui.invoke_open_menu();
                    } else {
                        ui.invoke_play_pause();
                    }
                } else if dx < 0.0 {
                    ui.invoke_prev();
                } else {
                    ui.invoke_next();
                }
            }
        }
        1 => {
            if let (Some(e), Some(b)) = (hits.eq, ST.with(|s| s.borrow().eq_drag)) {
                set_band(b, e.db_at(y));
                return;
            }
            if let (true, Some(b), Some(l)) = (ST.with(|s| s.borrow().bar_drag), hits.bar, hits.list) {
                drag_bar(b, l.rows, y);
                return;
            }
            let Some((cx, cy, _)) = hits.wheel else { return };
            let Some(start) = ST.with(|s| s.borrow().drag) else { return };
            let a = (y - cy).atan2(x - cx);
            let mut d = a - start;
            if d > std::f32::consts::PI {
                d -= 2.0 * std::f32::consts::PI;
            }
            if d < -std::f32::consts::PI {
                d += 2.0 * std::f32::consts::PI;
            }
            if d.abs() > 0.15 {
                seek_frac(frac() + d / (2.0 * std::f32::consts::PI) * 0.25);
                ST.with(|s| s.borrow_mut().drag = Some(a));
            }
        }
        _ => {
            ST.with(|s| {
                let mut s = s.borrow_mut();
                s.drag = None;
                s.bar_drag = false;
            });
            // Done dragging an equalizer band: save it.
            if ST.with(|s| s.borrow_mut().eq_drag.take()).is_some() {
                // The same preset name as in Settings: a preset's own when the bands match it.
                crate::audio::eq::change(|q| q.preset = crate::audio::eq::PRESETS.iter().find(|p| p.1 == q.bands).map(|p| p.0.to_string()).unwrap_or_else(|| "Custom".into()));
            }
            // Settings shows the same equalizer.
            if hits.eq.is_some() {
                super::equalizer::refresh(ui, true);
            }
        }
    }
}

/// The cover as a pixmap (at most 600 px), if it is on disk.
fn load_cover(url: &str) -> Option<Pixmap> {
    let path = engine().store.cover_path(url);
    decode_pixmap(&std::fs::read(path).ok()?, 600)
}

/// A picture as a pixmap, at most max pixels on its longer side.
pub(super) fn decode_pixmap(bytes: &[u8], max: u32) -> Option<Pixmap> {
    let mut img = image::load_from_memory(bytes).ok()?;
    if img.width() > max || img.height() > max {
        img = img.thumbnail(max, max);
    }
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    let mut pix = Pixmap::new(w, h)?;
    for (d, s) in pix.pixels_mut().iter_mut().zip(rgba.pixels()) {
        let a = s[3] as u16;
        let m = |v: u8| ((v as u16 * a + 127) / 255) as u8;
        *d = tiny_skia::PremultipliedColorU8::from_rgba(m(s[0]), m(s[1]), m(s[2]), s[3]).unwrap_or(tiny_skia::PremultipliedColorU8::TRANSPARENT);
    }
    Some(pix)
}

/// What the Winamp's clock window shows now.
fn amp_clock() -> ad::Clock {
    use chrono::Timelike;
    let e = engine();
    let now = chrono::Local::now();
    let plain = e.clock_scene.get() == crate::core::season::AMP;
    let day24 = e.prefs.use_24h();
    ad::Clock {
        big: true,
        plain,
        drawn: plain && e.clock_face.get() == "AMP",
        hour: if day24 { now.hour() } else { now.hour12().1 },
        min: now.minute(),
        sec: now.second(),
        half: if day24 { "" } else if now.hour12().0 { "PM" } else { "AM" },
        weekday: now.format("%A").to_string().to_uppercase(),
        date: now.format("%-d %B %Y").to_string().to_uppercase(),
        col: super::clockdraw::ink_color(&e.clock_color.get()).unwrap_or(ad::GREEN),
    }
}

fn tick(weak: &Weak<AppWindow>) {
    let Some(ui) = weak.upgrade() else { return };
    let k = kind();
    ui.global::<SkinState>().set_scale(ui.window().scale_factor());
    // The Winamp is on the full-screen clock too (not under party mode's lights).
    let big = ui.get_big_on();
    let hidden = if big { k != "WINAMP" || ui.global::<crate::PartyState>().get_mode() != 0 } else { ui.get_page() != 0 };
    if k.is_empty() || hidden || !super::shell::window_shown() {
        ui.global::<SkinState>().set_presets_open(false);
        ST.with(|s| s.borrow_mut().last = None);
        return;
    }
    let n = player().now.get();
    let e = engine();
    let clock = if k == "WINAMP" && big { amp_clock() } else { ad::Clock::default() };
    ST.with(|s| {
        let mut s = s.borrow_mut();
        if s.big != big {
            s.big = big;
            s.hits = Hits::default();
            s.base = None;
            s.key.clear();
        }
        let size = s.sizes[big as usize];
        if big && size.0 > 0.0 && size.1 > 0.0 {
            let ss = ui.global::<SkinState>();
            let (x, y, w, h) = ad::clock_area(size.0, size.1, ui.window().scale_factor());
            ss.set_clock_x(x);
            ss.set_clock_y(y);
            ss.set_clock_w(w);
            ss.set_clock_h(h);
            ss.set_clock_plain(clock.plain);
            ss.set_clock_drawn(clock.drawn);
        }
        let now = Instant::now();
        let dt = s.last.map_or(0.0, |l| (now - l).as_secs_f64()).min(0.1);
        s.last = Some(now);
        let animated = k != "WHEEL" && !(k.starts_with("x:") && s.extra.as_ref().is_some_and(|x| x.effect == "none"));
        if n.is_playing || !animated {
            s.t += dt;
        }
        // Moving parts.
        if k == "AMP" {
            // The Retro Amp's 16 bars.
            let real = if n.is_playing { levels::read() } else { None };
            let t = s.t;
            for i in 0..levels::BANDS {
                let target = if let Some(r) = real {
                    r[i]
                } else if n.is_playing {
                    let fi = i as f64;
                    (((t * (3.1 + (i % 5) as f64 * 0.9) + fi * 1.3).sin() * 0.5 + 0.5) * (0.35 + 0.65 * ((t * 1.7 + fi * 0.6).sin() * 0.5 + 0.5)) * (1.0 - fi / (levels::BANDS as f64 * 1.8))) as f32
                } else {
                    0.0
                };
                s.levels[i] = if target > s.levels[i] { target } else { (s.levels[i] - 0.04).max(0.0) };
                s.peaks[i] = if s.levels[i] > s.peaks[i] { s.levels[i] } else { (s.peaks[i] - 0.012).max(0.0) };
            }
        }
        if k == "WINAMP" {
            let real = if n.is_playing { levels::read_bands::<BARS>() } else { None };
            let t = s.t;
            for i in 0..BARS {
                let target = if let Some(r) = real {
                    r[i]
                } else if n.is_playing {
                    let fi = i as f64;
                    (((t * (3.1 + (i % 5) as f64 * 0.9) + fi * 1.3).sin() * 0.5 + 0.5) * (0.35 + 0.65 * ((t * 1.7 + fi * 0.6).sin() * 0.5 + 0.5)) * (1.0 - fi / (BARS as f64 * 1.8))) as f32
                } else {
                    0.0
                };
                s.levels[i] = if target > s.levels[i] { target } else { (s.levels[i] - 0.07).max(0.0) };
                s.peaks[i] = if s.levels[i] > s.peaks[i] { s.levels[i] } else { (s.peaks[i] - 0.012).max(0.0) };
            }
        }
        if k == "VINYL" {
            // The platter speeds up and slows down smoothly.
            let want = if n.is_playing { 200.0 } else { 0.0 };
            s.spin_speed += (want - s.spin_speed) * (dt as f32 * 3.0).min(1.0);
            s.spin = (s.spin + s.spin_speed * dt as f32) % 360.0;
            // Like a real record: the needle starts at the outer groove and moves in with the
            // song, reaching the cover's edge at the end. Paused or stopped, the arm rests off the
            // record. A critically damped spring makes every move smooth (skips, seeks, pause).
            let target = if n.track.is_some() && n.play_when_ready {
                let f = if n.duration_ms > 0 { (n.position_ms as f32 / n.duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 };
                sd::vinyl_arm_angle(sd::VINYL_OUTER - (sd::VINYL_OUTER - sd::VINYL_LABEL_EDGE) * f)
            } else {
                sd::VINYL_ARM_REST
            };
            if s.arm.is_nan() {
                s.arm = sd::VINYL_ARM_REST;
            }
            let (om, dtf) = (4.0f32, dt as f32);
            let acc = om * om * (target - s.arm) - 2.0 * om * s.arm_vel;
            s.arm_vel += acc * dtf;
            s.arm += s.arm_vel * dtf;
            s.moving = s.arm_vel.abs() > 0.02 || (target - s.arm).abs() > 0.05 || s.spin_speed > 0.5;
        }
        // A redeemed skin's look.
        if let Some(id) = k.strip_prefix("x:") {
            if s.extra.as_ref().map_or(true, |x| x.id != id) {
                s.extra = make_extra(id);
                s.key.clear();
            }
            if let Some(x) = s.extra.as_mut() {
                if x.image_wanted && x.image.is_none() {
                    let got = WEB_IMAGE.lock().unwrap().take();
                    if let Some((wid, b)) = got {
                        if wid == x.id {
                            x.image = decode_pixmap(&b, 1600).map(Arc::new);
                            x.image_wanted = false;
                            s.key.clear();
                        }
                    }
                }
            }
        }
        // The cover.
        let url = n.track.as_ref().and_then(|t| t.art.clone()).filter(|u| !u.is_empty());
        if url != s.cover_url {
            s.cover_url = url.clone();
            s.cover = None;
            s.cover_checked = None;
            if let Some(u) = &url {
                let _ = super::cover(Some(u), || {}); // starts the download if it is not saved yet
            }
        }
        // The cover is read and decoded on a drawing thread (it can take a while).
        if let Some((u, pix)) = s.cover_job.take() {
            if Some(&u) == s.cover_url.as_ref() && pix.is_some() {
                s.cover = pix.map(Arc::new);
                s.key.clear();
            }
        }
        if s.cover.is_none() && !s.cover_job.busy() && s.cover_checked.map_or(true, |c| c.elapsed() > Duration::from_millis(700)) {
            s.cover_checked = Some(now);
            if let Some(u) = s.cover_url.clone() {
                s.cover_job.start(move || {
                    let pix = load_cover(&u);
                    (u, pix)
                });
            }
        }
        // The songs coming up, for the lists (only read when the place in the queue moves).
        if s.queue_key != (n.index, n.count) {
            s.queue_key = (n.index, n.count);
            s.scroll = 0;
            let q = player().queue();
            let start = player().index().max(0) as usize;
            s.queue_ids = q.iter().skip(start).take(80).map(|t| t.id()).collect();
            s.queue = q.iter().skip(start).take(80).map(|t| (t.artist.clone(), t.title.clone())).collect();
        }

        // A picture finished on a drawing thread: show it.
        if let Some(done) = s.job.take().flatten().filter(|d| d.big == big) {
            s.hits = done.hits;
            s.base = done.base;
            let img = Image::from_rgba8_premultiplied(done.buf);
            if big {
                ui.global::<SkinState>().set_big_picture(img);
            } else {
                ui.global::<SkinState>().set_picture(img);
            }
            PERF.with(|p| {
                let mut p = p.borrow_mut();
                p.0 += 1;
                p.1 += done.secs;
                if p.0 == 900 {
                    #[cfg(debug_assertions)]
                    crate::core::log::i("Skin", format!("{k}: {:.1} ms a frame (drawing thread)", p.1 / 900.0 * 1000.0));
                    *p = (0, 0.0);
                }
            });
        }
        // Draw only while something moves or changes.
        let (w, h) = size;
        let scale = ui.window().scale_factor();
        let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
        if pw == 0 || ph == 0 {
            return;
        }
        let liked = n.track.as_ref().is_some_and(|t| e.liked.with(|l| l.contains(&t.id())));
        let key = format!("{k}|{pw}x{ph}|{:?}|{}|{}|{}|{}|{}|{}", n.track.as_ref().map(|t| t.id()), n.position_ms / 1000, n.play_when_ready, n.is_playing, liked, n.index, s.scroll) + &format!("|eq{}|{}|{}|{}", crate::audio::eq::version(), s.vis, s.left, s.msg.as_ref().filter(|m| now < m.1).map_or("", |m| &m.0));
        let busy = (n.is_playing && animated) || (k == "VINYL" && s.moving) || s.settle_until.is_some_and(|u| now < u);
        // What is known about the listed songs (their lengths, this one's quality).
        let (lens, kbps) = if k == "WINAMP" {
            let mut lens: Vec<i64> = s.queue_ids.iter().map(|id| crate::audio::player::facts(id).map_or(0, |f| f.1)).collect();
            if let Some(l) = lens.first_mut().filter(|l| **l == 0) {
                *l = n.duration_ms.max(0);
            }
            (lens, n.track.as_ref().and_then(|t| crate::audio::player::facts(&t.id())).map_or(0, |f| f.0))
        } else {
            (vec![], 0)
        };
        let known = lens.iter().sum::<i64>();
        let key = format!("{key}|{big}|{}|{}|{known}|{kbps}", clock.plain, clock.drawn);
        let clock_key = if clock.drawn { format!("{}:{}:{}{}{:x}", clock.hour, clock.min, clock.sec, clock.half, clock.col) } else { String::new() };
        if !busy && key == s.key && clock_key == s.clock_key {
            return;
        }
        // Still drawing the last picture: try again next tick (the window never waits for it).
        if s.job.busy() {
            return;
        }
        if key != s.key && !n.is_playing {
            s.settle_until = Some(now + Duration::from_millis(3000));
        }
        s.key = key;
        s.clock_key = clock_key;
        if !s.fonts_tried {
            s.fonts_tried = true;
            s.fonts = Fonts::load().map(Arc::new);
        }
        let Some(fonts) = s.fonts.clone() else { return };
        let queue = s.queue.clone();
        let title = n.track.as_ref().map(|t| t.title.clone()).unwrap_or_else(|| if n.count > 0 { "Loading…".into() } else { "Press play to shuffle your library".into() });
        let artist = n.track.as_ref().map(|t| t.artist.clone()).unwrap_or_default();
        let (is_playing, play_when_ready, pos_ms, dur_ms, index, count) = (n.is_playing, n.play_when_ready, n.position_ms, n.duration_ms, n.index, n.count);
        let pal = s.extra.as_ref().filter(|_| k.starts_with("x:")).map(|x| x.pal).unwrap_or_else(|| palette(&k));
        let (levels, peaks, t, spin, arm) = (s.levels, s.peaks, s.t, s.spin, s.arm);
        let (vis, left, msg) = (s.vis, s.left, s.msg.as_ref().filter(|m| now < m.1).map(|m| m.0.clone()));
        let (wave, rate) = if k == "WINAMP" { player().last_samples_and_rate(if vis == 1 && is_playing { 1024 } else { 1 }) } else { (vec![], 0) };
        // The parts that stay still are drawn once and kept; each frame starts from a copy.
        let layered = k != "WHEEL";
        let base_key = format!(
            "{k}|{pw}x{ph}|{:?}|{liked}|{}|{}|{}|{}|{}|{}",
            n.track.as_ref().map(|t| t.id()),
            n.index,
            s.scroll,
            s.queue.len(),
            s.cover.is_some(),
            s.extra.as_ref().is_some_and(|x| x.image.is_some()),
            pal.name
        ) + &format!("|{big}|{}|{known}", clock.plain);
        // The kept still parts go to the drawing thread and come back with the picture.
        let base = s.base.take().filter(|(bk, _, _)| *bk == base_key);
        let cover = s.cover.clone();
        let scroll = s.scroll;
        let extra = s.extra.as_ref().map(|x| (x.image.clone(), x.border, x.effect.clone(), x.colors.clone()));
        let kind = k.clone();
        s.job.start(move || {
            let t0 = Instant::now();
            let song = Song { title: &title, artist: &artist, is_playing, play_when_ready, pos_ms, dur_ms, index, count, liked, queue: &queue, queue_start: index.max(0) as usize, scroll };
            let draw = |pix: &mut Pixmap, layer: u8| -> Hits {
                let mut cx = Ctx { pix, t: Transform::from_scale(scale, scale), k: scale, fonts: &fonts, cover: cover.as_deref(), pal, layer };
                match kind.as_str() {
                    "AMP" => sd::amp(&mut cx, w, h, &song, &levels[..levels::BANDS], &peaks[..levels::BANDS], t),
                    "WINAMP" => ad::amp(&mut cx, w, h, &song, &ad::Look { kbps, lens: &lens, levels: &levels, peaks: &peaks, wave: if is_playing { &wave } else { &[] }, vis, left, msg: msg.as_deref(), rate, t, clock: clock.clone() }),
                    "WHEEL" => sd::wheel(&mut cx, w, h, &song),
                    "VINYL" => sd::vinyl(&mut cx, w, h, &song, spin, arm),
                    "CHERRY" => sd::cherry(&mut cx, w, h, &song, t),
                    _ => match &extra {
                        Some((image, border, effect, colors)) => sd::extra(&mut cx, w, h, &song, &sd::ExtraLook { image: image.as_deref(), border: *border, effect, colors }, t),
                        None => Hits::default(),
                    },
                }
            };
            let (pix, hits, base) = if layered {
                let base = match base {
                    Some(b) => b,
                    None => {
                        let mut b = Pixmap::new(pw, ph)?;
                        let list = draw(&mut b, sd::BASE).list;
                        (base_key, b, list)
                    }
                };
                let mut pix = base.1.clone();
                let mut hits = draw(&mut pix, sd::TOP);
                // The song list is drawn with the still parts: keep where it is.
                hits.list = hits.list.or(base.2);
                (pix, hits, Some(base))
            } else {
                let mut pix = Pixmap::new(pw, ph)?;
                let hits = draw(&mut pix, sd::ALL);
                (pix, hits, None)
            };
            let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(pix.data(), pw, ph);
            Some(Drawn { big, buf, hits, base, secs: t0.elapsed().as_secs_f64() })
        });
    });
}

/// Times each skin drawn off screen (for finding slow drawing): `--skinbench`.
pub fn bench() {
    let Some(fonts) = Fonts::load() else { println!("no fonts"); return };
    let (w, h) = (983.0f32, 866.0f32);
    let q: Vec<(String, String)> = (0..20).map(|i| (format!("Artist {i}"), format!("A long song title number {i}"))).collect();
    let song = Song { title: "Take Me Home", artist: "Someone", is_playing: true, play_when_ready: true, pos_ms: 14_000, dur_ms: 140_000, index: 0, count: 20, liked: true, queue: &q, queue_start: 0, scroll: 0 };
    let levels = [0.5f32; BARS];
    let time = |name: &str, f: &mut dyn FnMut()| {
        let t0 = Instant::now();
        for _ in 0..20 {
            f();
        }
        println!("{name}: {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0 / 20.0);
    };
    time("new pixmap", &mut || {
        let _ = Pixmap::new(w as u32, h as u32);
    });
    for k in ["AMP", "WINAMP", "WHEEL", "VINYL", "CHERRY"] {
        let pal = palette(k);
        for (lname, layer) in [("still", sd::BASE), ("moving", sd::TOP)] {
        time(&format!("{k} {lname}"), &mut || {
            let mut pix = Pixmap::new(w as u32, h as u32).unwrap();
            let mut cx = Ctx { pix: &mut pix, t: Transform::identity(), k: 1.0, fonts: &fonts, cover: None, pal, layer };
            match k {
                "AMP" => sd::amp(&mut cx, w, h, &song, &levels[..16], &levels[..16], 1.0),
                "WINAMP" => ad::amp(&mut cx, w, h, &song, &ad::Look { kbps: 192, lens: &[], levels: &levels, peaks: &levels, wave: &[], vis: 0, left: false, msg: None, rate: 48000, t: 1.0, clock: ad::Clock::default() }),
                "WHEEL" => sd::wheel(&mut cx, w, h, &song),
                "VINYL" => sd::vinyl(&mut cx, w, h, &song, 30.0, 0.3),
                _ => sd::cherry(&mut cx, w, h, &song, 1.0),
            };
        });
        }
    }
    time("copy to slint", &mut || {
        let pix = Pixmap::new(w as u32, h as u32).unwrap();
        let _ = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(pix.data(), w as u32, h as u32);
    });
}
