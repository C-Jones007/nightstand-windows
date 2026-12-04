//! Reads (and likes) your Spotify songs with your web-player login (the sp_dc cookie), the way
//! open.spotify.com does, so no Premium or developer account is needed. Spotify audio is never
//! downloaded: each song is played from YouTube Music instead. Same logic as the phone's
//! Spotify.kt and the C# Spotify.cs. Calls block: run them on a worker thread.

use super::json as j;
use super::prefs::Prefs;
use super::track::*;
use base64::Engine as _;
use hmac::{KeyInit, Mac};
use reqwest::blocking::Client as Http;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36";
const ENDPOINT: &str = "https://api-partner.spotify.com/pathfinder/v1/query";

static CLIENT_VERSION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#""clientVersion"\s*:\s*"([^"]+)""#).unwrap());
static APP_CONFIG: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#"<script id="appServerConfig"[^>]*>([A-Za-z0-9+/=\s]+)</script>"#).unwrap());
static BUNDLE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r#"src="(https://[^"]*/web-player/web-player\.[a-f0-9]+\.js)""#).unwrap());

#[derive(Default)]
struct State {
    access_token: Option<String>,
    token_expires_at: i64,
    client_id: Option<String>,
    client_token: Option<String>,
    device_id: Option<String>,
    client_version: String,
    shell: Option<String>,
    hashes: HashMap<String, String>,
}

pub struct Spotify {
    http: Http,
    prefs: Arc<Prefs>,
    st: Mutex<State>,
    /// Last problem, shown in Settings so a broken sign-in is visible.
    pub last_error: Mutex<Option<String>>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Spotify {
    pub fn new(http: Http, prefs: Arc<Prefs>) -> Self {
        let hashes = [
            ("fetchLibraryTracks", "087278b20b743578a6262c2b0b4bcd20d879c503cc359a2285baf083ef944240"),
            ("addToLibrary", "1ad0d40b3c09660d818b9e770eb1e84745dfbe941df159a64f8772b6fa2bfc3a"),
            ("removeFromLibrary", "1ad0d40b3c09660d818b9e770eb1e84745dfbe941df159a64f8772b6fa2bfc3a"),
            ("libraryV3", "973e511ca44261fda7eebac8b653155e7caee3675abb4fb110cc1b8c78b091c3"),
            ("fetchPlaylist", "32b05e92e438438408674f95d0fdad8082865dc32acd55bd97f5113b8579092b"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let st = State { client_version: "1.2.87.311.g2db0c2c4".into(), hashes, ..Default::default() };
        Spotify { http, prefs, st: Mutex::new(st), last_error: Mutex::new(None) }
    }

    pub fn signed_in(&self) -> bool {
        self.prefs.spotify_sp_dc().map(|s| !s.trim().is_empty()).unwrap_or(false)
    }

    fn fail(&self, msg: impl Into<String>) {
        *self.last_error.lock().unwrap() = Some(msg.into());
    }

    /// Loads open.spotify.com once: gives the server time, the web-player version and its JS bundle.
    fn load_shell(&self, st: &mut State) -> i64 {
        let Ok(r) = self.http.get("https://open.spotify.com").header("User-Agent", UA).send() else { return now_ms() / 1000 };
        let date = r
            .headers()
            .get("date")
            .and_then(|d| d.to_str().ok())
            .and_then(|d| chrono::DateTime::parse_from_rfc2822(d).ok())
            .map(|d| d.timestamp());
        let html = r.text().unwrap_or_default();
        if let Some(m) = CLIENT_VERSION.captures(&html) {
            st.client_version = m[1].to_string();
        } else if let Some(m) = APP_CONFIG.captures(&html) {
            let clean: String = m[1].chars().filter(|c| !c.is_whitespace()).collect();
            if let Ok(cfg) = base64::engine::general_purpose::STANDARD.decode(clean) {
                if let Some(m2) = CLIENT_VERSION.captures(&String::from_utf8_lossy(&cfg)) {
                    st.client_version = m2[1].to_string();
                }
            }
        }
        st.shell = Some(html);
        date.unwrap_or(now_ms() / 1000)
    }

    fn ensure_token(&self, st: &mut State) -> Option<String> {
        if let Some(t) = &st.access_token {
            if now_ms() < st.token_expires_at - 60_000 {
                return Some(t.clone());
            }
        }
        let sp_dc = self.prefs.spotify_sp_dc()?;
        let server_time = self.load_shell(st);
        let code = totp(server_time);
        let url = format!("https://open.spotify.com/api/token?reason=transport&productType=web-player&totp={code}&totpServer={code}&totpVer=61");
        let r = match self
            .http
            .get(url)
            .header("Cookie", format!("sp_dc={sp_dc}"))
            .header("User-Agent", UA)
            .header("Accept", "application/json")
            .header("App-Platform", "WebPlayer")
            .header("Referer", "https://open.spotify.com/")
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                self.fail(format!("Spotify: {e}"));
                return None;
            }
        };
        if !r.status().is_success() {
            self.fail(format!("Spotify sign-in refused (HTTP {})", r.status().as_u16()));
            return None;
        }
        for c in r.headers().get_all("set-cookie") {
            if let Some(v) = c.to_str().ok().and_then(|c| c.strip_prefix("sp_t=")) {
                st.device_id = v.split(';').next().map(String::from);
            }
        }
        let v: Value = r.json().ok()?;
        if j::b(&v, "isAnonymous", false) {
            self.fail("Spotify login expired. Sign in again.");
            return None;
        }
        st.access_token = Some(j::s(&v, "accessToken"));
        st.token_expires_at = j::l(&v, "accessTokenExpirationTimestampMs", 0);
        st.client_id = Some(j::s(&v, "clientId"));
        st.access_token.clone()
    }

    fn ensure_client_token(&self, st: &mut State) -> Option<String> {
        if let Some(t) = &st.client_token {
            return Some(t.clone());
        }
        let client_id = st.client_id.clone()?;
        let body = json!({
            "client_data": {
                "client_version": st.client_version, "client_id": client_id,
                "js_sdk_data": {
                    "device_brand": "unknown", "device_model": "unknown", "os": "windows", "os_version": "NT 10.0",
                    "device_id": st.device_id.clone().unwrap_or_else(random_id), "device_type": "computer",
                },
            },
        });
        // A bare "application/json" type: Spotify answers 400 when "; charset=utf-8" is added.
        let r = self
            .http
            .post("https://clienttoken.spotify.com/v1/clienttoken")
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("User-Agent", UA)
            .body(body.to_string())
            .send()
            .ok()?;
        if !r.status().is_success() {
            self.fail(format!("Spotify client token HTTP {}", r.status().as_u16()));
            return None;
        }
        let v: Value = r.json().ok()?;
        let t = j::path(&v, &["granted_token"]).map(|g| j::s(g, "token")).unwrap_or_default();
        st.client_token = (!t.is_empty()).then_some(t);
        st.client_token.clone()
    }

    // ---- GraphQL -------------------------------------------------------------------------

    fn graphql(&self, op: &str, variables: Value, mutation: bool) -> Option<Value> {
        for attempt in 0..2 {
            let mut st = self.st.lock().unwrap();
            let token = self.ensure_token(&mut st)?;
            let ct = self.ensure_client_token(&mut st)?;
            let ext = json!({ "persistedQuery": { "version": 1, "sha256Hash": st.hashes.get(op).cloned().unwrap_or_default() } });
            let req = if mutation {
                self.http
                    .post(ENDPOINT)
                    .header("Content-Type", "application/json")
                    .body(json!({ "variables": variables, "operationName": op, "extensions": ext }).to_string())
            } else {
                self.http.get(ENDPOINT).query(&[("operationName", op.to_string()), ("variables", variables.to_string()), ("extensions", ext.to_string())])
            };
            let res = req
                .header("Authorization", format!("Bearer {token}"))
                .header("Client-Token", ct)
                .header("App-Platform", "WebPlayer")
                .header("Spotify-App-Version", st.client_version.clone())
                .header("Accept", "application/json")
                .header("User-Agent", UA)
                .header("Origin", "https://open.spotify.com")
                .header("Referer", "https://open.spotify.com/")
                .send();
            let (code, text) = match res {
                Ok(r) => (r.status().as_u16(), r.text().unwrap_or_default()),
                Err(e) => {
                    self.fail(format!("Spotify: {e}"));
                    return None;
                }
            };
            if text.to_lowercase().contains("persistedquerynotfound") && attempt == 0 {
                if !self.refresh_hash(&mut st, op) {
                    self.fail("Spotify changed its web player; update needed");
                    return None;
                }
            } else if code == 401 && attempt == 0 {
                st.access_token = None;
                st.client_token = None;
            } else if (200..300).contains(&code) {
                return serde_json::from_str(&text).ok();
            } else {
                self.fail(format!("Spotify HTTP {code}"));
                return None;
            }
        }
        None
    }

    /// Re-reads op's current hash from the web player's JS bundle.
    fn refresh_hash(&self, st: &mut State, op: &str) -> bool {
        if st.shell.is_none() {
            self.load_shell(st);
        }
        let Some(url) = st.shell.as_deref().and_then(|s| BUNDLE.captures(s)).map(|m| m[1].to_string()) else { return false };
        let Some(js) = self.http.get(url).header("User-Agent", UA).send().ok().and_then(|r| r.text().ok()) else { return false };
        let re = regex::Regex::new(&format!(r#""{}","(?:query|mutation)","([a-f0-9]{{64}})""#, regex::escape(op))).unwrap();
        let Some(h) = re.captures(&js).map(|m| m[1].to_string()) else { return false };
        if op == "addToLibrary" || op == "removeFromLibrary" {
            st.hashes.insert("addToLibrary".into(), h.clone());
            st.hashes.insert("removeFromLibrary".into(), h.clone());
        }
        st.hashes.insert(op.into(), h);
        true
    }

    // ---- Public API ----------------------------------------------------------------------

    pub fn liked_songs(&self, max: usize) -> Vec<Track> {
        if !self.signed_in() {
            return vec![];
        }
        *self.last_error.lock().unwrap() = None;
        let mut out = vec![];
        let mut offset = 0i64;
        while out.len() < max {
            let Some(res) = self.graphql("fetchLibraryTracks", json!({ "offset": offset, "limit": 50 }), false) else { break };
            let Some(me) = j::path(&res, &["data", "me"]) else { break };
            let Some(container) = j::path(me, &["library", "tracks"]).or_else(|| me.get("libraryTracks")) else { break };
            let Some(Value::Array(items)) = container.get("items") else { break };
            if items.is_empty() {
                break;
            }
            out.extend(items.iter().filter_map(parse_item));
            offset += items.len() as i64;
            if offset >= j::l(container, "totalCount", i64::MAX) {
                break;
            }
        }
        out
    }

    pub fn playlists(&self) -> Vec<Playlist> {
        if !self.signed_in() {
            return vec![];
        }
        let mut out = vec![];
        let mut offset = 0i64;
        while offset < 500 {
            let vars = json!({
                "filters": ["Playlists"], "order": null, "textFilter": "",
                "features": ["LIKED_SONGS", "YOUR_EPISODES"], "limit": 50, "offset": offset,
            });
            let Some(res) = self.graphql("libraryV3", vars, false) else { break };
            let Some(lib) = j::path(&res, &["data", "me", "libraryV3"]) else { break };
            let Some(Value::Array(items)) = lib.get("items") else { break };
            if items.is_empty() {
                break;
            }
            for it in items {
                let Some(d) = j::path(it, &["item", "data"]) else { continue };
                let uri = j::s(d, "uri");
                if j::s(d, "__typename") != "Playlist" || !uri.starts_with("spotify:playlist:") {
                    continue;
                }
                let art = best_image(j::path(d, &["images", "items", "0", "sources"]));
                let owner = j::path(d, &["ownerV2", "data"]).map(|o| j::s(o, "name")).unwrap_or_default();
                let count = d.get("content").map(|c| j::l(c, "totalCount", -1)).unwrap_or(-1);
                let mut info = vec![];
                if !owner.is_empty() {
                    info.push(owner);
                }
                if count >= 0 {
                    info.push(format!("{count} songs"));
                }
                let name = j::s(d, "name");
                out.push(Playlist {
                    id: format!("sp:{uri}"),
                    name: if name.is_empty() { "Untitled".into() } else { name },
                    art,
                    info: info.join(" • "),
                    from_spotify: true,
                });
            }
            offset += items.len() as i64;
            if offset >= j::l(lib, "totalCount", i64::MAX) {
                break;
            }
        }
        out
    }

    pub fn playlist_tracks(&self, uri: &str, max: usize) -> Vec<Track> {
        let mut out = vec![];
        let mut offset = 0i64;
        while out.len() < max {
            let vars = json!({ "uri": uri, "offset": offset, "limit": 100, "enableWatchFeedEntrypoint": false });
            let Some(res) = self.graphql("fetchPlaylist", vars, false) else { break };
            let Some(content) = j::path(&res, &["data", "playlistV2", "content"]) else { break };
            let Some(Value::Array(items)) = content.get("items") else { break };
            if items.is_empty() {
                break;
            }
            out.extend(items.iter().filter_map(parse_item).map(|mut t| {
                t.source = Source::Playlist;
                t
            }));
            offset += items.len() as i64;
            if offset >= j::l(content, "totalCount", i64::MAX) {
                break;
            }
        }
        out
    }

    /// Finds a song on Spotify by artist and title (its track uri), for liking a song that came
    /// from YouTube Music. Takes the first result whose title and artist match.
    pub fn find_track(&self, artist: &str, title: &str) -> Option<String> {
        if !self.signed_in() {
            return None;
        }
        let vars = json!({
            "searchTerm": format!("{artist} {title}"), "offset": 0, "limit": 10, "numberOfTopResults": 5,
            "includeAudiobooks": false, "includeArtistHasConcertsField": false, "includePreReleases": false,
            "includeLocalConcertsField": false, "includeAuthors": false,
        });
        let res = self.graphql("searchDesktop", vars, false)?;
        let Some(Value::Array(items)) = j::path(&res, &["data", "searchV2", "tracksV2", "items"]) else { return None };
        let norm = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
        let (want_t, want_a) = (norm(title), norm(artist.split(&[',', '&'][..]).next().unwrap_or(artist)));
        let tracks: Vec<Track> = items.iter().filter_map(parse_item).collect();
        let good = tracks.iter().find(|t| {
            let (nt, na) = (norm(&t.title), norm(&t.artist));
            (nt.contains(&want_t) || want_t.contains(&nt)) && !nt.is_empty() && (na.contains(&want_a) || want_a.contains(&na))
        });
        good.and_then(|t| t.spotify_uri.clone())
    }

    /// Adds or removes a song from your Spotify Liked Songs.
    pub fn set_like(&self, uri: &str, liked: bool) -> bool {
        let op = if liked { "addToLibrary" } else { "removeFromLibrary" };
        self.graphql(op, json!({ "libraryItemUris": [uri] }), true).map(|r| r.get("errors").is_none()).unwrap_or(false)
    }
}

fn best_image(sources: Option<&Value>) -> Option<String> {
    let Some(Value::Array(s)) = sources else { return None };
    s.iter().max_by_key(|x| j::l(x, "width", 0)).map(|x| j::s(x, "url")).filter(|u| !u.is_empty())
}

fn parse_item(w: &Value) -> Option<Track> {
    let d = w.get("track").or_else(|| w.get("item")).or_else(|| w.get("itemV2"))?.get("data")?;
    let mut uri = j::s(d, "uri");
    if uri.is_empty() {
        uri = w.get("track").map(|t| j::s(t, "_uri")).unwrap_or_default();
    }
    if !uri.starts_with("spotify:track:") {
        return None;
    }
    let artist = match j::path(d, &["artists", "items"]) {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.get("profile")).map(|p| j::s(p, "name")).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", "),
        _ => String::new(),
    };
    let art = best_image(d.get("albumOfTrack").or_else(|| d.get("album")).and_then(|a| a.get("coverArt")).and_then(|c| c.get("sources")));
    Some(Track::new(&j::s(d, "name"), &artist, art, None, Some(uri), Source::Spotify))
}

/// A random device id in GUID form.
fn random_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_i64(now_ms());
    let a = h.finish();
    let b = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let s = format!("{a:016x}{b:016x}");
    format!("{}-{}-{}-{}-{}", &s[0..8], &s[8..12], &s[12..16], &s[16..20], &s[20..32])
}

/// The one-time code Spotify's token endpoint wants (same secret as the web player).
fn totp(server_time: i64) -> String {
    let cipher = [44u32, 55, 47, 42, 70, 40, 34, 114, 76, 74, 50, 111, 120, 97, 75, 76, 94, 102, 43, 69, 49, 120, 118, 80, 64, 78];
    let joined: String = cipher.iter().enumerate().map(|(i, b)| (b ^ ((i as u32 % 33) + 9)).to_string()).collect();
    let mut mac = hmac::Hmac::<sha1::Sha1>::new_from_slice(joined.as_bytes()).unwrap();
    mac.update(&((server_time / 30) as u64).to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let off = (hash[hash.len() - 1] & 0x0F) as usize;
    let bin = ((hash[off] as u32 & 0x7F) << 24) | ((hash[off + 1] as u32) << 16) | ((hash[off + 2] as u32) << 8) | hash[off + 3] as u32;
    format!("{:06}", bin % 1_000_000)
}
