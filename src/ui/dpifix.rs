//! Fixes moving the window between screens with different scaling (for example a 125% laptop
//! screen and a 100% monitor). On a scale change winit resizes the window but places it so it
//! sits almost exactly on the line between the two screens; Windows then counts it as being on
//! the other screen again, scales it back, and the window keeps flipping between two sizes, half
//! on each screen. Windows' own suggested place (sent with the change) is clearly on the new
//! screen, so after winit has done its part the window is moved there.

use crate::core::log;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

static OLD_PROC: AtomicIsize = AtomicIsize::new(0);
static HOOKED: AtomicIsize = AtomicIsize::new(0);
/// True while a scale change is being handled.
static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let old: WNDPROC = unsafe { std::mem::transmute(OLD_PROC.load(Ordering::Relaxed)) };
    if msg != WM_DPICHANGED {
        return unsafe { CallWindowProcW(old, h, msg, w, l) };
    }
    // winit moving the window onto the line between the screens makes Windows send a second change
    // (back to the old scale) in the middle of the first; ignore it, so the app keeps the new scale.
    // Once the window is in Windows' place, Windows sends a fresh change if one is really needed.
    if BUSY.swap(true, Ordering::Relaxed) {
        #[cfg(debug_assertions)]
        log::i("DpiFix", format!("ignored a scale change to {}% during another", (w.0 & 0xFFFF) * 100 / 96));
        return LRESULT(0);
    }
    let suggested = unsafe { *(l.0 as *const RECT) };
    // winit: the new scale for the app, and the window's new size.
    let res = unsafe { CallWindowProcW(old, h, msg, w, l) };
    BUSY.store(false, Ordering::Relaxed);
    let mut now = RECT::default();
    let _ = unsafe { GetWindowRect(h, &mut now) };
    let (nw, nh) = (now.right - now.left, now.bottom - now.top);
    if (now.left, now.top) != (suggested.left, suggested.top) {
        #[cfg(debug_assertions)]
        log::i("DpiFix", format!("scale {}%: window {}x{} moved from {},{} to Windows' place {},{}", (w.0 & 0xFFFF) * 100 / 96, nw, nh, now.left, now.top, suggested.left, suggested.top));
        let _ = unsafe { SetWindowPos(h, None, suggested.left, suggested.top, 0, 0, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE) };
    }
    res
}

/// Puts the fix in front of the window's own message handler (once per window).
pub fn install(h: HWND) {
    if HOOKED.swap(h.0 as isize, Ordering::Relaxed) == h.0 as isize {
        return;
    }
    let old = unsafe { SetWindowLongPtrW(h, GWLP_WNDPROC, proc as usize as isize) };
    OLD_PROC.store(old, Ordering::Relaxed);
    if old == 0 {
        log::w("DpiFix", "could not watch the window");
    }
}
