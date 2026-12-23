//! The clock: draws the strip and the big clock (via clockdraw), the clock menu, the big clock
//! after 2 minutes idle while music plays, and full screen.

use super::clockdraw::{self as cd, FaceArgs, Fonts, FlipState, Scene};
use super::look;
use crate::audio::player::player;
use crate::core::engine::engine;
use crate::{AppWindow, ClockState, FaceChip, InkDot, PartyState, SceneRow};
use chrono::Local;
use slint::{ComponentHandle, Image, ModelRc, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel, Weak};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;
use super::worker::{self, Job};

const IDLE_MS: u64 = 120_000;
/// Frames a second of the picture loops (strip, big).
const LOOP_FPS: [f32; 2] = [15.0, 15.0];
/// Most memory one picture loop may use (a very large screen gets fewer frames a second).
const LOOP_BYTES: usize = 160 << 20;

/// A picture's moving parts, made once as a loop of frames and played back over and over.
struct FrameLoop {
    key: String,
    frames: Vec<Image>,
    shown: usize,
}

/// A loop being made in the background.
struct Making {
    key: String,
    rx: mpsc::Receiver<Vec<SharedPixelBuffer<Rgb8Pixel>>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Making {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct St {
    fonts: Option<Arc<Fonts>>,
    fonts_tried: bool,
    /// Physical sizes of: strip picture, strip clock, big picture, big clock, big glass clock.
    sizes: [(u32, u32); 5],
    /// What each canvas shows now (redraw when this changes).
    keys: [String; 5],
    moving: [bool; 4],
    /// The still parts of the strip and big pictures (the moving parts go on a copy each frame).
    scene_base: [Option<Arc<Pixmap>>; 2],
    /// Pictures and clocks being drawn on the drawing threads (strip, big).
    scene_job: [Job<SharedPixelBuffer<Rgba8Pixel>>; 2],
    face_job: [Job<Option<(SharedPixelBuffer<Rgba8Pixel>, FlipState, bool)>>; 2],
    glass_job: Job<Option<SharedPixelBuffer<Rgba8Pixel>>>,
    /// When the pictures started moving (their clock).
    started: Option<Instant>,
    /// When the big picture last moved (while its loop is still being made).
    anim_at: Option<Instant>,
    loops: [Option<FrameLoop>; 2],
    making: [Option<Making>; 2],
    /// The "Clock pictures" setting last tick (0 loop, 1 live, 2 still).
    motion_was: i64,
    flip: [FlipState; 2],
    changed_at: Option<Instant>,
    slide_dir: f32,
    last_wheel: Option<Instant>,
    big_on: bool,
    full: bool,
    last_active: Option<Instant>,
    idle_checked: Option<Instant>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static TIMER: Timer = Timer::default();
}

fn to_buf(p: &Pixmap) -> SharedPixelBuffer<Rgba8Pixel> {
    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(p.data(), p.width(), p.height())
}

fn to_image(p: &Pixmap) -> Image {
    Image::from_rgba8_premultiplied(to_buf(p))
}

/// An opaque picture as RGB (a quarter less memory than RGBA, for the stored loop frames).
fn to_rgb(p: &Pixmap) -> SharedPixelBuffer<Rgb8Pixel> {
    let mut b = SharedPixelBuffer::<Rgb8Pixel>::new(p.width(), p.height());
    for (d, s) in b.make_mut_bytes().chunks_exact_mut(3).zip(p.data().chunks_exact(4)) {
        d.copy_from_slice(&s[..3]);
    }
    b
}

/// Starts making a picture's loop on a background thread.
fn make_loop(key: String, base: &Arc<Pixmap>, scene: Scene, which: usize) -> Making {
    let px = (base.width() as usize * base.height() as usize * 3).max(1);
    let want = (cd::LOOP_SECS * LOOP_FPS[which / 2]) as usize;
    let n = want.min(LOOP_BYTES / px).max(12);
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    // Several threads make the frames at once (each takes every k-th frame), each giving way to
    // the window and other apps, so the loop is ready sooner without slowing anything down.
    let k = std::thread::available_parallelism().map_or(2, |c| c.get()).saturating_sub(1).clamp(1, 4);
    let (part_tx, part_rx) = mpsc::channel::<(usize, SharedPixelBuffer<Rgb8Pixel>)>();
    for start in 0..k {
        let (base, quit, part_tx) = (base.clone(), stop.clone(), part_tx.clone());
        std::thread::spawn(move || {
            worker::lower_priority();
            for i in (start..n).step_by(k) {
                if quit.load(Ordering::Relaxed) {
                    return;
                }
                let mut pix = (*base).clone();
                cd::draw_scene_anim(&mut pix, scene, i as f32 * cd::LOOP_SECS / n as f32, true);
                if part_tx.send((i, to_rgb(&pix))).is_err() {
                    return;
                }
            }
        });
    }
    drop(part_tx);
    let quit = stop.clone();
    std::thread::spawn(move || {
        let mut out: Vec<Option<SharedPixelBuffer<Rgb8Pixel>>> = (0..n).map(|_| None).collect();
        for (i, f) in part_rx {
            out[i] = Some(f);
        }
        if quit.load(Ordering::Relaxed) || out.iter().any(Option::is_none) {
            return;
        }
        let _ = tx.send(out.into_iter().flatten().collect());
    });
    Making { key, rx, stop }
}

thread_local! {
    /// A redeemed theme's own clock pictures (theme id, wide, tall), decoded once.
    static THEME_PICS: RefCell<Option<(String, Option<Arc<Pixmap>>, Option<Arc<Pixmap>>)>> = const { RefCell::new(None) };
}

/// The active redeemed theme's clock picture for an area of this size (the tall one for areas
/// taller than wide, when the theme has one), if the theme has a picture.
fn theme_picture(w: u32, h: u32) -> Option<Arc<Pixmap>> {
    use crate::core::extras::{extras, image_bytes};
    let theme = engine().theme.get();
    let id = theme.strip_prefix("x:")?.to_string();
    THEME_PICS.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_ref().map_or(true, |x| x.0 != id) {
            let item = extras().theme(&id);
            let clock = item.as_ref().and_then(|i| i.json.get("clock").cloned());
            let load = |k: &str| {
                let src = clock.as_ref()?.get(k)?.as_str()?.to_string();
                // Pictures from the web are not fetched here (the clock must not wait).
                if src.starts_with("http") {
                    return None;
                }
                image_bytes(&engine().http, Some(&src)).and_then(|b| super::skins::decode_pixmap(&b, 1600)).map(Arc::new)
            };
            *c = Some((id.clone(), load("image"), load("imageTall")));
        }
        let (_, wide, tall) = c.as_ref()?;
        if h > w { tall.clone().or_else(|| wide.clone()) } else { wide.clone().or_else(|| tall.clone()) }
    })
}

/// Fills the area with the picture, scaled to cover it and centred (edges cut off as needed).
fn cover(dst: &mut Pixmap, src: &Pixmap) {
    let (dw, dh, sw, sh) = (dst.width() as f32, dst.height() as f32, src.width() as f32, src.height() as f32);
    let k = (dw / sw).max(dh / sh);
    let (x, y) = ((dw - sw * k) / 2.0, (dh - sh * k) / 2.0);
    let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() };
    dst.draw_pixmap(0, 0, src.as_ref(), &paint, tiny_skia::Transform::from_row(k, 0.0, 0.0, k, x, y), None);
}

fn palette() -> (Scene, look::Palette) {
    let e = engine();
    cd::clock_palette(&e.clock_scene.get(), &look::named(&e.theme.get()))
}

pub fn wire(ui: &AppWindow) {
    let cs = ui.global::<ClockState>();
    let weak = ui.as_weak();
    cs.on_resized(move |which, w, h| {
        let Some(ui) = weak.upgrade() else { return };
        // The clocks are drawn at more pixels than the screen shows (2× for the strip, 1.5× for
        // the big ones) and scaled down smoothly, so their edges look clean, not stepped. The
        // soft, moving pictures behind them are drawn at less (0.75× strip, 0.6× big) so their
        // stored frame loops stay small.
        let k = ui.window().scale_factor() * [0.75, 2.0, 0.6, 1.5, 1.5][which.clamp(0, 4) as usize];
        let size = ((w * k).round().max(0.0) as u32, (h * k).round().max(0.0) as u32);
        ST.with(|s| s.borrow_mut().sizes[which.clamp(0, 4) as usize] = size);
    });
    cs.on_wheel(|dy| {
        let ok = ST.with(|s| {
            let mut s = s.borrow_mut();
            if s.last_wheel.is_some_and(|t| t.elapsed() < Duration::from_millis(250)) {
                return false;
            }
            s.last_wheel = Some(Instant::now());
            true
        });
        if ok {
            swipe(if dy < 0.0 { 1 } else { -1 });
        }
    });
    let weak = ui.as_weak();
    cs.on_pick_face(move |i| {
        if let Some(f) = cd::FACES.get(i as usize) {
            set_face(f);
        }
        if let Some(ui) = weak.upgrade() {
            ui.set_clock_menu_open(false);
        }
    });
    let weak = ui.as_weak();
    cs.on_pick_ink(move |i| {
        if let Some(n) = cd::INKS.get(i as usize) {
            engine().set_clock_color(n);
        }
        if let Some(ui) = weak.upgrade() {
            ui.set_clock_menu_open(false);
        }
    });
    let weak = ui.as_weak();
    cs.on_pick_scene(move |i| {
        let name = if i <= 0 { String::new() } else { cd::scenes().get(i as usize - 1).map(|s| s.0.to_string()).unwrap_or_default() };
        engine().set_clock_scene(&name);
        if let Some(ui) = weak.upgrade() {
            ui.set_clock_menu_open(false);
        }
    });
    let weak = ui.as_weak();
    ui.on_clock_menu(move || {
        if let Some(ui) = weak.upgrade() {
            fill_menu(&ui);
            ui.set_clock_menu_open(!ui.get_clock_menu_open());
        }
    });
    let weak = ui.as_weak();
    ui.on_big_clock(move |full| {
        if let Some(ui) = weak.upgrade() {
            show_big(&ui, full);
        }
    });
    let weak = ui.as_weak();
    ui.on_leave_big_clock(move || {
        if let Some(ui) = weak.upgrade() {
            leave_big(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.on_key(move |k| {
        let Some(ui) = weak.upgrade() else { return false };
        ST.with(|s| s.borrow_mut().last_active = Some(Instant::now()));
        match k.as_str() {
            "f11" => {
                if ST.with(|s| s.borrow().big_on) {
                    leave_big(&ui);
                } else {
                    show_big(&ui, true);
                }
                true
            }
            "esc" => {
                if super::party::running() {
                    super::party::stop(&ui);
                } else if ui.global::<crate::SkinState>().get_presets_open() {
                    ui.global::<crate::SkinState>().set_presets_open(false);
                } else if ui.get_clock_menu_open() || ui.get_menu_open() {
                    ui.set_clock_menu_open(false);
                    ui.set_menu_open(false);
                } else if ST.with(|s| s.borrow().big_on) {
                    leave_big(&ui);
                } else if ui.get_page() != 0 {
                    ui.set_page(0);
                } else {
                    return false;
                }
                true
            }
            _ => super::shell::key(&ui, k.as_str()),
        }
    });
    fill_menu(ui);
    let weak = ui.as_weak();
    TIMER.with(|t| t.start(TimerMode::Repeated, Duration::from_millis(40), move || tick(&weak)));
}

fn set_face(f: &str) {
    let old = cd::FACES.iter().position(|x| *x == engine().clock_face.get()).unwrap_or(0) as i32;
    let new = cd::FACES.iter().position(|x| *x == f).unwrap_or(0) as i32;
    ST.with(|s| {
        let mut s = s.borrow_mut();
        s.slide_dir = if new >= old { 1.0 } else { -1.0 };
        s.changed_at = Some(Instant::now());
    });
    engine().set_clock_face(f);
}

fn swipe(dir: i32) {
    let n = cd::FACES.len() as i32;
    let cur = cd::FACES.iter().position(|x| *x == engine().clock_face.get()).unwrap_or(0) as i32;
    let next = cd::FACES[((cur + dir) % n + n) as usize % n as usize];
    set_face(next);
    ST.with(|s| s.borrow_mut().slide_dir = dir as f32);
}

pub fn show_big(ui: &AppWindow, full: bool) {
    let already = ST.with(|s| s.borrow().big_on);
    if !already {
        ST.with(|s| {
            let mut s = s.borrow_mut();
            s.big_on = true;
            s.keys[2].clear();
            s.keys[3].clear();
        });
        ui.set_menu_open(false);
        ui.set_clock_menu_open(false);
        ui.set_big_on(true);
    }
    if full && !ST.with(|s| s.borrow().full) {
        ST.with(|s| s.borrow_mut().full = true);
        ui.window().set_fullscreen(true);
    }
}

pub fn leave_big(ui: &AppWindow) {
    super::party::stop(ui);
    ui.global::<crate::PartyState>().set_chooser_open(false);
    let full = ST.with(|s| {
        let mut s = s.borrow_mut();
        s.big_on = false;
        s.last_active = Some(Instant::now());
        std::mem::take(&mut s.full)
    });
    ui.set_big_on(false);
    if full {
        ui.window().set_fullscreen(false);
    }
}

/// How long since the mouse or keyboard was last used anywhere on the computer.
fn idle_ms() -> u64 {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if GetLastInputInfo(&mut li).as_bool() {
            GetTickCount().wrapping_sub(li.dwTime) as u64
        } else {
            0
        }
    }
}

fn fill_menu(ui: &AppWindow) {
    let e = engine();
    let cs = ui.global::<ClockState>();
    let face = e.clock_face.get();
    let faces: Vec<FaceChip> = cd::FACE_LABELS.iter().zip(cd::FACES).map(|(l, f)| FaceChip { label: (*l).into(), on: face == f }).collect();
    cs.set_faces(ModelRc::new(VecModel::from(faces)));
    let ink = e.clock_color.get();
    let inks: Vec<InkDot> = cd::INKS
        .iter()
        .map(|n| InkDot { color: cd::ink_color(n).map(look::color).unwrap_or_default(), theme: cd::ink_color(n).is_none(), on: ink == *n })
        .collect();
    cs.set_inks(ModelRc::new(VecModel::from(inks)));
    let scene = e.clock_scene.get();
    let k = ui.window().scale_factor();
    let px = (30.0 * k).round() as u32;
    let theme = look::named(&e.theme.get());
    let mut rows = vec![SceneRow {
        label: "Normalized".into(),
        info: "Your colour theme from Settings".into(),
        art: cd::swatch(Scene::None, &theme, px).map(|p| to_image(&p)).unwrap_or_default(),
        on: scene.is_empty(),
    }];
    for (name, sc, pal) in cd::scenes() {
        rows.push(SceneRow { label: name.into(), info: "".into(), art: cd::swatch(sc, &pal, px).map(|p| to_image(&p)).unwrap_or_default(), on: scene == name });
    }
    cs.set_scenes(ModelRc::new(VecModel::from(rows)));
}

fn tick(weak: &Weak<AppWindow>) {
    // A seasonal theme or clock picture past its month goes back to what was used before.
    crate::core::season::check();
    let Some(ui) = weak.upgrade() else { return };
    // Nothing to draw while the window is closed to the tray or minimised.
    if !super::shell::window_shown() {
        return;
    }
    let e = engine();
    let now = Local::now();
    let (scene, pal) = palette();
    let cs = ui.global::<ClockState>();
    cs.set_text(look::color(pal.text));
    cs.set_muted(look::color(pal.muted));
    cs.set_bg(look::color(pal.bg));
    cs.set_framed(scene == Scene::Amp);
    let use_24h = e.prefs.use_24h();
    let face = e.clock_face.get();
    let ink = e.clock_color.get();
    let big_on = ST.with(|s| s.borrow().big_on);
    let strip_on = ui.get_page() == 0 && !big_on;
    let party_on = ui.global::<PartyState>().get_mode() != 0;

    // Texts (cheap; Slint skips unchanged values).
    cs.set_weekday(now.format("%A").to_string().to_uppercase().into());
    cs.set_date(now.format("%-d %B %Y").to_string().into());
    cs.set_long_date(now.format("%A %-d %B").to_string().into());
    let song = player().now.with(|n| n.track.as_ref().map(|t| if t.artist.is_empty() { format!("♪ {}", t.title) } else { format!("♪ {} — {}", t.title, t.artist) }));
    cs.set_song(song.unwrap_or_default().into());

    ST.with(|s| {
        let mut s = s.borrow_mut();
        if !s.fonts_tried {
            s.fonts_tried = true;
            s.fonts = Fonts::load().map(Arc::new);
        }
        // The face's name and dots for a moment after a change.
        let since = s.changed_at.map(|t| t.elapsed().as_secs_f32());
        let hint = match since {
            Some(t) if t < 1.6 => cd::FACES.iter().position(|f| *f == face).map(|i| cd::FACE_LABELS[i]).unwrap_or(""),
            _ => "",
        };
        if cs.get_hint().as_str() != hint {
            cs.set_hint(hint.into());
            fill_menu(&ui);
        }
        let slide = since.map_or(1.0, |t| (t * 1000.0 / 320.0).min(1.0));
        let slide_dir = s.slide_dir;
        let sec_key = format!("{}|{}|{}|{}|{}|{}", now.timestamp(), face, ink, pal.name, use_24h, scene as u8);

        let since_start = s.started.get_or_insert_with(Instant::now).elapsed().as_secs_f64();
        let anim_t = (since_start % cd::LOOP_SECS as f64) as f32;
        let live_t = (since_start % 3600.0) as f32;
        // The "Clock pictures" setting: 0 = ready-made loop, 1 = drawn live, 2 = still.
        let motion = e.prefs.clock_motion();
        let motion_changed = s.motion_was != motion;
        s.motion_was = motion;
        if motion != 0 {
            s.loops = [None, None];
            s.making = [None, None];
        }
        for (which, on, centered) in [(0usize, strip_on, false), (2, big_on, true)] {
            let bi = which / 2;
            if !on {
                // Hidden: let its frame loop go (it is made again when it shows).
                s.loops[bi] = None;
                s.making[bi] = None;
                s.scene_job[bi].cancel();
                continue;
            }
            // The picture: its still parts are drawn once; its moving parts are made once as a
            // loop of frames in the background and then just played back (not while party mode
            // covers the big one).
            let (mut w, mut h) = s.sizes[which];
            if scene == Scene::Amp {
                // Sharp pixels and no moving parts: drawn at the screen's own size.
                let up = |v: u32| (v as f32 / [0.75, 0.6][bi]).round() as u32;
                (w, h) = (up(w), up(h));
            }
            // A redeemed theme's own picture, unless another clock picture is chosen.
            let picture = if scene == Scene::None { theme_picture(w, h) } else { None };
            let key = format!("{w}x{h}|{}|{:?}|{}", pal.name, scene, picture.as_ref().map_or(String::new(), |p| format!("{}x{}", p.width(), p.height())));
            let mut fresh = motion_changed;
            if w > 0 && h > 0 && s.keys[which] != key {
                if let Some(mut pix) = Pixmap::new(w, h) {
                    match &picture {
                        Some(p) => cover(&mut pix, p),
                        None => cd::draw_scene(&mut pix, scene, &pal, which == 0),
                    }
                    s.scene_base[bi] = Some(Arc::new(pix));
                    fresh = true;
                }
                s.keys[which] = key.clone();
                s.loops[bi] = None;
                s.making[bi] = None;
            }
            let moves = picture.is_none() && cd::scene_moves(scene) && s.keys[which] == key && motion != 2;
            let covered = which == 2 && party_on;
            if moves && motion == 0 && !covered && s.loops[bi].is_none() && s.making[bi].as_ref().map_or(true, |m| m.key != key) {
                if let Some(base) = s.scene_base[bi].as_ref() {
                    s.making[bi] = Some(make_loop(key.clone(), base, scene, which));
                }
            }
            if let Some(Ok(bufs)) = s.making[bi].as_ref().map(|m| m.rx.try_recv()) {
                let frames = bufs.into_iter().map(Image::from_rgb8).collect();
                s.loops[bi] = Some(FrameLoop { key: key.clone(), frames, shown: usize::MAX });
                s.making[bi] = None;
            }
            let paused = which == 2 && party_on;
            if let Some(l) = s.loops[bi].as_mut().filter(|l| l.key == key && !l.frames.is_empty()) {
                let n = l.frames.len();
                let i = ((anim_t / cd::LOOP_SECS * n as f32) as usize).min(n - 1);
                if (i != l.shown || fresh) && !paused {
                    l.shown = i;
                    let img = l.frames[i].clone();
                    if which == 0 {
                        cs.set_strip_scene(img);
                    } else {
                        cs.set_big_scene(img);
                    }
                }
                fresh = false;
            }
            // Until the loop is ready, the moving parts are drawn live (the big one at 15 frames
            // a second).
            let due = which == 0 || s.anim_at.map_or(true, |a| a.elapsed() >= Duration::from_millis(66));
            let animate = moves && s.loops[bi].is_none() && !paused && due;
            if animate && which == 2 {
                s.anim_at = Some(Instant::now());
            }
            if let Some(buf) = s.scene_job[bi].take() {
                let img = Image::from_rgba8_premultiplied(buf);
                if which == 0 {
                    cs.set_strip_scene(img);
                } else {
                    cs.set_big_scene(img);
                }
            }
            if fresh && !animate {
                if let Some(base) = s.scene_base[bi].as_ref() {
                    let img = to_image(base);
                    if which == 0 {
                        cs.set_strip_scene(img);
                    } else {
                        cs.set_big_scene(img);
                    }
                }
            }
            if animate && !s.scene_job[bi].busy() {
                if let Some(base) = s.scene_base[bi].clone() {
                    s.scene_job[bi].start(move || {
                        let mut pix = (*base).clone();
                        if motion == 1 {
                            cd::draw_scene_anim(&mut pix, scene, live_t, false);
                        } else {
                            cd::draw_scene_anim(&mut pix, scene, anim_t, true);
                        }
                        to_buf(&pix)
                    });
                }
            }
            // The Winamp skin draws its own clock (see skins.rs).
            if scene == Scene::Amp && face == "AMP" && e.skin.get() == "WINAMP" {
                continue;
            }
            // The clock.
            let fi = which + 1;
            let (w, h) = s.sizes[fi];
            let key = format!("{w}x{h}|{sec_key}");
            if let Some(done) = s.face_job[bi].take() {
                if let Some((buf, flip, moving)) = done {
                    s.flip[bi] = flip;
                    s.moving[fi] = moving;
                    let img = Image::from_rgba8_premultiplied(buf);
                    if fi == 1 {
                        cs.set_strip_face(img);
                    } else {
                        cs.set_big_face(img);
                    }
                }
            }
            if w > 0 && h > 0 && (s.keys[fi] != key || s.moving[fi] || slide < 1.0) && !s.face_job[bi].busy() {
                let Some(fonts) = s.fonts.clone() else { continue };
                let mut flip = std::mem::take(&mut s.flip[bi]);
                let (face, ink, pal) = (face.clone(), ink.clone(), pal);
                s.face_job[bi].start(move || {
                    let mut pix = Pixmap::new(w, h)?;
                    let args = FaceArgs { face: &face, ink: &ink, pal: &pal, now, use_24h, centered, slide, slide_dir };
                    let moving = cd::draw_face(&mut pix, &fonts, &mut flip, &args);
                    Some((to_buf(&pix), flip, moving))
                });
                s.keys[fi] = key;
            }
        }

        // The liquid glass clock for party mode (kept ready while the big clock shows, so the
        // party can fade straight to it).
        let (gw, gh) = s.sizes[4];
        let gkey = format!("{gw}x{gh}|{}|{use_24h}", now.timestamp());
        if let Some(Some(buf)) = s.glass_job.take() {
            cs.set_big_glass(Image::from_rgba8_premultiplied(buf));
        }
        if big_on && gw > 0 && gh > 0 && s.keys[4] != gkey && !s.glass_job.busy() {
            if let Some(fonts) = s.fonts.clone() {
                s.glass_job.start(move || {
                    let mut pix = Pixmap::new(gw, gh)?;
                    cd::draw_glass(&mut pix, &fonts, now, use_24h);
                    Some(to_buf(&pix))
                });
                s.keys[4] = gkey;
            }
        }

        // The big clock after 2 minutes without using the computer, while music plays.
        if s.idle_checked.map_or(true, |t| t.elapsed() >= Duration::from_secs(5)) && !big_on && ui.get_page() == 0 && player().now.with(|n| n.is_playing) {
            s.idle_checked = Some(Instant::now());
            let own = s.last_active.map_or(u64::MAX, |t| t.elapsed().as_millis() as u64);
            if idle_ms().min(own) >= IDLE_MS {
                drop(s);
                show_big(&ui, false);
            }
        }
    });
}
