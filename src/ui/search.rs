//! The Search page: your saved songs and playlists at once, YouTube Music's results after a
//! short pause in typing, and artist / album pages with a back button.

use super::cover;
use crate::audio::player::player;
use crate::core::engine::{engine, is_online};
use crate::core::track::{AlbumPage, ArtistPage, Playlist, ResultKind, SearchResult, Track};
use crate::{AppWindow, SearchRow};
use slint::{ComponentHandle, Image, ModelRc, VecModel, Weak};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Clone)]
enum Act {
    None,
    Play(Vec<Track>, usize),
    /// An artist's or album's songs: (name, cover, songs, start) played as a list of their own.
    PlayList(String, Option<String>, Vec<Track>, usize),
    Playlist(Playlist),
    Artist(String),
    Album(String),
}

/// What the page shows now (kept so a cover arriving can redraw it without searching again).
#[derive(Clone)]
enum Shown {
    Empty,
    Results { q: String, songs: Vec<Track>, lists: Vec<Playlist>, results: Vec<SearchResult>, online: bool, searching: bool },
    Loading,
    Failed,
    Artist(ArtistPage),
    Album(AlbumPage),
}

/// A page on the back stack.
#[derive(Clone)]
enum View {
    Artist(String),
    Album(String),
}

thread_local! {
    static ACTS: RefCell<Vec<Act>> = const { RefCell::new(vec![]) };
    static PAGE_PLAY: RefCell<Vec<Track>> = const { RefCell::new(vec![]) };
    /// The artist or album the page shows (name, cover), so its play button keeps to its songs.
    static PAGE_LIST: RefCell<Option<(String, Option<String>)>> = const { RefCell::new(None) };
    static STACK: RefCell<Vec<View>> = const { RefCell::new(vec![]) };
    static SHOWN: RefCell<Shown> = const { RefCell::new(Shown::Empty) };
    static UI: RefCell<Option<Weak<AppWindow>>> = const { RefCell::new(None) };
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

fn row(title: &str, info: &str, art: Image, round: bool, big: bool) -> SearchRow {
    SearchRow { kind: "row".into(), title: title.into(), info: info.into(), art, round, big, ..Default::default() }
}
/// A song row with its columns (artist, album, length / plays) for wide windows.
fn song_row(title: &str, info: &str, art: Image, cols: [&str; 3]) -> SearchRow {
    let mut r = row(title, info, art, false, false);
    r.col2 = cols[0].into();
    r.col3 = cols[1].into();
    r.col4 = cols[2].into();
    r
}
fn header(t: &str) -> SearchRow {
    SearchRow { kind: "header".into(), title: t.into(), ..Default::default() }
}
fn note(t: &str) -> SearchRow {
    SearchRow { kind: "note".into(), title: t.into(), ..Default::default() }
}

pub fn wire(ui: &AppWindow) {
    UI.with(|u| *u.borrow_mut() = Some(ui.as_weak()));
    ui.on_search_typed(move |q| {
        STACK.with(|s| s.borrow_mut().clear());
        run(q.to_string());
    });
    ui.on_search_open(move |i| {
        let act = ACTS.with(|a| a.borrow().get(i as usize).cloned()).unwrap_or(Act::None);
        match act {
            Act::None => {}
            Act::Play(tracks, start) => play(tracks, start),
            Act::PlayList(name, art, tracks, start) => play_list(name, art, tracks, start),
            Act::Playlist(p) => {
                std::thread::spawn(move || {
                    let e = engine();
                    let items = e.playlist_queue(&p);
                    if !items.is_empty() {
                        e.active_playlist.set(Some(p));
                        player().set_queue(items, 0, true);
                    }
                });
            }
            Act::Artist(id) => push(View::Artist(id)),
            Act::Album(id) => push(View::Album(id)),
        }
    });
    let weak = ui.as_weak();
    ui.on_search_back(move || {
        let back_to = STACK.with(|s| {
            let mut s = s.borrow_mut();
            s.pop();
            s.last().cloned()
        });
        match back_to {
            Some(v) => load_view(v),
            None => {
                if let Some(ui) = weak.upgrade() {
                    run(ui.get_search_query().to_string());
                }
            }
        }
    });
    ui.on_open_artist(|name| open_artist(name.to_string()));
    ui.on_search_play_page(|| {
        let t = PAGE_PLAY.with(|p| p.borrow().clone());
        if !t.is_empty() {
            match PAGE_LIST.with(|p| p.borrow().clone()) {
                Some((name, art)) => play_list(name, art, t, 0),
                None => play(t, 0),
            }
        }
    });
    set_shown(Shown::Empty);
}

/// "Connor Price, Nic D & GRAHAM" → each artist on their own.
pub fn split_artists(s: &str) -> Vec<String> {
    static SEP: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\s*,\s*|\s+&\s+|\s+(?:feat\.?|ft\.?|featuring|x|with)\s+").unwrap());
    SEP.split(s).map(str::trim).filter(|n| !n.is_empty()).map(String::from).collect()
}

/// Opens Search on an artist's page, found by their name (the clickable names under the song).
fn open_artist(name: String) {
    let Some(ui) = UI.with(|u| u.borrow().as_ref().and_then(|w| w.upgrade())) else { return };
    ui.set_page(1);
    ui.set_search_query(name.clone().into());
    STACK.with(|s| s.borrow_mut().clear());
    let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    set_shown(Shown::Loading);
    if !is_online() {
        run(name);
        return;
    }
    std::thread::spawn(move || {
        let results = engine().search(&name);
        let artists: Vec<&SearchResult> = results.iter().filter(|r| r.kind == ResultKind::Artist && r.browse_id.is_some()).collect();
        let id = artists
            .iter()
            .find(|r| r.title.eq_ignore_ascii_case(&name))
            .or(artists.first())
            .and_then(|r| r.browse_id.clone());
        let _ = slint::invoke_from_event_loop(move || {
            if GENERATION.load(Ordering::SeqCst) != gen {
                return;
            }
            match id {
                Some(id) => push(View::Artist(id)),
                // Not found as an artist: show what the search finds for the name.
                None => run(name),
            }
        });
    });
}

fn play(tracks: Vec<Track>, start: usize) {
    std::thread::spawn(move || {
        engine().active_playlist.set(None);
        player().set_queue(tracks, start, true);
    });
}

/// An artist's or album's songs: only those, then those again (no similar songs, no favourites).
fn play_list(name: String, art: Option<String>, tracks: Vec<Track>, start: usize) {
    std::thread::spawn(move || {
        engine().choose_songs(&name, art, &tracks);
        player().set_queue(tracks, start, true);
    });
}

fn push(v: View) {
    STACK.with(|s| s.borrow_mut().push(v.clone()));
    load_view(v);
}

fn set_shown(s: Shown) {
    SHOWN.with(|x| *x.borrow_mut() = s);
    render();
}

/// Redraws after a cover arrived.
fn redraw() -> impl FnOnce() + Send + 'static {
    render
}

/// Shows matches for q: saved ones at once, YouTube Music's after 300 ms without typing.
fn run(q: String) {
    let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let q = q.trim().to_string();
    if q.is_empty() {
        set_shown(Shown::Empty);
        return;
    }
    let (songs, lists) = engine().local_search(&q);
    let online = is_online();
    set_shown(Shown::Results { q: q.clone(), songs, lists, results: vec![], online, searching: online });
    if !online {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        if GENERATION.load(Ordering::SeqCst) != gen {
            return;
        }
        let results = engine().search(&q);
        let _ = slint::invoke_from_event_loop(move || {
            if GENERATION.load(Ordering::SeqCst) != gen {
                return;
            }
            SHOWN.with(|s| {
                if let Shown::Results { results: r, searching, .. } = &mut *s.borrow_mut() {
                    *r = results;
                    *searching = false;
                }
            });
            render();
        });
    });
}

/// Opens an artist or album page (loads on a worker thread).
fn load_view(v: View) {
    let gen = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    set_shown(Shown::Loading);
    std::thread::spawn(move || {
        let e = engine();
        let loaded = match &v {
            View::Artist(id) => e.yt.artist(id).map(Shown::Artist),
            View::Album(id) => e.yt.album(id).map(Shown::Album),
        }
        .unwrap_or(Shown::Failed);
        let _ = slint::invoke_from_event_loop(move || {
            if GENERATION.load(Ordering::SeqCst) == gen {
                set_shown(loaded);
            }
        });
    });
}

#[derive(Default)]
struct Page {
    rows: Vec<SearchRow>,
    acts: Vec<Act>,
    play: Vec<Track>,
    list: Option<(String, Option<String>)>,
    title: String,
    info: String,
    art: Image,
    round: bool,
    busy: bool,
    banner: Image,
    about: String,
    audience: String,
}

impl Page {
    fn add(&mut self, r: SearchRow, a: Act) {
        self.rows.push(r);
        self.acts.push(a);
    }
}

fn render() {
    let Some(ui) = UI.with(|u| u.borrow().as_ref().and_then(|w| w.upgrade())) else { return };
    let shown = SHOWN.with(|s| s.borrow().clone());
    let mut p = Page::default();
    match shown {
        Shown::Empty => p.add(note("Type to search YouTube Music and your saved songs."), Act::None),
        Shown::Loading => {
            p.busy = true;
            p.add(note("Loading…"), Act::None);
        }
        Shown::Failed => p.add(note("Couldn't load this page."), Act::None),
        Shown::Results { q, songs, lists, results, online, searching } => {
            p.busy = searching;
            results_page(&mut p, &q, &songs, &lists, &results, online, searching);
        }
        Shown::Artist(a) => {
            p.title = a.name.clone();
            p.info = "Artist".into();
            p.round = true;
            p.art = cover(a.art.as_deref(), redraw());
            p.banner = cover(a.banner.as_deref(), redraw());
            p.about = a.about.clone();
            p.audience = a.audience.clone();
            if !a.songs.is_empty() {
                p.add(header("Top songs"), Act::None);
                for (i, t) in a.songs.iter().enumerate() {
                    let (plays, album) = a.song_info.get(i).cloned().unwrap_or_default();
                    p.add(song_row(&t.title, &t.artist, cover(t.art.as_deref(), redraw()), [&t.artist, &album, &plays]), Act::PlayList(a.name.clone(), a.art.clone(), a.songs.clone(), i));
                }
            }
            if !a.albums.is_empty() {
                p.add(header("Albums & singles"), Act::None);
                for al in &a.albums {
                    // "Album • 2023": the kind and the year as columns.
                    let parts: Vec<&str> = al.subtitle.split(" • ").collect();
                    let r = song_row(&al.title, &al.subtitle, cover(al.art.as_deref(), redraw()), [parts.first().copied().unwrap_or(""), "", parts.get(1).copied().unwrap_or("")]);
                    p.add(r, al.browse_id.clone().map(Act::Album).unwrap_or(Act::None));
                }
            }
            p.list = Some((a.name.clone(), a.art.clone()));
            p.play = a.songs;
        }
        Shown::Album(al) => {
            p.title = al.title.clone();
            p.info = [al.artist.as_str(), al.info.as_str()].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" • ");
            p.art = cover(al.art.as_deref(), redraw());
            for (i, t) in al.tracks.iter().enumerate() {
                let mut r = song_row(&t.title, &t.artist, Image::default(), [&t.artist, &al.title, ""]);
                r.lead = (i + 1).to_string().into();
                p.add(r, Act::PlayList(al.title.clone(), al.art.clone(), al.tracks.clone(), i));
            }
            p.list = Some((al.title.clone(), al.art.clone()));
            p.play = al.tracks;
        }
    }
    let can_back = STACK.with(|s| !s.borrow().is_empty());
    ui.set_search_can_go_back(can_back);
    ui.set_search_page_title(p.title.into());
    ui.set_search_page_info(p.info.into());
    ui.set_search_page_art(p.art);
    ui.set_search_page_round(p.round);
    ui.set_search_page_banner(p.banner);
    ui.set_search_page_about(p.about.into());
    ui.set_search_page_audience(p.audience.into());
    ui.set_search_busy(p.busy);
    ui.set_search_rows(ModelRc::new(VecModel::from(p.rows)));
    ACTS.with(|a| *a.borrow_mut() = p.acts);
    PAGE_PLAY.with(|x| *x.borrow_mut() = p.play);
    PAGE_LIST.with(|x| *x.borrow_mut() = p.list);
}

fn results_page(p: &mut Page, q: &str, songs: &[Track], lists: &[Playlist], results: &[SearchResult], online: bool, searching: bool) {
    if results.is_empty() && songs.is_empty() && lists.is_empty() {
        let msg = if !online {
            format!("No internet. Nothing in your saved songs matches “{q}”.")
        } else if searching {
            "Searching…".into()
        } else {
            format!("Nothing found for “{q}”")
        };
        p.add(note(&msg), Act::None);
        return;
    }
    if !songs.is_empty() {
        p.add(header("Your songs"), Act::None);
        for (i, t) in songs.iter().take(6).enumerate() {
            p.add(song_row(&t.title, &t.artist, cover(t.art.as_deref(), redraw()), [&t.artist, "", "Saved"]), Act::Play(songs.to_vec(), i));
        }
    }
    if !lists.is_empty() {
        p.add(header("Your playlists"), Act::None);
        for pl in lists {
            let src = if pl.from_spotify { "Spotify" } else { "YouTube Music" };
            let info = if pl.info.is_empty() { src.to_string() } else { format!("{src} • {}", pl.info) };
            p.add(row(&pl.name, &info, cover(pl.art.as_deref(), redraw()), false, false), Act::Playlist(pl.clone()));
        }
    }
    if !online {
        p.add(note("No internet: showing only your saved songs."), Act::None);
        return;
    }
    let Some(top) = results.first() else {
        p.add(note(if searching { "Searching YouTube Music…" } else { "Nothing more on YouTube Music" }), Act::None);
        return;
    };
    p.add(header("Top result"), Act::None);
    p.add(result_row(top, true), act_of(top));
    for (title, kind, max) in [("Songs", ResultKind::Song, 8), ("Artists", ResultKind::Artist, 5), ("Albums", ResultKind::Album, 8)] {
        let sec: Vec<&SearchResult> = results.iter().skip(1).filter(|r| r.kind == kind).take(max).collect();
        if sec.is_empty() {
            continue;
        }
        p.add(header(title), Act::None);
        for r in sec {
            p.add(result_row(r, false), act_of(r));
        }
    }
}

fn result_row(r: &SearchResult, big: bool) -> SearchRow {
    let info = if r.kind == ResultKind::Artist && r.subtitle.is_empty() { "Artist".to_string() } else { r.subtitle.clone() };
    let mut row = row(&r.title, &info, cover(r.art.as_deref(), redraw()), r.kind == ResultKind::Artist, big);
    // Songs (not the big top result) show as columns: artist, album, length / plays.
    if r.kind == ResultKind::Song && !big {
        if let Some(t) = &r.track {
            row.col2 = t.artist.clone().into();
            // No album: the length takes the album's column, the plays the last one.
            let (c3, c4) = match r.meta.split_once(" • ") {
                Some((len, plays)) if r.album.is_empty() => (len.to_string(), plays.to_string()),
                _ => (r.album.clone(), r.meta.clone()),
            };
            row.col3 = c3.into();
            row.col4 = c4.into();
        }
    }
    row
}

fn act_of(r: &SearchResult) -> Act {
    match (r.kind, &r.track, &r.browse_id) {
        (ResultKind::Song, Some(t), _) => Act::Play(vec![t.clone()], 0),
        (ResultKind::Artist, _, Some(id)) => Act::Artist(id.clone()),
        (ResultKind::Album, _, Some(id)) => Act::Album(id.clone()),
        _ => Act::None,
    }
}
