//! Your liked songs kept on this PC, for when there's no internet: as many hours as chosen in
//! Settings (1 to 10). Each new week a fresh set is picked and last week's files are deleted.
//! Playlists picked in Settings are also kept, whole, and stay until they are unpicked.
//! Same files and manifest as the C# app's OfflineStore (%LOCALAPPDATA%\Nightstand\offline).

use super::engine::{engine, is_online, shuffled, Engine, OfflineSource};
use super::log;
use super::prop::Prop;
use super::track::Track;
use chrono::Datelike;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// The amounts of liked songs to choose from, in hours.
pub const HOURS: [i64; 5] = [1, 2, 4, 6, 10];

/// How much liked music to fetch (a little under the chosen time) and the most to keep.
fn limits() -> (i64, i64) {
    let h = engine().prefs.offline_hours().clamp(1, 10);
    (h * 60 * 60_000 * 7 / 8, h * 60 * 60_000)
}

/// The playlists picked in Settings (their ids).
pub fn chosen_lists() -> Vec<String> {
    engine().prefs.offline_playlists().split('\n').filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// Adds or removes a playlist from the downloaded ones, then brings the files up to date.
pub fn choose_list(id: &str, on: bool) {
    let mut l = chosen_lists();
    l.retain(|x| x != id);
    if on {
        l.push(id.to_string());
    }
    engine().prefs.set_offline_playlists(&l.join("\n"));
    refresh_soon();
}

/// Brings the files up to date on a background thread (after a setting changed).
pub fn refresh_soon() {
    std::thread::spawn(|| {
        if engine().prefs.offline_enabled() {
            offline().refresh(engine());
        }
    });
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Item {
    pub track: Track,
    pub file: String,
    pub art_file: Option<String>,
    pub duration_ms: i64,
    pub gain_db: f32,
    #[serde(default = "m4a")]
    pub ext: String,
    /// Kept for a chosen playlist (not part of the weekly liked set).
    #[serde(default)]
    pub playlist: bool,
    /// The song's name, artist and cover are inside the file.
    #[serde(default)]
    pub tagged: bool,
}
fn m4a() -> String {
    "m4a".into()
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    #[serde(default)]
    week: String,
    #[serde(default)]
    plan: Vec<String>,
    #[serde(default)]
    items: Vec<Item>,
    /// Chosen playlists: id → the ids of their songs (as last read).
    #[serde(default)]
    lists: HashMap<String, Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Summary {
    pub songs: usize,
    pub minutes: i64,
    /// Liked songs only.
    pub liked_minutes: i64,
    pub busy: bool,
    pub note: String,
    /// Chosen playlists: id → (songs saved, songs in it).
    pub lists: HashMap<String, (usize, usize)>,
    pub megabytes: u64,
}

struct Inner {
    week: String,
    plan: Vec<String>,
    items: HashMap<String, Item>,
    lists: HashMap<String, Vec<String>>,
}

pub struct OfflineStore {
    /// Where the songs are saved (chosen in Settings; Music\Nightstand by default).
    dir: RwLock<PathBuf>,
    /// The list of saved songs; always in the app's own folder.
    manifest: PathBuf,
    /// What "Copy to…" or a folder move is doing ("" when idle).
    pub copying: Prop<String>,
    inner: Mutex<Inner>,
    running: AtomicBool,
    /// A setting changed while a refresh was running: go round once more.
    again: AtomicBool,
    pub state: Prop<Summary>,
}

static STORE: OnceLock<Arc<OfflineStore>> = OnceLock::new();

/// How one download went. Wait: background recording waits until the music stops.
enum Got {
    Ok,
    Fail,
    Wait,
}

pub fn offline() -> &'static Arc<OfflineStore> {
    STORE.get_or_init(|| Arc::new(OfflineStore::new()))
}

/// Hands the store to the engine (so it plays saved songs offline) and starts the weekly set.
pub fn start() {
    let s = offline().clone();
    let _ = engine().offline.set(s.clone());
    std::thread::spawn(move || loop {
        // Wait for the library to load first.
        for _ in 0..60 {
            if !engine().library.with(|l| l.is_empty()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        if engine().prefs.offline_enabled() {
            s.refresh(engine());
        }
        // Check again every 6 hours (a new week brings a new set).
        std::thread::sleep(std::time::Duration::from_secs(6 * 3600));
    });
}

pub fn current_week() -> String {
    let w = chrono::Local::now().iso_week();
    format!("{}-W{}", w.year(), w.week())
}

impl OfflineStore {
    fn new() -> OfflineStore {
        let app_dir = super::prefs::dir().join("offline");
        let _ = std::fs::create_dir_all(&app_dir);
        let manifest = app_dir.join("manifest.json");
        let dir = chosen_dir();
        let _ = std::fs::create_dir_all(&dir);
        let m: Manifest = std::fs::read_to_string(&manifest).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let items = m.items.into_iter().map(|i| (i.track.id(), i)).collect();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for f in rd.flatten() {
                if f.path().extension().is_some_and(|e| e == "part") {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
        let inner = Inner { week: m.week, plan: m.plan, items, lists: m.lists };
        let s = OfflineStore { dir: RwLock::new(dir), manifest, copying: Prop::new(String::new()), inner: Mutex::new(inner), running: AtomicBool::new(false), again: AtomicBool::new(false), state: Prop::new(Summary::default()) };
        // Songs saved before the folder could be chosen are still in the app's own folder: move them.
        let old = app_dir;
        if s.dir() != old && s.inner.lock().unwrap().items.values().any(|i| old.join(&i.file).exists()) {
            s.gather_from(&old);
        }
        s.rename_old();
        s.publish(false, "");
        s
    }

    /// Liked songs' total time (playlist songs don't count).
    fn liked_ms(&self) -> i64 {
        self.inner.lock().unwrap().items.values().filter(|i| !i.playlist).map(|i| i.duration_ms).sum()
    }

    /// Brings the liked set up to the chosen time and the chosen playlists up to date. Blocks.
    pub fn refresh(&self, e: &Engine) {
        if self.running.swap(true, Ordering::SeqCst) {
            self.again.store(true, Ordering::SeqCst);
            return;
        }
        loop {
            self.again.store(false, Ordering::SeqCst);
            self.refresh_once(e);
            if !self.again.load(Ordering::SeqCst) || !e.prefs.offline_enabled() {
                break;
            }
        }
        self.running.store(false, Ordering::SeqCst);
        self.publish(false, "");
    }

    fn refresh_once(&self, e: &Engine) {
        let now = current_week();
        let week = self.inner.lock().unwrap().week.clone();
        let library: Vec<String> = shuffled(&e.library.get()).iter().map(Track::id).collect();
        if week != now && !library.is_empty() {
            self.start_week(&now, library.clone());
        } else if !library.is_empty() {
            // A plan made while the library was empty (or used up) gets new songs.
            let mut g = self.inner.lock().unwrap();
            let left = g.plan.iter().filter(|id| !g.items.contains_key(*id)).count();
            if left == 0 {
                let have: HashSet<String> = g.plan.iter().cloned().collect();
                g.plan.extend(library.into_iter().filter(|id| !have.contains(id)));
                drop(g);
                self.save();
            }
        }

        // The chosen playlists: read their songs (when online) and mark the saved ones.
        let chosen = chosen_lists();
        let all = e.playlists.get();
        let mut want: Vec<Track> = vec![];
        {
            let mut fresh: HashMap<String, Vec<String>> = HashMap::new();
            for id in &chosen {
                let known = self.inner.lock().unwrap().lists.get(id).cloned();
                let tracks = match all.iter().find(|p| &p.id == id) {
                    Some(p) if is_online() => e.playlist_tracks(p),
                    _ => vec![],
                };
                if tracks.is_empty() {
                    // Can't read it now: keep what is known about it.
                    if let Some(k) = known {
                        fresh.insert(id.clone(), k);
                    }
                    continue;
                }
                fresh.insert(id.clone(), tracks.iter().map(Track::id).collect());
                want.extend(tracks);
            }
            let keep: HashSet<String> = fresh.values().flatten().cloned().collect();
            let mut g = self.inner.lock().unwrap();
            g.lists = fresh;
            for (id, it) in g.items.iter_mut() {
                it.playlist = keep.contains(id);
            }
            drop(g);
        }
        // Songs no longer in any chosen playlist (and not in this week's liked set) go; then the
        // liked set is cut down to the chosen time.
        self.trim();
        // Songs saved before as .m4a or .webm become .mp3 too.
        self.convert_old();
        self.tag_old();

        let (target, _) = limits();
        let plan = self.inner.lock().unwrap().plan.clone();
        let mut failed = 0;
        let mut waiting = false;
        for id in plan {
            if !e.prefs.offline_enabled() || self.liked_ms() >= target || !is_online() || failed >= 20 || self.again.load(Ordering::SeqCst) {
                break;
            }
            if self.inner.lock().unwrap().items.contains_key(&id) {
                continue;
            }
            let Some(t) = e.track_of(Some(&id)) else { continue };
            self.publish(true, &format!("Downloading “{}”…", t.title));
            match self.download_one(e, &t, false) {
                Got::Ok => {}
                Got::Fail => failed += 1,
                Got::Wait => {
                    waiting = true;
                    break;
                }
            }
        }

        let mut failed = 0;
        let mut seen = HashSet::new();
        for t in want {
            let id = t.id();
            if !seen.insert(id.clone()) || self.inner.lock().unwrap().items.contains_key(&id) {
                continue;
            }
            if waiting || !e.prefs.offline_enabled() || !is_online() || failed >= 20 || self.again.load(Ordering::SeqCst) {
                break;
            }
            self.publish(true, &format!("Downloading “{}” (playlist)…", t.title));
            match self.download_one(e, &t, true) {
                Got::Ok => {}
                Got::Fail => failed += 1,
                Got::Wait => break,
            }
        }

        let g = self.inner.lock().unwrap();
        log::i("Offline", format!("week {}: {} songs ({} from playlists), {} min", g.week, g.items.len(), g.items.values().filter(|i| i.playlist).count(), g.items.values().map(|i| i.duration_ms).sum::<i64>() / 60000));
    }

    /// Deletes songs that are no longer wanted: playlist leftovers that aren't in this week's
    /// liked set, and liked songs over the chosen time.
    fn trim(&self) {
        let (_, max) = limits();
        let mut g = self.inner.lock().unwrap();
        let plan: Vec<String> = g.plan.clone();
        let in_plan: HashSet<&String> = plan.iter().collect();
        let mut gone: Vec<Item> = vec![];
        let drop_ids: Vec<String> = g.items.iter().filter(|(id, i)| !i.playlist && !in_plan.contains(id)).map(|(id, _)| id.clone()).collect();
        for id in drop_ids {
            gone.extend(g.items.remove(&id));
        }
        // Over the time: keep the songs earliest in the plan.
        let mut total = 0;
        for id in &plan {
            let Some(i) = g.items.get(id) else { continue };
            if i.playlist {
                continue;
            }
            total += i.duration_ms;
            if total > max {
                gone.extend(g.items.remove(id));
            }
        }
        drop(g);
        if gone.is_empty() {
            return;
        }
        for i in &gone {
            let _ = std::fs::remove_file(self.dir().join(&i.file));
            if let Some(a) = &i.art_file {
                let _ = std::fs::remove_file(self.dir().join(a));
            }
        }
        log::i("Offline", format!("deleted {} songs no longer wanted", gone.len()));
        self.save();
    }

    /// True when the offline list wants id and doesn't have it yet (for saving it while it plays).
    pub fn wants(&self, id: &str) -> bool {
        if !engine().prefs.offline_enabled() {
            return false;
        }
        let g = self.inner.lock().unwrap();
        if g.items.contains_key(id) {
            return false;
        }
        if g.lists.values().any(|l| l.iter().any(|x| x == id)) {
            return true;
        }
        if !g.plan.iter().any(|x| x == id) {
            return false;
        }
        drop(g);
        self.liked_ms() < limits().1
    }

    /// Turns songs saved in another format (.m4a, .webm) into .mp3, one at a time. Blocks.
    fn convert_old(&self) {
        let old: Vec<(String, String)> = self.inner.lock().unwrap().items.iter().filter(|(_, i)| i.ext != "mp3").map(|(id, i)| (id.clone(), i.file.clone())).collect();
        let playing = crate::audio::player::player().now.with(|n| n.track.as_ref().map(|t| t.id()));
        let total = old.len();
        for (k, (id, file)) in old.into_iter().enumerate() {
            if !engine().prefs.offline_enabled() || self.again.load(Ordering::SeqCst) {
                break;
            }
            if playing.as_deref() == Some(id.as_str()) {
                continue;
            }
            self.publish(true, &format!("Turning saved songs into MP3 ({} of {total})…", k + 1));
            let dir = self.dir();
            let Some(new) = make_mp3(&dir, &file) else { continue };
            if let Some(i) = self.inner.lock().unwrap().items.get_mut(&id) {
                i.file = new;
                i.ext = "mp3".into();
                i.tagged = false;
            }
            self.save();
        }
        if total > 0 {
            log::i("Offline", format!("turned {total} saved songs into mp3"));
        }
    }

    /// Puts the name, artist and cover inside a saved song's file, so other players show them. The
    /// work is done on a copy, which takes the song's place only when this app can read it.
    fn tag_saved(&self, id: &str) -> bool {
        let Some(i) = self.inner.lock().unwrap().items.get(id).cloned() else { return false };
        let f = self.dir().join(&i.file);
        if i.tagged || !matches!(i.ext.as_str(), "mp3" | "m4a") || !f.exists() {
            return false;
        }
        let part = self.dir().join(format!("{}.part", i.file));
        let art = i.art_file.as_ref().and_then(|a| cover_bytes(&self.dir().join(a)));
        let ok = std::fs::copy(&f, &part).is_ok()
            && if i.ext == "mp3" { tag_mp3(&part, &i.track.title, &i.track.artist, art) } else { tag_m4a(&part, &i.track.title, &i.track.artist, art) }
            && std::fs::read(&part).is_ok_and(|d| crate::audio::output::Song::open(d, &i.ext, i.duration_ms).is_ok())
            && std::fs::rename(&part, &f).is_ok();
        if !ok {
            let _ = std::fs::remove_file(&part);
            log::w("Offline", "couldn't put the name inside a saved song");
            return false;
        }
        if let Some(x) = self.inner.lock().unwrap().items.get_mut(id) {
            x.tagged = true;
        }
        self.save();
        true
    }

    /// [`tag_saved`] for the songs saved by older versions. Blocks.
    fn tag_old(&self) {
        let ids: Vec<String> = self.inner.lock().unwrap().items.iter().filter(|(_, i)| !i.tagged && i.ext != "webm").map(|(id, _)| id.clone()).collect();
        if !ids.is_empty() {
            let n = ids.iter().filter(|id| self.tag_saved(id)).count();
            log::i("Offline", format!("put the name, artist and cover inside {n} of {} saved songs", ids.len()));
        }
    }

    /// Adds a song the app made (saved while playing, or recorded) as a downloaded song.
    pub fn add_recorded(&self, id: &str, m4a: &std::path::Path, duration_ms: i64, how: &str) -> bool {
        let Some(t) = engine().track_of(Some(id)) else { return false };
        if self.inner.lock().unwrap().items.contains_key(id) {
            return true;
        }
        let base = self.free_base(&self.dir(), &t);
        let ext = m4a.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "m4a".into());
        let file = format!("{base}.{ext}");
        let folder = self.dir();
        if std::fs::copy(m4a, folder.join(&file)).is_err() {
            crate::core::debuglog::error("downloads", "couldn't keep the song", Some(&t), &[]);
            return false;
        }
        let mut art = None;
        if let Some(url) = t.art.as_deref().filter(|u| u.starts_with("http")) {
            if let Ok(b) = engine().http.get(url).send().and_then(|r| r.bytes()) {
                let name = format!("{base}.jpg");
                if std::fs::write(folder.join(&name), &b).is_ok() {
                    art = Some(name);
                }
            }
        }
        let mut g = self.inner.lock().unwrap();
        let playlist = g.lists.values().any(|l| l.iter().any(|x| x == id));
        let old = g.items.insert(id.to_string(), Item { track: t.clone(), file, art_file: art, duration_ms, gain_db: 0.0, ext, playlist, tagged: false });
        drop(g);
        self.delete_replaced(old);
        self.save();
        self.tag_saved(id);
        crate::core::debuglog::info("downloads", &format!("kept a song ({how})"), Some(&t), &[]);
        true
    }

    /// Signed in and YouTube refuses the fast way too: the hidden page records the song (slow mode).
    fn record_one(&self, e: &Engine, t: &Track) -> Got {
        use crate::core::fastdl::{keep_recording, report, Way};
        let id = t.id();
        if !e.yt.signed_in() || !crate::audio::web::usable() {
            return Got::Fail;
        }
        let Some(vid) = e.web_video_id(&id) else { return Got::Fail };
        if crate::audio::player::player().is_playing() {
            return Got::Wait;
        }
        self.publish(true, &format!("Recording “{}” in the background (slow mode)…", t.title));
        let stop = || !e.prefs.offline_enabled() || self.again.load(Ordering::SeqCst);
        match crate::audio::web::record(&vid, &stop) {
            Ok((pcm, rate)) => {
                if keep_recording(&id, &pcm, rate, "recorded", Way::Record) {
                    Got::Ok
                } else {
                    Got::Fail
                }
            }
            Err(w) if w == "music is playing" => Got::Wait,
            Err(w) if w == "stopped" => Got::Fail,
            Err(w) => {
                report(Way::Record, false, &w);
                Got::Fail
            }
        }
    }

    fn download_one(&self, e: &Engine, t: &Track, playlist: bool) -> Got {
        let id = t.id();
        let Some(s) = e.resolve_online(&id) else { return self.record_one(e, t) };
        if !playlist && s.duration_ms > 0 && self.liked_ms() + s.duration_ms > limits().1 {
            return Got::Fail;
        }
        let Some(got) = crate::audio::fetch::fetch(e, &id) else { return Got::Fail };
        let base = self.free_base(&self.dir(), t);
        let mut file = format!("{base}.{}", got.ext);
        let folder = self.dir();
        let part = folder.join(format!("{file}.part"));
        if std::fs::write(&part, &got.data).is_err() || std::fs::rename(&part, folder.join(&file)).is_err() {
            let _ = std::fs::remove_file(&part);
            return Got::Fail;
        }
        // Kept as .mp3, so any music or video player can use it (the original stays if that fails).
        let mut ext = got.ext.clone();
        if let Some(f) = make_mp3(&folder, &file) {
            file = f;
            ext = "mp3".into();
        }
        let mut art = None;
        if let Some(url) = t.art.as_deref().filter(|u| !u.is_empty() && u.starts_with("http")) {
            if let Ok(r) = e.http.get(url).send() {
                if let Ok(b) = r.bytes() {
                    let name = format!("{base}.jpg");
                    if std::fs::write(folder.join(&name), &b).is_ok() {
                        art = Some(name);
                    }
                }
            }
        }
        // The folder was changed while this song downloaded: put it in the new one.
        if folder != self.dir() {
            let mut i = Item { track: t.clone(), file, art_file: art, duration_ms: 0, gain_db: 0.0, ext: ext.clone(), playlist, tagged: false };
            self.move_item(&mut i, &folder, &self.dir());
            file = i.file;
            art = i.art_file;
        }
        let kb = std::fs::metadata(self.dir().join(&file)).map(|m| m.len() as usize).unwrap_or(got.data.len()) / 1024;
        let dur = if s.duration_ms > 0 { s.duration_ms } else { got.duration_ms };
        let old = self.inner.lock().unwrap().items.insert(id.clone(), Item { track: t.clone(), file, art_file: art, duration_ms: dur, gain_db: s.gain_db, ext, playlist, tagged: false });
        self.delete_replaced(old);
        self.save();
        self.tag_saved(&id);
        log::i("Offline", format!("saved a song ({kb} KB)"));
        Got::Ok
    }

    /// A new week: last week's liked songs go (playlist songs stay).
    fn start_week(&self, week: &str, plan: Vec<String>) {
        let mut g = self.inner.lock().unwrap();
        let old: Vec<String> = g.items.iter().filter(|(_, i)| !i.playlist).map(|(id, _)| id.clone()).collect();
        log::i("Offline", format!("new week {week}: clearing {} old songs", old.len()));
        for id in old {
            if let Some(i) = g.items.remove(&id) {
                let _ = std::fs::remove_file(self.dir().join(&i.file));
                if let Some(a) = &i.art_file {
                    let _ = std::fs::remove_file(self.dir().join(a));
                }
            }
        }
        g.week = week.into();
        g.plan = plan;
        drop(g);
        self.save();
    }

    /// Deletes the saved songs and covers (only the app's own files: the folder may be shared).
    fn delete_files(&self, manifest_too: bool) {
        let d = self.dir();
        for i in self.inner.lock().unwrap().items.values() {
            let _ = std::fs::remove_file(d.join(&i.file));
            if let Some(a) = &i.art_file {
                let _ = std::fs::remove_file(d.join(a));
            }
        }
        if manifest_too {
            let _ = std::fs::remove_file(&self.manifest);
        }
    }

    /// Turns offline music off: deletes everything.
    pub fn clear(&self) {
        self.delete_files(true);
        let mut g = self.inner.lock().unwrap();
        g.items.clear();
        g.plan.clear();
        g.week.clear();
        g.lists.clear();
        drop(g);
        self.publish(false, "");
    }

    fn publish(&self, busy: bool, note: &str) {
        let g = self.inner.lock().unwrap();
        let lists = g.lists.iter().map(|(id, songs)| (id.clone(), (songs.iter().filter(|s| g.items.contains_key(*s)).count(), songs.len()))).collect();
        let bytes: u64 = g.items.values().map(|i| std::fs::metadata(self.dir().join(&i.file)).map(|m| m.len()).unwrap_or(0)).sum();
        let s = Summary {
            songs: g.items.len(),
            minutes: g.items.values().map(|i| i.duration_ms).sum::<i64>() / 60000,
            liked_minutes: g.items.values().filter(|i| !i.playlist).map(|i| i.duration_ms).sum::<i64>() / 60000,
            busy,
            note: note.into(),
            lists,
            megabytes: bytes / 1_048_576,
        };
        drop(g);
        self.state.set(s);
    }

    fn save(&self) {
        let g = self.inner.lock().unwrap();
        let m = Manifest { week: g.week.clone(), plan: g.plan.clone(), items: g.items.values().cloned().collect(), lists: g.lists.clone() };
        drop(g);
        if let Ok(s) = serde_json::to_string(&m) {
            let tmp = self.manifest.with_extension("json.part");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &self.manifest);
            }
        }
        self.publish(self.running.load(Ordering::SeqCst), "");
    }
}

impl OfflineStore {
    pub fn dir(&self) -> PathBuf {
        self.dir.read().unwrap().clone()
    }

    /// Moves the saved songs into another folder and keeps them there from now on. Blocks.
    pub fn move_to(&self, to: PathBuf) {
        if to == self.dir() || std::fs::create_dir_all(&to).is_err() {
            return;
        }
        let from = std::mem::replace(&mut *self.dir.write().unwrap(), to.clone());
        engine().prefs.set_offline_dir(&if to == default_dir() { String::new() } else { to.display().to_string() });
        self.copying.set("Moving your downloaded songs…".into());
        let n = self.gather_from(&from);
        log::i("Offline", format!("moved {n} songs to the new folder"));
        self.copying.set(format!("Moved {n} songs to the new folder."));
        self.publish(self.running.load(Ordering::SeqCst), "");
    }

    /// Moves this store's songs found in another folder into the current one.
    fn gather_from(&self, from: &std::path::Path) -> usize {
        let to = self.dir();
        let ids: Vec<String> = self.inner.lock().unwrap().items.iter().filter(|(_, i)| from.join(&i.file).exists()).map(|(id, _)| id.clone()).collect();
        ids.iter().filter(|id| self.move_saved(id, from, &to)).count()
    }

    /// [`move_item`] for a song in the list. The list isn't held while a file is copied (that can
    /// take long to a USB drive).
    fn move_saved(&self, id: &str, from: &std::path::Path, to: &std::path::Path) -> bool {
        let Some(mut i) = self.inner.lock().unwrap().items.get(id).cloned() else { return false };
        if !self.move_item(&mut i, from, to) {
            return false;
        }
        if let Some(x) = self.inner.lock().unwrap().items.get_mut(id) {
            x.file = i.file;
            x.art_file = i.art_file;
        }
        self.save();
        true
    }

    /// The same song was saved twice at once (downloaded while it also played): the first copy goes.
    fn delete_replaced(&self, old: Option<Item>) {
        for f in old.into_iter().flat_map(|i| std::iter::once(i.file).chain(i.art_file)) {
            let _ = std::fs::remove_file(self.dir().join(f));
        }
    }

    /// Moves one song and its cover to another folder, or gives them their "Artist - Song" name
    /// in the same one. False (nothing changed) if the song file couldn't be moved.
    fn move_item(&self, i: &mut Item, from: &std::path::Path, to: &std::path::Path) -> bool {
        let base = self.free_base(to, &i.track);
        let file = format!("{base}.{}", i.ext);
        if !move_file(&from.join(&i.file), &to.join(&file)) {
            return false;
        }
        i.file = file;
        if let Some(a) = &i.art_file {
            let art = format!("{base}.jpg");
            if move_file(&from.join(a), &to.join(&art)) {
                i.art_file = Some(art);
            }
        }
        true
    }

    /// The name (without .mp3 or .jpg) for a song's files in a folder: "Artist - Song", with a
    /// number after it when that is taken. The folder may hold the user's own music, so a file
    /// that is already there is never written over.
    fn free_base(&self, dir: &std::path::Path, t: &Track) -> String {
        let base = song_name(t);
        let taken = |b: &str| ["mp3", "m4a", "webm", "jpg"].iter().any(|e| dir.join(format!("{b}.{e}")).exists());
        if !taken(&base) {
            return base;
        }
        (2..).map(|n| format!("{base} ({n})")).find(|b| !taken(b)).unwrap()
    }

    /// Songs saved by older versions are named after their YouTube or Spotify code: gives them and
    /// their covers the "Artist - Song" name.
    fn rename_old(&self) {
        let ids: Vec<String> = self.inner.lock().unwrap().items.iter().filter(|(id, i)| i.file.rsplit_once('.').is_some_and(|(b, _)| b == code_name(id))).map(|(id, _)| id.clone()).collect();
        let dir = self.dir();
        let n = ids.iter().filter(|id| self.move_saved(id, &dir, &dir)).count();
        if !ids.is_empty() {
            log::i("Offline", format!("renamed {n} of {} saved songs to \"Artist - Song\"", ids.len()));
        }
    }

    /// Copies the saved songs to a folder (an SD card, a USB drive, another computer's shared
    /// folder), named "Artist - Title", with the name, artist and cover inside each file, plus a
    /// playlist file listing them. Songs already there are skipped. Blocks.
    pub fn copy_to(&self, to: PathBuf) {
        if std::fs::create_dir_all(&to).is_err() {
            self.copying.set("Couldn't open that folder.".into());
            return;
        }
        let from = self.dir();
        let items: Vec<Item> = self.inner.lock().unwrap().items.values().cloned().collect();
        let total = items.len();
        let (mut done, mut skipped, mut failed) = (0, 0, 0);
        let mut list = String::from("#EXTM3U\n");
        for (k, i) in items.iter().enumerate() {
            self.copying.set(format!("Copying {} of {total}: “{}”…", k + 1, i.track.title));
            let src = from.join(&i.file);
            if !src.exists() {
                failed += 1;
                continue;
            }
            let name = format!("{}.{}", song_name(&i.track), i.ext);
            let dst = to.join(&name);
            list.push_str(&format!("#EXTINF:{},{} - {}\n{name}\n", i.duration_ms / 1000, i.track.artist, i.track.title));
            if dst.exists() {
                skipped += 1;
                continue;
            }
            let part = to.join(format!("{name}.part"));
            if std::fs::copy(&src, &part).is_err() {
                let _ = std::fs::remove_file(&part);
                failed += 1;
                continue;
            }
            let art = i.art_file.as_ref().and_then(|a| cover_bytes(&from.join(a)));
            if i.ext == "m4a" {
                tag_m4a(&part, &i.track.title, &i.track.artist, art);
            } else if i.ext == "mp3" {
                tag_mp3(&part, &i.track.title, &i.track.artist, art);
            }
            if std::fs::rename(&part, &dst).is_ok() {
                done += 1;
            } else {
                let _ = std::fs::remove_file(&part);
                failed += 1;
            }
        }
        let _ = std::fs::write(to.join("Nightstand songs.m3u8"), list);
        let mut msg = format!("Copied {done} songs");
        if skipped > 0 {
            msg += &format!(", {skipped} were already there");
        }
        if failed > 0 {
            msg += &format!(", {failed} couldn't be copied");
        }
        log::i("Offline", &msg);
        self.copying.set(msg + ".");
    }
}

/// The folder chosen in Settings, or the default.
fn chosen_dir() -> PathBuf {
    let p = engine().prefs.offline_dir();
    if p.trim().is_empty() { default_dir() } else { PathBuf::from(p) }
}

/// Music\Nightstand in the user's folder: easy to find and copy from.
pub fn default_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(super::prefs::dir).join("Music").join("Nightstand")
}

/// Moves a file (copying it when the folders are on different drives).
fn move_file(from: &std::path::Path, to: &std::path::Path) -> bool {
    if std::fs::rename(from, to).is_ok() {
        return true;
    }
    if std::fs::copy(from, to).is_ok() {
        let _ = std::fs::remove_file(from);
        return true;
    }
    false
}

/// A name that is allowed for a file on Windows, SD cards and phones.
fn file_name(s: &str) -> String {
    let clean: String = s.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches('.').to_string();
    clean.chars().take(120).collect::<String>().trim_end_matches([' ', '.']).to_string()
}

/// "Artist - Song", as allowed for a file name.
fn song_name(t: &Track) -> String {
    let (a, s) = (t.artist.trim(), t.title.trim());
    let n = file_name(&if a.is_empty() { s.to_string() } else { format!("{a} - {s}") });
    if n.is_empty() { code_name(&t.id()) } else { n }
}

/// The name older versions gave a song's files: its YouTube or Spotify code.
fn code_name(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// Turns a downloaded song file (in folder) into an .mp3 next to it and deletes the original.
/// Returns the new file's name, or None (the original stays) if Windows couldn't convert it.
fn make_mp3(folder: &std::path::Path, file: &str) -> Option<String> {
    let src = folder.join(file);
    let name = format!("{}.mp3", file.rsplit_once('.').map_or(file, |(b, _)| b));
    let tmp = folder.join(format!("{name}.part.mp3"));
    match crate::core::fastdl::to_mp3(&src, &tmp) {
        Ok(()) if std::fs::metadata(&tmp).is_ok_and(|m| m.len() > 10_000) => {
            if std::fs::rename(&tmp, folder.join(&name)).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return None;
            }
            let _ = std::fs::remove_file(&src);
            Some(name)
        }
        r => {
            let _ = std::fs::remove_file(&tmp);
            log::w("Offline", format!("couldn't make an mp3 of {file}: {r:?}"));
            None
        }
    }
}

/// A saved cover as JPEG or PNG (some are WebP, which other players can't read inside a song).
fn cover_bytes(path: &std::path::Path) -> Option<Vec<u8>> {
    let b = std::fs::read(path).ok()?;
    if b.starts_with(&[0xFF, 0xD8]) || b.starts_with(&[0x89, b'P']) {
        return Some(b);
    }
    let img = image::load_from_memory(&b).ok()?.into_rgb8();
    let mut out = vec![];
    img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)).ok()?;
    Some(out)
}

/// Writes the song's name, artist and cover into an .mp3 file (an ID3v2.3 tag in front of it),
/// so phones and players show them.
fn tag_mp3(path: &std::path::Path, title: &str, artist: &str, art: Option<Vec<u8>>) -> bool {
    let Ok(mut audio) = std::fs::read(path) else { return false };
    // Drop a tag that is already there.
    if audio.len() > 10 && &audio[..3] == b"ID3" {
        let n = audio[6..10].iter().fold(0usize, |a, b| (a << 7) | (*b as usize & 0x7F));
        audio.drain(..(10 + n).min(audio.len()));
    }
    fn frame(out: &mut Vec<u8>, id: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(body);
    }
    fn text(s: &str) -> Vec<u8> {
        // UTF-16 with a byte-order mark (encoding 1), which every player reads.
        let mut b = vec![1u8, 0xFF, 0xFE];
        for u in s.encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        b
    }
    let mut frames = Vec::new();
    frame(&mut frames, b"TIT2", &text(title));
    frame(&mut frames, b"TPE1", &text(artist));
    if let Some(img) = art {
        let mime: &[u8] = if img.starts_with(&[0x89, b'P']) { b"image/png" } else { b"image/jpeg" };
        let mut body = vec![0u8];
        body.extend_from_slice(mime);
        body.extend_from_slice(&[0, 3, 0]);
        body.extend_from_slice(&img);
        frame(&mut frames, b"APIC", &body);
    }
    let n = frames.len();
    let size = [((n >> 21) & 0x7F) as u8, ((n >> 14) & 0x7F) as u8, ((n >> 7) & 0x7F) as u8, (n & 0x7F) as u8];
    let mut out = Vec::with_capacity(10 + n + audio.len());
    out.extend_from_slice(b"ID3\x03\x00\x00");
    out.extend_from_slice(&size);
    out.extend_from_slice(&frames);
    out.extend_from_slice(&audio);
    if let Err(e) = std::fs::write(path, out) {
        log::w("Offline", format!("couldn't add the song's name to the copy: {e}"));
        return false;
    }
    true
}

/// Writes the song's name, artist and cover into an .m4a file, so phones and players show them.
fn tag_m4a(path: &std::path::Path, title: &str, artist: &str, art: Option<Vec<u8>>) -> bool {
    let Ok(mut tag) = mp4ameta::Tag::read_from_path(path) else { return false };
    tag.set_title(title);
    tag.set_artist(artist);
    match art {
        Some(b) if b.starts_with(&[0xFF, 0xD8]) => tag.set_artwork(mp4ameta::Img::jpeg(b)),
        Some(b) if b.starts_with(&[0x89, b'P', b'N', b'G']) => tag.set_artwork(mp4ameta::Img::png(b)),
        _ => {}
    }
    if let Err(e) = tag.write_to_path(path) {
        log::w("Offline", format!("couldn't add the song's name to the copy: {e}"));
        return false;
    }
    true
}

impl OfflineSource for OfflineStore {
    fn same_song(&self, t: &Track) -> Option<String> {
        // Title and first artist, lower-cased, letters and digits only (keeps "(Remix)" etc. apart).
        fn key(t: &Track) -> String {
            let a = t.artist.split(',').next().unwrap_or("").split('&').next().unwrap_or("").split(" feat").next().unwrap_or("");
            format!("{}|{}", t.title, a).to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == '|').collect()
        }
        let g = self.inner.lock().unwrap();
        if let Some(v) = &t.video_id {
            if let Some((id, _)) = g.items.iter().find(|(_, i)| i.track.video_id.as_ref() == Some(v)) {
                return Some(id.clone());
            }
        }
        let k = key(t);
        g.items.iter().find(|(_, i)| key(&i.track) == k).map(|(id, _)| id.clone())
    }

    fn local_file(&self, id: &str) -> Option<PathBuf> {
        let g = self.inner.lock().unwrap();
        let p = self.dir().join(&g.items.get(id)?.file);
        p.exists().then_some(p)
    }

    fn info(&self, id: &str) -> Option<(f32, i64, String)> {
        self.inner.lock().unwrap().items.get(id).map(|i| (i.gain_db, i.duration_ms, i.ext.clone()))
    }

    fn tracks(&self) -> Vec<Track> {
        let g = self.inner.lock().unwrap();
        g.items
            .values()
            .filter(|i| self.dir().join(&i.file).exists())
            .map(|i| {
                let mut t = i.track.clone();
                if let Some(a) = &i.art_file {
                    let p = self.dir().join(a);
                    if p.exists() {
                        t.art = Some(format!("file:///{}", p.display().to_string().replace('\\', "/")));
                    }
                }
                t
            })
            .collect()
    }
}

/// Test of the saved files (`--nametest`): opens the saved songs (which renames old ones), makes
/// them .mp3 with the names inside, and lists them. Run it with LOCALAPPDATA and USERPROFILE set to a folder with copies.
pub fn name_test() -> String {
    let s = offline();
    s.tag_old();
    s.convert_old();
    s.tag_old();
    let mut l: Vec<String> = s.inner.lock().unwrap().items.values().map(|i| format!("{} | {} | {} | tagged {}", i.file, i.art_file.as_deref().unwrap_or("no cover"), s.dir().join(&i.file).exists(), i.tagged)).collect();
    l.sort();
    format!("folder: {}\n{}", s.dir().display(), l.join("\n"))
}

/// Test of the .mp3 saving (`--mp3test <song file>`): copies the song to the temp folder, makes
/// an .mp3 of the copy, tags it and checks this app's player can read it. Never touches the original.
pub fn mp3_test(src: &std::path::Path) -> String {
    let dir = std::env::temp_dir().join("nightstand-mp3test");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "song.m4a".into());
    if let Err(e) = std::fs::copy(src, dir.join(&name)) {
        return format!("couldn't copy: {e}");
    }
    let t0 = std::time::Instant::now();
    let Some(mp3) = make_mp3(&dir, &name) else { return "couldn't make the mp3".into() };
    let secs = t0.elapsed().as_secs_f32();
    let p = dir.join(&mp3);
    let before = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
    tag_mp3(&p, "Test Title", "Test Artist", None);
    let after = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
    let data = std::fs::read(&p).unwrap_or_default();
    let head = String::from_utf8_lossy(&data[..3.min(data.len())]).to_string();
    let open = crate::audio::output::Song::open(data, "mp3", 0).map(|_| "plays").unwrap_or_else(|e| { let _ = e; "can't play" });
    let orig_gone = !dir.join(&name).exists();
    format!("made {mp3} in {secs:.1} s: {} KB (tag changed it by {} bytes, starts with {head}); player: {open}; original copy removed: {orig_gone}", after / 1024, after as i64 - before as i64)
}
