//! The sign-in window: the real YouTube Music or Spotify sign-in page in WebView2 (Microsoft's
//! built-in browser part of Windows). When the account's cookie appears, it is saved (protected,
//! like the C# app) and the window closes. Cookies are never logged.
//!
//! WebView2Loader.dll is loaded when needed (it sits next to the exe), so the app still starts
//! without it.

use crate::core::engine::engine;
use crate::core::log;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{take_pwstr, ClearBrowsingDataCompletedHandler, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, GetCookiesCompletedHandler, NavigationCompletedEventHandler};
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, DEFAULT_GUI_FONT};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::*;

static OPEN: AtomicBool = AtomicBool::new(false);
/// The "Sign in with Microsoft Edge" button was pressed: carry on in Edge.
static USE_EDGE: AtomicBool = AtomicBool::new(false);

const ID_RESET: usize = 1;
const ID_EDGE: usize = 2;

thread_local! {
    static CONTROLLER: RefCell<Option<ICoreWebView2Controller>> = const { RefCell::new(None) };
    static WEB: RefCell<Option<ICoreWebView2>> = const { RefCell::new(None) };
    /// The sign-in page's address, the bar's height and its two small buttons.
    static BAR: RefCell<(&'static str, i32, HWND, HWND)> = const { RefCell::new(("", 0, HWND(std::ptr::null_mut()), HWND(std::ptr::null_mut()))) };
}

const SPOTIFY_URL: &str = "https://accounts.spotify.com/login?continue=https%3A%2F%2Fopen.spotify.com%2F";
const YOUTUBE_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

/// Opens the sign-in window (one at a time). `done` runs (on the window's thread) after a
/// successful sign-in.
pub fn open(spotify: bool, done: impl FnOnce() + Send + 'static) {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("sign-in".into())
        .spawn(move || {
            USE_EDGE.store(false, Ordering::SeqCst);
            let mut ok = unsafe { run(spotify) };
            if matches!(ok, Ok(false)) && USE_EDGE.swap(false, Ordering::SeqCst) {
                ok = match super::edge_signin::sign_in(spotify) {
                    Ok(v) => Ok(v),
                    Err(e) => {
                        log::w("Login", format!("Edge sign-in: {e}"));
                        engine().status.set(format!("Sign-in with Microsoft Edge didn't work: {e}"));
                        Ok(false)
                    }
                };
            }
            match ok {
                Ok(true) => {
                    log::i("Login", if spotify { "Spotify signed in" } else { "YouTube Music signed in" });
                    done();
                }
                Ok(false) => {}
                Err(e) => {
                    log::w("Login", format!("sign-in window failed: {e}"));
                    engine().status.set("Sign-in needs Microsoft Edge WebView2. Please install it from Microsoft and try again.".into());
                }
            }
            OPEN.store(false, Ordering::SeqCst);
        })
        .ok();
}

type CreateEnv = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut core::ffi::c_void, *mut core::ffi::c_void) -> windows::core::HRESULT;

/// The loader's "create environment" function, from WebView2Loader.dll next to the exe.
unsafe fn loader() -> windows::core::Result<CreateEnv> {
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("WebView2Loader.dll")));
    let path = HSTRING::from(dir.map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "WebView2Loader.dll".into()));
    let lib = unsafe { LoadLibraryW(&path) }?;
    let f = unsafe { GetProcAddress(lib, windows::core::s!("CreateCoreWebView2EnvironmentWithOptions")) };
    match f {
        Some(f) => Ok(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateEnv>(f) }),
        None => Err(windows::core::Error::from_win32()),
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            layout(h);
            LRESULT(0)
        }
        WM_COMMAND => {
            match w.0 & 0xFFFF {
                ID_RESET => reset(),
                ID_EDGE => {
                    USE_EDGE.store(true, Ordering::SeqCst);
                    unsafe {
                        let _ = DestroyWindow(h);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, w, l) },
    }
}

/// The page fills the window above a thin bar; the bar's two small buttons sit at its right.
fn layout(h: HWND) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(h, &mut r);
    }
    let (_, bar, reset, edge) = BAR.with(|b| *b.borrow());
    let k = bar as f32 / 34.0;
    let (bh, gap) = ((24.0 * k) as i32, (8.0 * k) as i32);
    let (rw, ew) = ((64.0 * k) as i32, (200.0 * k) as i32);
    let y = r.bottom - bar + (bar - bh) / 2;
    unsafe {
        let _ = MoveWindow(edge, r.right - gap - ew, y, ew, bh, true);
        let _ = MoveWindow(reset, r.right - gap - ew - gap - rw, y, rw, bh, true);
    }
    CONTROLLER.with(|c| {
        if let Some(c) = c.borrow().as_ref() {
            let page = RECT { bottom: (r.bottom - bar).max(r.top), ..r };
            unsafe {
                let _ = c.SetBounds(page);
            }
        }
    });
}

/// The Reset button: forgets everything the sign-in page saved (a half-finished sign-in or a
/// stuck captcha) and starts the sign-in page again.
fn reset() {
    let Some(web) = WEB.with(|w| w.borrow().clone()) else { return };
    let url = BAR.with(|b| b.borrow().0);
    let Ok(profile) = web.cast::<ICoreWebView2_13>().and_then(|w| unsafe { w.Profile() }).and_then(|p| p.cast::<ICoreWebView2Profile2>()) else {
        unsafe {
            let _ = web.Navigate(&HSTRING::from(url));
        }
        return;
    };
    let web2 = web.clone();
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |_| {
        log::i("Login", "sign-in page reset");
        unsafe {
            let _ = web2.Navigate(&HSTRING::from(url));
        }
        Ok(())
    }));
    unsafe {
        let _ = profile.ClearBrowsingDataAll(&handler);
    }
}

/// Shows the window and runs it until it is closed. True if the account was signed in.
unsafe fn run(spotify: bool) -> windows::core::Result<bool> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let create_env = unsafe { loader() }?;

    // The window: 600 × 820 (scaled, room for the whole captcha), in the middle of the screen.
    let inst = unsafe { GetModuleHandleW(None) }?;
    let class = w!("NightstandSignIn");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(), ..Default::default() };
    unsafe { RegisterClassW(&wc) };
    let k = super::shell::dpi_scale();
    let (ww, wh) = ((600.0 * k) as i32, (820.0 * k) as i32);
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let title = HSTRING::from(if spotify { "Sign in to Spotify" } else { "Sign in to YouTube Music" });
    let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), class, &title, WS_OVERLAPPEDWINDOW, (sw - ww) / 2, ((sh - wh) / 2).max(0), ww, wh, None, None, Some(inst.into()), None) }?;
    // The bar under the page: a tiny Reset button and "Sign in with Microsoft Edge".
    let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };
    let button = |text: &str, id: usize| {
        let b = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("BUTTON"), &HSTRING::from(text), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_PUSHBUTTON as u32), 0, 0, 10, 10, Some(hwnd), Some(HMENU(id as *mut _)), Some(inst.into()), None) }.unwrap_or_default();
        unsafe {
            SendMessageW(b, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
        b
    };
    let reset_b = button("Reset", ID_RESET);
    let edge_b = button("Sign in with Microsoft Edge", ID_EDGE);
    BAR.with(|b| *b.borrow_mut() = (if spotify { SPOTIFY_URL } else { YOUTUBE_URL }, (34.0 * k) as i32, reset_b, edge_b));
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }

    // The browser, with its own saved data (so a later sign-in remembers the account).
    let data = HSTRING::from(crate::core::prefs::dir().join("web").to_string_lossy().to_string());
    let env = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe { create_env(PCWSTR::null(), PCWSTR(data.as_ptr()), std::ptr::null_mut(), handler.as_raw()).ok().map_err(webview2_com::Error::WindowsError) }),
            Box::new(move |hr, env| {
                hr?;
                let _ = tx.send(env);
                Ok(())
            }),
        )
        .map_err(to_win)?;
        rx.recv().ok().flatten().ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?
    };
    let controller = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe { env.CreateCoreWebView2Controller(hwnd, &handler).map_err(webview2_com::Error::WindowsError) }),
            Box::new(move |hr, c| {
                hr?;
                let _ = tx.send(c);
                Ok(())
            }),
        )
        .map_err(to_win)?;
        rx.recv().ok().flatten().ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?
    };
    unsafe {
        controller.SetIsVisible(true)?;
    }
    CONTROLLER.with(|c| *c.borrow_mut() = Some(controller.clone()));
    layout(hwnd);
    let web = unsafe { controller.CoreWebView2() }?;
    WEB.with(|w| *w.borrow_mut() = Some(web.clone()));
    // Tracking prevention off for this sign-in-only browser: Spotify's captcha check needs its
    // own cookies across its sites, and blocked ones end in "something went wrong".
    if let Ok(p) = web.cast::<ICoreWebView2_13>().and_then(|w| unsafe { w.Profile() }).and_then(|p| p.cast::<ICoreWebView2Profile3>()) {
        unsafe {
            let _ = p.SetPreferredTrackingPreventionLevel(COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE);
        }
    }

    // After each page: is the account's cookie there yet?
    let signed_in = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = signed_in.clone();
    let web2 = web.clone();
    let handler = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
        // Where the sign-in went (site and path only: no query, so no tokens), to see loops.
        let page = source(&web2);
        let at = page.split('?').next().unwrap_or("").split('#').next().unwrap_or("").to_string();
        let ok = args.map(|a| {
            let mut b = windows::core::BOOL(0);
            let mut st = COREWEBVIEW2_WEB_ERROR_STATUS(0);
            unsafe {
                let _ = a.IsSuccess(&mut b);
                let _ = a.WebErrorStatus(&mut st);
            }
            (b.as_bool(), st.0)
        });
        log::i("Login", format!("page: {at} {ok:?}"));
        if !flag.get() {
            check(&web2, spotify, hwnd, flag.clone());
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        web.add_NavigationCompleted(&handler, &mut token)?;
        web.Navigate(&HSTRING::from(if spotify { SPOTIFY_URL } else { YOUTUBE_URL }))?;
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    CONTROLLER.with(|c| c.borrow_mut().take());
    WEB.with(|w| w.borrow_mut().take());
    unsafe {
        let _ = controller.Close();
    }
    Ok(signed_in.get())
}

fn to_win(e: webview2_com::Error) -> windows::core::Error {
    match e {
        webview2_com::Error::WindowsError(e) => e,
        _ => windows::core::Error::from(windows::Win32::Foundation::E_FAIL),
    }
}

/// The page the browser shows now.
fn source(web: &ICoreWebView2) -> String {
    let mut p = PWSTR::null();
    unsafe {
        if web.Source(&mut p).is_ok() {
            return take_pwstr(p);
        }
    }
    String::new()
}

/// Reads the cookies for the account's site; saves them and closes the window when signed in.
fn check(web: &ICoreWebView2, spotify: bool, hwnd: HWND, done: std::rc::Rc<std::cell::Cell<bool>>) {
    let Ok(mgr) = web.cast::<ICoreWebView2_2>().and_then(|w| unsafe { w.CookieManager() }) else { return };
    let site = if spotify { "https://open.spotify.com" } else { "https://music.youtube.com" };
    let web2 = web.clone();
    let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
        hr?;
        let Some(list) = list else { return Ok(()) };
        let mut cookies: Vec<(String, String)> = Vec::new();
        unsafe {
            let mut n = 0u32;
            list.Count(&mut n)?;
            for i in 0..n {
                let c = list.GetValueAtIndex(i)?;
                let (mut name, mut value) = (PWSTR::null(), PWSTR::null());
                c.Name(&mut name)?;
                c.Value(&mut value)?;
                cookies.push((take_pwstr(name), take_pwstr(value)));
            }
        }
        let page = source(&web2);
        let host = page.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").to_string();
        if spotify {
            match cookies.iter().find(|(n, v)| n == "sp_dc" && !v.is_empty()) {
                Some((_, dc)) => engine().prefs.set_spotify_sp_dc(Some(dc)),
                None => {
                    // Spotify sometimes stops on its "status" page: go on to the player.
                    // Only that exact page: a captcha or check page with "status" somewhere in
                    // its address must not be cut short (it sent people back to the login and
                    // the captcha, over and over).
                    let path = page.split("://").nth(1).and_then(|r| r.find('/').map(|i| &r[i..])).unwrap_or("");
                    let path = path.split(['?', '#']).next().unwrap_or("").trim_end_matches('/');
                    if host == "accounts.spotify.com" && (path == "/status" || path.ends_with("/status") && path.matches('/').count() == 2) {
                        unsafe {
                            let _ = web2.Navigate(&HSTRING::from("https://open.spotify.com/"));
                        }
                    }
                    return Ok(());
                }
            }
        } else {
            if host != "music.youtube.com" || !cookies.iter().any(|(n, _)| n == "SAPISID" || n == "__Secure-3PAPISID") {
                return Ok(());
            }
            let all = cookies.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; ");
            engine().prefs.set_youtube_cookie(Some(&all));
        }
        done.set(true);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        Ok(())
    }));
    unsafe {
        let _ = mgr.GetCookies(&HSTRING::from(site), &handler);
    }
}
