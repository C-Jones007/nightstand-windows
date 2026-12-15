//! The troubleshooting log (beta): one file a day in %LOCALAPPDATA%\Nightstand\logs\
//! (nightstand-YYYY-MM-DD.log, kept 14 days, at most 5 MB a day). Same layout as the phone app's
//! DebugLog.kt.
//!
//! Every line: date and time, level, what happened, the song (title, artist, id, YouTube video id),
//! the list it was played from, and why. Every YouTube request is listed too (kind, player type,
//! HTTP status, time taken, answer), with a running count per hour, so a "not a bot" block can be
//! traced back to what the app was doing. Each app start writes the PC's details first.
//! Never written: cookies, sign-in tokens or other secrets.

use super::track::Track;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

const MAX_BYTES: u64 = 5_000_000;
const KEEP_DAYS: u64 = 14;

static HOUR: Mutex<String> = Mutex::new(String::new());
static HOUR_REQUESTS: AtomicU32 = AtomicU32::new(0);
static WRITE: Mutex<()> = Mutex::new(());

/// The folder of the log files.
pub fn folder() -> PathBuf {
    let d = super::prefs::dir().join("logs");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// At app start: removes old files and writes the PC's details.
pub fn start() {
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(KEEP_DAYS * 24 * 3600);
    if let Ok(rd) = std::fs::read_dir(folder()) {
        for e in rd.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).map(|t| t < cutoff).unwrap_or(false);
            if old && e.file_name().to_string_lossy().starts_with("nightstand-") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    write("INFO", "app-start", &device_details());
}

/// Something happened (song started, list chosen, block guard…).
pub fn info(event: &str, msg: &str, track: Option<&Track>, extra: &[(&str, String)]) {
    write("INFO", event, &line(msg, track, extra));
}

/// Something went wrong (a song failed, was skipped, YouTube refused…).
pub fn error(event: &str, msg: &str, track: Option<&Track>, extra: &[(&str, String)]) {
    write("ERROR", event, &line(msg, track, extra));
}

/// One YouTube request: kind ("player", "next", "browse"…), the player type sent (WEB_REMIX,
/// ANDROID_VR…), HTTP status (0 = no answer), time taken, and what came back.
pub fn youtube(kind: &str, client: &str, http: u16, ms: u128, about: Option<&str>, answer: &str) {
    let now = chrono::Local::now().format("%Y-%m-%d %H").to_string();
    {
        let mut h = HOUR.lock().unwrap_or_else(|e| e.into_inner());
        if *h != now {
            *h = now;
            HOUR_REQUESTS.store(0, Ordering::Relaxed);
        }
    }
    let n = HOUR_REQUESTS.fetch_add(1, Ordering::Relaxed) + 1;
    let ok = (200..300).contains(&http) && !answer.starts_with("refused");
    let answer: String = answer.chars().take(160).collect();
    let video = about.map(|v| format!(" video={v}")).unwrap_or_default();
    write(if ok { "YT" } else { "YT-ERROR" }, kind, &format!("client={client} http={http} ms={ms}{video} answer=\"{answer}\" n_this_hour={n}"));
}

/// Requests to YouTube so far this hour.
pub fn requests_this_hour() -> u32 {
    HOUR_REQUESTS.load(Ordering::Relaxed)
}

/// The newest log file's last part (for bug reports).
pub fn tail(chars: usize) -> String {
    let newest = std::fs::read_dir(folder())
        .ok()
        .and_then(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("nightstand-")).unwrap_or(false)).max());
    let Some(text) = newest.and_then(|p| std::fs::read_to_string(p).ok()) else { return "(no troubleshooting log yet)".into() };
    let skip = text.chars().count().saturating_sub(chars);
    text.chars().skip(skip).collect()
}

fn line(msg: &str, track: Option<&Track>, extra: &[(&str, String)]) -> String {
    let mut s = msg.to_string();
    if let Some(t) = track {
        s += &format!(" | song=\"{}\" artist=\"{}\" id={}", t.title, t.artist, t.id());
        if let Some(v) = &t.video_id {
            s += &format!(" video={v}");
        }
        s += &format!(" source={:?}", t.source);
    }
    if let Some(e) = super::engine::ENGINE.get() {
        if let Some(p) = e.active_playlist.get() {
            s += &format!(" | list=\"{}\" list_id={}", p.name, p.id);
        }
    }
    for (k, v) in extra {
        s += &format!(" | {k}={v}");
    }
    s
}

fn write(level: &str, event: &str, text: &str) {
    let now = chrono::Local::now();
    let l = format!("{} | {level} | {event} | {text}", now.format("%Y-%m-%d %H:%M:%S%.3f %z"));
    #[cfg(debug_assertions)]
    eprintln!("{l}");
    let _g = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let path = folder().join(format!("nightstand-{}.log", now.format("%Y-%m-%d")));
    if std::fs::metadata(&path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{l}");
    }
}

fn device_details() -> String {
    let p = super::prefs::Prefs::new();
    format!(
        "app={} (Windows) | os={} | arch={} | network={} | locale={} | timezone={} | youtube_signed_in={} | spotify_signed_in={} | browser_name=\"{}\"",
        super::updates::installed_version(),
        super::bugreports::os_description(),
        std::env::consts::ARCH,
        if super::engine::is_online() { "online" } else { "offline" },
        std::env::var("LANG").unwrap_or_else(|_| "default".into()),
        chrono::Local::now().format("%:z"),
        p.youtube_cookie().map(|c| c.contains("SAPISID")).unwrap_or(false),
        p.spotify_sp_dc().is_some(),
        web_ua(),
    )
}

/// The one browser name the app shows YouTube and Spotify for web requests: Microsoft Edge on
/// Windows, kept up to date by the calendar (a new version every 4 weeks, like the real one).
/// It matches the sign-in, which happens in Edge (or the Edge web view), so the same sign-in is
/// never seen from different browsers at once (one of the things that makes YouTube suspect a bot).
pub fn web_ua() -> &'static str {
    static UA: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        // Chrome / Edge 158 is current on 2026-12-14 (checked against a phone's Chrome); a new
        // major version about every 4 weeks (a little longer over holidays). A version that isn't out
        // yet would look odd, so this counts one per 30 days: it drifts a little behind, never ahead.
        let base = chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let days = (chrono::Local::now().date_naive() - base).num_days().max(0);
        let v = 158 + days / 30;
        format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{v}.0.0.0 Safari/537.36 Edg/{v}.0.0.0")
    });
    UA.as_str()
}
