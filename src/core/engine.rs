//! The app's brain: your merged library, likes, playlists, auto groups, finding audio and similar
//! songs. Port of the phone's Engine and the C# Engine. Network work runs on worker threads.

use super::log;
use super::prefs::Prefs;
use super::prop::Prop;
use super::spotify::Spotify;
use super::groups;
use super::store::Store;
use super::track::*;
use super::ytmusic::YtMusic;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Songs saved on this PC for when there is no internet (filled in by the offline store).
pub trait OfflineSource: Send + Sync {
    /// The saved file for a track id, if it is downloaded.
    fn local_file(&self, id: &str) -> Option<std::path::PathBuf>;
    /// Gain (dB), length (ms) and file type of a downloaded song.
    fn info(&self, id: &str) -> Option<(f32, i64, String)>;
    /// All downloaded songs.
    fn tracks(&self) -> Vec<Track>;
    /// The id of a downloaded copy of the same song (same YouTube video, or same title and first artist).
    fn same_song(&self, t: &Track) -> Option<String>;
}

pub struct Engine {
    pub prefs: Arc<Prefs>,
    pub http: reqwest::blocking::Client,
    pub yt: YtMusic,
    pub spotify: Spotify,
    pub store: Store,

    pub library: Prop<Vec<Track>>,
    pub liked: Prop<HashSet<String>>,
    pub status: Prop<String>,
    pub syncing: Prop<bool>,
    pub playlists: Prop<Vec<Playlist>>,
    pub playlists_loading: Prop<bool>,
    pub active_playlist: Prop<Option<Playlist>>,
    pub genre_playlists: Prop<Vec<Playlist>>,
    pub genres_busy: Prop<bool>,

    // Look and feel (Settings).
    pub theme: Prop<String>,
    pub skin: Prop<String>,
    pub clock_scene: Prop<String>,
    pub clock_face: Prop<String>,
    pub clock_color: Prop<String>,
    pub leveler: Prop<bool>,

    pub offline: OnceLock<Arc<dyn OfflineSource>>,

    known: Mutex<HashMap<String, Track>>,
    found_video: Mutex<HashMap<String, String>>,
    streams: Mutex<HashMap<String, (AudioStream, Instant)>>,
    gains: Mutex<HashMap<String, f32>>,
    playlist_cache: Mutex<HashMap<String, Vec<Track>>>,
    next_shuffle: Mutex<HashMap<String, Vec<Track>>>,
    playlists_fetched: AtomicBool,
    prefetching_playlists: AtomicBool,
    building_genres: AtomicBool,
    /// The playing group has played through (similar songs or the next group follow).
    pub group_done: AtomicBool,
    /// Beta: why the last song was skipped or couldn't play (red line under the song), and when.
    pub problem: Prop<String>,
    problem_at: Mutex<Option<Instant>>,
    no_match: Mutex<HashMap<String, String>>,
    /// True while music is playing or meant to (the mood lookups wait for it to stop). Set by the player.
    pub music_playing: AtomicBool,
}

pub(crate) static ENGINE: OnceLock<Arc<Engine>> = OnceLock::new();

/// The one engine (made on first use).
pub fn engine() -> &'static Arc<Engine> {
    ENGINE.get_or_init(|| Arc::new(Engine::new()))
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn shuffled<T: Clone>(list: &[T]) -> Vec<T> {
    let mut a = list.to_vec();
    fastrand::shuffle(&mut a);
    a
}

/// Is there a network connection at all (Windows' own answer)?
pub fn is_online() -> bool {
    use windows::Win32::Networking::WinInet::{InternetGetConnectedState, INTERNET_CONNECTION};
    let mut flags = INTERNET_CONNECTION(0);
    unsafe { InternetGetConnectedState(&mut flags, None) }.is_ok()
}

fn spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(f);
}

static SAME_NORM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\(.*?\)|\[.*?]|official.*|lyrics?.*|[^a-z0-9]").unwrap());

fn same_song(a: &Track, b: &Track) -> bool {
    let norm = |s: &str| SAME_NORM.replace_all(&s.to_lowercase(), "").into_owned();
    let (ta, tb) = (norm(&a.title), norm(&b.title));
    let mut artist = norm(a.artist.split(',').next().unwrap_or("").split('&').next().unwrap_or(""));
    artist.truncate(6);
    let nb = norm(&b.artist);
    let nb6: String = nb.chars().take(6).collect();
    !ta.is_empty() && (ta == tb || ta.starts_with(&tb) || tb.starts_with(&ta)) && (artist.is_empty() || nb.contains(&artist) || ta.contains(&nb6))
}

impl Engine {
    fn new() -> Self {
        let prefs = Arc::new(Prefs::new());
        let http = reqwest::blocking::Client::builder()
            .gzip(true)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(300))
            .build()
            .expect("web client");
        let store = Store::new();
        let library = store.library();
        let known = library.iter().map(|t| (t.id(), t.clone())).collect();
        let e = Engine {
            yt: YtMusic::new(http.clone(), prefs.clone()),
            spotify: Spotify::new(http.clone(), prefs.clone()),
            library: Prop::new(library),
            liked: Prop::new(prefs.liked_ids()),
            status: Prop::new(String::new()),
            syncing: Prop::new(false),
            playlists: Prop::new(store.playlists()),
            playlists_loading: Prop::new(false),
            active_playlist: Prop::new(None),
            genre_playlists: Prop::new(vec![]),
            genres_busy: Prop::new(false),
            theme: Prop::new(prefs.theme()),
            skin: Prop::new(prefs.skin()),
            clock_scene: Prop::new(prefs.clock_scene()),
            clock_face: Prop::new(prefs.clock_face()),
            clock_color: Prop::new(prefs.clock_color()),
            leveler: Prop::new(prefs.leveler()),
            offline: OnceLock::new(),
            known: Mutex::new(known),
            found_video: Mutex::new(HashMap::new()),
            streams: Mutex::new(HashMap::new()),
            gains: Mutex::new(HashMap::new()),
            playlist_cache: Mutex::new(HashMap::new()),
            next_shuffle: Mutex::new(HashMap::new()),
            playlists_fetched: AtomicBool::new(false),
            prefetching_playlists: AtomicBool::new(false),
            building_genres: AtomicBool::new(false),
            group_done: AtomicBool::new(false),
            problem: Prop::new(String::new()),
            problem_at: Mutex::new(None),
            no_match: Mutex::new(HashMap::new()),
            music_playing: AtomicBool::new(false),
            store,
            http,
            prefs,
        };
        e.genre_playlists.set(e.load_genre_playlists());
        // The Retro Amp was already on before it had its own clock.
        if e.skin.get() == "AMP" {
            e.amp_clock(true);
        }
        e
    }

    pub fn set_theme(&self, n: &str) {
        use super::season::is_seasonal;
        let cur = self.theme.get();
        if is_seasonal(n) && !is_seasonal(&cur) {
            self.prefs.set_theme_before(&cur);
        }
        self.prefs.set_theme(n);
        self.theme.set(n.into());
    }
    pub fn set_skin(&self, n: &str) {
        let was = self.skin.get();
        self.prefs.set_skin(n);
        self.skin.set(n.into());
        if (was == "AMP") != (n == "AMP") {
            self.amp_clock(n == "AMP");
        }
    }
    /// The Retro Amp brings its own clock and clock background. Any other face or picture can be
    /// picked while it is on; without the skin, what was there before comes back.
    fn amp_clock(&self, on: bool) {
        use super::season::AMP;
        let before = self.prefs.clock_before();
        if on && before.is_empty() {
            self.prefs.set_clock_before(&format!("{}|{}", self.clock_face.get(), self.clock_scene.get()));
            self.set_clock_face("AMP");
            self.set_clock_scene(AMP);
        } else if !on && !before.is_empty() {
            let (face, scene) = before.split_once('|').unwrap_or(("DIGITAL", ""));
            if self.clock_face.get() == "AMP" {
                self.set_clock_face(face);
            }
            if self.clock_scene.get() == AMP {
                self.set_clock_scene(scene);
            }
            self.prefs.set_clock_before("");
        }
    }
    pub fn set_clock_scene(&self, n: &str) {
        use super::season::{is_seasonal, SEA};
        let cur = self.clock_scene.get();
        let special = |s: &str| is_seasonal(s) || s == SEA;
        if special(n) && !special(&cur) {
            self.prefs.set_scene_before(&cur);
        }
        self.prefs.set_clock_scene(n);
        self.clock_scene.set(n.into());
    }
    pub fn set_clock_face(&self, n: &str) { self.prefs.set_clock_face(n); self.clock_face.set(n.into()); }
    pub fn set_clock_color(&self, n: &str) { self.prefs.set_clock_color(n); self.clock_color.set(n.into()); }
    pub fn set_leveler(&self, on: bool) { self.prefs.set_leveler(on); self.leveler.set(on); }

    pub fn track_of(&self, id: Option<&str>) -> Option<Track> {
        self.known.lock().unwrap().get(id?).cloned()
    }
    pub fn remember(&self, t: &Track) {
        self.known.lock().unwrap().insert(t.id(), t.clone());
    }

    // ---- Sync ----------------------------------------------------------------------------

    /// Pulls liked songs from YouTube Music and Spotify and merges them into one library.
    pub fn sync(self: &Arc<Self>) {
        if self.syncing.get() {
            return;
        }
        self.syncing.set(true);
        let me = self.clone();
        spawn(move || {
            me.status.set("Syncing…".into());
            let yt_job = {
                let m = me.clone();
                std::thread::spawn(move || m.yt.liked_songs(1000))
            };
            let sp_songs = me.spotify.liked_songs(1000);
            let yt_songs = yt_job.join().unwrap_or_default();
            let mut order: Vec<String> = vec![];
            let mut merged: HashMap<String, Track> = HashMap::new();
            for t in &yt_songs {
                let k = t.match_key();
                if !merged.contains_key(&k) {
                    order.push(k.clone());
                }
                merged.insert(k, t.clone());
            }
            for s in &sp_songs {
                let k = s.match_key();
                match merged.get_mut(&k) {
                    Some(same) => same.spotify_uri = s.spotify_uri.clone(),
                    None => {
                        order.push(k.clone());
                        merged.insert(k, s.clone());
                    }
                }
            }
            let all: Vec<Track> = order.iter().filter_map(|k| merged.get(k).cloned()).collect();
            if !all.is_empty() || (!me.yt.signed_in() && !me.spotify.signed_in()) {
                me.store.save_library(&all);
                {
                    let mut known = me.known.lock().unwrap();
                    for t in &all {
                        known.insert(t.id(), t.clone());
                    }
                }
                let mut likes = me.liked.get();
                likes.extend(all.iter().map(Track::id));
                me.prefs.set_liked_ids(&likes);
                me.liked.set(likes);
                me.library.set(all);
                me.prefs.set_last_sync(now_ms());
            }
            let mut st = format!("{} from YouTube Music, {} from Spotify", yt_songs.len(), sp_songs.len());
            if let Some(e) = me.spotify.last_error.lock().unwrap().clone() {
                st += &format!(" · {e}");
            }
            if me.yt.signed_in() && yt_songs.is_empty() {
                st += " · YouTube Music returned nothing (sign in again?)";
            }
            log::i("Engine", format!("sync: {st} (yt={}, spotify={})", me.yt.signed_in(), me.spotify.signed_in()));
            me.status.set(st);
            me.syncing.set(false);
            me.playlist_cache.lock().unwrap().clear();
            me.load_playlists(true);
            me.build_genres(false);
        });
    }

    pub fn sign_out_youtube(self: &Arc<Self>) {
        self.prefs.set_youtube_cookie(None);
        self.playlists.set(vec![]);
        self.sync();
    }
    pub fn sign_out_spotify(self: &Arc<Self>) {
        self.prefs.set_spotify_sp_dc(None);
        self.playlists.set(vec![]);
        self.sync();
    }

    /// The playlist menu's Resync button: re-reads everything fresh.
    pub fn resync(self: &Arc<Self>) {
        self.playlist_cache.lock().unwrap().clear();
        self.next_shuffle.lock().unwrap().clear();
        self.sync();
    }

    // ---- Playlists -----------------------------------------------------------------------

    /// Reads your playlists from both services (blocks; call from a worker thread).
    pub fn load_playlists(self: &Arc<Self>, force: bool) {
        if self.playlists_loading.get() || (!force && self.playlists_fetched.load(Ordering::Relaxed)) || !is_online() {
            return;
        }
        self.playlists_loading.set(true);
        let yt_job = {
            let m = self.clone();
            std::thread::spawn(move || m.yt.playlists())
        };
        let sp_list = self.spotify.playlists();
        let yt_list = yt_job.join().unwrap_or_default();
        let saved = self.playlists.get();
        let mut fresh = if yt_list.is_empty() && self.yt.signed_in() { saved.iter().filter(|p| !p.from_spotify).cloned().collect() } else { yt_list };
        if sp_list.is_empty() && self.spotify.signed_in() {
            fresh.extend(saved.iter().filter(|p| p.from_spotify).cloned());
        } else {
            fresh.extend(sp_list);
        }
        self.store.save_playlists(&fresh);
        log::i("Engine", format!("playlists: {}", fresh.len()));
        self.playlists.set(fresh);
        self.playlists_fetched.store(true, Ordering::Relaxed);
        self.playlists_loading.set(false);
        let me = self.clone();
        spawn(move || me.prefetch_playlists());
    }

    /// A playlist's songs, from the service (and saved), or the saved copy offline. Blocks.
    pub fn playlist_tracks(&self, p: &Playlist) -> Vec<Track> {
        if p.id.starts_with("genre:") {
            let ids = self.store.genres().remove(&p.name).unwrap_or_default();
            return ids.iter().filter_map(|id| self.track_of(Some(id))).collect();
        }
        if let Some(c) = self.playlist_cache.lock().unwrap().get(&p.id) {
            return c.clone();
        }
        if p.id.starts_with("search:") {
            return vec![]; // an artist or album from Search: only kept in memory
        }
        let online = if is_online() {
            if p.from_spotify { self.spotify.playlist_tracks(p.source_id(), 1000) } else { self.yt.playlist_tracks(p.source_id(), 1000) }
        } else {
            vec![]
        };
        if !online.is_empty() {
            self.store.save_playlist_tracks(&p.id, &online);
        }
        let tracks = if online.is_empty() { self.store.playlist_tracks(&p.id) } else { online };
        {
            let mut known = self.known.lock().unwrap();
            for t in &tracks {
                known.insert(t.id(), t.clone());
            }
        }
        if !tracks.is_empty() {
            self.playlist_cache.lock().unwrap().insert(p.id.clone(), tracks.clone());
        }
        tracks
    }

    /// The playlist's songs, shuffled, ready for the player. Blocks.
    pub fn playlist_queue(self: &Arc<Self>, p: &Playlist) -> Vec<Track> {
        if let Some(name) = p.id.strip_prefix("genre:") {
            return self.group_queue(name);
        }
        let ready = self.next_shuffle.lock().unwrap().remove(&p.id);
        let mut order = ready.unwrap_or_else(|| shuffled(&self.playlist_tracks(p)));
        // With no internet, only the songs saved on this PC can play.
        if !is_online() {
            if let Some(off) = self.offline.get() {
                let saved: Vec<Track> = order.iter().filter(|t| off.local_file(&t.id()).is_some()).cloned().collect();
                if !saved.is_empty() {
                    order = saved;
                }
            }
        }
        let (me, p) = (self.clone(), p.clone());
        spawn(move || me.prefetch_playlist(&p));
        order
    }

    fn prefetch_playlist(&self, p: &Playlist) {
        if p.id.starts_with("genre:") {
            return;
        }
        if self.next_shuffle.lock().unwrap().contains_key(&p.id) {
            return;
        }
        let order = shuffled(&self.playlist_tracks(p));
        let Some(first) = order.first().map(Track::id) else { return };
        self.next_shuffle.lock().unwrap().insert(p.id.clone(), order);
        self.prefetch(&first);
    }

    fn prefetch_playlists(&self) {
        if self.prefetching_playlists.swap(true, Ordering::Relaxed) {
            return;
        }
        let all: Vec<Playlist> = self.playlists.get().into_iter().chain(self.genre_playlists.get()).collect();
        for p in &all {
            self.prefetch_playlist(p);
        }
        self.prefetching_playlists.store(false, Ordering::Relaxed);
    }

    /// More songs for when the queue runs low: the chosen playlist again, or your library.
    pub fn refill_items(&self) -> Vec<Track> {
        if let Some(p) = self.active_playlist.get() {
            if let Some(name) = p.id.strip_prefix("genre:") {
                return self.group_queue(name);
            }
            // A chosen list only ever refills with its own songs, never your whole library.
            let l = shuffled(&self.playlist_tracks(&p));
            if l.is_empty() {
                super::debuglog::error("queue", "couldn't read the chosen list again to refill the queue", None, &[]);
            }
            return l;
        }
        self.shuffled_library().into_iter().take(25).collect()
    }

    /// Plays an artist's or album's songs from Search as a list of its own: only those songs, then
    /// those songs again (no similar songs, none of your favourites mixed in).
    pub fn choose_songs(&self, name: &str, art: Option<String>, tracks: &[Track]) -> Playlist {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(name, &mut h);
        let pl = Playlist { id: format!("search:{:x}", std::hash::Hasher::finish(&h)), name: name.into(), art, info: String::new(), from_spotify: false };
        for t in tracks {
            self.remember(t);
        }
        self.playlist_cache.lock().unwrap().insert(pl.id.clone(), tracks.to_vec());
        self.group_done.store(false, Ordering::Relaxed);
        self.active_playlist.set(Some(pl.clone()));
        super::debuglog::info("list-chosen", &format!("artist or album from Search: {} songs", tracks.len()), None, &[("name", name.into())]);
        pl
    }

    // ---- Problems shown on screen (beta) ---------------------------------------------------

    /// Why a song couldn't be played, in plain words, if known.
    pub fn problem_for(&self, id: &str) -> Option<String> {
        if let Some(p) = self.no_match.lock().unwrap().get(id) {
            return Some(p.clone());
        }
        let t = self.track_of(Some(id))?;
        let vid = self.found_video.lock().unwrap().get(id).cloned().or(t.video_id)?;
        self.yt.problem_with(&vid)
    }

    /// Shows text in red under the song for 3 minutes (see clear_old_problem).
    pub fn report_problem(&self, text: String) {
        *self.problem_at.lock().unwrap() = Some(Instant::now());
        self.problem.set(text);
    }

    /// Called every few seconds: hides the red line 3 minutes after it was shown.
    pub fn clear_old_problem(&self) {
        let mut at = self.problem_at.lock().unwrap();
        if at.map(|t| t.elapsed() > Duration::from_secs(180)).unwrap_or(false) {
            *at = None;
            drop(at);
            self.problem.set(String::new());
        }
    }

    /// Your library on shuffle; with no internet, the downloaded songs instead.
    pub fn shuffled_library(&self) -> Vec<Track> {
        if !is_online() {
            if let Some(off) = self.offline.get() {
                let t = off.tracks();
                if !t.is_empty() {
                    return shuffled(&t);
                }
            }
        }
        self.library.with(|l| shuffled(l))
    }

    // ---- Genres --------------------------------------------------------------------------

    /// The auto group playlists ("genre:<name>": Metal, Classics…), in the groups' own order; only groups with 3+ songs.
    fn load_genre_playlists(&self) -> Vec<Playlist> {
        // Only today's groups (older versions saved other genre names).
        let mut g: Vec<(String, usize)> = self.store.genres().into_iter().filter(|(k, v)| v.len() >= 3 && groups::severity(k).is_some() && groups::in_season(k)).map(|(k, v)| (k, v.len())).collect();
        let rank = |name: &str| groups::DEFAULTS.iter().position(|d| d.name == name).unwrap_or(99);
        g.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then(a.0.cmp(&b.0)));
        g.into_iter()
            .map(|(k, n)| Playlist { id: format!("genre:{k}"), name: k, art: None, info: format!("Auto • {n} songs"), from_spotify: false })
            .collect()
    }

    /// A group's songs, wildest first and calmest last (with a little shuffle, so it isn't the same
    /// order every time). Songs not measured yet count as middling. Offline: only saved songs.
    pub fn group_queue(&self, name: &str) -> Vec<Track> {
        let ids = self.store.genres().remove(name).unwrap_or_default();
        let energy = self.store.energy();
        let offline = if is_online() { None } else { self.offline.get() };
        let mut list: Vec<(f32, Track)> = ids
            .iter()
            .filter_map(|id| self.track_of(Some(id)))
            .filter(|t| offline.as_ref().is_none_or(|o| o.local_file(&t.id()).is_some()))
            .map(|t| (energy.get(&t.id()).copied().unwrap_or(0.5) + (fastrand::f32() - 0.5) * 0.25, t))
            .collect();
        list.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        list.into_iter().map(|(_, t)| t).collect()
    }

    /// The group after this one (one step calmer), or None after the calmest.
    pub fn next_group(&self, name: &str) -> Option<Playlist> {
        let all = self.genre_playlists.get();
        let at = all.iter().position(|p| p.name == name)?;
        all.get(at + 1).cloned()
    }

    /// Sorts today's liked songs into the auto groups from what's saved (quick, no internet).
    /// Returns how many songs found a group.
    fn sort_groups(&self, radios: &HashMap<String, Option<groups::RadioInfo>>, related: &HashMap<String, Vec<(String, String)>>) -> usize {
        let lib = self.library.get();
        let songs: Vec<groups::Song> =
            lib.iter().map(|t| groups::Song { id: t.id(), title: t.title.clone(), artist: t.artist.clone(), radio: radios.get(&t.id()).and_then(|r| r.as_ref()) }).collect();
        let sorted = groups::sort(&songs, related);
        let placed: HashSet<&String> = sorted.iter().flat_map(|(_, ids)| ids).collect();
        let n = placed.len();
        self.store.save_genres(&sorted.into_iter().filter(|(_, ids)| !ids.is_empty()).collect());
        self.genre_playlists.set(self.load_genre_playlists());
        n
    }

    /// Keeps the auto groups (Metal, Classics, Evening Jazz…) up to date. Called after every sync:
    /// 1. sorts your liked songs into the groups at once, from what's saved on this PC;
    /// 2. asks YouTube Music about each liked song not asked about yet (its radio: the songs YouTube
    ///    would play next) and each new artist ("Fans might also like"), about one a second, re-sorting
    ///    as it goes so the groups fill in while it works. The first run for ~1,000 likes takes about
    ///    half an hour; after that only new likes are looked up.
    pub fn build_genres(self: &Arc<Self>, force: bool) {
        if self.building_genres.swap(true, Ordering::Relaxed) {
            return;
        }
        self.genres_busy.set(true);
        let t0 = Instant::now();
        let mut radios = self.store.radios();
        let mut related = self.store.related();
        if force {
            radios.retain(|_, r| r.is_some());
        }
        let mut placed = self.sort_groups(&radios, &related);
        log::i("Engine", format!("groups: {placed} of {} liked songs placed from saved data", self.library.get().len()));
        // Radio for each liked song not looked up yet.
        let todo: Vec<Track> = self.library.get().into_iter().filter(|t| !radios.contains_key(&t.id())).collect();
        let mut done = 0;
        if !todo.is_empty() {
            super::debuglog::info("mood-lookups", &format!("start: {} songs to ask about, {} lookups left today", todo.len(), self.mood_lookups_left()), None, &[]);
        }
        for t in &todo {
            if !self.polite_lookup() {
                break;
            }
            let found = self.found_video.lock().unwrap().get(&t.id()).cloned();
            let vid = t.video_id.clone().or(found).or_else(|| self.yt.find_song_track(&t.artist, &t.title).and_then(|x| x.video_id));
            let Some(vid) = vid else {
                radios.insert(t.id(), None);
                continue;
            };
            self.found_video.lock().unwrap().insert(t.id(), vid.clone());
            let Some(info) = self.yt.radio_info(&vid) else { continue }; // no answer: try again next time
            radios.insert(t.id(), Some(info));
            done += 1;
            if done % 25 == 0 {
                self.store.save_radios(&radios);
            }
            if done % 50 == 0 {
                placed = self.sort_groups(&radios, &related);
            }
        }
        self.store.save_radios(&radios);
        // "Fans might also like" for each artist of the liked songs.
        let mut artists: Vec<String> = vec![];
        for r in radios.values().flatten() {
            for (_, id) in &r.artists {
                if !id.is_empty() && !related.contains_key(id) && !artists.contains(id) {
                    artists.push(id.clone());
                }
            }
        }
        let mut artists_done = 0;
        for a in &artists {
            if !self.polite_lookup() {
                break;
            }
            let Some(rel) = self.yt.related_artists(a) else { continue };
            related.insert(a.clone(), rel);
            artists_done += 1;
            if artists_done % 25 == 0 {
                self.store.save_related(&related);
            }
        }
        self.store.save_related(&related);
        if done > 0 || artists_done > 0 {
            placed = self.sort_groups(&radios, &related);
            super::debuglog::info("mood-lookups", &format!("stopped: asked about {done} songs and {artists_done} artists, {} lookups left today", self.mood_lookups_left()), None, &[]);
        }
        log::i(
            "Engine",
            format!(
                "groups: looked up {done} songs and {artists_done} artists; {placed} of {} liked songs in {} groups ({} s)",
                self.library.get().len(),
                self.genre_playlists.get().len(),
                t0.elapsed().as_secs()
            ),
        );
        self.building_genres.store(false, Ordering::Relaxed);
        self.genres_busy.set(false);
    }

    /// Before each mood lookup: waits until it's polite to ask YouTube again, or says to stop for now.
    /// Lookups happen only while no music is playing (each one adds to what YouTube counts while a
    /// song is being asked for), never while YouTube is blocking, at most MOOD_LOOKUPS_A_DAY a day,
    /// and 6–12 seconds apart. The moods fill in over a few days instead of half an hour; the
    /// starter artists sort most songs at once anyway. The player starts them again once it has
    /// been quiet for 5 minutes.
    fn polite_lookup(&self) -> bool {
        // Never in the app's first 5 minutes: starting the app (and its sync) asks YouTube enough already.
        static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);
        let stop = || {
            !is_online() || STARTED.elapsed() < Duration::from_secs(300) || self.yt.blocked() || self.mood_lookups_left() <= 0 || self.music_playing.load(Ordering::Relaxed)
        };
        if stop() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(6000 + fastrand::u64(0..6000)));
        if stop() {
            return false;
        }
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let used = self.mood_lookups_used(&today);
        self.prefs.set_mood_lookups(&format!("{today}:{}", used + 1));
        true
    }

    fn mood_lookups_used(&self, today: &str) -> i64 {
        let v = self.prefs.mood_lookups();
        v.strip_prefix(&format!("{today}:")).and_then(|n| n.parse().ok()).unwrap_or(0)
    }

    fn mood_lookups_left(&self) -> i64 {
        const MOOD_LOOKUPS_A_DAY: i64 = 300;
        MOOD_LOOKUPS_A_DAY - self.mood_lookups_used(&chrono::Local::now().format("%Y-%m-%d").to_string())
    }

    // ---- Search --------------------------------------------------------------------------

    pub fn search(&self, q: &str) -> Vec<SearchResult> {
        self.yt.search(q)
    }

    /// Instant: your saved songs and playlists matching query.
    pub fn local_search(&self, query: &str) -> (Vec<Track>, Vec<Playlist>) {
        let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
        let hit = |s: &str| {
            let l = s.to_lowercase();
            words.iter().all(|w| l.contains(w.as_str()))
        };
        let songs = self.library.with(|l| l.iter().filter(|t| hit(&format!("{} {}", t.title, t.artist))).take(30).cloned().collect());
        let lists = self.playlists.get().into_iter().chain(self.genre_playlists.get()).filter(|p| hit(&p.name)).take(10).collect();
        (songs, lists)
    }

    // ---- Audio ---------------------------------------------------------------------------

    /// Finds the audio for a track id: the downloaded file if there is one, else a YouTube link.
    pub fn resolve(&self, id: &str) -> Option<AudioStream> {
        if let Some(off) = self.offline.get() {
            // Also a downloaded copy of the same song (e.g. one picked in Search): it uses no data.
            let saved = self.saved_id(id).unwrap_or_else(|| id.to_string());
            if let Some(f) = off.local_file(&saved) {
                let (gain, dur, ext) = off.info(&saved).unwrap_or((0.0, 0, "m4a".into()));
                self.gains.lock().unwrap().insert(id.into(), gain);
                let len = std::fs::metadata(&f).map(|m| m.len() as i64).unwrap_or(0);
                let mime = match ext.as_str() { "webm" => "audio/webm", "mp3" => "audio/mpeg", _ => "audio/mp4" };
                return Some(AudioStream { url: format!("file:{}", f.display()), user_agent: String::new(), gain_db: gain, content_length: len, duration_ms: dur, ext, mime: mime.into() });
            }
        }
        self.resolve_online(id)
    }

    /// The id a song is downloaded under: its own, or a downloaded copy of the same song.
    pub fn saved_id(&self, id: &str) -> Option<String> {
        let off = self.offline.get()?;
        if off.local_file(id).is_some() {
            return Some(id.to_string());
        }
        let t = self.track_of(Some(id))?;
        off.same_song(&t).filter(|s| off.local_file(s).is_some())
    }

    pub fn resolve_online(&self, id: &str) -> Option<AudioStream> {
        let Some(t) = self.track_of(Some(id)) else {
            self.no_match.lock().unwrap().insert(id.into(), "The app lost track of this song".into());
            return None;
        };
        let Some(vid) = self.audio_video_id(&t) else {
            log::w("Engine", format!("no YouTube match for {}", t.title));
            let why = if self.yt.blocked() { "YouTube is blocking searches on this connection (bot check)" } else { "No match for it on YouTube" };
            self.no_match.lock().unwrap().insert(id.into(), why.into());
            return None;
        };
        self.no_match.lock().unwrap().remove(id);
        if let Some((s, at)) = self.streams.lock().unwrap().get(&vid) {
            if at.elapsed() < Duration::from_secs(3 * 3600) {
                self.gains.lock().unwrap().insert(id.into(), s.gain_db);
                return Some(s.clone());
            }
        }
        // Signed out refused (YouTube's bot check): BETA, the signed-in fast way (see fastdl.rs).
        let s = match self.yt.get_audio_stream(&vid) {
            Some(s) => s,
            None if self.yt.signed_in() => super::fastdl::stream(&vid)?,
            None => return None,
        };
        self.streams.lock().unwrap().insert(vid, (s.clone(), Instant::now()));
        self.gains.lock().unwrap().insert(id.into(), s.gain_db);
        Some(s)
    }

    /// The YouTube video to play a track in YouTube Music's web player. Blocks.
    pub fn web_video_id(&self, id: &str) -> Option<String> {
        let t = self.track_of(Some(id))?;
        self.audio_video_id(&t)
    }

    /// Looks up a song's audio link ahead of time. Blocks.
    pub fn prefetch(&self, id: &str) {
        if self.saved_id(id).is_some() {
            return;
        }
        self.resolve_online(id);
    }

    /// Which YouTube video to take the sound from (album audio for music videos when there is one).
    fn audio_video_id(&self, t: &Track) -> Option<String> {
        if let Some(v) = self.found_video.lock().unwrap().get(&t.id()) {
            return Some(v.clone());
        }
        if let (Some(v), false) = (&t.video_id, t.is_video) {
            return Some(v.clone());
        }
        let song = self.yt.find_song_track(&t.artist, &t.title);
        let pick = match (&song, &t.video_id) {
            (None, v) => v.clone(),
            (Some(s), None) => s.video_id.clone(),
            (Some(s), Some(v)) => if same_song(t, s) { s.video_id.clone() } else { Some(v.clone()) },
        }?;
        self.found_video.lock().unwrap().insert(t.id(), pick.clone());
        Some(pick)
    }

    pub fn gain_for(&self, id: Option<&str>) -> Option<f32> {
        self.gains.lock().unwrap().get(id?).copied()
    }

    /// Drops a cached audio link that stopped working.
    pub fn forget_stream(&self, id: Option<&str>) {
        let Some(t) = self.track_of(id) else { return };
        let v = self.found_video.lock().unwrap().get(&t.id()).cloned().or(t.video_id);
        if let Some(v) = v {
            self.streams.lock().unwrap().remove(&v);
        }
    }

    /// Songs like t, from YouTube Music's radio. Blocks.
    pub fn similar_to(&self, t: &Track) -> Vec<Track> {
        let vid = t.video_id.clone().or_else(|| self.found_video.lock().unwrap().get(&t.id()).cloned());
        let vid = match vid {
            Some(v) => v,
            None => {
                let Some(v) = self.yt.find_song_track(&t.artist, &t.title).and_then(|f| f.video_id) else { return vec![] };
                self.found_video.lock().unwrap().insert(t.id(), v.clone());
                v
            }
        };
        let list = self.yt.similar(&vid);
        for s in &list {
            self.remember(s);
        }
        list
    }

    // ---- Likes ---------------------------------------------------------------------------

    pub fn toggle_like(self: &Arc<Self>, t: &Track) {
        let mut set = self.liked.get();
        let now_liked = set.insert(t.id()) || {
            set.remove(&t.id());
            false
        };
        self.prefs.set_liked_ids(&set);
        self.liked.set(set);
        let (me, t) = (self.clone(), t.clone());
        spawn(move || {
            // Where to save it: the account chosen in Settings (if signed in), else where the song came from.
            let (yt_in, sp_in) = (me.yt.signed_in(), me.spotify.signed_in());
            let (to_yt, to_sp) = match me.prefs.like_target().as_str() {
                "youtube" if yt_in => (true, false),
                "spotify" if sp_in => (false, true),
                "both" if yt_in || sp_in => (yt_in, sp_in),
                _ => {
                    let sp = t.spotify_uri.is_some() && sp_in;
                    (!sp && yt_in, sp)
                }
            };
            let mut saved: Vec<&str> = vec![];
            let mut missed: Vec<&str> = vec![];
            if to_sp {
                // A song from YouTube Music: find it on Spotify first.
                let uri = t.spotify_uri.clone().or_else(|| me.spotify.find_track(&t.artist, &t.title));
                match uri {
                    Some(u) if me.spotify.set_like(&u, now_liked) => saved.push("Spotify"),
                    _ => missed.push("Spotify"),
                }
            }
            if to_yt {
                // A song from Spotify: find its YouTube Music version first.
                let vid = t.video_id.clone().or_else(|| me.found_video.lock().unwrap().get(&t.id()).cloned()).or_else(|| me.audio_video_id(&t));
                match vid {
                    Some(v) if me.yt.set_like(&v, now_liked) => saved.push("YouTube Music"),
                    _ => missed.push("YouTube Music"),
                }
            }
            let msg = match (saved.is_empty(), missed.is_empty()) {
                (false, true) if now_liked => format!("Liked “{}” on {}", t.title, saved.join(" and ")),
                (false, true) => format!("Removed like on {}", saved.join(" and ")),
                (false, false) => format!("Saved on {}; couldn't find it on {}", saved.join(" and "), missed.join(" and ")),
                (true, false) => format!("Couldn't save the like on {}", missed.join(" and ")),
                (true, true) => "Couldn't save the like online (not signed in)".into(),
            };
            me.status.set(msg);
        });
    }
}
