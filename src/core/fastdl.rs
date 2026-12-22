//! BETA: signed-in downloads, for while YouTube refuses the app's signed-out links.
//!
//! Three ways, each checked and reported in plain words (Settings › Offline music):
//!  1. Fast: ask YouTube as a TV app, signed in, and unscramble the links with YouTube's own player
//!     code and yt-dlp's free solver script (github.com/yt-dlp/ejs, Unlicense), run in the hidden
//!     WebView2 page. When it can't, yt-dlp's newest solver and TV details are fetched from yt-dlp's
//!     public GitHub (no account needed) and tried once.
//!  2. Saved while playing: a song heard to the end through the web player is kept (web.rs).
//!  3. Background recording: the hidden page plays a queued song silently and the app keeps its
//!     sound (about as long as the song; only while no music plays).
//! The sign-in is never logged.

use super::engine::engine;
use super::{debuglog, log};
use crate::core::track::AudioStream;
use serde_json::{json, Value};
use sha1::Digest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

// ---- Health -------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Way {
    Fast,
    Playing,
    Record,
}

impl Way {
    fn key(self) -> &'static str {
        match self {
            Way::Fast => "fast",
            Way::Playing => "playing",
            Way::Record => "record",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Way::Fast => "Fast download",
            Way::Playing => "Saving while playing",
            Way::Record => "Background recording",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Status {
    pub ok: bool,
    pub reason: String,
    pub at: i64,
}

static HEALTH: LazyLock<Mutex<HashMap<Way, Status>>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    if let Some(v) = engine().prefs.raw("dl_health") {
        for w in [Way::Fast, Way::Playing, Way::Record] {
            if let Some(o) = v.get(w.key()) {
                m.insert(w, Status { ok: o["ok"].as_bool().unwrap_or(false), reason: o["reason"].as_str().unwrap_or("").into(), at: o["at"].as_i64().unwrap_or(0) });
            }
        }
    }
    Mutex::new(m)
});

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn health(w: Way) -> Option<Status> {
    HEALTH.lock().unwrap().get(&w).cloned()
}

/// Notes how a way did; changes go to the troubleshooting log.
pub fn report(w: Way, ok: bool, reason: &str) {
    let mut g = HEALTH.lock().unwrap();
    let changed = g.get(&w).map(|s| s.ok != ok || s.reason != reason).unwrap_or(true);
    g.insert(w, Status { ok, reason: reason.into(), at: now() });
    let v: serde_json::Map<String, Value> = g.iter().map(|(k, s)| (k.key().to_string(), json!({ "ok": s.ok, "reason": s.reason, "at": s.at }))).collect();
    drop(g);
    engine().prefs.set_raw("dl_health", Value::Object(v));
    if changed {
        if ok {
            debuglog::info("downloads", &format!("{}: working{}", w.label(), if reason.is_empty() { String::new() } else { format!(" ({reason})") }), None, &[]);
        } else {
            debuglog::error("downloads", &format!("{}: not working: {reason}", w.label()), None, &[]);
        }
    }
}

/// One line for Settings, in plain words.
pub fn summary() -> String {
    let g = HEALTH.lock().unwrap();
    let ago = |t: i64| {
        let m = (now() - t) / 60_000;
        match m {
            m if m < 2 => "just now".to_string(),
            m if m < 60 => format!("{m} min ago"),
            m if m < 48 * 60 => format!("{} h ago", m / 60),
            m => format!("{} days ago", m / 1440),
        }
    };
    let (fast, rec, playing) = (g.get(&Way::Fast), g.get(&Way::Record), g.get(&Way::Playing));
    let mut s = match (fast, rec) {
        (None, None) => "Downloads haven't been checked yet.".to_string(),
        (Some(f), _) if f.ok => format!("Downloads are working (fast, checked {}).", ago(f.at)),
        (f, Some(r)) if r.ok => format!(
            "Downloads are in slow mode: songs are recorded in the background while no music plays. Fast download isn't working because {}.",
            f.map(|f| f.reason.clone()).unwrap_or_else(|| "it hasn't been tried".into())
        ),
        (f, Some(r)) => format!(
            "Downloads are stopped. Fast download: {}. Background recording: {}. Songs you play to the end are still saved.",
            f.map(|f| f.reason.clone()).unwrap_or_else(|| "not tried".into()),
            r.reason
        ),
        (Some(f), None) => format!("Fast download isn't working because {} ({}). Songs will be recorded in the background instead, while no music plays (slower).", f.reason, ago(f.at)),
    };
    if let Some(p) = playing.filter(|p| !p.ok) {
        s.push_str(&format!(" Saving while playing: {}.", p.reason));
    }
    s
}

// ---- The solver (yt-dlp's script, run in WebView2) -------------------------------------------

const LIB: &str = include_str!("../../assets/solver/lib.min.js");
const CORE: &str = include_str!("../../assets/solver/core.min.js");

fn solver_dir() -> PathBuf {
    let d = super::prefs::dir().join("solver");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// "app" for the copy that came with the app, else the version fetched from yt-dlp.
pub fn solver_version() -> String {
    std::fs::read_to_string(solver_dir().join("version.txt")).map(|s| s.trim().to_string()).unwrap_or_else(|_| "app".into())
}

fn script(name: &str) -> String {
    match std::fs::read_to_string(solver_dir().join(name)) {
        Ok(s) if s.len() > 1000 => s,
        _ => (if name == "lib.min.js" { LIB } else { CORE }).to_string(),
    }
}

static PRE: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static SOLVE_LOCK: Mutex<()> = Mutex::new(());

/// Solves YouTube's "n" (speed) and "sig" (signature) puzzles with player key's code. Blocks.
fn solve(key: &str, player: &str, n: &[String], sig: &[String]) -> Result<(HashMap<String, String>, HashMap<String, String>), String> {
    let _one = SOLVE_LOCK.lock().unwrap();
    let pre_file = std::env::temp_dir().join(format!("nightstand-{key}.{}.pre.js", solver_version()));
    let cached = PRE.lock().unwrap().get(key).cloned().or_else(|| std::fs::read_to_string(&pre_file).ok());
    let mut reqs = vec![];
    if !n.is_empty() {
        reqs.push(json!({ "type": "n", "challenges": n }));
    }
    if !sig.is_empty() {
        reqs.push(json!({ "type": "sig", "challenges": sig }));
    }
    let input = match &cached {
        Some(p) => json!({ "type": "preprocessed", "preprocessed_player": p, "requests": reqs }),
        None => json!({ "type": "player", "player": player, "requests": reqs, "output_preprocessed": true }),
    };
    let code = format!(
        "{}\nfunction require(name){{const r=(lib?.lib??lib)[name]; if(!r) throw 'Missing library: '+name; return r}}\n{}\n\
         (() => {{ try {{ return JSON.stringify(jsc.default({})); }} catch (e) {{ return JSON.stringify({{ type: 'error', error: String((e && e.message) || e) }}); }} }})()",
        script("lib.min.js"),
        script("core.min.js"),
        input
    );
    let t0 = Instant::now();
    let mut out = crate::audio::web::run_solver(code.clone(), Duration::from_secs(90));
    let bad = |o: &Result<String, String>| o.as_ref().map(|s| s.contains("\"type\":\"error\"")).unwrap_or(true);
    if bad(&out) {
        // The page itself may be the problem (seen on Android: it refused to run scripts): a fresh page, once.
        debuglog::error("downloads", "unscrambler failed, trying once in a fresh page", None, &[]);
        crate::audio::web::reset_solver();
        std::thread::sleep(Duration::from_millis(1500));
        out = crate::audio::web::run_solver(code, Duration::from_secs(90));
    }
    let out = out?;
    let out: Value = serde_json::from_str(&out).map_err(|_| "the unscrambler gave no answer".to_string())?;
    if out["type"] == "error" {
        return Err(format!("the unscrambler failed: {}", out["error"].as_str().unwrap_or("").chars().take(160).collect::<String>()));
    }
    if let Some(p) = out["preprocessed_player"].as_str().filter(|p| !p.is_empty()) {
        PRE.lock().unwrap().insert(key.into(), p.into());
        let _ = std::fs::write(&pre_file, p);
    }
    let rs = out["responses"].as_array().ok_or("the unscrambler gave no answer")?;
    let mut maps = vec![];
    for r in rs {
        if r["type"] != "result" {
            return Err(format!("couldn't unscramble YouTube's links ({})", r["error"].as_str().unwrap_or("").chars().take(120).collect::<String>()));
        }
        maps.push(r["data"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect()).unwrap_or_default());
    }
    let mut it = maps.into_iter();
    let nm = if n.is_empty() { HashMap::new() } else { it.next().unwrap_or_default() };
    let sm = if sig.is_empty() { HashMap::new() } else { it.next().unwrap_or_default() };
    debuglog::info("downloads", &format!("unscrambled {} puzzle(s)", n.len() + sig.len()), None, &[
        ("ms", t0.elapsed().as_millis().to_string()),
        ("player", key.to_string()),
        ("first_time", cached.is_none().to_string()),
        ("solver", solver_version()),
    ]);
    Ok((nm, sm))
}

fn stamp_fresh(name: &str) -> bool {
    let f = solver_dir().join(name);
    let fresh = std::fs::metadata(&f).and_then(|m| m.modified()).map(|t| t.elapsed().unwrap_or_default() < Duration::from_secs(12 * 3600)).unwrap_or(false);
    if !fresh {
        let _ = std::fs::write(&f, now().to_string());
    }
    fresh
}

fn get_text(url: &str) -> Option<String> {
    let r = engine().http.get(url).header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36").send().ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.text().ok()
}

/// Fetches yt-dlp's newest solver from its public releases. At most every 12 h. True when a different one is now in use.
fn update_solver() -> bool {
    if stamp_fresh("checked.txt") {
        return false;
    }
    let base = "https://github.com/yt-dlp/ejs/releases/latest/download/";
    let (Some(lib), Some(core)) = (get_text(&format!("{base}yt.solver.lib.min.js")), get_text(&format!("{base}yt.solver.core.min.js"))) else { return false };
    if !core.contains("jsc") || lib.len() < 1000 {
        return false;
    }
    if lib == script("lib.min.js") && core == script("core.min.js") {
        debuglog::info("downloads", "yt-dlp's newest unscrambler is the one already in use", None, &[]);
        return false;
    }
    let v = hex::encode(&sha2::Sha256::digest(format!("{lib}{core}").as_bytes())[..4]);
    let d = solver_dir();
    let _ = std::fs::write(d.join("lib.min.js"), &lib);
    let _ = std::fs::write(d.join("core.min.js"), &core);
    let _ = std::fs::write(d.join("version.txt"), format!("ytdlp-{v}"));
    PRE.lock().unwrap().clear();
    debuglog::info("downloads", "fetched yt-dlp's newest unscrambler", None, &[("version", format!("ytdlp-{v}"))]);
    true
}

// ---- The fast way -------------------------------------------------------------------------

#[derive(Clone, PartialEq, Debug)]
struct Tv {
    version: String,
    ua: String,
    name: &'static str,
    id: &'static str,
    origin: &'static str,
}

fn built_in() -> Vec<Tv> {
    let web_v = format!("1.{}.01.00", (chrono::Local::now() - chrono::Duration::days(1)).format("%Y%m%d"));
    vec![
        Tv { version: "7.20260707.07.00".into(), ua: "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/25.lts.30.1034943-gold (unlike Gecko), Unknown_TV_Unknown_0/Unknown (Unknown, Unknown)".into(), name: "TVHTML5", id: "7", origin: "https://www.youtube.com" },
        Tv { version: "5.20260707".into(), ua: "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version".into(), name: "TVHTML5", id: "7", origin: "https://www.youtube.com" },
        // The YouTube Music website's own request (no extra tokens needed for Premium accounts).
        Tv { version: web_v, ua: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36".into(), name: "WEB_REMIX", id: "67", origin: "https://music.youtube.com" },
    ]
}

static WINNER: Mutex<Option<Tv>> = Mutex::new(None);

fn from_ytdlp() -> Option<Tv> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(solver_dir().join("tv.json")).ok()?).ok()?;
    Some(Tv { version: v["version"].as_str()?.into(), ua: v["ua"].as_str()?.into(), name: "TVHTML5", id: "7", origin: "https://www.youtube.com" })
}

fn tvs() -> Vec<Tv> {
    let mut out: Vec<Tv> = vec![];
    for t in WINNER.lock().unwrap().clone().into_iter().chain(from_ytdlp()).chain(built_in()) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// Reads the TV app's details from yt-dlp's public source. At most every 12 h. True when new.
fn update_tv() -> bool {
    if stamp_fresh("tv-checked.txt") {
        return false;
    }
    let Some(src) = get_text("https://raw.githubusercontent.com/yt-dlp/yt-dlp/master/yt_dlp/extractor/youtube/_base.py") else { return false };
    let Some(block) = regex::Regex::new(r"(?s)\n {4}'tv': \{(.{0,1200}?)\n {4}\},").unwrap().captures(&src).map(|c| c[1].to_string()) else { return false };
    let grab = |k: &str| regex::Regex::new(&format!("'{k}': '([^']+)'")).unwrap().captures(&block).map(|c| c[1].to_string());
    let (Some(v), Some(ua)) = (grab("clientVersion"), grab("userAgent")) else { return false };
    let tv = Tv { version: v.clone(), ua: ua.clone(), name: "TVHTML5", id: "7", origin: "https://www.youtube.com" };
    if tvs().contains(&tv) {
        return false;
    }
    let _ = std::fs::write(solver_dir().join("tv.json"), json!({ "version": v, "ua": ua }).to_string());
    debuglog::info("downloads", "read yt-dlp's newest TV app details", None, &[("version", v)]);
    true
}

struct Player {
    id: String,
    text: String,
    sts: i64,
    at: Instant,
}

static PLAYER: Mutex<Option<Player>> = Mutex::new(None);

/// YouTube's current player code (the variant yt-dlp uses for the TV app). Kept 6 hours.
fn player() -> Result<(String, String, i64), (&'static str, String)> {
    if let Some(p) = PLAYER.lock().unwrap().as_ref().filter(|p| p.at.elapsed() < Duration::from_secs(6 * 3600)) {
        return Ok((p.id.clone(), p.text.clone(), p.sts));
    }
    let api = get_text("https://www.youtube.com/iframe_api").ok_or(("player", "YouTube couldn't be reached".to_string()))?;
    let id = regex::Regex::new(r"player\\?/([a-zA-Z0-9_-]{8})\\?/").unwrap().captures(&api).map(|c| c[1].to_string()).ok_or(("player", "YouTube changed its pages (no player code found)".to_string()))?;
    // Test only: try a given player version (YouTube hands out new ones to some accounts first).
    let id = std::env::var("NS_PLAYER_ID").ok().filter(|v| v.len() == 8).unwrap_or(id);
    let text = get_text(&format!("https://www.youtube.com/s/player/{id}/player_ias_tcl.vflset/en_US/base.js"))
        .or_else(|| get_text(&format!("https://www.youtube.com/s/player/{id}/player_ias.vflset/en_US/base.js")))
        .ok_or(("player", "YouTube's player code couldn't be downloaded".to_string()))?;
    let sts: i64 = regex::Regex::new(r"(?:signatureTimestamp|sts)\s*:\s*([0-9]{5,8})").unwrap().captures(&text).and_then(|c| c[1].parse().ok()).ok_or(("player", "YouTube changed its player code (no version number found)".to_string()))?;
    *PLAYER.lock().unwrap() = Some(Player { id: id.clone(), text: text.clone(), sts, at: Instant::now() });
    Ok((id, text, sts))
}

fn sapisid(cookie: &str) -> Option<String> {
    let pairs: Vec<&str> = cookie.split(';').map(str::trim).collect();
    let get = |name: &str| pairs.iter().find_map(|p| p.strip_prefix(name)).map(String::from);
    get("SAPISID=").or_else(|| get("__Secure-3PAPISID="))
}

fn ask(vid: &str, tv: &Tv, cookie: &str, sid: &str, sts: i64) -> Result<Value, (&'static str, String)> {
    let sts = if tv.name == "WEB_REMIX" && sts > 99_999 { sts / 1000 } else { sts };
    let ts = chrono::Utc::now().timestamp();
    let hash = hex::encode(sha1::Sha1::digest(format!("{ts} {sid} {}", tv.origin).as_bytes()));
    let body = json!({
        "context": { "client": { "clientName": tv.name, "clientVersion": tv.version, "userAgent": tv.ua, "hl": "en", "gl": "US" }, "user": {} },
        "videoId": vid, "contentCheckOk": true, "racyCheckOk": true,
        "playbackContext": { "contentPlaybackContext": { "signatureTimestamp": sts, "html5Preference": "HTML5_PREF_WANTS" } },
    });
    let t0 = Instant::now();
    let r = engine()
        .http
        .post(format!("{}/youtubei/v1/player?prettyPrint=false", tv.origin))
        .header("Content-Type", "application/json")
        .header("User-Agent", &tv.ua)
        .header("X-YouTube-Client-Name", tv.id)
        .header("X-YouTube-Client-Version", &tv.version)
        .header("Cookie", cookie)
        .header("Authorization", format!("SAPISIDHASH {ts}_{hash}"))
        .header("Origin", tv.origin)
        .header("X-Origin", tv.origin)
        .header("X-Goog-AuthUser", "0")
        .body(body.to_string())
        .send()
        .map_err(|e| ("ask", format!("YouTube couldn't be reached ({e})")))?;
    let code = r.status().as_u16();
    let who = format!("{} {}", tv.name, tv.version.split('.').next().unwrap_or(""));
    if !r.status().is_success() {
        debuglog::youtube("player (signed in, download)", &who, code, t0.elapsed().as_millis(), Some(vid), &format!("HTTP {code}"));
        return Err(("ask", format!("YouTube didn't answer (HTTP {code})")));
    }
    let v: Value = r.json().map_err(|_| ("ask", "YouTube's answer couldn't be read".to_string()))?;
    let ps = &v["playabilityStatus"];
    let answer = if ps["status"] == "OK" { "ok".to_string() } else { format!("refused {}: {}", ps["status"].as_str().unwrap_or(""), ps["reason"].as_str().unwrap_or("")) };
    debuglog::youtube("player (signed in, download)", &who, code, t0.elapsed().as_millis(), Some(vid), &answer);
    Ok(v)
}

fn query(s: &str) -> HashMap<String, String> {
    s.split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (urlencoding_decode(k), urlencoding_decode(v)))
        .collect()
}

fn urlencoding_decode(s: &str) -> String {
    let b = s.replace('+', " ");
    let bytes = b.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(h) = u8::from_str_radix(&b[i + 1..i + 3], 16) {
                out.push(h);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn set_param(url: &str, key: &str, value: &str) -> String {
    let enc: String = value.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") }).collect();
    let (base, q) = url.split_once('?').unwrap_or((url, ""));
    let mut parts: Vec<String> = q.split('&').filter(|p| !p.is_empty() && p.split('=').next() != Some(key)).map(String::from).collect();
    parts.push(format!("{key}={enc}"));
    format!("{base}?{}", parts.join("&"))
}

fn param(url: &str, key: &str) -> Option<String> {
    url.split_once('?').map(|(_, q)| query(q)).and_then(|m| m.get(key).cloned())
}

/// A signed-in, unscrambled audio link for video id. Blocks. Err: (step, reason in plain words).
fn stream_once(vid: &str) -> Result<AudioStream, (&'static str, String)> {
    let cookie = engine().prefs.youtube_cookie().ok_or(("sign-in", "you're not signed in to YouTube Music (Settings)".to_string()))?;
    let sid = sapisid(&cookie).ok_or(("sign-in", "the saved sign-in is incomplete; please sign in again".to_string()))?;
    let (pid, ptext, sts) = player()?;
    let mut refusal = String::new();
    let mut streaming_only = false;
    let mut last = String::new();
    for t in tvs() {
        let v = ask(vid, &t, &cookie, &sid, sts)?;
        let ps = &v["playabilityStatus"];
        if ps["status"] == "OK" {
            let all: Vec<Value> = v["streamingData"]["adaptiveFormats"].as_array().cloned().unwrap_or_default().into_iter().filter(|f| f["mimeType"].as_str().unwrap_or("").starts_with("audio/")).collect();
            let n_all = all.len();
            let mut list: Vec<Value> = all
                .into_iter()
                .filter(|f| f.get("url").is_some() || f.get("signatureCipher").is_some() || f.get("cipher").is_some())
                .filter(|f| !f["isDrc"].as_bool().unwrap_or(false) && f["audioTrack"]["audioIsDefault"].as_bool().unwrap_or(true))
                .collect();
            // AAC (audio/mp4) first, then the best quality: this app's own player decodes AAC but
            // not Opus (audio/webm), and an Opus song had to play through the web player instead,
            // which crackled. YouTube offers AAC at the same top quality (itag 141, 256 kbps).
            // (Tests can still get the old order, Opus first: NIGHTSTAND_OPUS_FIRST.)
            let opus_first = std::env::var_os("NIGHTSTAND_OPUS_FIRST").is_some();
            list.sort_by_key(|f| (!opus_first && !f["mimeType"].as_str().unwrap_or("").starts_with("audio/mp4"), -(f["averageBitrate"].as_i64().or(f["bitrate"].as_i64()).unwrap_or(0))));
            if !list.is_empty() {
                match links(vid, &t, &v, &list, &pid, &ptext)? {
                    Ok(got) => {
                        *WINNER.lock().unwrap() = Some(t.clone());
                        return Ok(got);
                    }
                    Err(why) => {
                        // Links given but refused (seen with a free account): the next way may still work.
                        debuglog::info("downloads", &format!("{} {}: links refused", t.name, t.version.split('.').next().unwrap_or("")), None, &[("why", why.clone())]);
                        last = why;
                        continue;
                    }
                }
            }
            streaming_only = true;
            debuglog::info("downloads", &format!("{} {}: no download links", t.name, t.version.split('.').next().unwrap_or("")), None, &[("audio_formats", n_all.to_string())]);
            continue;
        }
        refusal = ps["reason"].as_str().filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| ps["status"].as_str().unwrap_or("no reason given").to_lowercase().replace('_', " "));
        if ps["status"] == "UNPLAYABLE" || refusal.to_lowercase().contains("age") {
            break;
        }
    }
    Err(if !last.is_empty() {
        ("link", last)
    } else if streaming_only {
        ("formats", "YouTube only offered its new streaming format, which can't be downloaded".into())
    } else {
        ("ask", format!("YouTube refused: {refusal}"))
    })
}

/// Unscrambles and checks up to two of `list`'s links: the stream, or why none worked.
fn links(vid: &str, tv: &Tv, res: &Value, list: &[Value], pid: &str, ptext: &str) -> Result<Result<AudioStream, String>, (&'static str, String)> {
    let mut last = String::new();
    for f in list.iter().take(2) {
        let cipher = f["signatureCipher"].as_str().or(f["cipher"].as_str()).map(query);
        let raw = cipher.as_ref().and_then(|c| c.get("url").cloned()).or_else(|| f["url"].as_str().map(String::from)).unwrap_or_default();
        if raw.is_empty() {
            continue;
        }
        let n = param(&raw, "n");
        let s = cipher.as_ref().and_then(|c| c.get("s").cloned());
        let (nm, sm) = solve(&format!("{pid}-tcl"), ptext, &n.iter().cloned().collect::<Vec<_>>(), &s.iter().cloned().collect::<Vec<_>>()).map_err(|e| ("unscramble", e))?;
        let mut url = raw.clone();
        if let Some(n) = &n {
            url = set_param(&url, "n", nm.get(n).ok_or(("unscramble", "couldn't unscramble the speed code".to_string()))?);
        }
        if let Some(s) = &s {
            let sp = cipher.as_ref().and_then(|c| c.get("sp").cloned()).unwrap_or_else(|| "signature".into());
            url = set_param(&url, &sp, sm.get(s).ok_or(("unscramble", "couldn't unscramble the signature".to_string()))?);
        }
        let code = engine().http.get(&url).header("User-Agent", &tv.ua).header("Range", "bytes=0-1").send().map(|r| r.status().as_u16()).unwrap_or(0);
        if code != 200 && code != 206 {
            last = if code == 403 { "YouTube refused the download links (it does this for free accounts)".into() } else { format!("YouTube refused the download links (HTTP {code})") };
            continue;
        }
        let gain = f["loudnessDb"].as_f64().or(res["playerConfig"]["audioConfig"]["loudnessDb"].as_f64()).map(|l| -l as f32).unwrap_or(0.0);
        let mime = f["mimeType"].as_str().unwrap_or("").to_string();
        let ext = if mime.contains("webm") { "webm" } else { "m4a" };
        debuglog::info("downloads", "fast link ready", None, &[
            ("video", vid.to_string()),
            ("itag", f["itag"].to_string()),
            ("kbps", (f["averageBitrate"].as_i64().or(f["bitrate"].as_i64()).unwrap_or(0) / 1000).to_string()),
            ("client", format!("{} {}", tv.name, tv.version.split('.').next().unwrap_or(""))),
            ("ciphered", s.is_some().to_string()),
        ]);
        return Ok(Ok(AudioStream {
            url,
            user_agent: tv.ua.clone(),
            gain_db: gain,
            content_length: f["contentLength"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0),
            duration_ms: f["approxDurationMs"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0),
            ext: ext.into(),
            mime: if ext == "webm" { "audio/webm".into() } else { "audio/mp4".into() },
        }));
    }
    Ok(Err(if last.is_empty() { "YouTube's links couldn't be read".into() } else { last }))
}

/// The fast way, with one retry after fetching yt-dlp's newest fixes when YouTube changed something.
/// Reports to the health check. Blocks.
pub fn stream(vid: &str) -> Option<AudioStream> {
    match stream_once(vid) {
        Ok(s) => {
            report(Way::Fast, true, if solver_version() != "app" { "with yt-dlp's newest unscrambler" } else { "" });
            Some(s)
        }
        Err((step, why)) => {
            let fixed = ((step == "unscramble" || step == "link") && update_solver()) || ((step == "ask" || step == "formats") && update_tv());
            if fixed {
                if let Ok(s) = stream_once(vid) {
                    report(Way::Fast, true, "after fetching yt-dlp's newest fixes");
                    return Some(s);
                }
            }
            // YouTube refusing one song (it's unavailable) doesn't mean the way is broken.
            let one_song = step == "ask" && why.contains("refused") && health(Way::Fast).map(|h| h.ok).unwrap_or(false);
            if !one_song {
                report(Way::Fast, false, &why);
            }
            log::w("FastDl", format!("{vid}: {why}"));
            None
        }
    }
}

/// Checks the fast way on one song from the library (finds its link, reads 2 bytes). Plain-word result.
pub fn check_now() -> String {
    let e = engine();
    if !e.yt.signed_in() {
        report(Way::Fast, false, "you're not signed in to YouTube Music");
        return "Sign in to YouTube Music first.".into();
    }
    let Some(t) = e.library.get().into_iter().find(|t| t.video_id.is_some()) else { return "There's no song in your library to test with yet.".into() };
    let Some(vid) = e.web_video_id(&t.id()) else { return "Couldn't find a test song on YouTube.".into() };
    match stream(&vid) {
        Some(_) => "Fast download works.".into(),
        None => format!("Fast download isn't working: {}.", health(Way::Fast).map(|h| h.reason).unwrap_or_default()),
    }
}

// ---- Turning recorded sound into a song file ------------------------------------------------

/// Writes 16-bit stereo sound at rate as a WAV file.
pub fn write_wav(path: &Path, pcm: &[u8], rate: u32) -> std::io::Result<()> {
    let mut h = Vec::with_capacity(44 + pcm.len());
    let len = pcm.len() as u32;
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + len).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes());
    h.extend_from_slice(&2u16.to_le_bytes());
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * 4).to_le_bytes());
    h.extend_from_slice(&4u16.to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&len.to_le_bytes());
    h.extend_from_slice(pcm);
    std::fs::write(path, h)
}

/// Turns a WAV file into an AAC .m4a (192 kbps) with Windows' own encoder. Blocks.
pub fn wav_to_m4a(wav: &Path, out: &Path) -> Result<(), String> {
    transcode(wav, out, false)
}

/// Turns a song file (WAV, .m4a, or .webm when Windows can read it) into an .mp3 (192 kbps) with
/// Windows' own encoder, so any music or video player can use it. Blocks.
pub fn to_mp3(src: &Path, out: &Path) -> Result<(), String> {
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if ext == "wav" {
        return transcode(src, out, true);
    }
    // Windows can't read YouTube's .m4a files (split into pieces): decode it here first and give
    // Windows plain sound. Opus (.webm) can't be decoded here: Windows tries that one itself.
    match decode_to_pcm(src, &ext) {
        Ok((pcm, rate)) => {
            let wav = std::env::temp_dir().join(format!("nightstand-mp3-{}.wav", fastrand::u32(..)));
            let r = write_wav(&wav, &pcm, rate).map_err(|e| e.to_string()).and_then(|_| transcode(&wav, out, true));
            let _ = std::fs::remove_file(&wav);
            r
        }
        Err(_) => transcode(src, out, true),
    }
}

/// Decodes a song file into 16-bit stereo sound; returns it and its sample rate.
fn decode_to_pcm(src: &Path, ext: &str) -> Result<(Vec<u8>, u32), String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;
    let file = std::fs::File::open(src).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let mut format = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).map_err(|e| e.to_string())?.format;
    let track = format.default_track().ok_or("no audio")?;
    let id = track.id;
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
    let mut rate = track.codec_params.sample_rate.unwrap_or(44100);
    let mut out: Vec<u8> = Vec::new();
    let mut buf: Option<SampleBuffer<i16>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(_) => break,
        };
        if packet.track_id() != id {
            continue;
        }
        let Ok(decoded) = dec.decode(&packet) else { continue };
        let spec = *decoded.spec();
        rate = spec.rate;
        let ch = spec.channels.count().max(1);
        if buf.as_ref().is_none_or(|b| b.capacity() < decoded.capacity() * ch) {
            buf = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
        }
        let b = buf.as_mut().unwrap();
        b.copy_interleaved_ref(decoded);
        for f in b.samples().chunks(ch) {
            let (l, r) = (f[0], if ch > 1 { f[1] } else { f[0] });
            out.extend_from_slice(&l.to_le_bytes());
            out.extend_from_slice(&r.to_le_bytes());
        }
    }
    if out.len() < 44100 * 4 {
        return Err("too little sound".into());
    }
    Ok((out, rate))
}

fn transcode(wav: &Path, out: &Path, mp3: bool) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Media::MediaProperties::{AudioEncodingQuality, MediaEncodingProfile};
    use windows::Media::Transcoding::MediaTranscoder;
    use windows::Storage::{CreationCollisionOption, StorageFile, StorageFolder};
    let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
    let run = || -> windows::core::Result<Option<String>> {
        let src = StorageFile::GetFileFromPathAsync(&HSTRING::from(wav.to_string_lossy().to_string()))?.get()?;
        let folder = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(out.parent().unwrap_or(Path::new(".")).to_string_lossy().to_string()))?.get()?;
        let name = out.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "song.m4a".into());
        let dst = folder.CreateFileAsync(&HSTRING::from(name), CreationCollisionOption::ReplaceExisting)?.get()?;
        let profile = if mp3 { MediaEncodingProfile::CreateMp3(AudioEncodingQuality::High)? } else { MediaEncodingProfile::CreateM4a(AudioEncodingQuality::High)? };
        let prep = MediaTranscoder::new()?.PrepareFileTranscodeAsync(&src, &dst, &profile)?.get()?;
        if !prep.CanTranscode()? {
            return Ok(Some(format!("{:?}", prep.FailureReason()?)));
        }
        prep.TranscodeAsync()?.get()?;
        Ok(None)
    };
    match run() {
        Ok(None) => Ok(()),
        Ok(Some(why)) => Err(format!("Windows couldn't make the song file ({why})")),
        Err(e) => Err(format!("Windows couldn't make the song file ({e})")),
    }
}

/// Keeps recorded sound (16-bit stereo at rate) as a downloaded song. Blocks.
/// Test switch `--keeptest`: songs are made but not added to the downloads.
pub static TEST_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn keep_recording(track_id: &str, pcm: &[u8], rate: u32, how: &str, way: Way) -> bool {
    let tmp = std::env::temp_dir();
    if TEST_ONLY.load(std::sync::atomic::Ordering::Relaxed) {
        let wav = tmp.join("nightstand-keeptest.wav");
        let m4a = wav.with_extension("mp3");
        let made = write_wav(&wav, pcm, rate).map_err(|e| e.to_string()).and_then(|_| to_mp3(&wav, &m4a));
        let kb = std::fs::metadata(&m4a).map(|m| m.len() / 1024).unwrap_or(0);
        let _ = std::fs::write(tmp.join("nightstand-dltest.txt"), format!("kept {track_id} ({how}): {} s, mp3 {:?} {} KB", pcm.len() / (rate.max(1) as usize * 4), made, kb));
        let _ = std::fs::remove_file(&wav);
        let _ = std::fs::remove_file(&m4a);
        return made.is_ok();
    }
    let wav = tmp.join(format!("nightstand-{how}-{}.wav", fastrand::u32(..)));
    // Kept as .mp3, so any music or video player can use it.
    let m4a = wav.with_extension("mp3");
    let res = write_wav(&wav, pcm, rate).map_err(|e| format!("the computer couldn't write it ({e})")).and_then(|_| to_mp3(&wav, &m4a));
    let _ = std::fs::remove_file(&wav);
    if let Err(why) = res {
        let _ = std::fs::remove_file(&m4a);
        report(way, false, &why);
        return false;
    }
    let secs = pcm.len() as i64 * 1000 / (rate as i64 * 4).max(1);
    let ok = super::offline::offline().add_recorded(track_id, &m4a, secs, how);
    let _ = std::fs::remove_file(&m4a);
    if ok {
        report(way, true, "");
    }
    ok
}
