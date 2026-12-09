//! YouTube Music's own web player, hidden, for when the normal way can't get a song's audio (for
//! example YouTube's "confirm you're not a bot" block on this internet connection). It runs in
//! WebView2 (Microsoft's browser part of Windows) with the app's YouTube Music sign-in, which
//! YouTube still lets play. The sign-in is never logged.
//!
//! The page itself is muted: its sound is taken inside the page (Web Audio) and sent to the app,
//! which plays it like any other song, so the EQ, sound bars, crossfade and volume all work.
//! There are two players, one for each of the player's two decks (crossfade needs both).

use crate::core::engine::engine;
use crate::core::log;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
    ScriptDialogOpeningEventHandler, WebMessageReceivedEventHandler,
};
use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Sound from a page, waiting to be played (stereo frames).
pub struct Live {
    pub buf: Mutex<VecDeque<[f32; 2]>>,
    pub rate: AtomicU32,
    /// The song has ended in the page: play out what is left, then end.
    pub ended: AtomicBool,
    /// Which load/seek the sound belongs to (older sound is dropped).
    epoch: AtomicU64,
}

impl Live {
    fn new() -> Self {
        Live { buf: Mutex::new(VecDeque::new()), rate: AtomicU32::new(0), ended: AtomicBool::new(false), epoch: AtomicU64::new(0) }
    }
    pub fn buffered_ms(&self) -> i64 {
        let r = self.rate.load(Ordering::Relaxed).max(1) as i64;
        self.buf.lock().unwrap().len() as i64 * 1000 / r
    }
}

/// What a web player is doing now.
#[derive(Clone, Debug, Default)]
pub struct WebState {
    pub id: String,
    pub position_ms: i64,
    pub duration_ms: i64,
    /// The song has started making sound at least once.
    pub started: bool,
    /// Why it can't play this song (then the player goes on without it).
    pub failed: Option<String>,
}

enum Cmd {
    Load(usize, String, u64),
    Stop(usize),
}

struct Want {
    id: String,
    play: bool,
    seek_ms: Option<i64>,
    epoch: u64,
    loaded_at: Instant,
    /// Polls in a row that showed YouTube's error box.
    error_polls: u32,
    slow_logged: bool,
}

const N: usize = 2;

static TX: OnceLock<Mutex<mpsc::Sender<Cmd>>> = OnceLock::new();
static STATE: [Mutex<Option<WebState>>; N] = [const { Mutex::new(None) }; N];
static WANT: [Mutex<Option<Want>>; N] = [const { Mutex::new(None) }; N];
static LIVE: OnceLock<[Arc<Live>; N]> = OnceLock::new();
static EPOCH: AtomicU64 = AtomicU64::new(1);
/// The browser couldn't be started on this PC: don't try again this run.
static BROKEN: AtomicBool = AtomicBool::new(false);

thread_local! {
    static WEB: RefCell<Vec<ICoreWebView2>> = const { RefCell::new(Vec::new()) };
    static RX: RefCell<Option<mpsc::Receiver<Cmd>>> = const { RefCell::new(None) };
}

fn live(i: usize) -> Arc<Live> {
    LIVE.get_or_init(|| [Arc::new(Live::new()), Arc::new(Live::new())])[i].clone()
}

/// True when a song can be tried here: signed in to YouTube Music, and WebView2 works.
pub fn usable() -> bool {
    !BROKEN.load(Ordering::Relaxed) && engine().yt.signed_in() && loader_path().exists()
}

/// Opens the hidden players now (when YouTube starts blocking), so the first song is quick.
pub fn warm_up() {
    if usable() && TX.get().is_none() {
        send(Cmd::Stop(0));
    }
}

pub fn state(i: usize) -> WebState {
    STATE[i].lock().unwrap().clone().unwrap_or_default()
}

/// Starts video_id in player i (paused unless play). Its sound arrives in the returned Live.
pub fn load(i: usize, video_id: &str, play: bool) -> Arc<Live> {
    let epoch = EPOCH.fetch_add(1, Ordering::Relaxed);
    let l = live(i);
    l.epoch.store(epoch, Ordering::Relaxed);
    l.buf.lock().unwrap().clear();
    l.ended.store(false, Ordering::Relaxed);
    *STATE[i].lock().unwrap() = Some(WebState { id: video_id.to_string(), ..Default::default() });
    *WANT[i].lock().unwrap() = Some(Want { id: video_id.to_string(), play, seek_ms: None, epoch, loaded_at: Instant::now(), error_polls: 0, slow_logged: false });
    send(Cmd::Load(i, video_id.to_string(), epoch));
    l
}

pub fn set_play(i: usize, play: bool) {
    if let Some(w) = WANT[i].lock().unwrap().as_mut() {
        w.play = play;
    }
}

/// Jumps to ms: the sound from before the jump is thrown away.
pub fn seek(i: usize, ms: i64) {
    let epoch = EPOCH.fetch_add(1, Ordering::Relaxed);
    if let Some(w) = WANT[i].lock().unwrap().as_mut() {
        w.seek_ms = Some(ms.max(0));
        w.epoch = epoch;
    }
    let l = live(i);
    l.epoch.store(epoch, Ordering::Relaxed);
    l.buf.lock().unwrap().clear();
    l.ended.store(false, Ordering::Relaxed);
}

/// Stops the song (the page stays open: the next song starts faster from it).
pub fn stop(i: usize) {
    if WANT[i].lock().unwrap().take().is_some() {
        *STATE[i].lock().unwrap() = None;
        let l = live(i);
        l.epoch.store(EPOCH.fetch_add(1, Ordering::Relaxed), Ordering::Relaxed);
        l.buf.lock().unwrap().clear();
        send(Cmd::Stop(i));
    }
}

fn send(cmd: Cmd) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("web-player".into())
            .spawn(move || {
                RX.with(|r| *r.borrow_mut() = Some(rx));
                if let Err(e) = unsafe { run() } {
                    log::w("WebPlayer", format!("couldn't start: {e}"));
                    BROKEN.store(true, Ordering::Relaxed);
                    for s in &STATE {
                        if let Some(s) = s.lock().unwrap().as_mut() {
                            s.failed = Some("the web player couldn't start".into());
                        }
                    }
                }
            })
            .expect("web player thread");
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(cmd);
}

fn loader_path() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("WebView2Loader.dll"))).unwrap_or_else(|| "WebView2Loader.dll".into())
}

/// Runs in the page from its start:
/// - takes the song's sound (Web Audio) and sends it to the app in pieces of 4096 frames;
/// - keeps the page's own volume at full (Nightstand sets the volume) and play/pause as wanted;
/// - stops the song at its end (YouTube Music would go on to its own next song);
/// - answers "Are you still there?".
const PAGE_SCRIPT: &str = r#"
window.__ns = window.__ns || { want: false, id: '', ended: false, epoch: 0 };
(() => {
  const d = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'volume');
  window.__nsVol = (el) => { if (d.get.call(el) !== 1) d.set.call(el, 1); };
  Object.defineProperty(HTMLMediaElement.prototype, 'volume', { configurable: true, get() { return d.get.call(this); }, set(v) {} });
})();
window.__nsVid = () => {
  const p = document.getElementById('movie_player');
  try { const d = p && p.getVideoData && p.getVideoData(); if (d && d.video_id) return d.video_id; } catch (e) {}
  return new URLSearchParams(location.search).get('v');
};
window.__nsCap = (v) => {
  if (v.__nsCap) { if (v.__nsCap.state !== 'running') v.__nsCap.resume().catch(() => {}); return; }
  try {
    const ctx = new AudioContext({ latencyHint: 'playback' });
    const src = ctx.createMediaElementSource(v);
    const sp = ctx.createScriptProcessor(4096, 2, 2);
    src.connect(sp); sp.connect(ctx.destination);
    sp.onaudioprocess = e => {
      const o0 = e.outputBuffer.getChannelData(0), o1 = e.outputBuffer.getChannelData(1); o0.fill(0); o1.fill(0);
      const ns = window.__ns;
      if (v.paused || ns.ended || document.querySelector('.ad-showing')) return;
      const l = e.inputBuffer.getChannelData(0), r = e.inputBuffer.numberOfChannels > 1 ? e.inputBuffer.getChannelData(1) : l;
      const n = l.length, b = new Int16Array(n * 2);
      for (let i = 0; i < n; i++) { b[2*i] = Math.max(-1, Math.min(1, l[i])) * 32767; b[2*i+1] = Math.max(-1, Math.min(1, r[i])) * 32767; }
      const u8 = new Uint8Array(b.buffer); let s = '';
      for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000));
      chrome.webview.postMessage('a|' + ns.epoch + '|' + ctx.sampleRate + '|' + btoa(s));
    };
    v.__nsCap = ctx;
  } catch (err) { window.__ns.capErr = String(err); }
};
setInterval(() => {
  const ns = window.__ns, v = document.querySelector('video');
  const still = document.querySelector('ytmusic-you-there-renderer button, ytmusic-you-there-renderer yt-button-renderer');
  if (still) still.click();
  if (!v) return;
  window.__nsCap(v);
  window.__nsVol(v);
  const ad = !!document.querySelector('.ad-showing');
  const vid = window.__nsVid();
  // The end: the video says so, or it stands still in its last 2 s (YouTube's length is often
  // a little longer than the sound), or YouTube Music went on to another song.
  const now = Date.now();
  if (v.currentTime !== ns.lastT) { ns.lastT = v.currentTime; ns.lastMove = now; }
  const stuckAtEnd = ns.want && v.duration > 1 && v.duration - v.currentTime < 2 && now - (ns.lastMove || now) > 1500;
  if (!ns.ended && !ad && (v.ended || stuckAtEnd || (v.duration > 1 && v.currentTime >= v.duration - 0.35) || (ns.id && vid && vid !== ns.id))) ns.ended = true;
  if (ns.ended || !ns.want) { if (!v.paused) v.pause(); return; }
  if (v.paused && v.readyState >= 2) v.play().catch(() => {});
}, 100);
"#;

fn poll_script(w: &Want) -> String {
    let seek = w.seek_ms.map(|ms| format!("if (v && !ad) {{ v.currentTime = {}; ns.ended = false; }}", ms as f64 / 1000.0)).unwrap_or_default();
    format!(
        r#"(() => {{ const ns = window.__ns; if (!ns) return '{{}}';
  ns.want = {play}; ns.id = '{id}';
  const v = document.querySelector('video'); const ad = !!document.querySelector('.ad-showing');
  {seek}
  ns.epoch = {epoch};
  if (v && ns.want && !ns.ended && v.paused && v.readyState >= 2) v.play().catch(() => {{}});
  const e = document.querySelector('yt-playability-error-supported-renderers');
  return JSON.stringify({{ t: v ? v.currentTime : -1, d: v && isFinite(v.duration) ? v.duration : 0, paused: v ? v.paused : true,
    ended: ns.ended, ad, err: e ? e.innerText.trim().slice(0, 100) : '', ready: v ? v.readyState : -1, capErr: ns.capErr || '',
    page: location.pathname + '?v=' + (window.__nsVid ? window.__nsVid() || '' : '') }}); }})()"#,
        play = w.play,
        id = clean(&w.id),
        epoch = w.epoch,
    )
}

fn clean(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TIMER {
        tick();
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

fn web(i: usize) -> Option<ICoreWebView2> {
    WEB.with(|w| w.borrow().get(i).cloned())
}

fn tick() {
    let cmds: Vec<Cmd> = RX.with(|r| r.borrow().as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default());
    for c in cmds {
        match c {
            Cmd::Load(i, id, epoch) => {
                let Some(web) = web(i) else { continue };
                // Fast: the page is already open, so tell its player to switch songs (about 1 s).
                // Else open the song's page (a few seconds).
                let safe = clean(&id);
                let fast = format!(
                    "(() => {{ const p = document.getElementById('movie_player'); if (location.host === 'music.youtube.com' && window.__ns && p && p.loadVideoById) {{ const ns = window.__ns; ns.ended = false; ns.id = '{safe}'; ns.epoch = {epoch}; ns.lastMove = 0; p.loadVideoById('{safe}'); return 'fast'; }} return 'page'; }})()"
                );
                let web2 = web.clone();
                let handler = ExecuteScriptCompletedHandler::create(Box::new(move |_, r| {
                    if !r.contains("fast") {
                        log::i("WebPlayer", format!("player {i}: opening the page for {id}"));
                        give_sign_in(&web2);
                        unsafe {
                            let _ = web2.Navigate(&HSTRING::from(format!("https://music.youtube.com/watch?v={id}")));
                        }
                    }
                    Ok(())
                }));
                unsafe {
                    let _ = web.ExecuteScript(&HSTRING::from(fast), &handler);
                }
            }
            Cmd::Stop(i) => {
                let Some(web) = web(i) else { continue };
                let h = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
                unsafe {
                    let _ = web.ExecuteScript(w!("(() => { if (window.__ns) window.__ns.want = false; const v = document.querySelector('video'); if (v) v.pause(); })()"), &h);
                }
            }
        }
    }
    for i in 0..N {
        poll(i);
    }
}

fn poll(i: usize) {
    let Some(web) = web(i) else { return };
    let script = {
        let mut g = WANT[i].lock().unwrap();
        let Some(want) = g.as_mut() else { return };
        let s = poll_script(want);
        want.seek_ms = None;
        s
    };
    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |_, json| {
        // ExecuteScript gives the result as JSON: here, a JSON string holding our JSON.
        let inner: String = serde_json::from_str(&json).unwrap_or_default();
        if let Some(want) = WANT[i].lock().unwrap().as_mut() {
            let started = STATE[i].lock().unwrap().as_ref().map(|s| s.started).unwrap_or(false);
            if !want.slow_logged && want.loaded_at.elapsed() > Duration::from_secs(12) && !started {
                want.slow_logged = true;
                log::w("WebPlayer", format!("player {i}: {} slow to start (play={}): {}", want.id, want.play, json.chars().take(400).collect::<String>()));
            }
        }
        let Ok(v) = serde_json::from_str::<Value>(&inner) else { return Ok(()) };
        if v.get("t").is_none() {
            return Ok(());
        }
        let t = v["t"].as_f64().unwrap_or(-1.0);
        let d = v["d"].as_f64().unwrap_or(0.0);
        let paused = v["paused"].as_bool().unwrap_or(true);
        let ad = v["ad"].as_bool().unwrap_or(false);
        let ended = v["ended"].as_bool().unwrap_or(false);
        let err = v["err"].as_str().unwrap_or("").to_string();
        let cap_err = v["capErr"].as_str().unwrap_or("").to_string();
        let mut wg = WANT[i].lock().unwrap();
        let Some(want) = wg.as_mut() else { return Ok(()) };
        // An answer from the song before (the page is still switching): not ours.
        let page_vid = v["page"].as_str().unwrap_or("").rsplit("v=").next().unwrap_or("").to_string();
        if page_vid != want.id {
            return Ok(());
        }
        let mut sg = STATE[i].lock().unwrap();
        let Some(s) = sg.as_mut() else { return Ok(()) };
        if s.id != want.id || s.failed.is_some() {
            return Ok(());
        }
        if !ad && t >= 0.0 {
            s.position_ms = (t * 1000.0) as i64;
            if d > 0.0 {
                s.duration_ms = (d * 1000.0) as i64;
            }
            if t > 0.2 && !paused {
                s.started = true;
            }
        }
        if ended && s.started {
            live(i).ended.store(true, Ordering::Relaxed);
        }
        if !cap_err.is_empty() {
            log::w("WebPlayer", format!("player {i}: couldn't take the sound: {cap_err}"));
            s.failed = Some("couldn't take the web player's sound".into());
        } else if !err.is_empty() && !s.started {
            want.error_polls += 1;
            if want.error_polls >= 3 {
                log::w("WebPlayer", format!("player {i}: YouTube Music's web player can't play {}: {}", want.id, err.lines().next().unwrap_or("")));
                s.failed = Some(err.lines().next().unwrap_or("YouTube Music's web player can't play it").to_string());
            }
        } else if !s.started && !ad && want.play && want.loaded_at.elapsed() > Duration::from_secs(15) {
            log::w("WebPlayer", format!("player {i}: {} didn't start in 15 s", want.id));
            s.failed = Some("the web player didn't start the song".into());
        }
        Ok(())
    }));
    unsafe {
        let _ = web.ExecuteScript(&HSTRING::from(script), &handler);
    }
}

/// A piece of sound from page i: "a|epoch|rate|base64 of 16-bit stereo".
fn on_sound(i: usize, msg: &str) {
    let mut it = msg.splitn(4, '|');
    if it.next() != Some("a") {
        return;
    }
    let epoch: u64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let rate: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let l = live(i);
    if epoch != l.epoch.load(Ordering::Relaxed) || rate == 0 {
        return;
    }
    let Ok(bytes) = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, it.next().unwrap_or("")) else { return };
    l.rate.store(rate, Ordering::Relaxed);
    let mut b = l.buf.lock().unwrap();
    for f in bytes.chunks_exact(4) {
        let left = i16::from_le_bytes([f[0], f[1]]) as f32 / 32768.0;
        let right = i16::from_le_bytes([f[2], f[3]]) as f32 / 32768.0;
        b.push_back([left, right]);
    }
    // Never more than 3 s waiting (the page runs ahead while paused for a moment).
    let max = rate as usize * 3;
    while b.len() > max {
        b.pop_front();
    }
}

/// The app's YouTube Music sign-in, given to its own hidden browser.
fn give_sign_in(web: &ICoreWebView2) {
    let Some(cookie) = engine().prefs.youtube_cookie() else { return };
    let Ok(mgr) = web.cast::<ICoreWebView2_2>().and_then(|w| unsafe { w.CookieManager() }) else { return };
    for pair in cookie.split(';').map(str::trim) {
        let Some((name, value)) = pair.split_once('=') else { continue };
        let domain = if name.starts_with("__Host-") { "music.youtube.com" } else { ".youtube.com" };
        if let Ok(c) = unsafe { mgr.CreateCookie(&HSTRING::from(name), &HSTRING::from(value), &HSTRING::from(domain), w!("/")) } {
            unsafe {
                let _ = c.SetIsSecure(true);
                let _ = mgr.AddOrUpdateCookie(&c);
            }
        }
    }
}

type CreateEnv = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut core::ffi::c_void, *mut core::ffi::c_void) -> windows::core::HRESULT;

fn fail(_: webview2_com::Error) -> windows::core::Error {
    windows::core::Error::from(windows::Win32::Foundation::E_FAIL)
}

/// The browser, with its data in folder.
unsafe fn make_env(create_env: CreateEnv, folder: &str) -> windows::core::Result<ICoreWebView2Environment> {
    let data = HSTRING::from(crate::core::prefs::dir().join(folder).to_string_lossy().to_string());
    // Playing without a click, and not taking over the media keys or the Windows media controls
    // (Nightstand has its own).
    std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "--autoplay-policy=no-user-gesture-required --disable-features=HardwareMediaKeyHandling,MediaSessionService");
    let (tx, rx) = mpsc::channel();
    let r = CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe { create_env(PCWSTR::null(), PCWSTR(data.as_ptr()), std::ptr::null_mut(), handler.as_raw()).ok().map_err(webview2_com::Error::WindowsError) }),
        Box::new(move |hr, env| {
            hr?;
            let _ = tx.send(env);
            Ok(())
        }),
    );
    std::env::remove_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
    r.map_err(fail)?;
    rx.recv().ok().flatten().ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
}

/// One hidden, muted page, set up for player i.
unsafe fn make_page(env: &ICoreWebView2Environment, hwnd: HWND, i: usize) -> windows::core::Result<(ICoreWebView2Controller, ICoreWebView2)> {
    let env = env.clone();
    let (tx, rx) = mpsc::channel();
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe { env.CreateCoreWebView2Controller(hwnd, &handler).map_err(webview2_com::Error::WindowsError) }),
        Box::new(move |hr, c| {
            hr?;
            let _ = tx.send(c);
            Ok(())
        }),
    )
    .map_err(fail)?;
    let controller: ICoreWebView2Controller = rx.recv().ok().flatten().ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))?;
    unsafe {
        controller.SetIsVisible(true)?;
        controller.SetBounds(RECT { left: 0, top: 0, right: 800, bottom: 600 })?;
    }
    let web = unsafe { controller.CoreWebView2() }?;
    // Never heard directly: its sound goes through the app.
    if let Ok(w8) = web.cast::<ICoreWebView2_8>() {
        unsafe {
            let _ = w8.SetIsMuted(true);
        }
    }
    let h = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
    unsafe {
        let _ = web.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(PAGE_SCRIPT), &h);
    }
    // YouTube Music asks "Leave site?" when a playing page is left; nobody can see the question
    // here, so the page would wait for ever. Always say yes (also to any other page dialog).
    if let Ok(s) = unsafe { web.Settings() } {
        unsafe {
            let _ = s.SetAreDefaultScriptDialogsEnabled(false);
        }
    }
    let dialogs = ScriptDialogOpeningEventHandler::create(Box::new(|_, args| {
        if let Some(a) = args {
            unsafe {
                let _ = a.Accept();
            }
        }
        Ok(())
    }));
    let sound = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        let Some(a) = args else { return Ok(()) };
        let mut p = PWSTR::null();
        if unsafe { a.TryGetWebMessageAsString(&mut p) }.is_ok() {
            on_sound(i, &webview2_com::take_pwstr(p));
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = web.add_ScriptDialogOpening(&dialogs, &mut token);
        let _ = web.add_WebMessageReceived(&sound, &mut token);
    }
    Ok((controller, web))
}

unsafe fn run() -> windows::core::Result<()> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let lib = unsafe { LoadLibraryW(&HSTRING::from(loader_path().to_string_lossy().to_string())) }?;
    let f = unsafe { GetProcAddress(lib, windows::core::s!("CreateCoreWebView2EnvironmentWithOptions")) }.ok_or_else(windows::core::Error::from_win32)?;
    let create_env = unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateEnv>(f) };

    let inst = unsafe { GetModuleHandleW(None) }?;
    let class = w!("NightstandWebPlayer");
    let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
    unsafe { RegisterClassW(&wc) };
    // A window that is never shown.
    let hwnd = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("Nightstand web player"), WS_OVERLAPPEDWINDOW, 0, 0, 800, 600, None, None, Some(inst.into()), None) }?;

    // Its own data folder. The browser runs outside the app package, so the installed app and a
    // test copy would share it, and only one can use it at a time: then the second folder.
    let pages = |folder: &str| -> windows::core::Result<Vec<(ICoreWebView2Controller, ICoreWebView2)>> {
        let env = unsafe { make_env(create_env, folder) }?;
        (0..N).map(|i| unsafe { make_page(&env, hwnd, i) }).collect()
    };
    let made = match pages("webplayer") {
        Ok(p) => p,
        Err(e) => {
            log::w("WebPlayer", format!("first browser folder in use ({e}), trying the second"));
            pages("webplayer-2")?
        }
    };
    let mut controllers = vec![];
    for (c, w) in made {
        // Open YouTube Music now: songs then start from the open page, in about a second.
        give_sign_in(&w);
        unsafe {
            let _ = w.Navigate(w!("https://music.youtube.com/"));
        }
        controllers.push(c);
        WEB.with(|v| v.borrow_mut().push(w));
    }
    log::i("WebPlayer", "started");
    unsafe {
        SetTimer(Some(hwnd), 1, 100, None);
    }
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    drop(controllers);
    Ok(())
}
