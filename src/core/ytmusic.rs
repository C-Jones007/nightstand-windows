//! A small YouTube Music client over InnerTube, the private API music.youtube.com itself uses.
//! Signed-in calls (liked songs, likes) use the browser cookie with a SAPISIDHASH header.
//! Same logic as the phone app's YtMusic.kt and the C# YtMusic.cs. Calls block: run them on a
//! worker thread, never on the UI thread.

use super::json::{self as j, find, find_array, runs, walk};
use super::log;
use super::prefs::Prefs;
use super::track::*;
use reqwest::blocking::Client as Http;
use serde_json::{json, Map, Value};
use sha1::Digest;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
struct Client {
    name: &'static str,
    version: String,
    name_id: &'static str,
    user_agent: &'static str,
    host: &'static str,
    extra: Vec<(&'static str, Value)>,
}

fn web_remix() -> Client {
    let day = (chrono::Utc::now() - chrono::Duration::days(1)).format("%Y%m%d");
    Client {
        name: "WEB_REMIX",
        version: format!("1.{day}.01.00"),
        name_id: "67",
        // The same browser name as the sign-in (Edge) and the sign-in refresh (see debuglog::web_ua).
        user_agent: super::debuglog::web_ua(),
        host: "https://music.youtube.com/youtubei/v1",
        extra: vec![],
    }
}

/// Clients that hand out direct (unciphered) audio URLs, tried in order.
fn audio_clients() -> Vec<Client> {
    vec![
        Client {
            name: "ANDROID_VR",
            version: "1.60.19".into(),
            name_id: "28",
            user_agent: "com.google.android.apps.youtube.vr.oculus/1.60.19 (Linux; U; Android 12L; eureka-user Build/SQ3A.220705.001.B1) gzip",
            host: "https://www.youtube.com/youtubei/v1",
            extra: vec![
                ("deviceMake", json!("Oculus")),
                ("deviceModel", json!("Quest 3")),
                ("osName", json!("Android")),
                ("osVersion", json!("12L")),
                ("androidSdkVersion", json!(32)),
            ],
        },
        Client {
            name: "IOS",
            version: "21.02.3".into(),
            name_id: "5",
            user_agent: "com.google.ios.youtube/21.02.3 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
            host: "https://www.youtube.com/youtubei/v1",
            extra: vec![
                ("deviceMake", json!("Apple")),
                ("deviceModel", json!("iPhone16,2")),
                ("osName", json!("iPhone")),
                ("osVersion", json!("18.3.2.22D82")),
            ],
        },
        Client {
            name: "VISIONOS",
            version: "0.1".into(),
            name_id: "101",
            user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
            host: "https://www.youtube.com/youtubei/v1",
            extra: vec![
                ("deviceMake", json!("Apple")),
                ("deviceModel", json!("RealityDevice14,1")),
                ("osName", json!("visionOS")),
                ("osVersion", json!("1.3.21O771")),
            ],
        },
    ]
}

pub struct YtMusic {
    http: Http,
    prefs: Arc<Prefs>,
    last_winner: Mutex<Option<&'static str>>,
    visitor_data: Mutex<Option<String>>,
    /// Set when YouTube refuses every client with "confirm you're not a bot" (it blocks this
    /// internet connection for a while): (don't ask again before, blocks in a row).
    block: Mutex<Option<(Instant, u32)>>,
    /// The last time a fresh visitor id was tried after a bot check (at most every 30 minutes).
    fresh_visitor_at: Mutex<Option<Instant>>,
    /// Why YouTube wouldn't give a video's audio, in plain words (for the red line and the log).
    problems: Mutex<std::collections::HashMap<String, String>>,
}

static THUMB_SIZE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"=w\d+-h\d+").unwrap());
static DURATION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\d+:\d{2}$").unwrap());

impl YtMusic {
    pub fn new(http: Http, prefs: Arc<Prefs>) -> Self {
        // YouTube's visitor id for this PC, kept between app starts like a browser keeps its cookie:
        // a new id for every start (or every song) looks like a bot.
        let visitor = Some(prefs.yt_visitor()).filter(|v| !v.is_empty());
        YtMusic {
            http,
            prefs,
            last_winner: Mutex::new(None),
            visitor_data: Mutex::new(visitor),
            block: Mutex::new(None),
            fresh_visitor_at: Mutex::new(None),
            problems: Mutex::new(std::collections::HashMap::new()),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.sapisid().is_some()
    }

    fn sapisid(&self) -> Option<String> {
        let cookie = self.prefs.youtube_cookie()?;
        let pairs: Vec<&str> = cookie.split(';').map(str::trim).collect();
        let get = |name: &str| pairs.iter().find_map(|p| p.strip_prefix(name)).map(String::from);
        get("SAPISID=").or_else(|| get("__Secure-3PAPISID="))
    }

    fn auth_header(sid: &str) -> String {
        let ts = chrono::Utc::now().timestamp();
        let hash = hex::encode(sha1::Sha1::digest(format!("{ts} {sid} https://music.youtube.com").as_bytes()));
        format!("SAPISIDHASH {ts}_{hash}")
    }

    fn context(&self, c: &Client) -> Value {
        let mut client = Map::new();
        client.insert("clientName".into(), json!(c.name));
        client.insert("clientVersion".into(), json!(c.version));
        client.insert("hl".into(), json!("en"));
        client.insert("gl".into(), json!("US"));
        if let Some(v) = self.visitor_data.lock().unwrap().clone() {
            client.insert("visitorData".into(), json!(v));
        }
        for (k, v) in &c.extra {
            client.insert((*k).into(), v.clone());
        }
        json!({ "client": client, "user": {} })
    }

    /// POSTs body to InnerTube action. Signed in only when auth is true.
    fn post(&self, action: &str, mut body: Value, c: Option<&Client>, auth: bool) -> Option<Value> {
        let web = web_remix();
        let c = c.unwrap_or(&web);
        body["context"] = self.context(c);
        let sid = if auth { self.sapisid() } else { None };
        let url = format!(
            "{}/{}{}",
            c.host,
            action,
            if sid.is_none() && c.name == "WEB_REMIX" { "?key=AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX30&prettyPrint=false" } else { "?prettyPrint=false" }
        );
        let mut req = self
            .http
            .post(url)
            .header("Content-Type", "application/json")
            .header("User-Agent", c.user_agent)
            .header("X-YouTube-Client-Name", c.name_id)
            .header("X-YouTube-Client-Version", &c.version)
            .body(body.to_string());
        if let Some(v) = self.visitor_data.lock().unwrap().clone() {
            req = req.header("X-Goog-Visitor-Id", v);
        }
        if let Some(sid) = &sid {
            req = req
                .header("Cookie", self.prefs.youtube_cookie().unwrap_or_default())
                .header("Authorization", Self::auth_header(sid))
                .header("Origin", "https://music.youtube.com")
                .header("Referer", "https://music.youtube.com/")
                .header("X-Goog-AuthUser", "0");
        }
        let about = body.get("videoId").or_else(|| body.get("browseId")).and_then(Value::as_str).map(String::from);
        let kind = if sid.is_some() { format!("{action} (signed in)") } else { action.to_string() };
        let t0 = Instant::now();
        match req.send() {
            Ok(r) if r.status().is_success() => {
                let code = r.status().as_u16();
                let v: Value = match r.json() {
                    Ok(v) => v,
                    Err(e) => {
                        super::debuglog::youtube(&kind, c.name, code, t0.elapsed().as_millis(), about.as_deref(), &format!("unreadable answer: {e}"));
                        return None;
                    }
                };
                let mut vd = self.visitor_data.lock().unwrap();
                if vd.is_none() {
                    let found = v.get("responseContext").map(|rc| j::s(rc, "visitorData")).unwrap_or_default();
                    if !found.is_empty() {
                        self.prefs.set_yt_visitor(&found);
                        *vd = Some(found);
                    }
                }
                drop(vd);
                let ps = v.get("playabilityStatus");
                let status = ps.map(|p| j::s(p, "status")).unwrap_or_default();
                let answer = if action == "player" && !status.is_empty() && status != "OK" {
                    format!("refused {status}: {}", ps.map(|p| j::s(p, "reason")).unwrap_or_default())
                } else {
                    "ok".into()
                };
                super::debuglog::youtube(&kind, c.name, code, t0.elapsed().as_millis(), about.as_deref(), &answer);
                Some(v)
            }
            Ok(r) => {
                let code = r.status().as_u16();
                let text: String = r.text().unwrap_or_default().chars().take(300).collect();
                log::w("YtMusic", format!("{action} ({}) HTTP {code}: {}", c.name, text.replace('\n', " ")));
                super::debuglog::youtube(&kind, c.name, code, t0.elapsed().as_millis(), about.as_deref(), &format!("HTTP {code}"));
                None
            }
            Err(e) => {
                log::w("YtMusic", format!("{action} failed: {e}"));
                super::debuglog::youtube(&kind, c.name, 0, t0.elapsed().as_millis(), about.as_deref(), &format!("no answer: {e}"));
                None
            }
        }
    }

    fn is_video_type(o: &Value) -> bool {
        let t = find(o, "watchEndpointMusicConfig").map(|w| j::s(w, "musicVideoType")).unwrap_or_default();
        t == "MUSIC_VIDEO_TYPE_OMV" || t == "MUSIC_VIDEO_TYPE_UGC"
    }

    // ---- Library -------------------------------------------------------------------------

    /// The signed-in account's Liked Music, up to max songs.
    pub fn liked_songs(&self, max: usize) -> Vec<Track> {
        self.tracks_of("FEmusic_liked_videos", max)
    }

    /// The songs in one of your playlists (browse id "VL…").
    pub fn playlist_tracks(&self, browse_id: &str, max: usize) -> Vec<Track> {
        self.tracks_of(browse_id, max).into_iter().map(|mut t| { t.source = Source::Playlist; t }).collect()
    }

    /// Your playlists in YouTube Music's library (not Liked Music).
    pub fn playlists(&self) -> Vec<Playlist> {
        if !self.signed_in() {
            return vec![];
        }
        let Some(res) = self.post("browse", json!({ "browseId": "FEmusic_liked_playlists" }), None, true) else { return vec![] };
        let mut out: Vec<Playlist> = vec![];
        walk(&res, &mut |o| {
            let Some(r) = o.get("musicTwoRowItemRenderer") else { return };
            let id = j::path(r, &["navigationEndpoint", "browseEndpoint"]).map(|b| j::s(b, "browseId")).unwrap_or_default();
            if !id.starts_with("VL") || id == "VLLM" || id == "VLSE" {
                return;
            }
            let name = runs(r.get("title"));
            if name.trim().is_empty() {
                return;
            }
            let p = Playlist { id: format!("yt:{id}"), name, art: thumb(r.get("thumbnailRenderer")), info: runs(r.get("subtitle")), from_spotify: false };
            match out.iter_mut().find(|x| x.id == p.id) {
                Some(x) => *x = p,
                None => out.push(p),
            }
        });
        out
    }

    fn tracks_of(&self, browse_id: &str, max: usize) -> Vec<Track> {
        if !self.signed_in() {
            return vec![];
        }
        let mut out: Vec<Track> = vec![];
        let mut page = self.post("browse", json!({ "browseId": browse_id }), None, true);
        let mut guard = 0;
        while let Some(p) = page {
            if out.len() >= max || guard >= 40 {
                break;
            }
            guard += 1;
            walk(&p, &mut |o| {
                if let Some(t) = o.get("musicResponsiveListItemRenderer").and_then(list_item) {
                    let id = t.id();
                    match out.iter_mut().find(|x| x.id() == id) {
                        Some(x) => *x = t,
                        None => out.push(t),
                    }
                }
            });
            let Some(token) = continuation_token(&p) else { break };
            page = self.post("browse", json!({ "continuation": token }), None, true);
        }
        out
    }

    // ---- Similar songs -------------------------------------------------------------------

    /// YouTube Music's radio for video_id: songs like it. The seed song itself is left out.
    pub fn similar(&self, video_id: &str) -> Vec<Track> {
        let body = json!({
            "videoId": video_id, "playlistId": format!("RDAMVM{video_id}"),
            "isAudioOnly": true, "enablePersistentPlaylistPanel": true,
        });
        let res = self.post("next", body, None, self.signed_in()).unwrap_or(Value::Null);
        let mut out: Vec<Track> = vec![];
        walk(&res, &mut |o| {
            let Some(r) = o.get("playlistPanelVideoRenderer") else { return };
            let id = j::s(r, "videoId");
            if id.is_empty() || id == video_id {
                return;
            }
            let title = runs(r.get("title"));
            if title.trim().is_empty() {
                return;
            }
            let mut artist = runs(r.get("shortBylineText"));
            if artist.is_empty() {
                artist = runs(r.get("longBylineText")).split(" • ").next().unwrap_or("").to_string();
            }
            let mut t = Track::new(&title, &artist, thumb(Some(r)), Some(id.clone()), None, Source::Similar);
            t.is_video = Self::is_video_type(r);
            if !out.iter().any(|x| x.video_id.as_deref() == Some(&id)) {
                out.push(t);
            }
        });
        out
    }

    /// YouTube Music's radio for video_id, with each song's artists, plus the seed song's own artists
    /// and year: what the auto groups are worked out from. Signed out. None if YouTube didn't answer.
    pub fn radio_info(&self, video_id: &str) -> Option<super::groups::RadioInfo> {
        use super::groups::{RadioInfo, RadioItem};
        let body = json!({
            "videoId": video_id, "playlistId": format!("RDAMVM{video_id}"),
            "isAudioOnly": true, "enablePersistentPlaylistPanel": true,
        });
        let res = self.post("next", body, None, false)?;
        let mut seed: Option<(Vec<(String, String)>, Option<i32>)> = None;
        let mut items: Vec<RadioItem> = vec![];
        walk(&res, &mut |o| {
            let Some(r) = o.get("playlistPanelVideoRenderer") else { return };
            let id = j::s(r, "videoId");
            if id.is_empty() {
                return;
            }
            let (mut artists, year) = byline(r.get("longBylineText"));
            if artists.is_empty() {
                artists = byline(r.get("shortBylineText")).0;
            }
            if artists.is_empty() {
                let name = runs(r.get("shortBylineText"));
                if !name.trim().is_empty() {
                    artists.push((name, String::new()));
                }
            }
            if id == video_id {
                if seed.is_none() {
                    seed = Some((artists, year));
                }
            } else {
                items.push(RadioItem { video_id: id, artists });
            }
        });
        if seed.is_none() && items.is_empty() {
            return None;
        }
        let (artists, year) = seed.unwrap_or_default();
        Some(RadioInfo { video_id: video_id.to_string(), artists, year, items })
    }

    /// The "Fans might also like" artists (name, channel id) on an artist's page; None if it couldn't be read.
    pub fn related_artists(&self, artist_id: &str) -> Option<Vec<(String, String)>> {
        let res = self.post("browse", json!({ "browseId": artist_id }), None, false)?;
        let mut out = vec![];
        walk(&res, &mut |o| {
            let Some(c) = o.get("musicCarouselShelfRenderer") else { return };
            let head = runs(j::path(c, &["header", "musicCarouselShelfBasicHeaderRenderer", "title"]));
            if !head.to_lowercase().contains("also like") {
                return;
            }
            if let Some(Value::Array(items)) = c.get("contents") {
                for it in items {
                    let Some(r) = it.get("musicTwoRowItemRenderer") else { continue };
                    let id = j::path(r, &["navigationEndpoint", "browseEndpoint"]).map(|b| j::s(b, "browseId")).unwrap_or_default();
                    if !id.is_empty() {
                        out.push((runs(r.get("title")), id));
                    }
                }
            }
        });
        Some(out)
    }

    /// The top song search result for "artist title". Searches signed out.
    pub fn find_song_track(&self, artist: &str, title: &str) -> Option<Track> {
        let res = self.post("search", json!({ "query": format!("{artist} {title}"), "params": "EgWKAQIIAWoKEAoQAxAJEAQQBQ%3D%3D" }), None, false)?;
        let mut best = None;
        walk(&res, &mut |o| {
            if best.is_none() {
                if let Some(row) = o.get("musicResponsiveListItemRenderer") {
                    best = list_item(row);
                }
            }
        });
        best
    }

    // ---- Search, artists, albums ---------------------------------------------------------

    /// Everything YouTube Music finds for query (songs, artists, albums), in its own order.
    pub fn search(&self, query: &str) -> Vec<SearchResult> {
        let res = self.post("search", json!({ "query": query }), None, false).unwrap_or(Value::Null);
        let mut out: Vec<SearchResult> = vec![];
        let mut keys = std::collections::HashSet::new();
        let mut add = |r: Option<SearchResult>, out: &mut Vec<SearchResult>| {
            if let Some(r) = r {
                let key = format!("{:?}:{}", r.kind, r.track.as_ref().map(|t| t.id()).or(r.browse_id.clone()).unwrap_or(r.title.clone()));
                if keys.insert(key) {
                    out.push(r);
                }
            }
        };
        walk(&res, &mut |o| {
            if let Some(card) = o.get("musicCardShelfRenderer") {
                if let Some(top) = card_result(card) {
                    let artist = (top.kind == ResultKind::Artist).then(|| top.title.clone());
                    add(Some(top), &mut out);
                    if let Some(Value::Array(rows)) = card.get("contents") {
                        for row in rows {
                            if let Some(rr) = row.get("musicResponsiveListItemRenderer") {
                                add(row_result(rr, artist.as_deref()), &mut out);
                            }
                        }
                    }
                }
            }
            if let Some(r2) = o.get("musicResponsiveListItemRenderer") {
                add(row_result(r2, None), &mut out);
            }
        });
        out
    }

    /// An artist's top songs and albums.
    pub fn artist(&self, browse_id: &str) -> Option<ArtistPage> {
        let res = self.post("browse", json!({ "browseId": browse_id }), None, false)?;
        let hdr = res.get("header");
        let h = hdr.and_then(|h| h.get("musicImmersiveHeaderRenderer").or_else(|| h.get("musicVisualHeaderRenderer")));
        let name = runs(h.and_then(|h| h.get("title")));
        let art = thumb(h.and_then(|h| h.get("thumbnail"))).or_else(|| thumb(h.and_then(|h| h.get("foregroundThumbnail"))));
        // The immersive header's picture is wide: keep it at its biggest size, uncropped.
        let banner = hdr.and_then(|h| h.get("musicImmersiveHeaderRenderer")).and_then(|h| find_array(h.get("thumbnail")?, "thumbnails")).and_then(|a| a.last()).map(|t| j::s(t, "url")).filter(|u| !u.is_empty());
        let about = runs(h.and_then(|h| h.get("description"))).trim().to_string();
        let mut audience = runs(h.and_then(|h| h.get("monthlyListenerCount")));
        if audience.is_empty() {
            audience = runs(h.and_then(|h| j::path(h, &["subscriptionButton", "subscribeButtonRenderer", "subscriberCountText"])));
            if !audience.is_empty() {
                audience = format!("{audience} subscribers");
            }
        }
        let sections = section_list(&res)?;
        let mut songs = vec![];
        let mut song_info = vec![];
        let mut albums = vec![];
        for s in sections {
            if songs.is_empty() {
                if let Some(Value::Array(rows)) = j::path(s, &["musicShelfRenderer", "contents"]) {
                    for row in rows {
                        if let Some(mut t) = row.get("musicResponsiveListItemRenderer").and_then(list_item) {
                            t.source = Source::Search;
                            if t.artist.trim().is_empty() {
                                t.artist = name.clone();
                            }
                            songs.push(t);
                            let r = &row["musicResponsiveListItemRenderer"];
                            song_info.push((col(r, 2), col(r, 3)));
                        }
                    }
                }
            }
            if let Some(c) = s.get("musicCarouselShelfRenderer") {
                let head = runs(j::path(c, &["header", "musicCarouselShelfBasicHeaderRenderer", "title"]));
                if !head.starts_with("Albums") && !head.starts_with("Singles") {
                    continue;
                }
                if let Some(Value::Array(items)) = c.get("contents") {
                    for it in items {
                        let Some(r) = it.get("musicTwoRowItemRenderer") else { continue };
                        let id = j::path(r, &["navigationEndpoint", "browseEndpoint"]).map(|b| j::s(b, "browseId")).unwrap_or_default();
                        if id.is_empty() {
                            continue;
                        }
                        albums.push(SearchResult {
                            kind: ResultKind::Album,
                            title: runs(r.get("title")),
                            subtitle: runs(r.get("subtitle")),
                            art: thumb(r.get("thumbnailRenderer")),
                            track: None,
                            browse_id: Some(id),
                            album: String::new(),
                            meta: String::new(),
                        });
                    }
                }
            }
        }
        Some(ArtistPage { name, art, banner, about, audience, songs, song_info, albums })
    }

    /// An album's songs, in order.
    pub fn album(&self, browse_id: &str) -> Option<AlbumPage> {
        let res = self.post("browse", json!({ "browseId": browse_id }), None, false)?;
        let h = find(&res, "musicResponsiveHeaderRenderer");
        let title = runs(h.and_then(|h| h.get("title")));
        let artist = runs(h.and_then(|h| h.get("straplineTextOne")));
        let info = runs(h.and_then(|h| h.get("subtitle")));
        let art = thumb(h.and_then(|h| h.get("thumbnail")));
        let Some(Value::Array(rows)) = find(&res, "musicShelfRenderer").and_then(|s| s.get("contents")) else { return None };
        let tracks = rows
            .iter()
            .filter_map(|r| r.get("musicResponsiveListItemRenderer").and_then(list_item))
            .map(|mut t| {
                t.source = Source::Search;
                if t.artist.trim().is_empty() {
                    t.artist = artist.clone();
                }
                if t.art.is_none() {
                    t.art = art.clone();
                }
                t
            })
            .collect();
        Some(AlbumPage { title, artist, info, art, tracks })
    }

    /// Likes (or un-likes) a song in your YouTube Music library.
    pub fn set_like(&self, video_id: &str, liked: bool) -> bool {
        if !self.signed_in() {
            return false;
        }
        let action = if liked { "like/like" } else { "like/removelike" };
        self.post(action, json!({ "target": { "videoId": video_id } }), None, true).is_some()
    }

    // ---- Audio ---------------------------------------------------------------------------

    /// A direct audio URL for video_id. AAC (m4a, itag 140) first, Opus (WebM) as the fallback.
    pub fn get_audio_stream(&self, video_id: &str) -> Option<AudioStream> {
        if self.blocked() {
            // Asking now only makes YouTube's block last longer.
            let mins = self.blocked_minutes();
            self.set_problem(video_id, &format!("YouTube is blocking songs on this connection (bot check); next try in {mins} min"));
            return None;
        }
        let (found, bot_check, _) = self.audio_stream_once(video_id);
        if found.is_some() || !bot_check {
            if found.is_some() {
                self.problems.lock().unwrap().remove(video_id);
            }
            self.unblocked(found.is_some());
            return found;
        }
        // YouTube asked to "confirm you're not a bot". A fresh visitor id sometimes passes, but
        // asking for one every song looks like a bot itself: at most once every 30 minutes.
        let fresh_ok = {
            let mut at = self.fresh_visitor_at.lock().unwrap();
            let ok = at.map(|t| t.elapsed() > Duration::from_secs(30 * 60)).unwrap_or(true);
            if ok {
                *at = Some(Instant::now());
            }
            ok
        };
        if fresh_ok {
            log::w("YtMusic", format!("bot check for {video_id}: trying once with a new visitor id"));
            super::debuglog::error("bot-check", "trying once with a new visitor id", None, &[("video", video_id.into())]);
            *self.visitor_data.lock().unwrap() = None;
            self.prefs.set_yt_visitor("");
            let (found, _, _) = self.audio_stream_once(video_id);
            if found.is_some() {
                self.problems.lock().unwrap().remove(video_id);
                self.unblocked(true);
                return found;
            }
        }
        // Still refused: YouTube is blocking this internet connection (all the PCs and phones on it).
        // Stop asking for a while, longer each time, instead of trying song after song.
        if !self.blocked() {
            let mut b = self.block.lock().unwrap();
            let n = b.map(|x| x.1).unwrap_or(0) + 1;
            let mins = [2u64, 5, 10, 15][(n as usize - 1).min(3)];
            *b = Some((Instant::now() + Duration::from_secs(mins * 60), n));
            log::w("YtMusic", format!("BLOCKED: YouTube asked to sign in (bot check), {n} time(s) in a row; not asking again for {mins} min"));
            drop(b);
            super::debuglog::error(
                "blocked",
                &format!("YouTube asked to sign in (bot check); not asking again for {mins} min"),
                None,
                &[("video", video_id.into()), ("blocks_in_a_row", n.to_string()), ("yt_requests_this_hour", super::debuglog::requests_this_hour().to_string())],
            );
            // Songs now play through YouTube Music's web player: open it now, so it is ready.
            crate::audio::web::warm_up();
        }
        None
    }

    fn set_problem(&self, video_id: &str, why: &str) {
        self.problems.lock().unwrap().insert(video_id.to_string(), why.to_string());
    }

    /// Why YouTube wouldn't give a video's audio, in plain words, if known.
    pub fn problem_with(&self, video_id: &str) -> Option<String> {
        self.problems.lock().unwrap().get(video_id).cloned()
    }

    /// True while YouTube is blocking songs from this internet connection (see get_audio_stream).
    pub fn blocked(&self) -> bool {
        matches!(*self.block.lock().unwrap(), Some((until, _)) if Instant::now() < until)
    }

    /// Minutes until the next try while blocked (0 when not blocked).
    pub fn blocked_minutes(&self) -> u64 {
        match *self.block.lock().unwrap() {
            Some((until, _)) => until.saturating_duration_since(Instant::now()).as_secs().div_ceil(60),
            None => 0,
        }
    }

    /// Lets the next song try YouTube at once (the play button), keeping the count of blocks.
    pub fn try_again_now(&self) {
        if let Some((until, _)) = self.block.lock().unwrap().as_mut() {
            *until = Instant::now();
        }
    }

    fn unblocked(&self, played: bool) {
        if played && self.block.lock().unwrap().take().is_some() {
            log::i("YtMusic", "YouTube lets songs play again");
        }
    }

    /// One try through every client. Also says whether a client was refused with the bot check,
    /// and whether every client that answered was.
    fn audio_stream_once(&self, video_id: &str) -> (Option<AudioStream>, bool, bool) {
        let mut bot_check = false;
        let (mut answered, mut bots) = (0, 0);
        if self.visitor_data.lock().unwrap().is_none() {
            self.post("visitor_id", json!({}), None, false);
        }
        let all = audio_clients();
        let winner = *self.last_winner.lock().unwrap();
        let mut order: Vec<&Client> = all.iter().filter(|c| Some(c.name) == winner).collect();
        order.extend(all.iter().filter(|c| Some(c.name) != winner));
        let mut fallback: Option<(AudioStream, &'static str)> = None;
        for c in order {
            let Some(res) = self.post("player", json!({ "videoId": video_id, "contentCheckOk": true, "racyCheckOk": true }), Some(c), false) else { continue };
            answered += 1;
            let status = res.get("playabilityStatus").map(|p| j::s(p, "status")).unwrap_or_default();
            if !status.is_empty() && status != "OK" {
                let reason = res.get("playabilityStatus").map(|p| j::s(p, "reason")).unwrap_or_default();
                // "Sign in to confirm your age" is about that one song, not a block.
                let bot = reason.contains(" bot") || (status == "LOGIN_REQUIRED" && !reason.to_lowercase().contains("confirm your age"));
                bot_check |= bot;
                if bot {
                    bots += 1;
                }
                let why = if bot {
                    "YouTube asked to sign in (bot check)".to_string()
                } else {
                    format!("YouTube said {}{}", status.to_lowercase().replace('_', " "), if reason.is_empty() { String::new() } else { format!(": {reason}") })
                };
                self.set_problem(video_id, &why);
                log::w("YtMusic", format!("{}: {status} for {video_id}", c.name));
                // The bot check is for this whole connection: the other player types get it too,
                // and asking each of them only adds to the requests YouTube is counting.
                if bot {
                    break;
                }
                continue;
            }
            let Some(Value::Array(formats)) = j::path(&res, &["streamingData", "adaptiveFormats"]) else {
                self.set_problem(video_id, &format!("YouTube gave no audio for it ({})", c.name));
                continue;
            };
            let audio = j::path(&res, &["playerConfig", "audioConfig"]);
            let bitrate = |f: &Value| j::l(f, "averageBitrate", j::l(f, "bitrate", 0));
            let mut cands: Vec<&Value> = formats
                .iter()
                .filter(|f| j::s(f, "mimeType").starts_with("audio/") && f.get("url").is_some())
                .filter(|f| !j::b(f, "isDrc", false) && f.get("audioTrack").map(|a| j::b(a, "audioIsDefault", true)).unwrap_or(true))
                .collect();
            cands.sort_by_key(|f| (std::cmp::Reverse(j::s(f, "mimeType").starts_with("audio/mp4")), std::cmp::Reverse(bitrate(f))));
            for f in cands {
                let mime = j::s(f, "mimeType");
                let stream = AudioStream {
                    url: j::s(f, "url"),
                    user_agent: c.user_agent.to_string(),
                    gain_db: gain_for(f, audio),
                    content_length: j::l(f, "contentLength", 0),
                    duration_ms: j::l(f, "approxDurationMs", 0),
                    ext: if mime.contains("webm") { "webm".into() } else { "m4a".into() },
                    mime: mime.split(';').next().unwrap_or("").to_string(),
                };
                if !self.playable(&stream) {
                    self.set_problem(video_id, &format!("YouTube refused the audio link ({})", c.name));
                    continue;
                }
                let kbps = bitrate(f) / 1000;
                if kbps < 100 {
                    if fallback.is_none() {
                        fallback = Some((stream, c.name));
                    }
                    break;
                }
                log::i("YtMusic", format!("{}: itag {} {kbps}kbps gain {:.1}dB for {video_id}", c.name, j::l(f, "itag", 0), stream.gain_db));
                *self.last_winner.lock().unwrap() = Some(c.name);
                return (Some(stream), bot_check, false);
            }
        }
        let Some((s, name)) = fallback else { return (None, bot_check, answered > 0 && bots == answered) };
        *self.last_winner.lock().unwrap() = Some(name);
        (Some(s), bot_check, false)
    }


    /// Debug only (`--ytprobe ID`): how each client answers for one song, signed in and not.
    pub fn probe(&self, video_id: &str) {
        let tv = Client { name: "TVHTML5", version: "7.20250923.13.00".into(), name_id: "7", user_agent: "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version", host: "https://www.youtube.com/youtubei/v1", extra: vec![] };
        let web = Client { name: "WEB", version: "2.20251201.01.00".into(), name_id: "1", user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36", host: "https://www.youtube.com/youtubei/v1", extra: vec![] };
        let mut all = vec![web_remix(), tv, web];
        all.extend(audio_clients());
        println!("signed in: {}", self.signed_in());
        for auth in [false, true] {
            for c in &all {
                let Some(res) = self.post("player", json!({ "videoId": video_id, "contentCheckOk": true, "racyCheckOk": true }), Some(c), auth) else { println!("{} auth={auth}: no answer", c.name); continue };
                let ps = res.get("playabilityStatus");
                let status = ps.map(|p| j::s(p, "status")).unwrap_or_default();
                let reason = ps.map(|p| j::s(p, "reason")).unwrap_or_default();
                let f: Vec<Value> = match j::path(&res, &["streamingData", "adaptiveFormats"]) { Some(Value::Array(a)) => a.clone(), _ => vec![] };
                let au: Vec<&Value> = f.iter().filter(|x| j::s(x, "mimeType").starts_with("audio/")).collect();
                let direct = au.iter().filter(|x| x.get("url").is_some()).count();
                let ciph = au.iter().filter(|x| x.get("signatureCipher").is_some()).count();
                println!("{} auth={auth}: {status} '{}' audio={} direct={direct} ciphered={ciph}", c.name, reason.chars().take(50).collect::<String>(), au.len());
            }
        }
    }

    fn playable(&self, s: &AudioStream) -> bool {
        let probe = |range: String| {
            self.http
                .get(&s.url)
                .header("User-Agent", &s.user_agent)
                .header("Range", format!("bytes={range}"))
                .send()
                .map(|r| matches!(r.status().as_u16(), 200 | 206))
                .unwrap_or(false)
        };
        // One probe, of the end: the blocked links fail there too, and each probe is one more request YouTube counts.
        let len = s.content_length;
        if len > 2 { probe(format!("{}-{}", len - 2, len - 1)) } else { probe("0-1".into()) }
    }
}

/// dB to reach YouTube's -14 LUFS target. Positive means the song is quiet.
fn gain_for(format: &Value, audio: Option<&Value>) -> f32 {
    if let Some(d) = j::f(format, "loudnessDb") {
        return -d as f32;
    }
    let Some(audio) = audio else { return 0.0 };
    if let Some(d) = j::f(audio, "loudnessDb") {
        return -d as f32;
    }
    let target = j::f(audio, "loudnessTargetLkfs").unwrap_or(-14.0);
    j::f(audio, "perceptualLoudnessDb").map(|p| (target - p) as f32).unwrap_or(0.0)
}

fn continuation_token(v: &Value) -> Option<String> {
    let mut token = None;
    walk(v, &mut |o| {
        if token.is_some() {
            return;
        }
        let a = o.get("nextContinuationData").map(|n| j::s(n, "continuation")).unwrap_or_default();
        if !a.is_empty() {
            token = Some(a);
            return;
        }
        let b = o.get("continuationCommand").map(|n| j::s(n, "token")).unwrap_or_default();
        if !b.is_empty() {
            token = Some(b);
        }
    });
    token
}

fn col(row: &Value, i: usize) -> String {
    match row.get("flexColumns") {
        Some(Value::Array(cols)) if i < cols.len() => runs(j::path(&cols[i], &["musicResponsiveListItemFlexColumnRenderer", "text"])),
        _ => String::new(),
    }
}

fn list_item(row: &Value) -> Option<Track> {
    let mut vid = row.get("playlistItemData").map(|p| j::s(p, "videoId")).unwrap_or_default();
    if vid.is_empty() {
        vid = find(row, "watchEndpoint").map(|w| j::s(w, "videoId")).unwrap_or_default();
    }
    if vid.is_empty() || row.get("flexColumns").is_none() {
        return None;
    }
    let title = col(row, 0);
    if title.trim().is_empty() {
        return None;
    }
    let artist = col(row, 1).split(" • ").next().unwrap_or("").to_string();
    let mut t = Track::new(&title, &artist, thumb(Some(row)), Some(vid), None, Source::Youtube);
    t.is_video = YtMusic::is_video_type(row);
    Some(t)
}

fn thumb(o: Option<&Value>) -> Option<String> {
    let arr = find_array(o?, "thumbnails")?;
    let url = j::s(arr.last()?, "url");
    if url.is_empty() {
        return None;
    }
    Some(THUMB_SIZE.replace_all(&url, "=w544-h544").into_owned())
}

/// The artists (name, channel id) and release year in a byline's runs.
fn byline(o: Option<&Value>) -> (Vec<(String, String)>, Option<i32>) {
    let (mut artists, mut year) = (vec![], None);
    if let Some(Value::Array(runs)) = o.and_then(|o| o.get("runs")) {
        for run in runs {
            let text = j::s(run, "text").trim().to_string();
            let b = j::path(run, &["navigationEndpoint", "browseEndpoint"]);
            let id = b.map(|b| j::s(b, "browseId")).unwrap_or_default();
            if id.starts_with("UC") || b.map(page_type).as_deref() == Some("MUSIC_PAGE_TYPE_ARTIST") {
                artists.push((text, id));
            } else if text.len() == 4 && text.chars().all(|c| c.is_ascii_digit()) {
                year = text.parse().ok();
            }
        }
    }
    (artists, year)
}

fn page_type(browse: &Value) -> String {
    j::path(browse, &["browseEndpointContextSupportedConfigs", "browseEndpointContextMusicConfig"]).map(|c| j::s(c, "pageType")).unwrap_or_default()
}

fn card_result(card: &Value) -> Option<SearchResult> {
    let run = j::path(card, &["title", "runs", "0"])?;
    let title = j::s(run, "text");
    if title.is_empty() {
        return None;
    }
    let subtitle = runs(card.get("subtitle"));
    let art = thumb(card.get("thumbnail"));
    let nav = run.get("navigationEndpoint")?;
    if let Some(b) = nav.get("browseEndpoint") {
        let kind = match page_type(b).as_str() {
            "MUSIC_PAGE_TYPE_ARTIST" => ResultKind::Artist,
            "MUSIC_PAGE_TYPE_ALBUM" => ResultKind::Album,
            _ => return None,
        };
        return Some(SearchResult { kind, title, subtitle, art, track: None, browse_id: Some(j::s(b, "browseId")), album: String::new(), meta: String::new() });
    }
    let vid = nav.get("watchEndpoint").map(|w| j::s(w, "videoId")).unwrap_or_default();
    if vid.is_empty() {
        return None;
    }
    let parts: Vec<&str> = subtitle.split(" • ").collect();
    let artist = if parts.len() > 1 { parts[1] } else { parts[0] };
    let mut t = Track::new(&title, artist, art.clone(), Some(vid), None, Source::Search);
    t.is_video = parts[0] == "Video" || YtMusic::is_video_type(card);
    let (album, meta) = song_cols(&parts[if parts.len() > 1 { 2.min(parts.len()) } else { 1 }..], "");
    Some(SearchResult { kind: ResultKind::Song, title, subtitle, art, track: Some(t), browse_id: None, album, meta })
}

fn row_result(row: &Value, card_artist: Option<&str>) -> Option<SearchResult> {
    row.get("flexColumns")?;
    let title = col(row, 0);
    if title.trim().is_empty() {
        return None;
    }
    let sub = col(row, 1);
    let parts: Vec<&str> = sub.split(" • ").collect();
    let kind_text = parts[0];
    let art = thumb(Some(row));
    if let Some(b) = j::path(row, &["navigationEndpoint", "browseEndpoint"]) {
        let id = Some(j::s(b, "browseId"));
        let kind = match page_type(b).as_str() {
            "MUSIC_PAGE_TYPE_ARTIST" => ResultKind::Artist,
            "MUSIC_PAGE_TYPE_ALBUM" => ResultKind::Album,
            _ => return None,
        };
        return Some(SearchResult { kind, title, subtitle: sub.clone(), art, track: None, browse_id: id, album: String::new(), meta: String::new() });
    }
    if matches!(kind_text, "Episode" | "Podcast" | "Playlist" | "Profile" | "Station") {
        return None;
    }
    let mut vid = row.get("playlistItemData").map(|p| j::s(p, "videoId")).unwrap_or_default();
    if vid.is_empty() {
        vid = find(row, "watchEndpoint").map(|w| j::s(w, "videoId")).unwrap_or_default();
    }
    if vid.is_empty() {
        return None;
    }
    let typed = kind_text == "Song" || kind_text == "Video";
    let listed = if typed { parts.get(1).copied().unwrap_or("") } else { parts[0] };
    let artist = match card_artist {
        Some(a) if listed.trim().is_empty() || DURATION.is_match(listed) => a,
        _ => listed,
    };
    let mut t = Track::new(&title, artist, art.clone(), Some(vid), None, Source::Search);
    t.is_video = kind_text == "Video" || YtMusic::is_video_type(row);
    let subtitle = [if typed { kind_text } else { "Song" }, artist].iter().filter(|x| !x.trim().is_empty()).cloned().collect::<Vec<_>>().join(" • ");
    // What follows the artist: album and length; a third column may hold the plays.
    // (When the artist came from the card, the artist slot held the length: keep it.)
    let mut rest: Vec<&str> = parts[(if typed { 2 } else { 1 }).min(parts.len())..].to_vec();
    if DURATION.is_match(listed) {
        rest.insert(0, listed);
    }
    let (album, meta) = song_cols(&rest, &col(row, 2));
    Some(SearchResult { kind: ResultKind::Song, title, subtitle, art, track: Some(t), browse_id: None, album, meta })
}

/// Splits what follows a song's artist ("Album • 3:19") into the album and the length, adding
/// the plays when YouTube Music gives them.
fn song_cols(rest: &[&str], plays: &str) -> (String, String) {
    let mut album = String::new();
    let mut meta = vec![];
    for p in rest {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        if DURATION.is_match(p) || p.ends_with("plays") || p.ends_with("views") {
            meta.push(p.to_string());
        } else if album.is_empty() {
            album = p.to_string();
        }
    }
    let plays = plays.trim();
    if !plays.is_empty() && (plays.ends_with("plays") || plays.ends_with("views")) && !meta.iter().any(|m| m == plays) {
        meta.push(plays.to_string());
    }
    (album, meta.join(" • "))
}

fn section_list(res: &Value) -> Option<&Vec<Value>> {
    let c = res.get("contents")?;
    let tabs = c.get("singleColumnBrowseResultsRenderer").or_else(|| c.get("twoColumnBrowseResultsRenderer"))?.get("tabs")?;
    match j::path(tabs, &["0", "tabRenderer", "content", "sectionListRenderer", "contents"]) {
        Some(Value::Array(a)) => Some(a),
        _ => None,
    }
}

