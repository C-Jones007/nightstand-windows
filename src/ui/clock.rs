//! The clock: draws the strip and the big clock (via clockdraw), the clock menu, the big clock
//! after 2 minutes idle while music plays, and full screen.

use super::clockdraw::{self as cd, FaceArgs, Fonts, FlipState, Scene};
use super::look;
use crate::audio::player::player;
use crate::core::engine::engine;
use crate::{AppWindow, ClockState, FaceChip, InkDot, PartyState, SceneRow};
use chrono::Local;
use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel, Weak};
use std::cell::RefCell;
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;

const IDLE_MS: u64 = 120_000;

#[derive(Default)]
struct St {
    fonts: Option<Fonts>,
    fonts_tried: bool,
    /// Physical sizes of: strip picture, strip clock, big picture, big clock, big glass clock.
    sizes: [(u32, u32); 5],
    /// What each canvas shows now (redraw when this changes).
    keys: [String; 5],
    moving: [bool; 4],
    /// The still parts of the strip and big pictures (the moving parts go on a copy each frame).
    scene_base: [Option<Pixmap>; 2],
    /// When the pictures started moving (their clock).
    started: Option<Instant>,
    /// When the big picture last moved.
    anim_at: Option<Instant>,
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

fn to_image(p: &Pixmap) -> Image {
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(p.data(), p.width(), p.height());
    Image::from_rgba8_premultiplied(buf)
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
        // soft, moving pictures behind them are drawn at 0.75× to keep the animation light.
        let k = ui.window().scale_factor() * [0.75, 2.0, 0.75, 1.5, 1.5][which.clamp(0, 4) as usize];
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
            s.fonts = Fonts::load();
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

        let anim_t = s.started.get_or_insert_with(Instant::now).elapsed().as_secs_f32() % 3600.0;
        for (which, on, centered) in [(0usize, strip_on, false), (2, big_on, true)] {
            if !on {
                continue;
            }
            // The picture: its still parts are drawn once, its moving parts every frame on top
            // (not while party mode covers the big one).
            let (w, h) = s.sizes[which];
            let key = format!("{w}x{h}|{}|{:?}", pal.name, scene);
            let bi = which / 2;
            let mut fresh = false;
            if w > 0 && h > 0 && s.keys[which] != key {
                if let Some(mut pix) = Pixmap::new(w, h) {
                    cd::draw_scene(&mut pix, scene, &pal, which == 0);
                    s.scene_base[bi] = Some(pix);
                    fresh = true;
                }
                s.keys[which] = key;
            }
            // The big one moves at 15 frames a second (it is slow, soft motion) to keep the CPU low.
            let due = which == 0 || s.anim_at.map_or(true, |a| a.elapsed() >= Duration::from_millis(66));
            let animate = cd::scene_moves(scene) && !(which == 2 && party_on) && due;
            if animate && which == 2 {
                s.anim_at = Some(Instant::now());
            }
            if fresh || animate {
                if let Some(base) = s.scene_base[bi].as_ref() {
                    let img = if animate {
                        let mut pix = base.clone();
                        cd::draw_scene_anim(&mut pix, scene, anim_t);
                        to_image(&pix)
                    } else {
                        to_image(base)
                    };
                    if which == 0 {
                        cs.set_strip_scene(img);
                    } else {
                        cs.set_big_scene(img);
                    }
                }
            }
            // The clock.
            let fi = which + 1;
            let (w, h) = s.sizes[fi];
            let key = format!("{w}x{h}|{sec_key}");
            if w > 0 && h > 0 && (s.keys[fi] != key || s.moving[fi] || slide < 1.0) {
                let Some(fonts) = s.fonts.take() else { continue };
                if let Some(mut pix) = Pixmap::new(w, h) {
                    let args = FaceArgs { face: &face, ink: &ink, pal: &pal, now, use_24h, centered, slide, slide_dir };
                    let mut flip = std::mem::take(&mut s.flip[which / 2]);
                    s.moving[fi] = cd::draw_face(&mut pix, &fonts, &mut flip, &args);
                    s.flip[which / 2] = flip;
                    let img = to_image(&pix);
                    if fi == 1 {
                        cs.set_strip_face(img);
                    } else {
                        cs.set_big_face(img);
                    }
                }
                s.fonts = Some(fonts);
                s.keys[fi] = key;
            }
        }

        // The liquid glass clock for party mode (kept ready while the big clock shows, so the
        // party can fade straight to it).
        let (gw, gh) = s.sizes[4];
        let gkey = format!("{gw}x{gh}|{}|{use_24h}", now.timestamp());
        if big_on && gw > 0 && gh > 0 && s.keys[4] != gkey {
            if let (Some(fonts), Some(mut pix)) = (s.fonts.as_ref(), Pixmap::new(gw, gh)) {
                cd::draw_glass(&mut pix, fonts, now, use_24h);
                cs.set_big_glass(to_image(&pix));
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
