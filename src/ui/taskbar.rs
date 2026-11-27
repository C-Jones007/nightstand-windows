//! The taskbar player: a small card on the Windows taskbar, in the place of the Widgets (weather)
//! button (turn Widgets off in Windows' taskbar settings first). It shows the cover, the song
//! name and "Playing / Paused" (and a heart when liked). With the mouse on it, it grows upwards
//! into a player: cover, name, artists, time slider, previous / play / next, like and repeat.
//!
//! Idea and placement from MechanicWB's now-playing-taskbar-widget (MIT licence): a top-most
//! tool window owned by the taskbar, so it stays above it. Drawn with tiny-skia as a layered
//! window (see-through corners). It runs on its own thread with its own message loop.

use super::clockdraw::{c, Fonts, Weight};
use super::look;
use super::skindraw::{self as sd, Ctx};
use crate::audio::player::player;
use crate::core::engine::engine;
use crate::core::log;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Instant;
use tiny_skia::{Pixmap, Transform};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Is the thread running (the setting is on)?
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Our window (0 when there is none).
static HWND_NOW: AtomicIsize = AtomicIsize::new(0);

// Sizes in logical pixels.
const STRIP_W: f32 = 230.0;
const STRIP_H: f32 = 40.0;
const CARD_W: f32 = 300.0;
const CARD_H: f32 = 196.0;
const GAP: f32 = 10.0;
const GROW_MS: f32 = 160.0;

/// Turns the taskbar player on or off (from the setting, and at start).
pub fn set_enabled(on: bool) {
    if on {
        if !RUNNING.swap(true, Ordering::SeqCst) {
            std::thread::Builder::new().name("taskbar".into()).spawn(run_loop).ok();
        }
    } else if RUNNING.swap(false, Ordering::SeqCst) {
        let h = HWND_NOW.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// True if Windows' own Widgets button is on (then ours sits on top of it).
pub fn windows_widgets_on() -> bool {
    reg_dword(w!("TaskbarDa")).unwrap_or(1) != 0
}

/// True if the taskbar icons are in the middle (Windows 11 default).
fn centred() -> bool {
    reg_dword(w!("TaskbarAl")).unwrap_or(1) != 0
}

fn reg_dword(name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut n = 4u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"), name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as _), Some(&mut n)) };
    r.is_ok().then_some(v)
}

// ---- The thread --------------------------------------------------------------------------------

/// Makes the window and runs it. When Explorer restarts (the taskbar goes away, and our window
/// with it), waits for the new taskbar and starts again.
fn run_loop() {
    while RUNNING.load(Ordering::SeqCst) {
        if unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.is_err() {
            std::thread::sleep(std::time::Duration::from_secs(1));
            continue;
        }
        if let Err(e) = unsafe { run_window() } {
            log::w("Taskbar", format!("taskbar player failed: {e}"));
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        HWND_NOW.store(0, Ordering::SeqCst);
        if RUNNING.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
}

struct St {
    fonts: Option<Fonts>,
    k: f32,
    hover: bool,
    /// 0 = small strip, 1 = full card (moves between them for the grow animation).
    grow: f32,
    grow_from: (f32, Instant),
    drag: Option<f32>,
    cover_url: Option<String>,
    cover: Option<Pixmap>,
    cover_tries: u8,
    hidden: bool,
    /// The strip's place on screen (physical pixels): left, top.
    at: (i32, i32),
    last_key: String,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St { fonts: None, k: 1.0, hover: false, grow: 0.0, grow_from: (0.0, Instant::now()), drag: None, cover_url: None, cover: None, cover_tries: 0, hidden: false, at: (0, 0), last_key: String::new() });
}

const TIMER: usize = 1;

unsafe fn run_window() -> windows::core::Result<()> {
    let tray = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }?;
    let inst = unsafe { GetModuleHandleW(None) }?;
    let class = w!("NightstandTaskbarPlayer");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, hCursor: unsafe { LoadCursorW(None, IDC_HAND) }.unwrap_or_default(), ..Default::default() };
    unsafe { RegisterClassW(&wc) };
    ST.with(|s| {
        let mut s = s.borrow_mut();
        if s.fonts.is_none() {
            s.fonts = Fonts::load();
        }
        s.grow = 0.0;
        s.hover = false;
        s.last_key.clear();
    });
    // Owned by the taskbar (stays above it), top-most, never takes the keyboard, no taskbar button.
    let hwnd = unsafe {
        CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, class, &HSTRING::from("Nightstand taskbar player"), WS_POPUP, 0, 0, 10, 10, Some(tray), None, Some(inst.into()), None)
    }?;
    HWND_NOW.store(hwnd.0 as isize, Ordering::SeqCst);
    unsafe {
        SetTimer(Some(hwnd), TIMER, 50, None);
    }
    tick(hwnd);
    log::i("Taskbar", "taskbar player on");
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    log::i("Taskbar", "taskbar player off");
    Ok(())
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pt = || {
        let k = ST.with(|s| s.borrow().k);
        ((lp.0 & 0xFFFF) as i16 as f32 / k, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / k)
    };
    match msg {
        WM_TIMER => {
            tick(h);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let (x, y) = pt();
            click(h, x, y);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = pt();
            let dragging = ST.with(|s| s.borrow().drag.is_some());
            if dragging {
                let f = slider_frac(x, y);
                ST.with(|s| s.borrow_mut().drag = Some(f));
                paint(h, true);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(f) = ST.with(|s| s.borrow_mut().drag.take()) {
                unsafe {
                    let _ = ReleaseCapture();
                }
                let p = player();
                let d = p.now.with(|n| n.duration_ms);
                if d > 0 {
                    p.seek_to((f * d as f32) as i64);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            // Wheel = volume, like the app's own volume slider.
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f64 / 120.0;
            let p = player();
            p.set_volume((p.volume() + delta * 0.05).clamp(0.0, 1.0));
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(Some(h), TIMER);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

// ---- Place, hover and the grow animation --------------------------------------------------------

/// Runs every 50 ms: follows the taskbar, hides for full-screen apps, checks the mouse and redraws.
fn tick(h: HWND) {
    let Ok(tray) = (unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }) else { return };
    let mut tr = RECT::default();
    unsafe {
        let _ = GetWindowRect(tray, &mut tr);
    }
    let dpi = unsafe { GetDpiForWindow(tray) };
    let k = if dpi > 0 { dpi as f32 / 96.0 } else { super::shell::dpi_scale() };
    let band = (tr.bottom - tr.top).max(1);
    let (sw, sh) = ((STRIP_W * k) as i32, (STRIP_H * k) as i32);
    // Where the Widgets button sits: far left when the icons are centred; else left of the
    // clock and tray icons.
    let x = if centred() {
        tr.left + (8.0 * k) as i32
    } else {
        let mut nr = RECT { left: tr.right - (300.0 * k) as i32, ..Default::default() };
        if let Ok(n) = unsafe { FindWindowExW(Some(tray), None, w!("TrayNotifyWnd"), None) } {
            unsafe {
                let _ = GetWindowRect(n, &mut nr);
            }
        }
        nr.left - sw - (8.0 * k) as i32
    };
    let y = tr.top + (band - sh) / 2;

    // Hidden while a full-screen app (a game, a video) is in front.
    let full = fullscreen_in_front(tray);
    let mut cur = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cur);
    }
    let (now, need_paint) = ST.with(|s| {
        let mut s = s.borrow_mut();
        s.k = k;
        s.at = (x, y);
        // Mouse inside the strip, or inside the card while it is open.
        let (cw, ch, gap) = ((CARD_W * k) as i32, (CARD_H * k) as i32, (GAP * k) as i32);
        let in_strip = cur.x >= x && cur.x < x + sw && cur.y >= y && cur.y < y + sh;
        let in_card = s.grow > 0.5 && cur.x >= x && cur.x < x + cw && cur.y >= y - gap - ch && cur.y < y;
        let hover = !full && (in_strip || in_card || s.drag.is_some());
        if hover != s.hover {
            s.hover = hover;
            s.grow_from = (s.grow, Instant::now());
        }
        let target = if s.hover { 1.0 } else { 0.0 };
        let moving = s.grow != target;
        if moving {
            let t = (s.grow_from.1.elapsed().as_secs_f32() * 1000.0 / GROW_MS).min(1.0);
            s.grow = s.grow_from.0 + (target - s.grow_from.0) * t;
        }
        let changed_hidden = s.hidden != full;
        s.hidden = full;
        (Instant::now(), moving || changed_hidden)
    });
    let _ = now;
    if full {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
        return;
    }
    paint(h, need_paint);
}

/// True when the window in front covers its whole screen (and is not the desktop or taskbar).
fn fullscreen_in_front(tray: HWND) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || fg == tray {
        return false;
    }
    let mut cls = [0u16; 64];
    let n = unsafe { GetClassNameW(fg, &mut cls) } as usize;
    let cls = String::from_utf16_lossy(&cls[..n]);
    if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "NightstandTaskbarPlayer") {
        return false;
    }
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(fg, &mut r);
    }
    let mon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        return false;
    }
    r.left <= mi.rcMonitor.left && r.top <= mi.rcMonitor.top && r.right >= mi.rcMonitor.right && r.bottom >= mi.rcMonitor.bottom
}

// ---- Drawing -----------------------------------------------------------------------------------

/// What the card shows now; drawn again only when this changes (or force).
fn key_now(grow: f32, drag: Option<f32>) -> String {
    let n = player().now.get();
    let liked = n.track.as_ref().is_some_and(|t| engine().liked.with(|l| l.contains(&t.id())));
    let pos = if grow > 0.0 { n.position_ms / 500 } else { 0 };
    format!("{:?}|{}|{}|{}|{}|{}|{:.3}|{:?}|{}", n.track.as_ref().map(|t| t.id()), n.play_when_ready, liked, n.repeat_one, pos, n.duration_ms, grow, drag, engine().theme.get())
}

fn paint(h: HWND, force: bool) {
    // The cover: load it (download if needed) when the song changes.
    let art = player().now.with(|n| n.track.as_ref().and_then(|t| t.art.clone()));
    let need_cover = ST.with(|s| {
        let mut s = s.borrow_mut();
        if art != s.cover_url {
            s.cover_url = art.clone();
            s.cover = None;
            s.cover_tries = 0;
        }
        s.cover.is_none() && s.cover_tries < 3
    });
    if need_cover {
        if let Some(u) = &art {
            let e = engine();
            let pix = e.store.cover(&e.http, Some(u)).and_then(|p| std::fs::read(p).ok()).and_then(|b| super::skins::decode_pixmap(&b, 300));
            ST.with(|s| {
                let mut s = s.borrow_mut();
                s.cover_tries += 1;
                s.cover = pix;
            });
        }
    }

    ST.with(|s| {
        let mut s = s.borrow_mut();
        let key = key_now(s.grow, s.drag);
        if !force && key == s.last_key {
            return;
        }
        s.last_key = key;
        let k = s.k;
        let g = ease(s.grow);
        // The window: the strip at the bottom, the card above it while open.
        let (ww, wh) = if s.grow > 0.0 { (CARD_W, CARD_H * g + GAP * g + STRIP_H) } else { (STRIP_W, STRIP_H) };
        let (pw, ph) = ((ww * k).ceil() as u32, (wh * k).ceil() as u32);
        let Some(mut pix) = Pixmap::new(pw.max(1), ph.max(1)) else { return };
        let Some(fonts) = s.fonts.as_ref() else { return };
        let pal = look::named(&engine().theme.get());
        {
            let mut cx = Ctx { pix: &mut pix, t: Transform::from_scale(k, k), k, fonts, cover: s.cover.as_ref(), pal, layer: sd::ALL };
            let strip_y = wh - STRIP_H;
            draw_strip(&mut cx, strip_y, s.hover);
            if g > 0.01 {
                let ch = CARD_H * g;
                sd::clipped(&mut cx, 0.0, 0.0, CARD_W, ch, |cx| draw_card(cx, ch - CARD_H, s.drag));
            }
        }
        let (x, y) = (s.at.0, s.at.1 + (STRIP_H * k) as i32 - ph as i32);
        drop(s);
        present(h, &pix, x, y);
    });
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

fn col(argb: u32, a: u8) -> tiny_skia::Color {
    let mut x = c(argb);
    x.set_alpha(a as f32 / 255.0);
    x
}

/// The small strip on the taskbar: cover, name, and "Playing / Paused" with a heart if liked.
fn draw_strip(cx: &mut Ctx, y: f32, hover: bool) {
    let pal = cx.pal;
    let n = player().now.get();
    let bg = if hover { col(pal.surface, 0xF2) } else { col(pal.bg, 0xF0) };
    sd::fill_round(cx, 0.0, y, STRIP_W, STRIP_H, 8.0, &super::clockdraw::solid(bg));
    sd::draw_cover(cx, 4.0, y + 4.0, 32.0, 32.0, 6.0);
    let Some(t) = n.track.as_ref() else {
        let tt = sd::txt(cx, "Nightstand", 13.0, Weight::Semi, STRIP_W - 52.0);
        sd::put(cx, &tt, 44.0, y + 4.0, c(pal.text));
        let st = sd::txt(cx, "Nothing playing", 11.0, Weight::Normal, STRIP_W - 52.0);
        sd::put(cx, &st, 44.0, y + 21.0, c(pal.muted));
        return;
    };
    let liked = engine().liked.with(|l| l.contains(&t.id()));
    let tt = sd::txt(cx, &t.title, 13.0, Weight::Semi, STRIP_W - 52.0);
    sd::put(cx, &tt, 44.0, y + 4.0, c(pal.text));
    let mut x = 44.0;
    let state_col = if n.play_when_ready { c(pal.accent) } else { c(pal.muted) };
    sd::play_glyph(cx, x, y + 28.0, 8.0, !n.play_when_ready, state_col);
    x += 12.0;
    let st = sd::txt(cx, if n.play_when_ready { "Playing" } else { "Paused" }, 11.0, Weight::Normal, 80.0);
    sd::put(cx, &st, x, y + 21.0, state_col);
    x += st.width + 8.0;
    if liked {
        sd::heart(cx, x, y + 23.5, 10.0, c(pal.accent));
        x += 14.0;
        let lt = sd::txt(cx, "Liked", 11.0, Weight::Normal, 60.0);
        sd::put(cx, &lt, x, y + 21.0, c(pal.muted));
    }
}

// Card layout (logical, card top = 0).
const COVER: (f32, f32, f32) = (14.0, 14.0, 72.0);
const SLIDER: (f32, f32, f32) = (16.0, 112.0, CARD_W - 32.0);
const ROW_Y: f32 = 160.0;
const BTN_X: [f32; 5] = [44.0, 97.0, 150.0, 203.0, 256.0]; // repeat, previous, play, next, like

/// The open card: cover, name, artists, time slider and the buttons.
fn draw_card(cx: &mut Ctx, top: f32, drag: Option<f32>) {
    let pal = cx.pal;
    let n = player().now.get();
    sd::fill_round(cx, 0.0, top, CARD_W, CARD_H, 12.0, &super::clockdraw::solid(col(pal.surface, 0xFA)));
    sd::stroke_round(cx, 0.5, top + 0.5, CARD_W - 1.0, CARD_H - 1.0, 12.0, col(pal.text, 0x22), 1.0);
    let (cx0, cy0, cs) = COVER;
    sd::draw_cover(cx, cx0, top + cy0, cs, cs, 8.0);
    let tx = cx0 + cs + 14.0;
    let tw = CARD_W - tx - 14.0;
    let (title, artist) = n.track.as_ref().map(|t| (t.title.clone(), t.artist.clone())).unwrap_or_else(|| ("Nothing playing".into(), "Press play for your liked songs".into()));
    let tt = sd::txt(cx, &title, 15.0, Weight::Semi, tw);
    sd::put(cx, &tt, tx, top + 26.0, c(pal.text));
    let at = sd::txt(cx, &artist, 12.0, Weight::Normal, tw);
    sd::put(cx, &at, tx, top + 50.0, c(pal.muted));

    // Time slider.
    let (sx, sy, sw) = SLIDER;
    let f = drag.unwrap_or_else(|| if n.duration_ms > 0 { (n.position_ms as f32 / n.duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 });
    sd::fill_round(cx, sx, top + sy - 2.0, sw, 4.0, 2.0, &super::clockdraw::solid(col(pal.text, 0x30)));
    sd::fill_round(cx, sx, top + sy - 2.0, sw * f, 4.0, 2.0, &super::clockdraw::solid(c(pal.accent)));
    super::clockdraw::dot(cx.pix, sx + sw * f, top + sy, 6.0, c(pal.accent), cx.t);
    let pos = if drag.is_some() { (f * n.duration_ms as f32) as i64 } else { n.position_ms };
    let a = sd::txt(cx, &sd::mmss(pos), 11.0, Weight::Normal, 0.0);
    sd::put(cx, &a, sx, top + sy + 8.0, c(pal.muted));
    let b = sd::txt(cx, &if n.duration_ms > 0 { sd::mmss(n.duration_ms) } else { "--:--".into() }, 11.0, Weight::Normal, 0.0);
    sd::put(cx, &b, sx + sw - b.width, top + sy + 8.0, c(pal.muted));

    // Buttons: repeat, previous, play/pause, next, like.
    let y = top + ROW_Y;
    let liked = n.track.as_ref().is_some_and(|t| engine().liked.with(|l| l.contains(&t.id())));
    repeat_glyph(cx, BTN_X[0], y, if n.repeat_one { c(pal.accent) } else { c(pal.muted) }, n.repeat_one);
    sd::skip_glyph(cx, BTN_X[1], y, 14.0, -1.0, c(pal.text));
    super::clockdraw::dot(cx.pix, BTN_X[2], y, 21.0, c(pal.accent), cx.t);
    sd::play_glyph(cx, BTN_X[2] - if n.play_when_ready { 6.0 } else { 4.0 }, y, 14.0, !n.play_when_ready, c(pal.on_accent));
    sd::skip_glyph(cx, BTN_X[3], y, 14.0, 1.0, c(pal.text));
    if liked {
        sd::heart(cx, BTN_X[4] - 9.0, y - 8.5, 18.0, c(pal.accent));
    } else {
        sd::heart(cx, BTN_X[4] - 9.0, y - 8.5, 18.0, c(pal.muted));
        sd::heart(cx, BTN_X[4] - 7.0, y - 6.5, 14.0, col(pal.surface, 0xFF));
    }
}

/// The repeat sign: a loop with an arrow, and a small "1" when one song repeats.
fn repeat_glyph(cx: &mut Ctx, x: f32, y: f32, color: tiny_skia::Color, one: bool) {
    sd::stroke_round(cx, x - 9.0, y - 6.0, 18.0, 12.0, 4.0, color, 1.8);
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(x + 2.0, y - 10.0);
    pb.line_to(x + 6.0, y - 6.0);
    pb.line_to(x + 2.0, y - 2.0);
    pb.close();
    if let Some(p) = pb.finish() {
        super::clockdraw::fill(cx.pix, &p, &super::clockdraw::solid(color), cx.t);
    }
    if one {
        let t = sd::txt(cx, "1", 9.0, Weight::Bold, 0.0);
        sd::put(cx, &t, x - t.width / 2.0, y - 5.5, color);
    }
}

/// Copies the picture to the window (with its see-through parts) at x, y.
fn present(h: HWND, pix: &Pixmap, x: i32, y: i32) {
    let (w, hh) = (pix.width() as i32, pix.height() as i32);
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -hh, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return;
        };
        // tiny-skia is RGBA (premultiplied); Windows wants BGRA (premultiplied).
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w * hh * 4) as usize);
        for (d, s) in dst.chunks_exact_mut(4).zip(pix.data().chunks_exact(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
        let old = SelectObject(mem, bmp.into());
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let (pos, size, src) = (POINT { x, y }, SIZE { cx: w, cy: hh }, POINT::default());
        let _ = UpdateLayeredWindow(h, Some(screen), Some(&pos), Some(&size), Some(mem), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if !IsWindowVisible(h).as_bool() {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        // Stay above the taskbar.
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

// ---- Clicks ------------------------------------------------------------------------------------

/// x, y in logical pixels from the window's top-left.
fn click(h: HWND, x: f32, y: f32) {
    let (grow, wh) = ST.with(|s| {
        let s = s.borrow();
        let g = ease(s.grow);
        (s.grow, if s.grow > 0.0 { CARD_H * g + GAP * g + STRIP_H } else { STRIP_H })
    });
    let strip_y = wh - STRIP_H;
    if y >= strip_y {
        // The strip opens the app.
        crate::core::commands::send_to_running("--show");
        return;
    }
    if grow < 0.99 {
        return;
    }
    let p = player();
    // Slider (a tall band so it is easy to hit).
    let (sx, sy, sw) = SLIDER;
    if (y - sy).abs() <= 10.0 && x >= sx - 6.0 && x <= sx + sw + 6.0 {
        ST.with(|s| s.borrow_mut().drag = Some(((x - sx) / sw).clamp(0.0, 1.0)));
        unsafe {
            SetCapture(h);
        }
        paint(h, true);
        return;
    }
    if (y - ROW_Y).abs() <= 22.0 {
        let Some(i) = BTN_X.iter().position(|bx| (x - bx).abs() <= 22.0) else { return };
        std::thread::spawn(move || match i {
            0 => p.toggle_repeat(),
            1 => p.previous(),
            2 => {
                if p.now.with(|n| n.track.is_none()) {
                    let l = engine().shuffled_library();
                    if !l.is_empty() {
                        p.set_queue(l, 0, true);
                    }
                } else {
                    p.toggle_play();
                }
            }
            3 => p.next(),
            _ => {
                if let Some(t) = p.now.get().track {
                    engine().toggle_like(&t);
                }
            }
        });
        return;
    }
    // Cover or name: open the app.
    if y < 96.0 {
        crate::core::commands::send_to_running("--show");
    }
}

/// Where along the slider x is (0..1).
fn slider_frac(x: f32, _y: f32) -> f32 {
    let (sx, _, sw) = SLIDER;
    ((x - sx) / sw).clamp(0.0, 1.0)
}
