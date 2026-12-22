//! The window's place in Windows: the tray icon (click to open, right-click for the controls),
//! the app icon in the theme's colours, the title, where the window was, closing to the tray,
//! keyboard shortcuts and commands from a second start (--play, --skin:AMP …).

use super::look::{self, Palette};
use crate::audio::player::player;
use crate::core::engine::engine;
use crate::{AppWindow, Theme};
use slint::{CloseRequestResponse, ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, Weak};
use std::cell::RefCell;
use std::time::Duration;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

struct Tray {
    icon: TrayIcon,
    open: MenuItem,
    prev: MenuItem,
    play: MenuItem,
    next: MenuItem,
    quit: MenuItem,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static TIMER: Timer = Timer::default();
    static BOUNDS_DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The app's icon: a rounded square, a ring in the accent colour and a play triangle.
pub fn app_icon(p: &Palette, size: u32) -> Option<Pixmap> {
    let mut pix = Pixmap::new(size, size)?;
    let s = size as f32 / 256.0;
    let t = Transform::from_scale(s, s);
    let col = |argb: u32| tiny_skia::Color::from_rgba8((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, 255);
    let paint = |argb: u32| {
        let mut p = Paint::default();
        p.set_color(col(argb));
        p.anti_alias = true;
        p
    };
    let bg = if p.dark { p.bg } else { 0xFF111214 };
    if let Some(r) = super::clockdraw::round_rect(0.0, 0.0, 256.0, 256.0, 40.0) {
        pix.fill_path(&r, &paint(bg), FillRule::Winding, t, None);
    }
    if let Some(c) = PathBuilder::from_circle(128.0, 128.0, 80.0) {
        pix.stroke_path(&c, &paint(p.accent), &Stroke { width: 20.0, ..Default::default() }, t, None);
    }
    let mut pb = PathBuilder::new();
    pb.move_to(108.0, 92.0);
    pb.line_to(164.0, 128.0);
    pb.line_to(108.0, 164.0);
    pb.close();
    if let Some(tri) = pb.finish() {
        pix.fill_path(&tri, &paint(0xFFF3F1EC), FillRule::Winding, t, None);
    }
    Some(pix)
}

/// Straight (not premultiplied) RGBA bytes of a pixmap.
fn rgba(p: &Pixmap) -> Vec<u8> {
    p.pixels().iter().flat_map(|c| {
        let c = c.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect()
}

fn set_icons(ui: &AppWindow) {
    let p = look::named(&engine().theme.get());
    if let Some(pix) = app_icon(&p, 256) {
        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(pix.data(), 256, 256);
        ui.set_app_icon(Image::from_rgba8_premultiplied(buf));
    }
    if let Some(pix) = app_icon(&p, 64) {
        TRAY.with(|t| {
            if let Some(t) = t.borrow().as_ref() {
                if let Ok(i) = tray_icon::Icon::from_rgba(rgba(&pix), 64, 64) {
                    let _ = t.icon.set_icon(Some(i));
                }
            }
        });
    }
}

pub fn wire(ui: &AppWindow) {
    // The tray icon and its menu.
    let p = look::named(&engine().theme.get());
    let (open, prev, play, next, quit) = (
        MenuItem::new("Open Nightstand", true, None),
        MenuItem::new("Previous", true, None),
        MenuItem::new("Play", true, None),
        MenuItem::new("Next", true, None),
        MenuItem::new("Quit", true, None),
    );
    let menu = Menu::new();
    let _ = menu.append_items(&[&open, &PredefinedMenuItem::separator(), &prev, &play, &next, &PredefinedMenuItem::separator(), &quit]);
    let icon = app_icon(&p, 64).and_then(|pix| tray_icon::Icon::from_rgba(rgba(&pix), 64, 64).ok());
    let mut b = TrayIconBuilder::new().with_menu(Box::new(menu)).with_menu_on_left_click(false).with_tooltip("Nightstand Player");
    if let Some(i) = icon {
        b = b.with_icon(i);
    }
    match b.build() {
        Ok(icon) => TRAY.with(|t| *t.borrow_mut() = Some(Tray { icon, open, prev, play, next, quit })),
        Err(e) => crate::core::log::w("Tray", format!("no tray icon: {e}")),
    }
    set_icons(ui);
    let w = ui.as_weak();
    engine().theme.on_change(move |_| {
        let w = w.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                set_icons(&ui);
            }
        });
    });
    // Title and tray text follow the song.
    let w = ui.as_weak();
    player().now.watch(move |n| {
        let title = match &n.track {
            Some(t) if t.artist.is_empty() => t.title.clone(),
            Some(t) => format!("{} – {}", t.title, t.artist),
            None => "Nightstand Player".into(),
        };
        let playing = n.play_when_ready;
        let w = w.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_window_title(title.clone().into());
            }
            TRAY.with(|t| {
                if let Some(t) = t.borrow().as_ref() {
                    t.play.set_text(if playing { "Pause" } else { "Play" });
                    let tip: String = if title.chars().count() > 63 { title.chars().take(62).collect::<String>() + "…" } else { title.clone() };
                    let _ = t.icon.set_tooltip(Some(tip));
                }
            });
        });
    });
    // Tray clicks and menu picks.
    let w = ui.as_weak();
    TIMER.with(|t| t.start(TimerMode::Repeated, Duration::from_millis(120), move || poll_tray(&w)));

    // Closing the window: keep playing in the tray (Settings), or quit.
    let w = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = w.upgrade() {
            save_bounds(&ui);
        }
        if engine().prefs.play_after_close() {
            CloseRequestResponse::HideWindow
        } else {
            self::quit();
            CloseRequestResponse::HideWindow
        }
    });
}

fn poll_tray(w: &Weak<AppWindow>) {
    let Some(ui) = w.upgrade() else { return };
    while let Ok(e) = TrayIconEvent::receiver().try_recv() {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            show_window(&ui);
        }
    }
    while let Ok(e) = MenuEvent::receiver().try_recv() {
        let which = TRAY.with(|t| {
            t.borrow().as_ref().map(|t| {
                if e.id == *t.open.id() {
                    1
                } else if e.id == *t.prev.id() {
                    2
                } else if e.id == *t.play.id() {
                    3
                } else if e.id == *t.next.id() {
                    4
                } else if e.id == *t.quit.id() {
                    5
                } else {
                    0
                }
            })
        });
        match which.unwrap_or(0) {
            1 => show_window(&ui),
            2 => ui.invoke_prev(),
            3 => ui.invoke_play_pause(),
            4 => ui.invoke_next(),
            5 => {
                save_bounds(&ui);
                quit();
            }
            _ => {}
        }
    }
}

pub fn quit() {
    TRAY.with(|t| t.borrow_mut().take());
    let _ = slint::quit_event_loop();
}

/// This app's main window handle (found among this process's windows).
fn hwnd() -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, GetClassNameW};
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        if pid == std::process::id() {
            let mut name = [0u16; 64];
            let n = unsafe { GetClassNameW(h, &mut name) } as usize;
            let class = String::from_utf16_lossy(&name[..n]);
            // winit's windows (the tray uses its own hidden ones).
            if class.starts_with("Window Class") || class.contains("winit") {
                unsafe { *(l.0 as *mut isize) = h.0 as isize };
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut found: isize = 0;
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut isize as isize));
    }
    (found != 0).then(|| HWND(found as _))
}

/// True if the main window can be seen (not closed to the tray, not minimised). Drawing that
/// nobody can see (skins, clock, party) stops while this is false.
pub fn window_shown() -> bool {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindow, IsWindowVisible};
    static CACHE: AtomicIsize = AtomicIsize::new(0);
    let mut h = windows::Win32::Foundation::HWND(CACHE.load(Ordering::Relaxed) as _);
    if h.0.is_null() || !unsafe { IsWindow(Some(h)) }.as_bool() {
        match hwnd() {
            Some(found) => {
                CACHE.store(found.0 as isize, Ordering::Relaxed);
                h = found;
            }
            None => return true, // not found: keep drawing, as before
        }
    }
    unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }
}

/// Puts the screen-scale fix on the main window.
pub fn hook_window() {
    match hwnd() {
        Some(h) => super::dpifix::install(h),
        None => crate::core::log::w("DpiFix", "main window not found"),
    }
}

pub fn show_window(ui: &AppWindow) {
    let first = !ui.window().is_visible() && !BOUNDS_DONE.with(|b| b.replace(true));
    let _ = ui.show();
    if first {
        restore_bounds(ui);
    }
    hook_window();
    if let Some(h) = hwnd() {
        use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }
}

// ---- Window position -------------------------------------------------------------------------

fn work_area() -> (f32, f32, f32, f32) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut r = RECT::default();
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut r as *mut RECT as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.is_ok();
    if ok {
        (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32)
    } else {
        (0.0, 0.0, 1920.0, 1040.0)
    }
}

pub(super) fn dpi_scale() -> f32 {
    use windows::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, LOGPIXELSX};
    let d = unsafe {
        let dc = GetDC(None);
        let d = GetDeviceCaps(Some(dc), LOGPIXELSX);
        ReleaseDC(None, dc);
        d
    };
    if d == 0 {
        1.0
    } else {
        d as f32 / 96.0
    }
}

/// Room the title bar and borders take around the inside of the window (logical pixels).
const FW: f32 = 16.0;
const FH: f32 = 39.0;

/// Puts the window where it was last time (in logical pixels, like the C# app), or a size that
/// fits the screen.
pub fn restore_bounds(ui: &AppWindow) {
    BOUNDS_DONE.with(|b| b.set(true));
    let (ax, ay, aw, ah) = work_area();
    let k = dpi_scale();
    let saved = engine().prefs.window_bounds();
    let v: Vec<&str> = saved.split(',').collect();
    let nums: Vec<f32> = v.iter().take(4).filter_map(|x| x.trim().parse().ok()).collect();
    if nums.len() == 4 && nums[2] > 200.0 && nums[3] > 200.0 {
        // Saved sizes are the outside of the window (title bar and border too), like the C# app.
        let (x, y, w, h) = (nums[0] * k, nums[1] * k, nums[2] * k - FW * k, nums[3] * k - FH * k);
        // Still on the screen?
        if x + w > ax + 50.0 && y + h > ay + 50.0 && x < ax + aw - 50.0 && y < ay + ah - 50.0 {
            let (w, h) = (w.min(aw - FW * k), h.min(ah - FH * k));
            let x = x.min(ax + aw - w - FW * k).max(ax);
            let y = y.min(ay + ah - h - FH * k).max(ay);
            ui.window().set_position(slint::PhysicalPosition::new(x as i32, y as i32));
            ui.window().set_size(slint::PhysicalSize::new(w as u32, h as u32));
            if v.get(4) == Some(&"max") {
                ui.window().set_maximized(true);
            }
            return;
        }
    }
    // First start: 1180 × 680, or smaller to fit the screen, in the middle.
    let w = (1180.0 * k).min(aw * 0.94 - FW * k);
    let h = (680.0 * k).min(ah * 0.94 - FH * k);
    ui.window().set_size(slint::PhysicalSize::new(w as u32, h as u32));
    ui.window().set_position(slint::PhysicalPosition::new((ax + (aw - w) / 2.0) as i32, (ay + (ah - h - FH * k) / 2.0) as i32));
}

pub fn save_bounds(ui: &AppWindow) {
    let win = ui.window();
    if win.is_fullscreen() || win.is_minimized() || !win.is_visible() {
        return;
    }
    let k = win.scale_factor();
    let max = win.is_maximized();
    if max {
        // Keep the old normal size; just mark it maximised.
        let old = engine().prefs.window_bounds();
        let parts: Vec<&str> = old.split(',').take(4).collect();
        if parts.len() == 4 {
            engine().prefs.set_window_bounds(&format!("{},max", parts.join(",")));
        }
        return;
    }
    let p = win.position();
    let s = win.size();
    engine().prefs.set_window_bounds(&format!("{},{},{},{},", (p.x as f32 / k).round(), (p.y as f32 / k).round(), (s.width as f32 / k + FW).round(), (s.height as f32 / k + FH).round()));
}

// ---- Keys -------------------------------------------------------------------------------------

/// Shortcuts: Space, Ctrl+F, Ctrl+→/←, Ctrl+L, Ctrl+R, Ctrl+P, Ctrl+comma, Ctrl+↑/↓.
pub fn key(ui: &AppWindow, k: &str) -> bool {
    // With Ctrl held, some keyboards send a control character (Ctrl+F = 0x06) instead of the letter.
    let fixed;
    let k = match k.strip_prefix("ctrl+").and_then(|r| r.chars().next().filter(|c| (*c as u32) >= 1 && (*c as u32) <= 26 && r.chars().count() == 1)) {
        Some(c) => {
            fixed = format!("ctrl+{}", (b'a' + (c as u8) - 1) as char);
            fixed.as_str()
        }
        None => k,
    };
    let lower = k.to_lowercase();
    let k = lower.as_str();
    match k {
        " " => ui.invoke_play_pause(),
        "ctrl+f" => ui.invoke_show_page(1),
        "ctrl+\u{F703}" => ui.invoke_next(),
        "ctrl+\u{F702}" => ui.invoke_prev(),
        "ctrl+l" => ui.invoke_toggle_like(),
        "ctrl+r" => ui.invoke_toggle_repeat(),
        "ctrl+p" => {
            ui.set_menu_from_bar(false);
            ui.invoke_open_menu();
        }
        "ctrl+," => ui.invoke_show_page(2),
        "ctrl+\u{F700}" | "ctrl+\u{F701}" => {
            let up = k.ends_with('\u{F700}');
            let v = (ui.get_volume() + if up { 0.05 } else { -0.05 }).clamp(0.0, 1.0);
            ui.set_volume(v);
            ui.invoke_set_volume(v);
        }
        _ => return false,
    }
    true
}

// ---- Commands from a second start ---------------------------------------------------------------

pub fn run_command(ui: &AppWindow, cmd: &str) {
    let e = engine();
    match cmd {
        "--play" => ui.invoke_play_pause(),
        "--next" => ui.invoke_next(),
        "--prev" => ui.invoke_prev(),
        s if s.starts_with("--playid:") => {
            // Plays one YouTube Music song by its id (for testing and shortcuts).
            let t = crate::core::track::Track::new("Test song", "", None, Some(s[9..].to_string()), None, crate::core::track::Source::Search);
            std::thread::spawn(move || player().set_queue(vec![t], 0, true));
        }
        #[cfg(debug_assertions)]
        "--testqueue" => {
            // Test copy only: 30 made-up songs in the queue, not playing (to look at the skins' lists).
            let q: Vec<_> = (1..=30).map(|k| crate::core::track::Track::new(&format!("Test song {k}"), "Test Artist", None, None, None, crate::core::track::Source::Search)).collect();
            std::thread::spawn(move || player().set_queue(q, 0, false));
        }
        s if s.starts_with("--skin:") => {
            e.set_skin(&s[7..]);
            show_window(ui);
        }
        s if s.starts_with("--theme:") => {
            e.set_theme(&s[8..]);
            show_window(ui);
        }
        s if s.starts_with("--scene:") => {
            e.set_clock_scene(if &s[8..] == "none" { "" } else { &s[8..] });
            show_window(ui);
        }
        s if s.starts_with("--clockmotion:") => {
            ui.global::<crate::SettingsState>().invoke_set_clock_motion(s[14..].parse().unwrap_or(0));
            show_window(ui);
        }
        s if s.starts_with("--page:") => {
            show_window(ui);
            ui.set_page(s[7..].parse().unwrap_or(0));
        }
        "--signin:youtube" | "--signin:spotify" => {
            show_window(ui);
            ui.global::<crate::SettingsState>().invoke_sign_in(cmd.ends_with("spotify"));
        }
        "--bigclock" => {
            show_window(ui);
            super::clock::show_big(ui, false);
        }
        "--party:strobe" | "--party:geiss" => {
            show_window(ui);
            super::clock::show_big(ui, false);
            super::party::start(ui, cmd.ends_with("geiss"));
        }
        "--home" => {
            show_window(ui);
            super::clock::leave_big(ui);
            ui.set_page(0);
        }
        "--settings" => {
            show_window(ui);
            super::clock::leave_big(ui);
            ui.set_page(2);
        }
        "--search" => {
            show_window(ui);
            super::clock::leave_big(ui);
            ui.set_page(1);
        }
        "--quit" => {
            save_bounds(ui);
            quit();
        }
        _ => show_window(ui),
    }
}

/// Theme colours for anything outside Slint that needs them.
#[allow(dead_code)]
pub fn theme(ui: &AppWindow) -> Theme<'_> {
    ui.global::<Theme>()
}
