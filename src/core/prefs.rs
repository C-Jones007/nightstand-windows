//! Everything the app remembers, in %LOCALAPPDATA%\Nightstand\prefs.json on this PC only (same
//! file as the C# app). Login cookies are encrypted with Windows (DPAPI: only your Windows account
//! can read them) and sent nowhere except back to YouTube / Spotify.

use base64::Engine as _;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

/// %LOCALAPPDATA%\Nightstand (Windows moves this into the package folder for the installed app).
pub fn dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let d = base.join("Nightstand");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub struct Prefs {
    file: PathBuf,
    p: Mutex<Map<String, Value>>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self::new()
    }
}

macro_rules! s_pref {
    ($get:ident, $set:ident, $key:literal, $def:literal) => {
        pub fn $get(&self) -> String { self.get_s($key, $def) }
        pub fn $set(&self, v: &str) { self.set($key, Value::from(v)) }
    };
}
macro_rules! b_pref {
    ($get:ident, $set:ident, $key:literal, $def:literal) => {
        pub fn $get(&self) -> bool { self.get_b($key, $def) }
        pub fn $set(&self, v: bool) { self.set($key, Value::from(v)) }
    };
}
macro_rules! l_pref {
    ($get:ident, $set:ident, $key:literal, $def:literal) => {
        pub fn $get(&self) -> i64 { self.get_l($key, $def) }
        pub fn $set(&self, v: i64) { self.set($key, Value::from(v)) }
    };
}

impl Prefs {
    pub fn new() -> Self {
        let file = dir().join("prefs.json");
        let p = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        Prefs { file, p: Mutex::new(p) }
    }

    fn save(&self, p: &Map<String, Value>) {
        let tmp = self.file.with_extension("json.tmp");
        if let Ok(text) = serde_json::to_string_pretty(p) {
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &self.file);
            }
        }
    }

    fn set(&self, k: &str, v: Value) {
        let mut p = self.p.lock().unwrap();
        p.insert(k.to_string(), v);
        self.save(&p);
    }

    fn get_s(&self, k: &str, def: &str) -> String {
        let p = self.p.lock().unwrap();
        match p.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(_) => String::new(),
            None => def.to_string(),
        }
    }
    fn get_b(&self, k: &str, def: bool) -> bool {
        self.p.lock().unwrap().get(k).and_then(Value::as_bool).unwrap_or(def)
    }
    fn get_l(&self, k: &str, def: i64) -> i64 {
        let p = self.p.lock().unwrap();
        match p.get(k) {
            Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(def),
            Some(Value::String(s)) => s.parse().unwrap_or(def),
            _ => def,
        }
    }

    fn get_secret(&self, k: &str) -> Option<String> {
        let enc = self.get_s(k, "");
        if enc.is_empty() {
            return None;
        }
        let raw = base64::engine::general_purpose::STANDARD.decode(enc).ok()?;
        String::from_utf8(dpapi::unprotect(&raw)?).ok()
    }

    fn set_secret(&self, k: &str, v: Option<&str>) {
        let mut p = self.p.lock().unwrap();
        match v.filter(|s| !s.is_empty()).and_then(|s| dpapi::protect(s.as_bytes())) {
            Some(enc) => {
                p.insert(k.to_string(), Value::from(base64::engine::general_purpose::STANDARD.encode(enc)));
            }
            None => {
                p.remove(k);
            }
        }
        self.save(&p);
    }

    pub fn youtube_cookie(&self) -> Option<String> { self.get_secret("yt_cookie") }
    pub fn set_youtube_cookie(&self, v: Option<&str>) { self.set_secret("yt_cookie", v) }
    pub fn spotify_sp_dc(&self) -> Option<String> { self.get_secret("sp_dc") }
    pub fn set_spotify_sp_dc(&self, v: Option<&str>) { self.set_secret("sp_dc", v) }

    // YouTube's visitor id for this PC (not a secret: it names the device, like a browser cookie).
    s_pref!(yt_visitor, set_yt_visitor, "yt_visitor", "");
    // Mood lookups asked of YouTube today: "YYYY-MM-DD:count" (at most a few hundred a day).
    s_pref!(mood_lookups, set_mood_lookups, "mood_lookups", "");
    s_pref!(theme, set_theme, "theme", "Ember");
    // What was used before a seasonal (or code-only) colour theme / clock picture, to go back to.
    s_pref!(theme_before, set_theme_before, "theme_before", "");
    s_pref!(scene_before, set_scene_before, "scene_before", "");
    // The clock's "face|picture" from before the Retro Amp skin, "" while that skin is off.
    s_pref!(clock_before, set_clock_before, "clock_before", "");
    // Player skin: NONE, AMP, WHEEL, VINYL, CHERRY or "x:<id>" for a redeemed one.
    s_pref!(skin, set_skin, "skin", "NONE");
    // The clock picture (Beach, Night, Campfire, Forest), or "" for Normalized.
    s_pref!(clock_scene, set_clock_scene, "clock_scene", "");
    s_pref!(clock_face, set_clock_face, "clock_face", "DIGITAL");
    s_pref!(clock_color, set_clock_color, "clock_color", "THEME");
    b_pref!(use_24h, set_use_24h, "24h", true);
    // 0 = only my songs, 1 = some similar songs, 2 = lots of similar songs.
    l_pref!(similar_level, set_similar_level, "similar", 1);
    b_pref!(leveler, set_leveler, "leveler", true);
    s_pref!(equalizer, set_equalizer, "eq", "");
    // Where new likes are saved: "auto" (the service the song came from), "youtube", "spotify" or "both".
    s_pref!(like_target, set_like_target, "like_target", "auto");
    b_pref!(offline_enabled, set_offline_enabled, "offline", true);
    // How many hours of liked songs to keep offline (1, 2, 4, 6 or 10).
    l_pref!(offline_hours, set_offline_hours, "offline_hours", 2);
    // The folder downloaded songs are saved in ("" = the default, Music\Nightstand).
    s_pref!(offline_dir, set_offline_dir, "offline_dir", "");
    // Playlists kept offline (ids, one per line).
    s_pref!(offline_playlists, set_offline_playlists, "offline_playlists", "");
    // Keep playing in the tray after the window is closed.
    b_pref!(play_after_close, set_play_after_close, "play_after_close", true);
    b_pref!(start_with_windows, set_start_with_windows, "start_with_windows", false);
    b_pref!(taskbar_player, set_taskbar_player, "taskbar_player", false);
    // How the clock pictures move: 0 = ready-made loop, 1 = drawn live every frame, 2 = still.
    l_pref!(clock_motion, set_clock_motion, "clock_motion", 0);
    l_pref!(crossfade_sec, set_crossfade_sec, "crossfade", 8);
    l_pref!(last_update_check, set_last_update_check, "update_checked", 0);
    s_pref!(update_snoozed_tag, set_update_snoozed_tag, "update_snoozed", "");
    l_pref!(update_snoozed_until, set_update_snoozed_until, "update_snoozed_until", 0);
    l_pref!(last_sync, set_last_sync, "last_sync", 0);
    s_pref!(night_mode_raw, set_night_mode_raw, "night_mode", "");
    s_pref!(sleep_raw, set_sleep_raw, "sleep", "");
    s_pref!(alarm_raw, set_alarm_raw, "alarm", "");
    // Window place and size, so it opens where you left it.
    s_pref!(window_bounds, set_window_bounds, "window", "");

    pub fn volume(&self) -> f64 {
        self.get_l("volume", 80) as f64 / 100.0
    }
    pub fn set_volume(&self, v: f64) {
        self.set("volume", Value::from((v * 100.0).round() as i64))
    }

    pub fn liked_ids(&self) -> HashSet<String> {
        let p = self.p.lock().unwrap();
        match p.get("liked") {
            Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).filter(|s| !s.is_empty()).map(String::from).collect(),
            _ => HashSet::new(),
        }
    }
    pub fn set_liked_ids(&self, ids: &HashSet<String>) {
        self.set("liked", Value::Array(ids.iter().map(|s| Value::from(s.as_str())).collect()))
    }

    /// Any other value by name (extras, schedules and the like keep their own keys).
    pub fn raw(&self, k: &str) -> Option<Value> {
        self.p.lock().unwrap().get(k).cloned()
    }
    pub fn set_raw(&self, k: &str, v: Value) {
        self.set(k, v)
    }
}

/// Windows' per-user encryption (the same as .NET's ProtectedData, CurrentUser scope).
pub mod dpapi {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};

    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe {
            let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        }
        v
    }

    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptUnprotectData(&input, None, None, None, None, 0, &mut out) }.ok()?;
        Some(take(out))
    }

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptProtectData(&input, None, None, None, None, 0, &mut out) }.ok()?;
        Some(take(out))
    }
}
