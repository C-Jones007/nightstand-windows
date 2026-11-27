//! About 1.5–2 hours of your liked songs kept on this PC, for when there's no internet. Each
//! new week a fresh set is picked and last week's files are deleted (~100–130 MB). Same files
//! and manifest as the C# app's OfflineStore (%LOCALAPPDATA%\Nightstand\offline).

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

pub const TARGET_MS: i64 = 105 * 60_000;
pub const MAX_MS: i64 = 120 * 60_000;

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
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Summary {
    pub songs: usize,
    pub minutes: i64,
    pub busy: bool,
    pub note: String,
}

struct Inner {
    week: String,
    plan: Vec<String>,
    items: HashMap<String, Item>,
}

pub struct OfflineStore {
    dir: PathBuf,
    manifest: PathBuf,
    inner: Mutex<Inner>,
    running: AtomicBool,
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
        let s = OfflineStore { dir, manifest, inner: Mutex::new(Inner { week: m.week, plan: m.plan, items }), running: AtomicBool::new(false), state: Prop::new(Summary::default()) };
        s.publish(false, "");
        s
    }

    fn total_ms(&self) -> i64 {
        self.inner.lock().unwrap().items.values().map(|i| i.duration_ms).sum()
    }

    /// Brings this week's set up to about 1 h 45 min of music. Blocks.
    pub fn refresh(&self, e: &Engine) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let now = current_week();
        let week = self.inner.lock().unwrap().week.clone();
        let library: Vec<String> = shuffled(&e.library.get()).iter().map(Track::id).collect();
        if library.is_empty() {
            self.running.store(false, Ordering::SeqCst);
            return;
        }
        if week != now {
            self.start_week(&now, library);
        } else {
            // A plan made while the library was empty (or used up) gets new songs.
            let mut g = self.inner.lock().unwrap();
            let left = g.plan.iter().filter(|id| !g.items.contains_key(*id)).count();
            if left == 0 && !library.is_empty() {
                let have: HashSet<String> = g.plan.iter().cloned().collect();
                g.plan.extend(library.into_iter().filter(|id| !have.contains(id)));
                drop(g);
                self.save();
            }
        }
        let plan = self.inner.lock().unwrap().plan.clone();
        let mut failed = 0;
        for id in plan {
            if !e.prefs.offline_enabled() || self.total_ms() >= TARGET_MS || !is_online() || failed >= 20 {
                break;
            }
            if self.inner.lock().unwrap().items.contains_key(&id) {
                continue;
            }
            let Some(t) = e.track_of(Some(&id)) else { continue };
            self.publish(true, &format!("Downloading “{}”…", t.title));
            if !self.download_one(e, &t) {
                failed += 1;
            }
        }
        let g = self.inner.lock().unwrap();
        log::i("Offline", format!("week {}: {} songs, {} min", g.week, g.items.len(), g.items.values().map(|i| i.duration_ms).sum::<i64>() / 60000));
        drop(g);
        self.running.store(false, Ordering::SeqCst);
        self.publish(false, "");
    }

    fn download_one(&self, e: &Engine, t: &Track) -> bool {
        let id = t.id();
        let Some(s) = e.resolve_online(&id) else { return false };
        if s.duration_ms > 0 && self.total_ms() + s.duration_ms > MAX_MS {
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
        if let Some(url) = t.art.as_deref().filter(|u| !u.is_empty()) {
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
        self.inner.lock().unwrap().items.insert(id, Item { track: t.clone(), file, art_file: art, duration_ms: dur, gain_db: s.gain_db, ext: got.ext });
        self.save();
        log::i("Offline", format!("saved a song ({kb} KB)"));
        true
    }

    fn start_week(&self, week: &str, plan: Vec<String>) {
        let mut g = self.inner.lock().unwrap();
        log::i("Offline", format!("new week {week}: clearing {} old songs", g.items.len()));
        g.items.clear();
        self.delete_files(false);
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
        self.delete_files(true);
        drop(g);
        self.publish(false, "");
    }

    fn publish(&self, busy: bool, note: &str) {
        let g = self.inner.lock().unwrap();
        let s = Summary { songs: g.items.len(), minutes: g.items.values().map(|i| i.duration_ms).sum::<i64>() / 60000, busy, note: note.into() };
        drop(g);
        self.state.set(s);
    }

    fn save(&self) {
        let g = self.inner.lock().unwrap();
        let m = Manifest { week: g.week.clone(), plan: g.plan.clone(), items: g.items.values().cloned().collect() };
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
