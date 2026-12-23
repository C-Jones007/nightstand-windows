//! Plays the music. Port of the phone's PlaybackService and the C# Player: a queue of songs
//! fetched only when they are about to play, similar songs mixed in, crossfade between two decks
//! (equal-power curve), loudness leveling, sleep fade-out and alarm fade-in.

use super::fetch;
use super::web;
use super::output::{self, SharedMixer, Song};
use crate::core::engine::{engine, is_online, shuffled, Engine};
use crate::core::debuglog;
use crate::core::log;
use crate::core::prop::Prop;
use crate::core::track::{Source, Track};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// What the screen, tray and widget show.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct NowState {
    pub track: Option<Track>,
    pub is_playing: bool,
    pub play_when_ready: bool,
    pub buffering: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub repeat_one: bool,
    pub index: i32,
    pub count: i32,
}

struct DeckInfo {
    id: Option<String>,
    /// Which load this deck is waiting for (newer loads win).
    token: u64,
    loading: bool,
    /// This deck's share of a crossfade (1 = full).
    xf: f64,
    /// The song comes from YouTube Music's web player (web.rs) number = this deck, because the
    /// normal way couldn't get its audio. Its sound arrives in live.
    web: bool,
    live: Option<Arc<web::Live>>,
}

impl Default for DeckInfo {
    fn default() -> Self {
        DeckInfo { id: None, token: 0, loading: false, xf: 1.0, web: false, live: None }
    }
}

struct Inner {
    queue: Vec<Track>,
    index: i32,
    active: usize,
    decks: [DeckInfo; 2],
    play_when_ready: bool,
    repeat_one: bool,
    errors_in_a_row: i32,
    /// Paused because YouTube is blocking songs: start again by itself when the block ends.
    resume_when_unblocked: bool,
    /// The queue is the downloaded songs, put on because YouTube can't be reached or is blocking.
    downloads_queue: bool,
    own_since_similar: i32,
    /// Some(start, from deck, to deck, next index) while crossfading.
    crossfade: Option<(Instant, usize, usize)>,
    master: f64,
    /// Sleep/alarm fade, 0 = silent … 1 = normal.
    fade: f64,
    fade_job: Option<(Instant, f64, f64, i64, bool)>,
    pending_fade_in_ms: i64,
}

pub struct Player {
    engine: Arc<Engine>,
    mixer: SharedMixer,
    inner: Mutex<Inner>,
    tokens: AtomicU64,
    pub now: Prop<NowState>,
}

static PLAYER: OnceLock<Arc<Player>> = OnceLock::new();

pub fn player() -> &'static Arc<Player> {
    PLAYER.get_or_init(|| {
        let p = Arc::new(Player::new());
        let me = p.clone();
        std::thread::Builder::new().name("player-watch".into()).spawn(move || me.watch()).expect("player thread");
        p
    })
}

fn spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(f);
}

impl Player {
    fn new() -> Self {
        let engine = engine().clone();
        let master = engine.prefs.volume();
        let p = Player {
            mixer: output::start(),
            inner: Mutex::new(Inner {
                queue: vec![],
                index: -1,
                active: 0,
                decks: Default::default(),
                play_when_ready: false,
                repeat_one: false,
                errors_in_a_row: 0,
                resume_when_unblocked: false,
                downloads_queue: false,
                own_since_similar: 0,
                crossfade: None,
                master,
                fade: 1.0,
                fade_job: None,
                pending_fade_in_ms: 0,
            }),
            tokens: AtomicU64::new(1),
            now: Prop::new(NowState::default()),
            engine,
        };
        let e = p.engine.clone();
        e.leveler.on_change(|_| player().apply_volumes());
        p
    }

    // ---- Queue ---------------------------------------------------------------------------

    pub fn queue(&self) -> Vec<Track> {
        self.inner.lock().unwrap().queue.clone()
    }
    /// True while the queue is the downloaded songs put on because YouTube can't be reached.
    pub fn playing_downloads(&self) -> bool {
        self.inner.lock().unwrap().downloads_queue
    }

    pub fn index(&self) -> i32 {
        self.inner.lock().unwrap().index
    }

    /// Replaces the queue and starts playing at start.
    pub fn set_queue(self: &Arc<Self>, tracks: Vec<Track>, start: usize, play: bool) {
        for t in &tracks {
            self.engine.remember(t);
        }
        let mut g = self.inner.lock().unwrap();
        self.cancel_crossfade(&mut g);
        g.queue = tracks;
        g.downloads_queue = false;
        g.repeat_one = false;
        if g.queue.is_empty() {
            g.index = -1;
            let a = g.active;
            self.stop_deck(&mut g, a);
            drop(g);
            self.publish();
            return;
        }
        let i = start.min(g.queue.len() - 1);
        self.load_at(g, i, play);
    }

    /// Plays a song right now, then carries on with the rest of the queue.
    pub fn play_now_and_keep(self: &Arc<Self>, t: Track) {
        self.engine.remember(&t);
        let mut g = self.inner.lock().unwrap();
        let at = ((g.index + 1).max(0) as usize).min(g.queue.len());
        g.queue.insert(at, t);
        self.cancel_crossfade(&mut g);
        self.load_at(g, at, true);
    }

    /// Jumps to the song at i in the queue.
    pub fn jump_to(self: &Arc<Self>, i: usize) {
        let mut g = self.inner.lock().unwrap();
        if i >= g.queue.len() {
            return;
        }
        self.cancel_crossfade(&mut g);
        g.repeat_one = false;
        self.load_at(g, i, true);
    }

    pub fn add_to_queue(&self, more: Vec<Track>) {
        for t in &more {
            self.engine.remember(t);
        }
        self.inner.lock().unwrap().queue.extend(more);
        self.publish();
    }

    fn load_at(self: &Arc<Self>, mut g: std::sync::MutexGuard<'_, Inner>, i: usize, play: bool) {
        g.index = i as i32;
        let t = g.queue[i].clone();
        debuglog::info("song", "now loading", Some(&t), &[("queue_position", format!("{}/{}", i + 1, g.queue.len()))]);
        let a = g.active;
        self.load_deck(&mut g, a, &t, play);
        g.play_when_ready = play;
        drop(g);
        self.apply_volumes();
        self.after_transition();
    }

    /// Puts a song on a deck: fetched into memory on a worker thread, then decoded as it plays.
    fn load_deck(self: &Arc<Self>, g: &mut Inner, deck: usize, t: &Track, play: bool) {
        let token = self.tokens.fetch_add(1, Ordering::Relaxed);
        if g.decks[deck].web {
            web::stop(deck);
        }
        g.decks[deck] = DeckInfo { id: Some(t.id()), token, loading: true, xf: g.decks[deck].xf, web: false, live: None };
        {
            let mut m = self.mixer.lock().unwrap();
            m.decks[deck].song = None;
            m.decks[deck].playing = false;
            m.decks[deck].just_ended = false;
            if deck == g.active {
                m.flush = true; // a new song: stop the old one at once
            }
        }
        let (me, id, title) = (self.clone(), t.id(), t.title.clone());
        spawn(move || {
            let song = fetch::fetch(&me.engine, &id).ok_or_else(|| "couldn't get the audio".to_string()).and_then(|f| {
                let bytes = f.data.len() as i64;
                let song = Song::open(f.data, &f.ext, f.duration_ms)?;
                remember_facts(&id, bytes, song.duration_ms);
                Ok(song)
            });
            // Found before taking the lock (it may have to search YouTube Music).
            let web_vid = if song.is_err() && web::usable() { me.engine.web_video_id(&id) } else { None };
            let mut g = me.inner.lock().unwrap();
            if g.decks[deck].token != token {
                return; // a newer song took this deck meanwhile
            }
            g.decks[deck].loading = false;
            match song {
                Ok(s) => {
                    {
                        let mut m = me.mixer.lock().unwrap();
                        m.decks[deck].song = Some(s);
                        m.decks[deck].just_ended = false;
                        // The active deck follows play/pause; a crossfade's new deck always plays.
                        m.decks[deck].playing = if deck == g.active { g.play_when_ready || play } else { true };
                        if deck == g.active {
                            m.flush = true;
                        }
                    }
                    drop(g);
                    me.apply_volumes();
                    me.publish();
                }
                Err(why) if web_vid.is_some() => {
                    // YouTube wouldn't give the audio (often its bot check on this connection):
                    // YouTube Music's own web player, signed in, still plays it. Its sound comes
                    // here and plays like any song once some has arrived (see web_step).
                    let vid = web_vid.unwrap_or_default();
                    let play = if deck == g.active { g.play_when_ready || play } else { true };
                    g.decks[deck].loading = true;
                    g.decks[deck].web = true;
                    g.decks[deck].live = Some(web::load(deck, &vid, play));
                    // Save while playing (BETA): a wanted song heard to the end becomes a download.
                    if crate::core::offline::offline().wants(&id) {
                        web::keep(deck, &id);
                    }
                    drop(g);
                    log::i("Player", format!("{title}: {why}; playing it through YouTube Music's web player"));
                    debuglog::info("web-player", &format!("{why}; playing it through YouTube Music's web player"), me.engine.track_of(Some(&id)).as_ref(), &[]);
                    me.publish();
                }
                Err(why) => {
                    let active = deck == g.active;
                    drop(g);
                    if active {
                        me.on_failed(&title, &id, &why);
                    }
                }
            }
        });
    }

    fn stop_deck(&self, g: &mut Inner, deck: usize) {
        if g.decks[deck].web {
            web::stop(deck);
            g.decks[deck].web = false;
            g.decks[deck].live = None;
        }
        g.decks[deck].id = None;
        g.decks[deck].loading = false;
        g.decks[deck].token = self.tokens.fetch_add(1, Ordering::Relaxed);
        let mut m = self.mixer.lock().unwrap();
        m.decks[deck].song = None;
        m.decks[deck].playing = false;
        m.decks[deck].just_ended = false;
    }

    fn after_transition(self: &Arc<Self>) {
        self.publish();
        self.top_up_queue(false);
        let me = self.clone();
        spawn(move || me.prefetch_next());
    }

    // ---- Controls ------------------------------------------------------------------------

    pub fn is_playing(&self) -> bool {
        let a = self.inner.lock().unwrap().active;
        self.mixer.lock().unwrap().decks[a].playing
    }

    pub fn play(self: &Arc<Self>) {
        let mut g = self.inner.lock().unwrap();
        if g.queue.is_empty() {
            drop(g);
            let me = self.clone();
            spawn(move || {
                let items = if me.engine.active_playlist.get().is_none() { me.engine.shuffled_library() } else { me.engine.refill_items() };
                if !items.is_empty() {
                    me.set_queue(items, 0, true);
                }
            });
            return;
        }
        let a = g.active;
        g.resume_when_unblocked = false;
        // Nothing loaded, or the song failed to load (no sound to resume): load it again. Before,
        // play did nothing after a failed song, so the button seemed dead.
        let failed = g.decks[a].id.is_some() && !g.decks[a].loading && self.mixer.lock().unwrap().decks[a].song.is_none();
        if g.decks[a].id.is_none() || failed {
            self.engine.yt.try_again_now();
            self.engine.status.set(String::new());
            let i = g.index.max(0) as usize;
            self.load_at(g, i, true);
            return;
        }
        g.play_when_ready = true;
        let xf = g.crossfade.map(|c| c.2);
        {
            let mut m = self.mixer.lock().unwrap();
            if m.decks[a].song.is_some() {
                m.decks[a].playing = true;
                m.flush = true; // skip the silence mixed while paused
            }
            if let Some(to) = xf {
                m.decks[to].playing = true;
            }
        }
        drop(g);
        self.publish();
    }

    pub fn pause(self: &Arc<Self>) {
        let mut g = self.inner.lock().unwrap();
        g.play_when_ready = false;
        self.finish_crossfade_now(&mut g);
        let a = g.active;
        {
            let mut m = self.mixer.lock().unwrap();
            m.decks[a].playing = false;
            m.flush = true; // stop at once, not after the sound mixed ahead
        }
        drop(g);
        self.publish();
    }

    pub fn toggle_play(self: &Arc<Self>) {
        if self.inner.lock().unwrap().play_when_ready {
            self.pause()
        } else {
            self.play()
        }
    }

    /// Next song: crossfades when crossfade is on and music is playing.
    pub fn next(self: &Arc<Self>) {
        let mut g = self.inner.lock().unwrap();
        g.repeat_one = false;
        if g.index + 1 >= g.queue.len() as i32 {
            drop(g);
            self.top_up_queue(true);
            g = self.inner.lock().unwrap();
        }
        if self.crossfade_to(&mut g) {
            return;
        }
        self.cancel_crossfade(&mut g);
        if g.index + 1 < g.queue.len() as i32 {
            let i = (g.index + 1) as usize;
            self.load_at(g, i, true);
        }
    }

    /// Back to the start of the song, or the song before when near its start.
    pub fn previous(self: &Arc<Self>) {
        let mut g = self.inner.lock().unwrap();
        g.repeat_one = false;
        let pos = self.position_of(g.active);
        if pos > 4000 || g.index <= 0 {
            drop(g);
            self.seek_to(0);
            return;
        }
        self.cancel_crossfade(&mut g);
        let i = (g.index - 1) as usize;
        self.load_at(g, i, true);
    }

    fn position_of(&self, deck: usize) -> i64 {
        self.mixer.lock().unwrap().decks[deck].song.as_ref().map(|s| s.position_ms()).unwrap_or(0)
    }

    pub fn seek_to(&self, ms: i64) {
        let a = self.inner.lock().unwrap().active;
        let mut guard = self.mixer.lock().unwrap();
        let m = &mut *guard;
        if let Some(s) = m.decks[a].song.as_mut() {
            s.seek(ms);
            m.flush = true;
        }
        drop(guard);
        self.publish();
    }

    pub fn toggle_repeat(&self) {
        {
            let mut g = self.inner.lock().unwrap();
            g.repeat_one = !g.repeat_one;
        }
        self.publish();
    }

    pub fn set_volume(&self, v: f64) {
        let v = v.clamp(0.0, 1.0);
        self.inner.lock().unwrap().master = v;
        self.engine.prefs.set_volume(v);
        self.apply_volumes();
    }
    /// Silent playback for the audio test (not saved in the settings).
    pub fn mute_for_test(&self) {
        self.inner.lock().unwrap().master = 0.0;
        self.apply_volumes();
    }
    /// A volume for a test (not saved in the settings).
    pub fn set_volume_for_test(&self, v: f64) {
        self.inner.lock().unwrap().master = v.clamp(0.0, 1.0);
        self.apply_volumes();
    }
    pub fn volume(&self) -> f64 {
        self.inner.lock().unwrap().master
    }

    // ---- Events --------------------------------------------------------------------------

    fn on_ended(self: &Arc<Self>) {
        let mut g = self.inner.lock().unwrap();
        let a = g.active;
        // A crossfade is waiting for the next song: it takes over when that is ready.
        if g.crossfade.is_some_and(|c| c.1 == a) {
            return;
        }
        let title = self.engine.track_of(g.decks[a].id.as_deref()).map(|t| t.title).unwrap_or_default();
        log::i("Player", format!("ended {title}"));
        if g.repeat_one {
            drop(g);
            self.seek_to(0);
            self.mixer.lock().unwrap().decks[a].playing = true;
            return;
        }
        if g.index + 1 >= g.queue.len() as i32 {
            drop(g);
            self.top_up_queue(true);
            g = self.inner.lock().unwrap();
        }
        if g.index + 1 < g.queue.len() as i32 {
            let i = (g.index + 1) as usize;
            self.load_at(g, i, true);
        } else {
            g.play_when_ready = false;
            drop(g);
            self.publish();
        }
    }

    fn on_failed(self: &Arc<Self>, title: &str, id: &str, why: &str) {
        log::w("Player", format!("couldn't play {title}: {why}"));
        let track = self.engine.track_of(Some(id));
        // Why, in plain words: what YouTube said, else what the player said.
        let why = self.engine.problem_for(id).unwrap_or_else(|| why.to_string());
        let (pos, count, errors) = {
            let g = self.inner.lock().unwrap();
            (g.index + 1, g.queue.len(), g.errors_in_a_row + 1)
        };
        debuglog::error(
            "song-failed",
            &why,
            track.as_ref(),
            &[("queue_position", format!("{pos}/{count}")), ("errors_in_a_row", errors.to_string()), ("youtube_blocked", self.engine.yt.blocked().to_string())],
        );
        self.engine.forget_stream(Some(id));
        // Downloaded songs to fall back on: only ones from the list you chose (a mood, playlist,
        // album or artist), never your whole library mixed in. With no list, any download.
        let in_list = self.engine.active_playlist.get().is_some();
        let downloads = || -> Vec<Track> {
            let Some(off) = self.engine.offline.get() else { return vec![] };
            let queued: std::collections::HashSet<String> = self.queue().iter().map(Track::id).collect();
            shuffled(&off.tracks().into_iter().filter(|t| !in_list || queued.contains(&t.id())).collect::<Vec<_>>())
        };
        if !is_online() {
            let t = downloads();
            if !t.is_empty() {
                self.engine.report_problem(format!("No internet: playing {} downloaded songs from this list", t.len()));
                debuglog::info("offline", &format!("playing {} downloaded songs", t.len()), None, &[("only_this_list", in_list.to_string())]);
                self.set_queue(t, 0, true);
                self.inner.lock().unwrap().downloads_queue = true;
                return;
            }
        }
        // YouTube is blocking songs from this internet connection: every song would fail the same
        // way, and skipping through them only makes the block last longer. Play the downloaded
        // songs from this list if there are any, else pause and try again by itself when the block ends.
        if self.engine.yt.blocked() {
            let t = downloads();
            if !t.is_empty() {
                log::w("Player", "YouTube is blocking songs: playing the downloaded ones");
                self.engine.report_problem(format!("Couldn't play “{title}”: {why}. Playing the {} downloaded songs from this list.", t.len()));
                self.engine.status.set("YouTube is blocking songs on this internet connection right now. Playing your downloaded songs.".into());
                debuglog::info("block-guard", &format!("playing {} downloaded songs", t.len()), None, &[("only_this_list", in_list.to_string())]);
                self.set_queue(t, 0, true);
                self.inner.lock().unwrap().downloads_queue = true;
                return;
            }
            let mut g = self.inner.lock().unwrap();
            g.play_when_ready = false;
            g.errors_in_a_row = 0;
            g.resume_when_unblocked = true;
            drop(g);
            let mins = self.engine.yt.blocked_minutes().max(1);
            self.engine.report_problem(format!("Paused: YouTube is blocking songs on this internet connection (bot check). Trying again by itself in {mins} min, or press play."));
            self.engine.status.set(format!("YouTube is blocking songs on this internet connection right now. Trying again by itself in {mins} min, or press play."));
            debuglog::info("block-guard", &format!("paused, trying again in {mins} min"), None, &[]);
            self.publish();
            return;
        }
        // One song YouTube won't serve shouldn't stop the music: skip it. Two in a row means
        // something bigger is wrong; skipping on only adds requests, so pause and say why.
        let mut g = self.inner.lock().unwrap();
        g.errors_in_a_row += 1;
        if g.errors_in_a_row <= 2 && g.index + 1 < g.queue.len() as i32 {
            let i = (g.index + 1) as usize;
            self.engine.report_problem(format!("Skipped “{title}”: {why}"));
            debuglog::info("skip", "skipping to the next song", track.as_ref(), &[]);
            self.load_at(g, i, true);
        } else {
            // Giving up: show it as paused (not a pause button with nothing playing) and say why.
            let many = g.errors_in_a_row > 2;
            g.play_when_ready = false;
            g.errors_in_a_row = 0;
            drop(g);
            self.engine.report_problem(if many {
                format!("Paused after songs failed in a row. Last one, “{title}”: {why}. Press play to try again.")
            } else {
                format!("Couldn't play “{title}”: {why}")
            });
            self.engine.status.set(if many { "YouTube isn't letting songs play right now. Press play to try again in a minute.".into() } else { format!("Couldn't play “{title}”") });
            debuglog::info("paused", if many { "paused after songs failed in a row" } else { "end of the list" }, track.as_ref(), &[]);
            self.publish();
        }
    }

    /// Checks 10 times a second: song ended, crossfade steps, fades, position for the screen.
    fn watch(self: Arc<Self>) {
        let mut last_publish = Instant::now();
        let mut last_block_check = Instant::now();
        let mut quiet_since: Option<Instant> = None;
        // The first lookups wait 5 quiet minutes after start, not at once (see Engine::polite_lookup).
        let mut lookups_kicked = Instant::now().checked_sub(Duration::from_secs(1800)).unwrap_or_else(Instant::now);
        loop {
            std::thread::sleep(Duration::from_millis(100));
            // Paused by a YouTube block that has ended: try the song again.
            if last_block_check.elapsed() >= Duration::from_secs(5) {
                last_block_check = Instant::now();
                let resume = self.inner.lock().unwrap().resume_when_unblocked;
                if resume && !self.engine.yt.blocked() {
                    log::i("Player", "YouTube block should be over: trying the song again");
                    debuglog::info("block-guard", "block should be over: trying the song again", None, &[]);
                    self.play();
                }
                self.engine.clear_old_problem();
                // Quiet for 5 minutes: carry on with the mood lookups (they stop again when music plays).
                let busy = { let g = self.inner.lock().unwrap(); g.play_when_ready || g.crossfade.is_some() };
                self.engine.music_playing.store(busy, Ordering::Relaxed);
                if busy {
                    quiet_since = None;
                } else if quiet_since.is_none() {
                    quiet_since = Some(Instant::now());
                } else if quiet_since.map(|q| q.elapsed() > Duration::from_secs(300)).unwrap_or(false)
                    && lookups_kicked.elapsed() > Duration::from_secs(1800)
                {
                    lookups_kicked = Instant::now();
                    let e = self.engine.clone();
                    spawn(move || e.build_genres(false));
                }
            }
            for d in 0..2 {
                self.web_step(d);
            }
            // Songs that ran out.
            let ended: Vec<usize> = {
                let mut m = self.mixer.lock().unwrap();
                (0..2).filter(|&d| std::mem::take(&mut m.decks[d].just_ended)).collect()
            };
            for d in ended {
                let active = self.inner.lock().unwrap().active;
                if d == active {
                    self.on_ended();
                }
            }
            self.step_crossfade();
            self.step_fade();
            let (playing, a) = {
                let g = self.inner.lock().unwrap();
                (self.mixer.lock().unwrap().decks[g.active].playing, g.active)
            };
            if playing {
                let mut g = self.inner.lock().unwrap();
                g.errors_in_a_row = 0;
                if g.pending_fade_in_ms > 0 {
                    let ms = std::mem::take(&mut g.pending_fade_in_ms);
                    drop(g);
                    self.fade_to(1.0, ms, false);
                }
            }
            if last_publish.elapsed() >= Duration::from_millis(250) {
                last_publish = Instant::now();
                self.publish();
            }
            // Start a crossfade near the end of the song.
            let fade_ms = self.engine.prefs.crossfade_sec() * 1000;
            let (d, pos) = {
                let m = self.mixer.lock().unwrap();
                m.decks[a].song.as_ref().map(|s| (s.duration_ms, s.position_ms())).unwrap_or((0, 0))
            };
            let mut g = self.inner.lock().unwrap();
            if g.crossfade.is_some() || fade_ms <= 0 || g.repeat_one || !playing || d <= 0 || d < fade_ms * 2 || g.index + 1 >= g.queue.len() as i32 {
                continue;
            }
            // From the web player the next song needs a few seconds to start: begin sooner.
            let lead = if self.engine.yt.blocked() { 4500 } else { 500 };
            if d - pos <= fade_ms + lead {
                self.crossfade_to(&mut g);
            }
        }
    }

    /// A deck playing from the web player: puts its song on once sound has come, keeps the page
    /// playing or paused with the deck, and takes the song's length from the page.
    fn web_step(self: &Arc<Self>, d: usize) {
        let mut g = self.inner.lock().unwrap();
        if !g.decks[d].web {
            return;
        }
        let st = web::state(d);
        if g.decks[d].loading {
            if let Some(why) = st.failed {
                g.decks[d].loading = false;
                g.decks[d].web = false;
                g.decks[d].live = None;
                web::stop(d);
                let (active, id) = (d == g.active, g.decks[d].id.clone().unwrap_or_default());
                drop(g);
                if active {
                    let title = self.engine.track_of(Some(&id)).map(|t| t.title).unwrap_or_default();
                    self.on_failed(&title, &id, &why);
                }
                return;
            }
            let ready = g.decks[d].live.clone().filter(|l| l.rate.load(Ordering::Relaxed) > 0 && l.buffered_ms() >= 750);
            let want = if d == g.active { g.play_when_ready } else { true };
            if let Some(l) = ready {
                g.decks[d].loading = false;
                {
                    let mut m = self.mixer.lock().unwrap();
                    m.decks[d].song = Some(Song::live(d, l, st.duration_ms));
                    m.decks[d].just_ended = false;
                    m.decks[d].playing = want;
                    if d == g.active {
                        m.flush = true;
                    }
                }
                drop(g);
                self.apply_volumes();
                self.publish();
            } else {
                web::set_play(d, want);
            }
            return;
        }
        drop(g);
        let playing = {
            let mut m = self.mixer.lock().unwrap();
            if let Some(s) = m.decks[d].song.as_mut().filter(|s| s.is_live()) {
                if st.duration_ms > 0 {
                    s.duration_ms = st.duration_ms;
                }
            }
            m.decks[d].playing
        };
        web::set_play(d, playing);
    }

    // ---- Crossfade -----------------------------------------------------------------------

    fn crossfade_to(self: &Arc<Self>, g: &mut Inner) -> bool {
        let fade_ms = self.engine.prefs.crossfade_sec() * 1000;
        let a = g.active;
        let playing = self.mixer.lock().unwrap().decks[a].playing;
        if fade_ms <= 0 || g.crossfade.is_some() || !playing || g.index + 1 >= g.queue.len() as i32 {
            return false;
        }
        let (from, to) = (a, 1 - a);
        let next = (g.index + 1) as usize;
        log::i("Player", format!("crossfade to {}", g.queue[next].title));
        g.decks[to].xf = 0.0;
        let t = g.queue[next].clone();
        self.load_deck(g, to, &t, true);
        // The handover happens in step_crossfade once the new song is ready.
        g.crossfade = Some((Instant::now(), from, to));
        true
    }

    fn step_crossfade(self: &Arc<Self>) {
        let mut g = self.inner.lock().unwrap();
        let Some((started, from, to)) = g.crossfade else { return };
        let fade_ms = (self.engine.prefs.crossfade_sec() * 1000).max(1) as f64;
        // Waiting for the new song to load.
        if g.active == from {
            let ready = self.mixer.lock().unwrap().decks[to].song.is_some();
            if !ready {
                if started.elapsed() > Duration::from_secs(12) || g.decks[to].id.is_none() || !g.decks[to].loading && !ready {
                    log::w("Player", "crossfade: next song didn't start, skipping normally");
                    g.crossfade = None;
                    self.stop_deck(&mut g, to);
                    let i = (g.index + 1) as usize;
                    if i < g.queue.len() {
                        self.load_at(g, i, true);
                    }
                }
                return;
            }
            // Hand over: the new deck becomes the one you hear.
            g.active = to;
            g.index += 1;
            g.crossfade = Some((Instant::now(), from, to));
            drop(g);
            self.after_transition();
            return;
        }
        let x = (started.elapsed().as_millis() as f64 / fade_ms).min(1.0);
        g.decks[to].xf = (x * std::f64::consts::FRAC_PI_2).sin();
        g.decks[from].xf = (x * std::f64::consts::FRAC_PI_2).cos();
        if x >= 1.0 {
            self.stop_deck(&mut g, from);
            g.decks[from].xf = 1.0;
            g.decks[to].xf = 1.0;
            g.crossfade = None;
        }
        drop(g);
        self.apply_volumes();
    }

    fn cancel_crossfade(&self, g: &mut Inner) {
        let Some((_, from, to)) = g.crossfade.take() else { return };
        // Keep whichever deck is the active one; stop the other.
        let other = if g.active == from { to } else { from };
        self.stop_deck(g, other);
        g.decks[0].xf = 1.0;
        g.decks[1].xf = 1.0;
    }

    /// Pause during a crossfade: keep only the active song.
    fn finish_crossfade_now(&self, g: &mut Inner) {
        self.cancel_crossfade(g);
    }

    // ---- Similar songs and refills -------------------------------------------------------

    fn top_up_queue(self: &Arc<Self>, force: bool) {
        let mut g = self.inner.lock().unwrap();
        let left = g.queue.len() as i32 - g.index - 1;
        let Some(current) = g.queue.get(g.index.max(0) as usize).cloned().filter(|_| g.index >= 0) else { return };
        let level = self.engine.prefs.similar_level();
        let active = self.engine.active_playlist.get();
        // A group (Severity) playlist: its songs first; once it has played through, similar songs
        // (Settings → Similar songs) or, with "Only my songs", the next calmer group.
        let group = active.as_ref().and_then(|p| p.id.strip_prefix("genre:").map(String::from));
        let group_done = group.is_some() && self.engine.group_done.load(Ordering::Relaxed);
        let playlist_mode = active.is_some() && !group_done;
        let insert_similar = !force && !playlist_mode && level > 0 && current.source != Source::Similar && {
            g.own_since_similar += 1;
            g.own_since_similar >= if level == 2 { 1 } else { 3 }
        };
        if !insert_similar && left > 2 && !force {
            return;
        }
        drop(g);
        let me = self.clone();
        spawn(move || {
            if let Some(name) = group.as_deref().filter(|_| !group_done && left <= 2) {
                if level == 0 || !is_online() {
                    // The next calmer group; after the calmest, the calmest again.
                    let next = me.engine.next_group(name);
                    let name = next.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| name.to_string());
                    if let Some(p) = next {
                        me.engine.active_playlist.set(Some(p));
                    }
                    me.add_to_queue(me.engine.group_queue(&name));
                    me.publish();
                    return;
                }
                me.engine.group_done.store(true, Ordering::Relaxed);
            } else if !is_online() {
                // No internet: no similar songs; keep going with the downloaded ones (from the chosen
                // list only, when there is one).
                if left <= 2 {
                    if let Some(off) = me.engine.offline.get() {
                        let queued: std::collections::HashSet<String> = me.queue().iter().map(Track::id).collect();
                        let in_list = active.is_some();
                        me.add_to_queue(shuffled(&off.tracks().into_iter().filter(|t| !in_list || queued.contains(&t.id())).collect::<Vec<_>>()));
                    }
                }
                return;
            } else if playlist_mode {
                if left <= 2 {
                    me.add_to_queue(me.engine.refill_items());
                }
                return;
            }
            let queued: std::collections::HashSet<String> = me.queue().iter().map(Track::id).collect();
            let mine: std::collections::HashSet<String> = me.engine.library.with(|l| l.iter().map(Track::match_key).collect());
            let similar: Vec<Track> = me.engine.similar_to(&current).into_iter().filter(|t| !queued.contains(&t.id()) && !mine.contains(&t.match_key())).collect();
            if insert_similar && !similar.is_empty() {
                let mut g = me.inner.lock().unwrap();
                let at = ((g.index + 1).max(0) as usize).min(g.queue.len());
                g.queue.insert(at, similar[0].clone());
                g.own_since_similar = 0;
                drop(g);
                let m2 = me.clone();
                spawn(move || m2.prefetch_next());
            }
            if left <= 2 || force {
                // After a group: the group's songs again (with similar songs mixed in), else your library.
                let own = || match group.as_deref() {
                    Some(name) => shuffled(&me.engine.group_queue(name)).into_iter().take(25).collect(),
                    None => me.engine.shuffled_library().into_iter().take(25).collect(),
                };
                let more = if level == 0 || similar.len() < 3 { own() } else { similar.into_iter().skip(1).take(10).collect() };
                me.add_to_queue(more);
            }
            me.publish();
        });
    }

    fn prefetch_next(&self) {
        let id = {
            let g = self.inner.lock().unwrap();
            g.queue.get((g.index + 1).max(0) as usize).filter(|_| g.index + 1 < g.queue.len() as i32).map(Track::id)
        };
        if let Some(id) = id {
            self.engine.prefetch(&id);
        }
    }

    // ---- Volume: leveler × fades × crossfade -----------------------------------------------

    pub fn apply_volumes(&self) {
        let g = self.inner.lock().unwrap();
        let mut m = self.mixer.lock().unwrap();
        for d in 0..2 {
            let gain = if self.engine.leveler.get() { self.engine.gain_for(g.decks[d].id.as_deref()).unwrap_or(0.0).clamp(-15.0, 0.0) as f64 } else { 0.0 };
            // Loud songs are turned down; nothing is ever turned up, so the loud parts of a song
            // never go past full level and nothing has to squash them (that was heard as dips).
            let level = 10f64.powf(gain / 20.0);
            m.decks[d].volume = (g.master * g.master * level * g.fade * g.fade * g.decks[d].xf).clamp(0.0, 2.0) as f32;
        }
    }

    /// Sleep: fades the music out over ms, then pauses (and puts the volume back for next time).
    pub fn fade_out_and_pause(&self, ms: i64) {
        if !self.is_playing() {
            return;
        }
        self.inner.lock().unwrap().pending_fade_in_ms = 0;
        self.fade_to(0.0, ms, true);
    }

    /// Alarm: plays items starting silent, fading up over ms once the first song plays.
    pub fn start_alarm(self: &Arc<Self>, items: Vec<Track>, ms: i64) {
        {
            let mut g = self.inner.lock().unwrap();
            g.fade_job = None;
            g.fade = 0.0;
            g.pending_fade_in_ms = ms;
        }
        self.apply_volumes();
        log::i("Player", format!("alarm: starting {} songs", items.len()));
        self.set_queue(items, 0, true);
    }

    fn fade_to(&self, target: f64, ms: i64, pause_after: bool) {
        let mut g = self.inner.lock().unwrap();
        let start = g.fade;
        g.fade_job = Some((Instant::now(), start, target, ms.max(1), pause_after));
    }

    fn step_fade(self: &Arc<Self>) {
        let mut g = self.inner.lock().unwrap();
        let Some((t0, start, target, ms, pause_after)) = g.fade_job else { return };
        let x = (t0.elapsed().as_millis() as f64 / ms as f64).min(1.0);
        g.fade = start + (target - start) * x;
        let done = x >= 1.0;
        if done {
            g.fade_job = None;
        }
        drop(g);
        self.apply_volumes();
        if done && pause_after {
            self.pause();
            self.inner.lock().unwrap().fade = 1.0;
            self.apply_volumes();
            log::i("Player", "sleep: faded out and paused");
        }
    }

    // ---- Screen --------------------------------------------------------------------------

    pub fn publish(&self) {
        let g = self.inner.lock().unwrap();
        let m = self.mixer.lock().unwrap();
        let d = &m.decks[g.active];
        let track = g.queue.get(g.index.max(0) as usize).filter(|_| g.index >= 0).cloned();
        let state = NowState {
            track,
            is_playing: d.playing,
            play_when_ready: g.play_when_ready,
            buffering: g.decks[g.active].loading,
            position_ms: d.song.as_ref().map(|s| s.position_ms()).unwrap_or(0),
            duration_ms: d.song.as_ref().map(|s| s.duration_ms).unwrap_or(0),
            repeat_one: g.repeat_one,
            index: g.index,
            count: g.queue.len() as i32,
        };
        drop(m);
        drop(g);
        self.now.set(state);
    }

    /// The last mixed samples and the output rate (for the sound levels).
    pub fn last_samples_and_rate(&self, n: usize) -> (Vec<f32>, u32) {
        let m = self.mixer.lock().unwrap();
        (m.last_samples(n), m.out_rate)
    }

    /// The last mixed samples (for the spectrum bars).
    pub fn last_samples(&self, n: usize) -> Vec<f32> {
        self.mixer.lock().unwrap().last_samples(n)
    }
}

/// Quality (kbps) and length (ms) of the songs opened since the app started, for the skins.
static FACTS: Mutex<Option<std::collections::HashMap<String, (u32, i64)>>> = Mutex::new(None);

fn remember_facts(id: &str, bytes: i64, ms: i64) {
    if ms <= 0 {
        return;
    }
    // The file also holds the cover and names, so it comes out a little high: use the usual step
    // close by.
    let raw = (bytes * 8 / ms) as u32;
    let kbps = [96, 128, 160, 192, 224, 256, 320].into_iter().find(|s| raw.abs_diff(*s) * 10 <= *s).unwrap_or(raw);
    FACTS.lock().unwrap().get_or_insert_with(Default::default).insert(id.to_string(), (kbps, ms));
}

/// (kbps, length in ms) of a song, once it has been opened.
pub fn facts(id: &str) -> Option<(u32, i64)> {
    FACTS.lock().unwrap().as_ref()?.get(id).copied()
}
