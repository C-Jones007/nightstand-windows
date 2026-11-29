//! Party mode over the big clock: a colour strobe (slow, medium, fast or with the beat) or
//! Geiss-style flowing visuals that move with the music. Same as the C# app's Party.cs.

use crate::audio::levels::{self, BANDS};
use crate::{AppWindow, PartyState};
use slint::{Color, ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, Weak};
use std::cell::RefCell;
use super::worker::Job;
use std::time::{Duration, Instant};

const COLS: [u32; 8] = [0xFF1744, 0x00E5FF, 0xFFEA00, 0xD500F9, 0x76FF03, 0xFF9100, 0x2979FF, 0xFFFFFF];
const SPEEDS: [f64; 4] = [1.0, 2.0, 4.0, 0.0];

struct LookDef {
    name: &'static str,
    warp: i32,
    shape: i32,
    hue_speed: f32,
    fade: i32,
}
const fn lk(name: &'static str, warp: i32, shape: i32, hue_speed: f32, fade: i32) -> LookDef {
    LookDef { name, warp, shape, hue_speed, fade }
}
const LOOKS: [LookDef; 10] = [
    lk("Tunnel", 0, 0, 0.15, 250),
    lk("Spiral", 1, 1, 0.25, 250),
    lk("Explosion", 2, 2, 0.35, 247),
    lk("Waves", 3, 3, 0.12, 250),
    lk("Whirlpool", 4, 5, 0.2, 250),
    lk("Raindrops", 5, 6, 0.3, 250),
    lk("Starfield", 8, 4, 0.08, 245),
    lk("Kaleidoscope", 6, 1, 0.22, 250),
    lk("Lava", 7, 7, 0.05, 252),
    lk("Curtain", 9, 8, 0.1, 251),
];

/// Beat finder: true on a sudden jump in the bass.
#[derive(Default)]
struct Beat {
    avg: f32,
    last_at: u64,
}
impl Beat {
    fn feed(&mut self, l: Option<&[f32; BANDS]>, now: u64) -> bool {
        let Some(l) = l else { return false };
        let bass = (l[0] + l[1] + l[2]) / 3.0;
        let hit = bass > self.avg + 0.10 && bass > 0.35 && now.saturating_sub(self.last_at) > 180;
        self.avg = self.avg * 0.92 + bass * 0.08;
        if hit {
            self.last_at = now;
        }
        hit
    }
}

struct St {
    mode: i32,
    start: Instant,
    beat: Beat,
    speed: usize,
    fade: f32,
    color: u32,
    ci: usize,
    shown_at: Instant,
    // Geiss
    look: usize,
    auto: bool,
    last_change: Instant,
    field: Option<Field>,
    /// The Geiss picture's next step, worked out on a drawing thread (the field goes along).
    job: Job<(Field, u64, Option<SharedPixelBuffer<Rgba8Pixel>>)>,
    levels: [f32; BANDS],
    kick: f32,
    n: u64,
    rnd: u64,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St {
        mode: 0, start: Instant::now(), beat: Beat { avg: 0.3, last_at: 0 }, speed: 1, fade: 0.0, color: COLS[0], ci: 0, shown_at: Instant::now(),
        look: 0, auto: true, last_change: Instant::now(), field: None, job: Job::default(), levels: [0.0; BANDS], kick: 0.0, n: 0, rnd: 0x2545F4914F6CDD1D,
    });
    static TIMER: Timer = Timer::default();
    /// When the last Geiss picture was shown (test builds log long pauses).
    static PAUSES: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

pub fn running() -> bool {
    ST.with(|s| s.borrow().mode != 0)
}

pub fn wire(ui: &AppWindow) {
    let ps = ui.global::<PartyState>();
    let w = ui.as_weak();
    ps.on_start(move |m| {
        if let Some(ui) = w.upgrade() {
            start(&ui, m == 2);
        }
    });
    let w = ui.as_weak();
    ps.on_stop(move || {
        if let Some(ui) = w.upgrade() {
            stop(&ui);
        }
    });
    let w = ui.as_weak();
    ps.on_set_speed(move |i| {
        ST.with(|s| s.borrow_mut().speed = (i.clamp(0, 3)) as usize);
        if let Some(ui) = w.upgrade() {
            ui.global::<PartyState>().set_speed(i);
        }
    });
    let w = ui.as_weak();
    ps.on_change(move |by| {
        if let Some(ui) = w.upgrade() {
            change(&ui, by);
        }
    });
    let w = ui.as_weak();
    ps.on_toggle_auto(move || {
        ST.with(|s| {
            let mut s = s.borrow_mut();
            s.auto = !s.auto;
            s.last_change = Instant::now();
        });
        if let Some(ui) = w.upgrade() {
            texts(&ui);
        }
    });
    let w = ui.as_weak();
    ps.on_mouse_moved(move || {
        ST.with(|s| s.borrow_mut().shown_at = Instant::now());
        if let Some(ui) = w.upgrade() {
            ui.global::<PartyState>().set_controls(true);
        }
    });
    let w = ui.as_weak();
    ps.on_wheel(move |dy| {
        if let Some(ui) = w.upgrade() {
            change(&ui, if dy < 0.0 { 1 } else { -1 });
        }
    });
}

pub fn start(ui: &AppWindow, geiss: bool) {
    let mode = if geiss { 2 } else { 1 };
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.mode = mode;
        s.start = Instant::now();
        s.shown_at = Instant::now();
        s.last_change = Instant::now();
        s.fade = 0.0;
        s.n = 0;
        s.field = None;
        s.job.cancel();
    });
    let ps = ui.global::<PartyState>();
    ps.set_chooser_open(false);
    ps.set_controls(true);
    ps.set_speed(ST.with(|s| s.borrow().speed) as i32);
    ps.set_flash(Color::from_rgb_u8(0, 0, 0));
    ps.set_mode(mode);
    texts(ui);
    let w = ui.as_weak();
    TIMER.with(|t| t.start(TimerMode::Repeated, Duration::from_millis(16), move || frame(&w)));
}

pub fn stop(ui: &AppWindow) {
    TIMER.with(|t| t.stop());
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.mode = 0;
        s.field = None;
        s.job.cancel();
    });
    let ps = ui.global::<PartyState>();
    // The last picture and colour stay while the party fades out; the next start replaces them.
    ps.set_mode(0);
    ps.set_chooser_open(false);
}

fn change(ui: &AppWindow, by: i32) {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.look = ((s.look as i32 + by).rem_euclid(LOOKS.len() as i32)) as usize;
        s.last_change = Instant::now();
        s.n = 0;
    });
    texts(ui);
}

fn texts(ui: &AppWindow) {
    let ps = ui.global::<PartyState>();
    ST.with(|s| {
        let s = s.borrow();
        if s.mode == 1 {
            ps.set_title("Colour strobe".into());
        } else {
            ps.set_title(format!("Geiss · {}  ({} / {})", LOOKS[s.look].name, s.look + 1, LOOKS.len()).into());
        }
        ps.set_auto_text(if s.auto { "Changes by itself every 30 s  ✓".into() } else { "Changes by itself: off".into() });
    });
}

fn rgb(c: u32, a: u8) -> Color {
    Color::from_argb_u8(a, (c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn frame(weak: &Weak<AppWindow>) {
    let Some(ui) = weak.upgrade() else { return };
    if !super::shell::window_shown() {
        return;
    }
    #[cfg(debug_assertions)]
    {
        thread_local!(static LAST_FRAME: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) });
        let now = Instant::now();
        if let Some(prev) = LAST_FRAME.with(|l| l.replace(Some(now))) {
            if now - prev > Duration::from_millis(100) {
                crate::core::log::i("Party", format!("window thread busy: {} ms between party frames", (now - prev).as_millis()));
            }
        }
    }
    let ps = ui.global::<PartyState>();
    let mut change_now = false;
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let ms = s.start.elapsed().as_millis() as u64;
        if ps.get_controls() && s.shown_at.elapsed() > Duration::from_secs(4) {
            ps.set_controls(false);
        }
        if s.mode == 1 {
            let hz = SPEEDS[s.speed];
            if hz > 0.0 {
                let period = (1000.0 / hz) as u64;
                let phase = ms % period;
                let n = (ms / period) as usize;
                ps.set_flash(if phase < period / 2 { rgb(COLS[n % COLS.len()], 255) } else { Color::from_rgb_u8(0, 0, 0) });
            } else {
                let l = levels::read();
                if s.beat.feed(l.as_ref(), ms) {
                    s.color = COLS[s.ci % COLS.len()];
                    s.ci += 1;
                    s.fade = 1.0;
                }
                ps.set_flash(rgb(s.color, (s.fade.clamp(0.0, 1.0) * 255.0) as u8));
                s.fade -= 0.08;
            }
            return;
        }
        // Geiss: a small picture that flows into itself each frame, drawn stretched. Each step is
        // worked out on a drawing thread; the window only shows the finished picture.
        if let Some((field, rnd, buf)) = s.job.take() {
            s.field = Some(field);
            s.rnd = rnd;
            if let Some(buf) = buf {
                ps.set_picture(Image::from_rgba8(buf));
                #[cfg(debug_assertions)]
                PAUSES.with(|p| {
                    let now = Instant::now();
                    if let Some(prev) = p.replace(Some(now)) {
                        let gap = now - prev;
                        if gap > Duration::from_millis(150) {
                            crate::core::log::i("Party", format!("Geiss picture late: {} ms since the last one", gap.as_millis()));
                        }
                    }
                });
            }
        }
        if s.job.busy() {
            return;
        }
        let (ww, wh) = (ui.window().size().width.max(1), ui.window().size().height.max(1));
        // Sharper on bigger windows: about a third of the window's width (240 to 640 dots).
        let fw = (ww as usize / 3).clamp(240, 640) / 16 * 16;
        let fh = ((fw as f32 * wh as f32 / ww as f32) as usize).clamp(60, 480);
        if s.field.as_ref().map_or(true, |f| f.w != fw || f.h != fh) {
            s.field = Some(Field::new(fw, fh));
            s.n = 0;
        }
        let look = &LOOKS[s.look];
        let t = ms as f32 / 1000.0;
        let fresh = levels::read();
        if let Some(fr) = &fresh {
            for k in 0..BANDS {
                s.levels[k] = fr[k].max(s.levels[k] * 0.85);
            }
        } else {
            for k in 0..BANDS {
                s.levels[k] = 0.25 + 0.2 * (t * 2.0 + k as f32 * 0.5).sin();
            }
        }
        if s.beat.feed(fresh.as_ref(), ms) {
            s.kick = 1.0;
        }
        let (kick, n, levels) = (s.kick, s.n, s.levels);
        let (warp, fade, shape, hue_speed) = (look.warp, look.fade, look.shape, look.hue_speed);
        let mut rnd = s.rnd;
        let mut f = s.field.take().unwrap();
        s.job.start(move || {
            // The music drives every look: the bass and the beats speed up and push each look's
            // own movement (worked out again often, so it follows the music closely), and colours
            // jump on a beat.
            #[cfg(debug_assertions)]
            let started = Instant::now();
            let bass = (levels[0] + levels[1] + levels[2]) / 3.0;
            let pump = 0.7 + 1.2 * bass + 1.5 * kick;
            f.plan(warp, t, kick, pump, (n % 3) as usize);
            #[cfg(debug_assertions)]
            let planned = started.elapsed().as_millis();
            f.flow(fade - (kick * 4.0) as i32);
            #[cfg(debug_assertions)]
            let flowed = started.elapsed().as_millis();
            f.paint(shape, &levels, t, t * hue_speed + kick * 0.15, kick, &mut rnd);
            #[cfg(debug_assertions)]
            let painted = started.elapsed().as_millis();
            // The picture moves 60 times a second but is shown 30 times: stretching it over the
            // whole window is the costly part.
            let buf = (n % 2 == 0).then(|| {
                let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(fw as u32, fh as u32);
                for (d, p) in buf.make_mut_slice().iter_mut().zip(f.px.iter()) {
                    *d = Rgba8Pixel { r: (p >> 16) as u8, g: (p >> 8) as u8, b: *p as u8, a: 255 };
                }
                buf
            });
            #[cfg(debug_assertions)]
            if started.elapsed() > Duration::from_millis(50) {
                crate::core::log::i("Party", format!("Geiss step slow: {} ms ({}x{}, shape {shape}, warp {warp}; plan to {planned}, flow to {flowed}, paint to {painted})", started.elapsed().as_millis(), fw, fh));
            }
            (f, rnd, buf)
        });
        s.kick *= 0.9;
        s.n += 1;
        if s.auto && s.last_change.elapsed() > Duration::from_secs(30) {
            change_now = true;
        }
    });
    if change_now {
        change(&ui, 1);
    }
}

fn hsv(h: f32, s: f32, v: f32) -> u32 {
    let h = ((h % 1.0) + 1.0) % 1.0 * 6.0;
    let i = h as i32;
    let fr = h - i as f32;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * fr), v * (1.0 - s * (1.0 - fr)));
    let (r, g, b) = match i % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    0xFF00_0000 | (((r * 255.0) as u32) << 16) | (((g * 255.0) as u32) << 8) | (b * 255.0) as u32
}

/// How many pieces to split the Geiss maths into. On a 4-core PC splitting made it slower (the
/// pieces wait for the busy cores), so it is split only on PCs with 8 or more cores.
fn parts() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("NIGHTSTAND_GEISS_PARTS").ok().and_then(|v| v.parse().ok()).unwrap_or_else(|| {
            std::thread::available_parallelism().map_or(1, |n| n.get() / 4).clamp(1, 4)
        })
    })
}

fn rand(r: &mut u64) -> f32 {
    *r ^= *r << 13;
    *r ^= *r >> 7;
    *r ^= *r << 17;
    (*r >> 40) as f32 / (1u64 << 24) as f32
}

struct Field {
    w: usize,
    h: usize,
    px: Vec<u32>,
    next: Vec<u32>,
    src: Vec<usize>,
    /// Each dot's distance and angle from the middle, worked out once (they never change).
    polar: Vec<(f32, f32)>,
    cx: f32,
    cy: f32,
}

impl Field {
    fn new(w: usize, h: usize) -> Field {
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        let polar = (0..w * h)
            .map(|i| {
                let dx = ((i % w) as f32 - cx) / cx;
                let dy = ((i / w) as f32 - cy) / cy;
                ((dx * dx + dy * dy).sqrt() + 1e-4, dy.atan2(dx))
            })
            .collect();
        Field { w, h, px: vec![0xFF00_0000; w * h], next: vec![0xFF00_0000; w * h], src: (0..w * h).collect(), polar, cx, cy }
    }
    fn x_of(&self, nx: f32) -> i32 {
        (self.cx + nx * self.cx) as i32
    }
    fn y_of(&self, ny: f32) -> i32 {
        (self.cy + ny * self.cy) as i32
    }

    /// `pump` (about 1 with average music) scales how far the picture moves each frame.
    /// Only one third of the rows (`band` 0, 1 or 2) is worked out per step, so each step stays
    /// light and the whole movement is fresh every three steps (about 50 ms).
    fn plan(&mut self, warp: i32, t: f32, kick: f32, pump: f32, band: usize) {
        let (w, h, cx, cy) = (self.w, self.h, self.cx, self.cy);
        use std::f32::consts::PI;
        let (y0, y1) = (h * band / 3, h * (band + 1) / 3);
        // Rows can be split over the CPU's cores (the angle maths is the heavy part).
        let rows = (y1 - y0).div_ceil(parts()).max(1);
        std::thread::scope(|sc| {
        let polar = &self.polar;
        for (ci, chunk) in self.src[y0 * w..y1 * w].chunks_mut(rows * w).enumerate() {
        sc.spawn(move || {
        for (ry, row) in chunk.chunks_mut(w).enumerate() {
            let y = y0 + ci * rows + ry;
            for x in 0..w {
                let dx = (x as f32 - cx) / cx;
                let dy = (y as f32 - cy) / cy;
                let (r, a0) = polar[y * w + x];
                let mut a = a0;
                let mut rr = r;
                let (mut ox, mut oy) = (0.0f32, 0.0f32);
                match warp {
                    0 => {
                        rr = r * (0.96 - kick * 0.03);
                        a += 0.015;
                    }
                    1 => {
                        rr = r * 0.975;
                        a += 0.06 * (t * 0.3).sin() + 0.035;
                    }
                    2 => rr = r * (0.92 - kick * 0.05),
                    3 => {
                        ox = 0.012 + 0.03 * (dy * 5.0 + t * 1.7).sin();
                        oy = 0.02 * (dx * 4.0 + t * 1.3).cos();
                    }
                    4 => {
                        a += 0.12 * (1.5 - r).max(0.1);
                        rr = r * 1.012;
                    }
                    5 => rr = r * (0.985 + 0.02 * (r * 14.0 - t * 4.0).sin()),
                    6 => {
                        let slice = PI / 3.0;
                        let mut k = ((a % slice) + slice) % slice;
                        if k > slice / 2.0 {
                            k = slice - k;
                        }
                        a = k + t * 0.05;
                        rr = r * 0.97;
                    }
                    7 => {
                        ox = 0.02 * (dy * 3.0 + t * 0.6).sin();
                        oy = 0.018 + 0.01 * (dx * 4.0 + t * 0.4).cos();
                    }
                    8 => rr = r * (0.955 - kick * 0.02),
                    9 => {
                        ox = 0.015 * (dy * 4.0 + t).sin();
                        oy = -0.014;
                    }
                    _ => {}
                }
                // The music's push: more movement on loud bass and beats, less in quiet parts.
                // (The kaleidoscope folds the angle, so only its zoom is pushed.)
                rr = r + (rr - r) * pump;
                if warp != 6 {
                    a = a0 + (a - a0) * pump;
                }
                ox *= pump;
                oy *= pump;
                let (sa, ca) = a.sin_cos();
                let sx = ((cx + (rr * ca + ox) * cx) as i32).clamp(0, w as i32 - 1) as usize;
                let sy = ((cy + (rr * sa + oy) * cy) as i32).clamp(0, h as i32 - 1) as usize;
                row[x] = sy * w + sx;
            }
        }
        });
        }
        });
    }

    fn flow(&mut self, fade: i32) {
        let n = self.w * self.h;
        let fade = fade.max(0) as u32;
        let part = n.div_ceil(parts());
        let (px, src) = (&self.px, &self.src);
        std::thread::scope(|sc| {
            for (ci, out) in self.next.chunks_mut(part).enumerate() {
                sc.spawn(move || {
                    for (j, d) in out.iter_mut().enumerate() {
                        let s = src[ci * part + j];
                        let a = px[s];
                        let b = px[if s + 1 < n { s + 1 } else { s }];
                        let r = ((((a >> 16) & 255) + ((b >> 16) & 255)) >> 1) * fade >> 8;
                        let g = ((((a >> 8) & 255) + ((b >> 8) & 255)) >> 1) * fade >> 8;
                        let bl = (((a & 255) + (b & 255)) >> 1) * fade >> 8;
                        *d = 0xFF00_0000 | (r << 16) | (g << 8) | bl;
                    }
                });
            }
        });
        std::mem::swap(&mut self.px, &mut self.next);
    }

    fn set(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && (x as usize) < self.w && y >= 0 && (y as usize) < self.h {
            self.px[y as usize * self.w + x as usize] = color;
        }
    }

    fn dot(&mut self, x: i32, y: i32, color: u32, size: i32) {
        // Sizes are for the old 240-wide picture; grow them with the picture.
        let size = ((size as f32 * self.w as f32 / 240.0).round() as i32).max(1);
        for yy in (y - size + 1)..(y + size) {
            for xx in (x - size + 1)..(x + size) {
                if xx >= 0 && (xx as usize) < self.w && yy >= 0 && (yy as usize) < self.h {
                    self.px[yy as usize * self.w + xx as usize] = color;
                }
            }
        }
    }

    fn ring(&mut self, nx: f32, ny: f32, rad: f32, color: u32) {
        for s in 0..24 {
            let ang = s as f32 * 2.0 * std::f32::consts::PI / 24.0;
            let (x, y) = (self.x_of(nx + rad * ang.cos()), self.y_of(ny + rad * ang.sin() * self.w as f32 / self.h as f32));
            self.dot(x, y, color, 1);
        }
    }

    fn paint(&mut self, shape: i32, levels: &[f32; BANDS], t: f32, hue: f32, kick: f32, rnd: &mut u64) {
        use std::f32::consts::PI;
        let bands = BANDS;
        let loud = levels.iter().sum::<f32>() / bands as f32;
        let (w, h) = (self.w as i32, self.h as i32);
        match shape {
            0 => {
                for s in 0..220 {
                    let ang = s as f32 * 2.0 * PI / 220.0;
                    let band = levels[((s % 110) * bands / 110).min(bands - 1)];
                    let rad = 0.25 + 0.5 * band;
                    let (x, y) = (self.x_of(rad * (ang + t).cos()), self.y_of(rad * (ang + t).sin()));
                    self.dot(x, y, hsv(hue + s as f32 / 440.0, 1.0, 1.0), 1);
                }
            }
            1 => {
                for arm in 0..2 {
                    for s in 0..90 {
                        let fr = s as f32 / 90.0;
                        let band = levels[(fr * (bands - 1) as f32) as usize];
                        let ang = t * 1.5 + arm as f32 * PI + fr * 3.0;
                        let rad = fr * (0.6 + 0.8 * band);
                        let (x, y) = (self.x_of(rad * ang.cos()), self.y_of(rad * ang.sin()));
                        self.dot(x, y, hsv(hue + fr * 0.5 + arm as f32 * 0.5, 1.0, 1.0), 1 + (band * 2.0) as i32);
                    }
                }
            }
            2 => {
                // Sparks all the time with the loudness, a burst on each beat.
                let count = (10.0 + loud * 70.0 + kick * 160.0) as i32;
                let reach = 0.12 + 0.3 * loud + 0.45 * kick;
                for _ in 0..count {
                    let ang = rand(rnd) * 2.0 * PI;
                    let rad = reach * rand(rnd);
                    let c = hsv(hue + rand(rnd) * 0.2, 0.8, 1.0);
                    let (x, y) = (self.x_of(rad * ang.cos()), self.y_of(rad * ang.sin()));
                    self.dot(x, y, c, 2);
                }
            }
            3 => {
                for y in 0..h {
                    let fr = y as f32 / (h - 1) as f32;
                    let band = levels[(fr * (bands - 1) as f32) as usize];
                    let x = (w as f32 - 3.0 - band * w as f32 * 0.35 * (0.6 + 0.4 * (fr * 9.0 + t * 3.0).sin())) as i32;
                    self.dot(x, y, hsv(hue + fr * 0.4, 1.0, 1.0), 1);
                    let dim = hsv(hue + fr * 0.4, 1.0, 0.45);
                    let mut xx = x + 1;
                    while xx < w {
                        self.set(xx, y, dim);
                        xx += 3 * (w / 240).max(1);
                    }
                }
            }
            4 => {
                let count = (6.0 + loud * 50.0 + kick * 60.0) as i32;
                for _ in 0..count {
                    let nx = (rand(rnd) * 2.0 - 1.0) * 0.8;
                    let ny = (rand(rnd) * 2.0 - 1.0) * 0.8;
                    let c = hsv(hue + rand(rnd) * 0.1, 0.25, 1.0);
                    let (x, y) = (self.x_of(nx), self.y_of(ny));
                    self.dot(x, y, c, 1);
                }
            }
            5 => {
                for b in 0..8 {
                    let band = levels[b * 2];
                    let rad = 0.25 + b as f32 * 0.14;
                    let dir = if b % 2 == 0 { 1.0 } else { -1.0 };
                    let ang = t * (0.6 + b as f32 * 0.15) * dir + b as f32;
                    let (x, y) = (self.x_of(rad * ang.cos()), self.y_of(rad * ang.sin()));
                    self.dot(x, y, hsv(hue + b as f32 / 8.0, 1.0, 1.0), 1 + (band * 4.0) as i32);
                }
            }
            6 => {
                let drops = (if kick > 0.9 { 5 } else { 0 }) + (if rand(rnd) < 0.2 + loud { 1 } else { 0 });
                for _ in 0..drops {
                    let nx = rand(rnd) * 1.8 - 0.9;
                    let ny = rand(rnd) * 1.8 - 0.9;
                    let c = hsv(hue + rand(rnd) * 0.3, 0.6, 1.0);
                    self.ring(nx, ny, 0.06 + 0.1 * loud, c);
                    self.ring(nx, ny, 0.03 + 0.05 * loud, c);
                    let (x, y) = (self.x_of(nx), self.y_of(ny));
                    self.dot(x, y, c, 2);
                }
            }
            7 => {
                for b in 0..bands {
                    let band = levels[b];
                    if rand(rnd) < band * 0.5 {
                        let x = ((b as f32 + rand(rnd)) * w as f32 / bands as f32) as i32;
                        self.dot(x, h - 2, hsv(hue + band * 0.12, 1.0, 1.0), 2 + (band * 4.0) as i32);
                    }
                }
            }
            8 => {
                let bar_w = w as f32 / bands as f32;
                for b in 0..bands {
                    let band = levels[b];
                    let len = (band * h as f32 * 0.12) as i32;
                    let c = hsv(hue + b as f32 / bands as f32 * 0.6, 0.9, 0.5 + band * 0.5);
                    for x in (b as f32 * bar_w) as i32..((b + 1) as f32 * bar_w - 1.0) as i32 {
                        for y in 0..=len.min(h - 1) {
                            self.set(x, y, c);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
