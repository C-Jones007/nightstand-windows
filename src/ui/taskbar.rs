//! The taskbar player: a small card on the Windows taskbar, in the place of the Widgets (weather)
//! button (turn Widgets off in Windows' taskbar settings first). It shows the cover, the song
//! name and "Playing / Paused" (and a heart when liked). With the mouse on it, it grows upwards
//! into a player: cover, name, artists, volume, time slider, previous / play / next, like and repeat.
//! There is one on every screen's taskbar.
//!
//! Idea and placement from MechanicWB's now-playing-taskbar-widget (MIT licence): a top-most
//! tool window owned by the taskbar, so it stays above it. Drawn with tiny-skia as a layered
//! window (see-through corners). All of them run on one thread with its own message loop.

use super::clockdraw::{c, Fonts, Weight};
use super::look;
use super::skindraw::{self as sd, Ctx};
use crate::audio::player::player;
use crate::core::engine::engine;
use crate::core::log;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;
use tiny_skia::{Pixmap, Transform};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Is the setting on?
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Which start this is (a quick off/on never leaves two threads running).
static GEN: AtomicU32 = AtomicU32::new(0);
/// The thread's id (0 when it is not running), to tell it to stop.
static THREAD: AtomicU32 = AtomicU32::new(0);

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
            let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
            std::thread::Builder::new().name("taskbar".into()).spawn(move || run_loop(gen)).ok();
        }
    } else if RUNNING.swap(false, Ordering::SeqCst) {
        let t = THREAD.load(Ordering::SeqCst);
        if t != 0 {
            unsafe {
                let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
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

/// Runs the players. When Explorer restarts (the taskbars go away, and our windows with them),
/// waits for the new taskbar and starts again.
fn run_loop(gen: u32) {
    let mine = || RUNNING.load(Ordering::SeqCst) && GEN.load(Ordering::SeqCst) == gen;
    while mine() {
        if unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.is_err() {
            std::thread::sleep(std::time::Duration::from_secs(1));
            continue;
        }
        if let Err(e) = unsafe { run_windows(gen) } {
            log::w("Taskbar", format!("taskbar player failed: {e}"));
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        if mine() {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
}

/// What all the players share: fonts, the cover, and the taskbar setting.
struct Shared {
    fonts: Option<Fonts>,
    cover_url: Option<String>,
    cover: Option<Pixmap>,
    /// 0 = not asked, 1 = downloading, 2 = can't be read (stop trying).
    cover_tries: u8,
    /// Taskbar icons centred? (read from the registry every few seconds, not every tick)
    centred: (bool, Option<Instant>),
}

#[derive(Clone, Copy)]
enum Drag {
    /// Moving through the song (0..1 along the time slider).
    Seek(f32),
    /// Changing the volume (applied as it moves).
    Volume,
}

/// One player, on one taskbar.
struct Win {
    /// The taskbar it sits on.
    tray: HWND,
    /// The main taskbar (with the clock and tray icons) or another screen's.
    primary: bool,
    k: f32,
    hover: bool,
    /// 0 = small strip, 1 = full card (moves between them for the grow animation).
    grow: f32,
    grow_from: (f32, Instant),
    drag: Option<Drag>,
    hidden: bool,
    /// The strip's place on screen (physical pixels): left, top.
    at: (i32, i32),
    /// Last frame shown: (strip key, card key, card height in pixels, place).
    last_frame: (u64, u64, i32, (i32, i32)),
    /// The strip and the card, drawn once and kept until what they show changes.
    strip: Option<(u64, Pixmap)>,
    card: Option<(u64, Pixmap)>,
    /// The bitmap handed to Windows (kept, so nothing is made per frame).
    surface: Option<Surface>,
    animating: bool,
    /// Frames drawn in the current animation (test builds log it).
    frames: u32,
}

impl Win {
    fn new(tray: HWND, primary: bool) -> Win {
        Win { tray, primary, k: 1.0, hover: false, grow: 0.0, grow_from: (0.0, Instant::now()), drag: None, hidden: false, at: (0, 0), last_frame: (0, 0, -1, (0, 0)), strip: None, card: None, surface: None, animating: false, frames: 0 }
    }
}

/// A memory bitmap Windows can show directly (BGRA, premultiplied).
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

thread_local! {
    static SHARED: RefCell<Shared> = const { RefCell::new(Shared { fonts: None, cover_url: None, cover: None, cover_tries: 0, centred: (true, None) }) };
    /// The players, by their window.
    static WINS: RefCell<HashMap<isize, Win>> = RefCell::new(HashMap::new());
}

/// Runs f on the player of window h (None if h is not one of ours, e.g. while it is being made).
fn with_win<R>(h: HWND, f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WINS.with(|w| w.borrow_mut().get_mut(&(h.0 as isize)).map(f))
}

const TIMER: usize = 1;
/// Posted to itself while the card grows or shrinks: one frame per screen refresh.
const WM_ANIM: u32 = WM_APP + 1;
const CLASS: PCWSTR = w!("NightstandTaskbarPlayer");

unsafe fn run_windows(gen: u32) -> windows::core::Result<()> {
    let inst = unsafe { GetModuleHandleW(None) }?;
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: CLASS, hCursor: unsafe { LoadCursorW(None, IDC_HAND) }.unwrap_or_default(), ..Default::default() };
    unsafe { RegisterClassW(&wc) };
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        if s.fonts.is_none() {
            s.fonts = Fonts::load();
        }
    });
    THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
    // Turned off between the start and now: stop (the message telling us may have come too early).
    if !RUNNING.load(Ordering::SeqCst) || GEN.load(Ordering::SeqCst) != gen {
        THREAD.store(0, Ordering::SeqCst);
        return Ok(());
    }
    sync_windows();
    // Every second: a player for each taskbar (screens come and go).
    let sync_timer = unsafe { SetTimer(None, 0, 1000, None) };
    log::i("Taskbar", "taskbar player on");
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        if msg.hwnd.is_invalid() && msg.message == WM_TIMER {
            if !sync_windows() {
                break; // the taskbar is gone (Explorer restarting)
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    unsafe {
        let _ = KillTimer(None, sync_timer);
    }
    THREAD.store(0, Ordering::SeqCst);
    let left: Vec<isize> = WINS.with(|w| w.borrow().keys().copied().collect());
    for h in left {
        unsafe {
            let _ = DestroyWindow(HWND(h as _));
        }
    }
    WINS.with(|w| w.borrow_mut().clear());
    log::i("Taskbar", "taskbar player off");
    Ok(())
}

/// Makes a player for each taskbar that has none, and closes the ones whose taskbar went.
/// False when the main taskbar is gone.
fn sync_windows() -> bool {
    let Ok(primary) = (unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }) else { return false };
    let mut trays = vec![(primary, true)];
    // Other screens' taskbars. EnumWindows takes a list first; stepping with FindWindowEx can
    // skip a window when the order changes meanwhile (our players move to the top all the time),
    // which would close and reopen a player.
    unsafe extern "system" fn found(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let mut cls = [0u16; 32];
        let n = unsafe { GetClassNameW(h, &mut cls) } as usize;
        if String::from_utf16_lossy(&cls[..n]) == "Shell_SecondaryTrayWnd" {
            unsafe { &mut *(lp.0 as *mut Vec<(HWND, bool)>) }.push((h, false));
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(found), LPARAM(&mut trays as *mut _ as isize));
    }
    // Close players whose taskbar is gone.
    let gone: Vec<isize> = WINS.with(|w| w.borrow().iter().filter(|(_, v)| !trays.iter().any(|(t, _)| *t == v.tray) || !unsafe { IsWindow(Some(v.tray)) }.as_bool()).map(|(k, _)| *k).collect());
    for h in gone {
        unsafe {
            let _ = DestroyWindow(HWND(h as _));
        }
    }
    // Open players on new taskbars.
    for (tray, is_primary) in trays {
        if WINS.with(|w| w.borrow().values().any(|v| v.tray == tray)) {
            continue;
        }
        let Ok(inst) = (unsafe { GetModuleHandleW(None) }) else { continue };
        // Owned by the taskbar (stays above it), top-most, never takes the keyboard, no taskbar button.
        let made = unsafe { CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, CLASS, &HSTRING::from("Nightstand taskbar player"), WS_POPUP, 0, 0, 10, 10, Some(tray), None, Some(inst.into()), None) };
        match made {
            Ok(h) => {
                WINS.with(|w| w.borrow_mut().insert(h.0 as isize, Win::new(tray, is_primary)));
                unsafe {
                    SetTimer(Some(h), TIMER, 50, None);
                }
                tick(h);
            }
            Err(e) => log::w("Taskbar", format!("taskbar player window: {e}")),
        }
    }
    true
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // A mistake while drawing the taskbar player must not close the whole app (a panic can't
    // leave this function; it would end the process).
    match std::panic::catch_unwind(|| unsafe { handle(h, msg, wp, lp) }) {
        Ok(r) => r,
        Err(_) => {
            log::w("Taskbar", format!("taskbar player error (message {msg:#x}); carrying on"));
            LRESULT(0)
        }
    }
}

unsafe fn handle(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pt = || {
        let k = with_win(h, |s| s.k).unwrap_or(1.0);
        ((lp.0 & 0xFFFF) as i16 as f32 / k, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / k)
    };
    match msg {
        WM_TIMER => {
            if with_win(h, |s| !s.animating).unwrap_or(false) {
                tick(h);
            }
            LRESULT(0)
        }
        WM_ANIM => {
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
            let (x, _) = pt();
            let Some((drag, hover)) = with_win(h, |s| (s.drag, s.hover)) else { return LRESULT(0) };
            match drag {
                Some(Drag::Seek(_)) => {
                    with_win(h, |s| s.drag = Some(Drag::Seek(slider_frac(SLIDER, x))));
                    paint(h);
                }
                Some(Drag::Volume) => {
                    set_volume(slider_frac(VOLUME, x));
                    paint(h);
                }
                // The mouse just came onto the strip: start growing now, not at the next tick.
                None if !hover => tick(h),
                None => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(d) = with_win(h, |s| s.drag.take()).flatten() {
                unsafe {
                    let _ = ReleaseCapture();
                }
                if let Drag::Seek(f) = d {
                    let p = player();
                    let dur = p.now.with(|n| n.duration_ms);
                    if dur > 0 {
                        p.seek_to((f * dur as f32) as i64);
                    }
                }
                paint(h);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            // Wheel = volume, like the app's own volume slider.
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f64 / 120.0;
            let p = player();
            p.set_volume((p.volume() + delta * 0.05).clamp(0.0, 1.0));
            paint(h);
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(Some(h), TIMER);
            }
            WINS.with(|w| w.borrow_mut().remove(&(h.0 as isize)));
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

/// Sets the volume from the slider (only when it moved a whole step, so it is not saved on
/// every small mouse move).
fn set_volume(v: f32) {
    let p = player();
    let v = (v as f64 * 100.0).round() / 100.0;
    if (p.volume() - v).abs() >= 0.005 {
        p.set_volume(v);
    }
}

// ---- Place, hover and the grow animation --------------------------------------------------------

/// Runs every 50 ms: follows its taskbar, hides for full-screen apps, checks the mouse and redraws.
fn tick(h: HWND) {
    let Some((tray, primary)) = with_win(h, |s| (s.tray, s.primary)) else { return };
    if !unsafe { IsWindow(Some(tray)) }.as_bool() {
        return;
    }
    let mut tr = RECT::default();
    unsafe {
        let _ = GetWindowRect(tray, &mut tr);
    }
    let dpi = unsafe { GetDpiForWindow(tray) };
    let k = if dpi > 0 { dpi as f32 / 96.0 } else { super::shell::dpi_scale() };
    let band = (tr.bottom - tr.top).max(1);
    let (sw, sh) = ((STRIP_W * k) as i32, (STRIP_H * k) as i32);
    let centred_now = SHARED.with(|s| {
        let mut s = s.borrow_mut();
        if s.centred.1.is_none_or(|t| t.elapsed().as_secs() >= 3) {
            s.centred = (centred(), Some(Instant::now()));
        }
        s.centred.0
    });
    // Where the Widgets button sits: far left when the icons are centred; else left of the
    // clock and tray icons. Other screens' taskbars only have a clock at the right.
    let x = if centred_now {
        tr.left + (8.0 * k) as i32
    } else if primary {
        let mut nr = RECT { left: tr.right - (300.0 * k) as i32, ..Default::default() };
        if let Ok(n) = unsafe { FindWindowExW(Some(tray), None, w!("TrayNotifyWnd"), None) } {
            unsafe {
                let _ = GetWindowRect(n, &mut nr);
            }
        }
        nr.left - sw - (8.0 * k) as i32
    } else {
        tr.right - sw - (130.0 * k) as i32
    };
    let y = tr.top + (band - sh) / 2;

    // Hidden whenever its taskbar is out of sight (auto-hidden, or under a full-screen video).
    let full = fullscreen_in_front(tray);
    let mut cur = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cur);
    }
    let Some(moving) = with_win(h, |s| {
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
        if s.hidden != full {
            s.last_frame.2 = -1; // show it again when the full-screen app goes
        }
        s.hidden = full;
        if moving {
            s.frames += 1;
        } else if s.frames > 0 {
            #[cfg(debug_assertions)]
            log::i("Taskbar", format!("animation: {} frames in {} ms", s.frames, s.grow_from.1.elapsed().as_millis()));
            s.frames = 0;
        }
        s.animating = moving && !full;
        s.animating
    }) else {
        return;
    };
    if full {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
        return;
    }
    paint(h);
    if !moving && needs_raise(h, tray) {
        // Stay above the taskbar. Only when it has come above us: moving a window to the top
        // 20 times a second made Windows reorder every window, so dragging any window stuttered.
        unsafe {
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
    if moving {
        // Next frame right after the screen's next refresh (smooth, no faster than the screen).
        unsafe {
            let _ = DwmFlush();
            let _ = PostMessageW(Some(h), WM_ANIM, WPARAM(0), LPARAM(0));
        }
    }
}

/// True when this player is no longer top-most, or its taskbar has come above it.
fn needs_raise(h: HWND, tray: HWND) -> bool {
    unsafe {
        if (GetWindowLongW(h, GWL_EXSTYLE) as u32) & WS_EX_TOPMOST.0 == 0 {
            return true;
        }
        // Only the few top-most windows are above us, so this walk is short.
        let mut w = GetWindow(h, GW_HWNDPREV).unwrap_or_default();
        for _ in 0..64 {
            if w.is_invalid() {
                return false;
            }
            if w == tray {
                return true;
            }
            w = GetWindow(w, GW_HWNDPREV).unwrap_or_default();
        }
        false
    }
}

/// True when the window in front covers the whole screen that `tray` is on (and is not the
/// desktop or a taskbar).
/// True when this screen's taskbar can't be seen, so the player must hide too: the taskbar is
/// hidden or slid off the screen (auto-hide), or a window above it in Windows' stacking order
/// covers it (a full-screen video or game, even when another app is the active one).
fn fullscreen_in_front(tray: HWND) -> bool {
    if !unsafe { IsWindowVisible(tray) }.as_bool() {
        return true;
    }
    let mut tr = RECT::default();
    unsafe {
        let _ = GetWindowRect(tray, &mut tr);
    }
    let mon = unsafe { MonitorFromWindow(tray, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        return false;
    }
    let m = mi.rcMonitor;
    // Auto-hide: only a thin line of the taskbar is left on the screen.
    let (iw, ih) = (tr.right.min(m.right) - tr.left.max(m.left), tr.bottom.min(m.bottom) - tr.top.max(m.top));
    if iw < 8 || ih < 8 {
        return true;
    }
    let covers = |r: &RECT, a: &RECT| r.left <= a.left && r.top <= a.top && r.right >= a.right && r.bottom >= a.bottom;
    // Walk the windows from the top down to the taskbar; anything real that covers the taskbar
    // (or the whole screen) means the taskbar is out of sight.
    let mut w = unsafe { GetTopWindow(None) }.ok();
    let mut steps = 0;
    while let Some(cur) = w {
        if cur == tray || steps > 400 {
            break;
        }
        steps += 1;
        w = unsafe { GetWindow(cur, GW_HWNDNEXT) }.ok();
        if !unsafe { IsWindowVisible(cur) }.as_bool() || unsafe { IsIconic(cur) }.as_bool() {
            continue;
        }
        let ex = unsafe { GetWindowLongW(cur, GWL_EXSTYLE) } as u32;
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            continue; // click-through overlays (game bars, screen recorders)
        }
        let mut cloaked = 0u32;
        let _ = unsafe { DwmGetWindowAttribute(cur, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4) };
        if cloaked != 0 {
            continue; // on another virtual desktop, or a hidden Store app
        }
        let mut cls = [0u16; 64];
        let n = unsafe { GetClassNameW(cur, &mut cls) } as usize;
        let cls = String::from_utf16_lossy(&cls[..n]);
        if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "NightstandTaskbarPlayer") {
            continue;
        }
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(cur, &mut r);
        }
        if covers(&r, &tr) || covers(&r, &m) {
            return true;
        }
    }
    // The active window filling this screen hides the taskbar too.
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
    if unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) } != mon {
        return false;
    }
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(fg, &mut r);
    }
    covers(&r, &m)
}

// ---- Drawing -----------------------------------------------------------------------------------

fn hash_of(v: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut hs = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut hs);
    hs.finish()
}

/// Keys for what the strip and the card show; each is drawn again only when its key changes.
fn keys(k: f32, hover: bool, drag: Option<Drag>, has_cover: bool) -> (u64, u64) {
    let p = player();
    let n = p.now.get();
    let id = n.track.as_ref().map(|t| t.id());
    let liked = n.track.as_ref().is_some_and(|t| engine().liked.with(|l| l.contains(&t.id())));
    let theme = engine().theme.get();
    let kb = k.to_bits();
    let seek = match drag {
        Some(Drag::Seek(f)) => Some(f.to_bits()),
        _ => None,
    };
    let vol = (p.volume() * 100.0).round() as i32;
    let strip = hash_of((&id, n.play_when_ready, liked, hover, &theme, kb, has_cover));
    let card = hash_of((&id, n.play_when_ready, liked, n.repeat_one, n.position_ms / 500, n.duration_ms, seek, vol, &theme, kb, has_cover));
    (strip, card)
}

/// The cover: read from disk when saved; if not, download it on another thread (never here: a
/// slow download would freeze the players).
fn load_cover() {
    let art = player().now.with(|n| n.track.as_ref().and_then(|t| t.art.clone()));
    let need = SHARED.with(|s| {
        let mut s = s.borrow_mut();
        if art != s.cover_url {
            s.cover_url = art.clone();
            s.cover = None;
            s.cover_tries = 0;
        }
        s.cover.is_none() && s.cover_tries < 2
    });
    let Some(u) = art.filter(|_| need) else { return };
    let path = engine().store.cover_path(&u);
    if path.exists() {
        let pix = std::fs::read(&path).ok().and_then(|b| super::skins::decode_pixmap(&b, 300));
        SHARED.with(|s| {
            let mut s = s.borrow_mut();
            if pix.is_none() {
                s.cover_tries = 2;
            }
            s.cover = pix;
        });
    } else if SHARED.with(|s| s.borrow().cover_tries) == 0 {
        SHARED.with(|s| s.borrow_mut().cover_tries = 1);
        std::thread::spawn(move || {
            let e = engine();
            let _ = e.store.cover(&e.http, Some(&u));
        });
    }
}

fn paint(h: HWND) {
    load_cover();
    SHARED.with(|sh| {
        let sh = sh.borrow();
        with_win(h, |s| paint_win(h, s, &sh));
    });
}

fn paint_win(h: HWND, s: &mut Win, sh: &Shared) {
    let k = s.k;
    let g = ease(s.grow);
    let (sk, ck) = keys(k, s.hover, s.drag, sh.cover.is_some());
    // Card height on screen now (pixels); 0 when closed.
    let card_px = if s.grow > 0.0 { (CARD_H * g * k).round() as i32 } else { 0 };
    let open = s.grow > 0.0;
    if (sk, if open { ck } else { 0 }, card_px, s.at) == s.last_frame {
        return; // nothing changed
    }
    let Some(fonts) = sh.fonts.as_ref() else { return };
    let pal = look::named(&engine().theme.get());
    // Draw the strip / card only when what they show changed.
    if s.strip.as_ref().is_none_or(|(key, _)| *key != sk) {
        if let Some(mut pix) = Pixmap::new((STRIP_W * k).ceil() as u32, (STRIP_H * k).ceil() as u32) {
            let mut cx = Ctx { pix: &mut pix, t: Transform::from_scale(k, k), k, fonts, cover: sh.cover.as_ref(), pal, layer: sd::ALL };
            draw_strip(&mut cx, 0.0, s.hover);
            s.strip = Some((sk, pix));
        }
    }
    if open && s.card.as_ref().is_none_or(|(key, _)| *key != ck) {
        if let Some(mut pix) = Pixmap::new((CARD_W * k).ceil() as u32, (CARD_H * k).ceil() as u32) {
            let mut cx = Ctx { pix: &mut pix, t: Transform::from_scale(k, k), k, fonts, cover: sh.cover.as_ref(), pal, layer: sd::ALL };
            let seek = match s.drag {
                Some(Drag::Seek(f)) => Some(f),
                _ => None,
            };
            draw_card(&mut cx, 0.0, seek);
            s.card = Some((ck, pix));
        }
    }
    let Some((_, strip)) = s.strip.as_ref() else { return };
    // The window: the card (sliding up out of the gap) above the strip.
    let gap_px = if open { (GAP * g * k).round() as i32 } else { 0 };
    let (ww, wh) = if open { ((CARD_W * k).ceil() as i32, card_px + gap_px + strip.height() as i32) } else { (strip.width() as i32, strip.height() as i32) };
    let (full_w, full_h) = ((CARD_W * k).ceil() as i32 + 2, ((CARD_H + GAP + STRIP_H) * k).ceil() as i32 + 2);
    if s.surface.as_ref().is_none_or(|sf| sf.w != full_w || sf.h != full_h) {
        s.surface = Surface::new(full_w, full_h);
    }
    let Some(sf) = s.surface.as_ref() else { return };
    sf.clear(ww, wh);
    if open && card_px > 0 {
        if let Some((_, card)) = s.card.as_ref() {
            // Only the card's lower card_px rows show (it rises from behind the strip).
            let skip = card.height() as i32 - card_px;
            sf.copy(card, skip.max(0), 0, card_px);
        }
    }
    sf.copy(strip, 0, wh - strip.height() as i32, strip.height() as i32);
    let (x, y) = (s.at.0, s.at.1 + strip.height() as i32 - wh);
    present(h, sf, ww, wh, x, y);
    s.last_frame = (sk, if open { ck } else { 0 }, card_px, s.at);
}

impl Surface {
    fn new(w: i32, h: i32) -> Option<Surface> {
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            Some(Surface { dc, bmp, old, bits: bits as *mut u8, w, h })
        }
    }

    /// Makes the top-left w × h see-through.
    fn clear(&self, w: i32, h: i32) {
        for y in 0..h.min(self.h) {
            let row = unsafe { std::slice::from_raw_parts_mut(self.bits.add((y * self.w * 4) as usize), (w.min(self.w) * 4) as usize) };
            row.fill(0);
        }
    }

    /// Copies rows [from, from + rows) of pix to row `to` (left edge), RGBA → BGRA.
    fn copy(&self, pix: &Pixmap, from: i32, to: i32, rows: i32) {
        let pw = pix.width() as i32;
        let w = pw.min(self.w) as usize;
        let data = pix.data();
        for r in 0..rows {
            let (sy, dy) = (from + r, to + r);
            if sy < 0 || sy >= pix.height() as i32 || dy < 0 || dy >= self.h {
                continue;
            }
            let src = &data[(sy * pw * 4) as usize..][..w * 4];
            let dst = unsafe { std::slice::from_raw_parts_mut(self.bits.add((dy * self.w * 4) as usize), w * 4) };
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
    }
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
/// Left, middle line, width.
const SLIDER: (f32, f32, f32) = (16.0, 112.0, CARD_W - 32.0);
/// The small volume slider under the artists (a speaker sign at its left).
const VOLUME: (f32, f32, f32) = (122.0, 76.0, CARD_W - 122.0 - 18.0);
const SPEAKER_X: f32 = 100.0;
const ROW_Y: f32 = 160.0;
const BTN_X: [f32; 5] = [44.0, 97.0, 150.0, 203.0, 256.0]; // repeat, previous, play, next, like

/// The open card: cover, name, artists, volume, time slider and the buttons.
fn draw_card(cx: &mut Ctx, top: f32, seek: Option<f32>) {
    let pal = cx.pal;
    let p = player();
    let n = p.now.get();
    sd::fill_round(cx, 0.0, top, CARD_W, CARD_H, 12.0, &super::clockdraw::solid(col(pal.surface, 0xFF)));
    sd::stroke_round(cx, 0.5, top + 0.5, CARD_W - 1.0, CARD_H - 1.0, 12.0, col(pal.text, 0x22), 1.0);
    let (cx0, cy0, cs) = COVER;
    sd::draw_cover(cx, cx0, top + cy0, cs, cs, 8.0);
    let tx = cx0 + cs + 14.0;
    let tw = CARD_W - tx - 14.0;
    let (title, artist) = n.track.as_ref().map(|t| (t.title.clone(), t.artist.clone())).unwrap_or_else(|| ("Nothing playing".into(), "Press play for your liked songs".into()));
    let tt = sd::txt(cx, &title, 15.0, Weight::Semi, tw);
    sd::put(cx, &tt, tx, top + 20.0, c(pal.text));
    let at = sd::txt(cx, &artist, 12.0, Weight::Normal, tw);
    sd::put(cx, &at, tx, top + 42.0, c(pal.muted));

    // Volume.
    let vol = p.volume() as f32;
    let (vx, vy, vw) = VOLUME;
    speaker_glyph(cx, SPEAKER_X, top + vy, c(pal.muted), vol);
    sd::fill_round(cx, vx, top + vy - 1.5, vw, 3.0, 1.5, &super::clockdraw::solid(col(pal.text, 0x30)));
    sd::fill_round(cx, vx, top + vy - 1.5, vw * vol, 3.0, 1.5, &super::clockdraw::solid(c(pal.text)));
    super::clockdraw::dot(cx.pix, vx + vw * vol, top + vy, 5.0, c(pal.text), cx.t);

    // Time slider.
    let (sx, sy, sw) = SLIDER;
    let f = seek.unwrap_or_else(|| if n.duration_ms > 0 { (n.position_ms as f32 / n.duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 });
    sd::fill_round(cx, sx, top + sy - 2.0, sw, 4.0, 2.0, &super::clockdraw::solid(col(pal.text, 0x30)));
    sd::fill_round(cx, sx, top + sy - 2.0, sw * f, 4.0, 2.0, &super::clockdraw::solid(c(pal.accent)));
    super::clockdraw::dot(cx.pix, sx + sw * f, top + sy, 6.0, c(pal.accent), cx.t);
    let pos = if seek.is_some() { (f * n.duration_ms as f32) as i64 } else { n.position_ms };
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

/// A small speaker (x = its left, y = its middle) with one or two sound waves (none when muted).
fn speaker_glyph(cx: &mut Ctx, x: f32, y: f32, color: tiny_skia::Color, vol: f32) {
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(x, y - 2.5);
    pb.line_to(x + 3.5, y - 2.5);
    pb.line_to(x + 7.5, y - 6.0);
    pb.line_to(x + 7.5, y + 6.0);
    pb.line_to(x + 3.5, y + 2.5);
    pb.line_to(x, y + 2.5);
    pb.close();
    if let Some(p) = pb.finish() {
        super::clockdraw::fill(cx.pix, &p, &super::clockdraw::solid(color), cx.t);
    }
    let waves = if vol <= 0.0 { 0 } else if vol < 0.5 { 1 } else { 2 };
    for i in 0..waves {
        let r = 3.5 + i as f32 * 3.0;
        let mut pb = tiny_skia::PathBuilder::new();
        pb.move_to(x + 8.5, y - r);
        pb.quad_to(x + 8.5 + r * 1.1, y, x + 8.5, y + r);
        if let Some(p) = pb.finish() {
            let st = tiny_skia::Stroke { width: 1.4, line_cap: tiny_skia::LineCap::Round, ..Default::default() };
            cx.pix.stroke_path(&p, &super::clockdraw::solid(color), &st, cx.t, None);
        }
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

/// Shows the top-left w × h of the surface (with its see-through parts) at x, y on screen.
fn present(h: HWND, sf: &Surface, w: i32, hh: i32, x: i32, y: i32) {
    unsafe {
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let (pos, size, src) = (POINT { x, y }, SIZE { cx: w, cy: hh }, POINT::default());
        let _ = UpdateLayeredWindow(h, None, Some(&pos), Some(&size), Some(sf.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
        if !IsWindowVisible(h).as_bool() {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
}

// ---- Clicks ------------------------------------------------------------------------------------

/// x, y in logical pixels from the window's top-left.
fn click(h: HWND, x: f32, y: f32) {
    let Some((grow, wh)) = with_win(h, |s| {
        let g = ease(s.grow);
        (s.grow, if s.grow > 0.0 { CARD_H * g + GAP * g + STRIP_H } else { STRIP_H })
    }) else {
        return;
    };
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
    // Volume and time sliders (tall bands so they are easy to hit).
    let (vx, vy, vw) = VOLUME;
    if (y - vy).abs() <= 9.0 && x >= vx - 8.0 && x <= vx + vw + 8.0 {
        with_win(h, |s| s.drag = Some(Drag::Volume));
        set_volume(slider_frac(VOLUME, x));
        unsafe {
            SetCapture(h);
        }
        paint(h);
        return;
    }
    let (sx, sy, sw) = SLIDER;
    if (y - sy).abs() <= 10.0 && x >= sx - 6.0 && x <= sx + sw + 6.0 {
        with_win(h, |s| s.drag = Some(Drag::Seek(slider_frac(SLIDER, x))));
        unsafe {
            SetCapture(h);
        }
        paint(h);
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

/// Where along a slider (left, middle, width) x is (0..1).
fn slider_frac(slider: (f32, f32, f32), x: f32) -> f32 {
    let (sx, _, sw) = slider;
    ((x - sx) / sw).clamp(0.0, 1.0)
}
