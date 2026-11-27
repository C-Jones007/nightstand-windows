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
use webview2_com::{take_pwstr, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, GetCookiesCompletedHandler, NavigationCompletedEventHandler};
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::*;

static OPEN: AtomicBool = AtomicBool::new(false);

thread_local! {
    static CONTROLLER: RefCell<Option<ICoreWebView2Controller>> = const { RefCell::new(None) };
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
            let ok = unsafe { run(spotify) };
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
            CONTROLLER.with(|c| {
                if let Some(c) = c.borrow().as_ref() {
                    let mut r = RECT::default();
                    unsafe {
                        let _ = GetClientRect(h, &mut r);
                        let _ = c.SetBounds(r);
                    }
                }
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, w, l) },
    }
}

/// Shows the window and runs it until it is closed. True if the account was signed in.
unsafe fn run(spotify: bool) -> windows::core::Result<bool> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let create_env = unsafe { loader() }?;

    // The window: 520 × 720 (scaled), in the middle of the screen.
    let inst = unsafe { GetModuleHandleW(None) }?;
    let class = w!("NightstandSignIn");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(), ..Default::default() };
    unsafe { RegisterClassW(&wc) };
    let k = super::shell::dpi_scale();
    let (ww, wh) = ((520.0 * k) as i32, (720.0 * k) as i32);
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let title = HSTRING::from(if spotify { "Sign in to Spotify" } else { "Sign in to YouTube Music" });
    let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), class, &title, WS_OVERLAPPEDWINDOW, (sw - ww) / 2, ((sh - wh) / 2).max(0), ww, wh, None, None, Some(inst.into()), None) }?;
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
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
        controller.SetBounds(r)?;
        controller.SetIsVisible(true)?;
    }
    CONTROLLER.with(|c| *c.borrow_mut() = Some(controller.clone()));
    let web = unsafe { controller.CoreWebView2() }?;

    // After each page: is the account's cookie there yet?
    let signed_in = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = signed_in.clone();
    let web2 = web.clone();
    let handler = NavigationCompletedEventHandler::create(Box::new(move |_, _| {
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
                    if host == "accounts.spotify.com" && page.contains("status") {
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
