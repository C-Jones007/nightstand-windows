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
use std::sync::{Arc, Mutex, OnceLock};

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
    dir: PathBuf,
    manifest: PathBuf,
    inner: Mutex<Inner>,
    running: AtomicBool,
    /// A setting changed while a refresh was running: go round once more.
    again: AtomicBool,
    pub state: Prop<Summary>,
}

static STORE: OnceLock<Arc<OfflineStore>> = OnceLock::new();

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
        let dir = super::prefs::dir().join("offline");
        let _ = std::fs::create_dir_all(&dir);
        let manifest = dir.join("manifest.json");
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
        let s = OfflineStore { dir, manifest, inner: Mutex::new(inner), running: AtomicBool::new(false), again: AtomicBool::new(false), state: Prop::new(Summary::default()) };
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

        let (target, _) = limits();
        let plan = self.inner.lock().unwrap().plan.clone();
        let mut failed = 0;
        for id in plan {
            if !e.prefs.offline_enabled() || self.liked_ms() >= target || !is_online() || failed >= 20 || self.again.load(Ordering::SeqCst) {
                break;
            }
            if self.inner.lock().unwrap().items.contains_key(&id) {
                continue;
            }
            let Some(t) = e.track_of(Some(&id)) else { continue };
            self.publish(true, &format!("Downloading “{}”…", t.title));
            if !self.download_one(e, &t, false) {
                failed += 1;
            }
        }

        let mut failed = 0;
        let mut seen = HashSet::new();
        for t in want {
            let id = t.id();
            if !seen.insert(id.clone()) || self.inner.lock().unwrap().items.contains_key(&id) {
                continue;
            }
            if !e.prefs.offline_enabled() || !is_online() || failed >= 20 || self.again.load(Ordering::SeqCst) {
                break;
            }
            self.publish(true, &format!("Downloading “{}” (playlist)…", t.title));
            if !self.download_one(e, &t, true) {
                failed += 1;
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
            let _ = std::fs::remove_file(self.dir.join(&i.file));
            if let Some(a) = &i.art_file {
                let _ = std::fs::remove_file(self.dir.join(a));
            }
        }
        log::i("Offline", format!("deleted {} songs no longer wanted", gone.len()));
        self.save();
    }

    fn download_one(&self, e: &Engine, t: &Track, playlist: bool) -> bool {
        let id = t.id();
        let Some(s) = e.resolve_online(&id) else { return false };
        if !playlist && s.duration_ms > 0 && self.liked_ms() + s.duration_ms > limits().1 {
            return false;
        }
        let Some(got) = crate::audio::fetch::fetch(e, &id) else { return false };
        let base: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let file = format!("{base}.{}", got.ext);
        let part = self.dir.join(format!("{file}.part"));
        if std::fs::write(&part, &got.data).is_err() || std::fs::rename(&part, self.dir.join(&file)).is_err() {
            let _ = std::fs::remove_file(&part);
            return false;
        }
        let mut art = None;
        if let Some(url) = t.art.as_deref().filter(|u| !u.is_empty() && u.starts_with("http")) {
            if let Ok(r) = e.http.get(url).send() {
                if let Ok(b) = r.bytes() {
                    let name = format!("{base}.jpg");
                    if std::fs::write(self.dir.join(&name), &b).is_ok() {
                        art = Some(name);
                    }
                }
            }
        }
        let kb = got.data.len() / 1024;
        let dur = if s.duration_ms > 0 { s.duration_ms } else { got.duration_ms };
        self.inner.lock().unwrap().items.insert(id, Item { track: t.clone(), file, art_file: art, duration_ms: dur, gain_db: s.gain_db, ext: got.ext, playlist });
        self.save();
        log::i("Offline", format!("saved a song ({kb} KB)"));
        true
    }

    /// A new week: last week's liked songs go (playlist songs stay).
    fn start_week(&self, week: &str, plan: Vec<String>) {
        let mut g = self.inner.lock().unwrap();
        let old: Vec<String> = g.items.iter().filter(|(_, i)| !i.playlist).map(|(id, _)| id.clone()).collect();
        log::i("Offline", format!("new week {week}: clearing {} old songs", old.len()));
        for id in old {
            if let Some(i) = g.items.remove(&id) {
                let _ = std::fs::remove_file(self.dir.join(&i.file));
                if let Some(a) = &i.art_file {
                    let _ = std::fs::remove_file(self.dir.join(a));
                }
            }
        }
        g.week = week.into();
        g.plan = plan;
        drop(g);
        self.save();
    }

    fn delete_files(&self, manifest_too: bool) {
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for f in rd.flatten() {
                if manifest_too || f.path() != self.manifest {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
    }

    /// Turns offline music off: deletes everything.
    pub fn clear(&self) {
        let mut g = self.inner.lock().unwrap();
        g.items.clear();
        g.plan.clear();
        g.week.clear();
        g.lists.clear();
        self.delete_files(true);
        drop(g);
        self.publish(false, "");
    }

    fn publish(&self, busy: bool, note: &str) {
        let g = self.inner.lock().unwrap();
        let lists = g.lists.iter().map(|(id, songs)| (id.clone(), (songs.iter().filter(|s| g.items.contains_key(*s)).count(), songs.len()))).collect();
        let bytes: u64 = g.items.values().map(|i| std::fs::metadata(self.dir.join(&i.file)).map(|m| m.len()).unwrap_or(0)).sum();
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
            let _ = std::fs::write(&self.manifest, s);
        }
        self.publish(self.running.load(Ordering::SeqCst), "");
    }
}

impl OfflineSource for OfflineStore {
    fn local_file(&self, id: &str) -> Option<PathBuf> {
        let g = self.inner.lock().unwrap();
        let p = self.dir.join(&g.items.get(id)?.file);
        p.exists().then_some(p)
    }

    fn info(&self, id: &str) -> Option<(f32, i64, String)> {
        self.inner.lock().unwrap().items.get(id).map(|i| (i.gain_db, i.duration_ms, i.ext.clone()))
    }

    fn tracks(&self) -> Vec<Track> {
        let g = self.inner.lock().unwrap();
        g.items
            .values()
            .filter(|i| self.dir.join(&i.file).exists())
            .map(|i| {
                let mut t = i.track.clone();
                if let Some(a) = &i.art_file {
                    let p = self.dir.join(a);
                    if p.exists() {
                        t.art = Some(format!("file:///{}", p.display().to_string().replace('\\', "/")));
                    }
                }
                t
            })
            .collect()
    }
}
