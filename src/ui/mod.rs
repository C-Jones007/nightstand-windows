//! The window: connects the Slint screens to the engine and the player.

pub mod look;
mod search;
pub mod settings;
mod clock;
mod ampdraw;
mod clockdraw;
mod skins;
mod party;
mod update;
mod skindraw;
mod worker;
pub mod shell;
mod edge_signin;
mod equalizer;
mod dpifix;
mod signin;
pub mod taskbar;

use crate::audio::player::{player, NowState};
use crate::core::engine::engine;
use crate::core::track::{Playlist, Source, Track};
use crate::{AppWindow, GroupTile, ListRow, SongRow, Theme};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel, Weak};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;

thread_local! {
    /// Covers already decoded, by URL (UI thread only).
    static COVERS: RefCell<HashMap<String, Image>> = RefCell::new(HashMap::new());
    /// What each row of the playlist menu does.
    static MENU: RefCell<Vec<MenuAction>> = const { RefCell::new(vec![]) };
    /// The groups shown on the Groups page, in tile order.
    static GROUPS: RefCell<Vec<Playlist>> = const { RefCell::new(vec![]) };
    /// Covers that could not be shown (so they are not fetched again and again).
    static BAD_COVERS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Covers being downloaded now (so each is fetched once).
static FETCHING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

#[derive(Clone)]
enum MenuAction {
    None,
    Resync,
    NoPlaylist,
    Open(Playlist),
}

fn mmss(ms: i64) -> String {
    if ms <= 0 {
        return "0:00".into();
    }
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The cover for url if it is on disk already; otherwise starts downloading it and calls
/// `again` on the UI thread when it is there.
fn cover(url: Option<&str>, again: impl FnOnce() + Send + 'static) -> Image {
    let Some(url) = url.filter(|u| !u.is_empty()) else { return Image::default() };
    if let Some(img) = COVERS.with(|c| c.borrow().get(url).cloned()) {
        return img;
    }
    if BAD_COVERS.with(|b| b.borrow().contains(url)) {
        return Image::default();
    }
    let path: PathBuf = engine().store.cover_path(url);
    if path.exists() {
        match Image::load_from_path(&path).or_else(|_| decode_any(&path)) {
            Ok(img) => {
                COVERS.with(|c| c.borrow_mut().insert(url.to_string(), img.clone()));
                return img;
            }
            Err(_) => {
                // On disk but not a picture Slint can read: don't fetch it again and again.
                BAD_COVERS.with(|b| b.borrow_mut().insert(url.to_string()));
                return Image::default();
            }
        }
    }
    let mut f = FETCHING.lock().unwrap();
    let set = f.get_or_insert_with(HashSet::new);
    if set.insert(url.to_string()) {
        let url = url.to_string();
        std::thread::spawn(move || {
            let e = engine();
            let ok = e.store.cover(&e.http, Some(&url)).is_some();
            FETCHING.lock().unwrap().as_mut().map(|s| s.remove(&url));
            if ok {
                let _ = slint::invoke_from_event_loop(again);
            }
        });
    }
    Image::default()
}

/// Reads a picture by its content (some covers are WebP saved as .jpg).
fn decode_any(path: &std::path::Path) -> Result<Image, ()> {
    let bytes = std::fs::read(path).map_err(|_| ())?;
    let img = image::load_from_memory(&bytes).map_err(|_| ())?.into_rgba8();
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(img.as_raw(), img.width(), img.height());
    Ok(Image::from_rgba8(buf))
}

pub fn skin_bench() {
    skins::bench();
}

pub fn run(start: String) -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    look::apply(&ui.global::<Theme>(), &engine().theme.get());
    wire(&ui);
    search::wire(&ui);
    settings::wire(&ui);
    clock::wire(&ui);
    skins::wire(&ui);
    party::wire(&ui);
    update::wire(&ui);
    shell::wire(&ui);
    taskbar::set_enabled(crate::core::engine::engine().prefs.taskbar_player());
    night(&ui);
    watch(&ui);
    build_groups(&ui);
    // Sort the likes into groups, quick from what's saved. New likes are looked up later, slowly,
    // only while no music plays and never in the first 5 minutes (see Engine::polite_lookup).
    std::thread::spawn(|| engine().build_genres(false));
    // The app opens on the Groups page (when nothing is playing yet).
    if player().now.get().track.is_none() {
        ui.set_page(3);
    }
    ui.set_volume(player().volume() as f32);
    // The volume can also change from the taskbar player (slider or wheel): keep the bar in step.
    let volume_follow = slint::Timer::default();
    let w = ui.as_weak();
    volume_follow.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(250), move || {
        let Some(ui) = w.upgrade() else { return };
        let v = player().volume() as f32;
        if (ui.get_volume() - v).abs() > 0.004 {
            ui.set_volume(v);
            ui.set_muted(v <= 0.001);
        }
    });
    // Commands from later starts (--play, --skin:AMP …).
    let w = ui.as_weak();
    crate::core::commands::listen(move |cmd| {
        let w = w.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                shell::run_command(&ui, &cmd);
            }
        });
    });
    if start != "--tray" {
        ui.show()?;
        shell::restore_bounds(&ui);
        // The window itself is made once the event loop runs.
        slint::Timer::single_shot(std::time::Duration::from_millis(800), shell::hook_window);
    }
    // A start-up command (like --skin:AMP) runs once the window is up.
    if start != "--tray" && start != "--show" {
        let w = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(300), move || {
            if let Some(ui) = w.upgrade() {
                shell::run_command(&ui, &start);
            }
        });
    }
    slint::run_event_loop_until_quit()
}

fn wire(ui: &AppWindow) {
    let p = player();
    ui.on_play_pause(move || {
        std::thread::spawn(|| player().toggle_play());
    });
    ui.on_next(|| {
        std::thread::spawn(|| player().next());
    });
    ui.on_prev(|| {
        std::thread::spawn(|| player().previous());
    });
    ui.on_shuffle(|| {
        std::thread::spawn(|| {
            let e = engine();
            e.active_playlist.set(None);
            let l = e.shuffled_library();
            if !l.is_empty() {
                player().set_queue(l, 0, true);
            }
        });
    });
    ui.on_toggle_repeat(|| player().toggle_repeat());
    ui.on_toggle_like(|| {
        if let Some(t) = player().now.get().track {
            engine().toggle_like(&t);
        }
    });
    ui.on_seek(|v| {
        let d = player().now.get().duration_ms;
        if d > 0 {
            player().seek_to((v as f64 * d as f64) as i64);
        }
    });
    let weak = ui.as_weak();
    ui.on_set_volume(move |v| {
        player().set_volume(v as f64);
        if let Some(ui) = weak.upgrade() {
            ui.set_muted(v <= 0.001);
        }
    });
    let weak = ui.as_weak();
    let before_mute = Rc::new(RefCell::new(0.8f32));
    ui.on_toggle_mute(move || {
        let Some(ui) = weak.upgrade() else { return };
        let v = if ui.get_volume() > 0.001 {
            *before_mute.borrow_mut() = ui.get_volume();
            0.0
        } else {
            *before_mute.borrow()
        };
        ui.set_volume(v);
        ui.set_muted(v <= 0.001);
        player().set_volume(v as f64);
    });
    ui.on_jump(move |i| {
        let start = player().index().max(0) as usize;
        let at = start + i as usize;
        std::thread::spawn(move || player().jump_to(at));
    });
    let weak = ui.as_weak();
    ui.on_show_page(move |n| {
        if let Some(ui) = weak.upgrade() {
            ui.set_menu_open(false);
            ui.set_page(n);
        }
    });
    let weak = ui.as_weak();
    ui.on_open_menu(move || {
        let Some(ui) = weak.upgrade() else { return };
        let open = !ui.get_menu_open();
        ui.set_menu_open(open);
        if open {
            build_menu(&ui);
            std::thread::spawn(|| engine().load_playlists(false));
        }
    });
    let weak = ui.as_weak();
    ui.on_pick_playlist(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let action = MENU.with(|m| m.borrow().get(i as usize).cloned()).unwrap_or(MenuAction::None);
        match action {
            MenuAction::None => {}
            MenuAction::Resync => {
                engine().resync();
                build_menu(&ui);
            }
            MenuAction::NoPlaylist => {
                ui.set_menu_open(false);
                std::thread::spawn(|| {
                    let e = engine();
                    e.active_playlist.set(None);
                    let l = e.shuffled_library();
                    if !l.is_empty() {
                        player().set_queue(l, 0, true);
                    }
                });
            }
            MenuAction::Open(pl) => {
                ui.set_menu_open(false);
                std::thread::spawn(move || {
                    let e = engine();
                    e.group_done.store(false, std::sync::atomic::Ordering::Relaxed);
                    let items = e.playlist_queue(&pl);
                    if items.is_empty() {
                        e.status.set(format!("“{}” has no songs I can play", pl.name));
                        return;
                    }
                    e.active_playlist.set(Some(pl));
                    player().set_queue(items, 0, true);
                });
            }
        }
    });
    let weak = ui.as_weak();
    ui.on_pick_group(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(pl) = GROUPS.with(|g| g.borrow().get(i as usize).cloned()) else { return };
        ui.set_page(0);
        std::thread::spawn(move || play_group(pl));
    });
    let _ = p;
}

/// Plays a group from its wildest song to its calmest.
fn play_group(pl: Playlist) {
    let e = engine();
    let items = e.playlist_queue(&pl);
    if items.is_empty() {
        e.status.set(format!("“{}” has no songs I can play", pl.name));
        return;
    }
    e.group_done.store(false, std::sync::atomic::Ordering::Relaxed);
    e.active_playlist.set(Some(pl));
    player().set_queue(items, 0, true);
}

/// The Moods page: one tile per mood (Severity order) with its own picture.
fn build_groups(ui: &AppWindow) {
    let e = engine();
    let groups = e.genre_playlists.get();
    let active = e.active_playlist.get().map(|p| p.id);
    let tiles: Vec<GroupTile> = groups
        .iter()
        .map(|pl| {
            GroupTile {
                name: pl.name.clone().into(),
                level: crate::core::groups::severity(&pl.name).unwrap_or(0) as i32,
                info: pl.info.replace("Auto • ", "").into(),
                playing: active.as_deref() == Some(pl.id.as_str()),
            }
        })
        .collect();
    let note = if !tiles.is_empty() {
        ""
    } else if e.genres_busy.get() {
        "Sorting your likes into moods… The tiles appear here as the moods fill up."
    } else {
        "No moods yet. Open Playlists → “Resync playlists & moods” to sort your likes (about half an hour the first time)."
    };
    GROUPS.with(|g| *g.borrow_mut() = groups);
    ui.set_groups_note(note.into());
    ui.set_group_tiles(ModelRc::new(VecModel::from(tiles)));
}

fn build_menu(ui: &AppWindow) {
    let e = engine();
    let mut rows: Vec<ListRow> = vec![];
    let mut actions: Vec<MenuAction> = vec![];
    let row = |kind: &str, title: &str, info: &str, art: Image, selected: bool, enabled: bool| ListRow {
        kind: kind.into(),
        title: title.into(),
        info: info.into(),
        art,
        selected,
        enabled,
    };
    let working = e.syncing.get() || e.playlists_loading.get() || e.genres_busy.get();
    let info = if e.syncing.get() {
        "Reading your likes"
    } else if e.playlists_loading.get() {
        "Reading your playlists"
    } else if e.genres_busy.get() {
        "Sorting your likes into moods"
    } else {
        "Gets your latest likes, playlists and moods"
    };
    rows.push(row("action", if working { "Syncing…" } else { "Resync playlists & moods" }, info, Image::default(), false, !working));
    actions.push(MenuAction::Resync);
    let active = e.active_playlist.get();
    rows.push(row("row", "No playlist", "Your liked songs + similar songs", Image::default(), active.is_none(), true));
    actions.push(MenuAction::NoPlaylist);
    let pls = e.playlists.get();
    if pls.is_empty() {
        rows.push(row("note", if e.playlists_loading.get() { "Loading your playlists…" } else { "No playlists found" }, "", Image::default(), false, true));
        actions.push(MenuAction::None);
    }
    let groups: [(&str, Vec<Playlist>); 3] = [
        ("YouTube Music", pls.iter().filter(|p| !p.from_spotify).cloned().collect()),
        ("Spotify", pls.iter().filter(|p| p.from_spotify).cloned().collect()),
        ("Moods", e.genre_playlists.get()),
    ];
    let weak = ui.as_weak();
    for (label, group) in groups {
        if group.is_empty() {
            continue;
        }
        rows.push(row("header", label, "", Image::default(), false, true));
        actions.push(MenuAction::None);
        for pl in group {
            let w = weak.clone();
            let art = cover(pl.art.as_deref(), move || {
                if let Some(ui) = w.upgrade() {
                    if ui.get_menu_open() {
                        build_menu(&ui);
                    }
                }
            });
            rows.push(row("row", &pl.name, &pl.info, art, active.as_ref().map(|a| a.id == pl.id).unwrap_or(false), true));
            actions.push(MenuAction::Open(pl));
        }
    }
    MENU.with(|m| *m.borrow_mut() = actions);
    ui.set_playlist_rows(ModelRc::new(VecModel::from(rows)));
}

/// Keeps the screen in step with the player and the engine.
fn watch(ui: &AppWindow) {
    // The offline bar: checks the internet every 5 seconds.
    let weak = ui.as_weak();
    std::thread::spawn(move || loop {
        let off = !crate::core::engine::is_online();
        let w = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_offline(off);
            }
        });
        std::thread::sleep(std::time::Duration::from_secs(5));
    });
    let weak = ui.as_weak();
    player().now.watch(move |n| {
        let (w, n) = (weak.clone(), n.clone());
        let _ = slint::invoke_from_event_loop(move || show_now(&w, &n));
    });
    let weak = ui.as_weak();
    engine().status.watch(move |s| {
        let (w, s) = (weak.clone(), s.clone());
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_status(s.into());
            }
        });
    });
    let weak = ui.as_weak();
    engine().problem.watch(move |s| {
        let (w, s) = (weak.clone(), s.clone());
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_problem(s.into());
            }
        });
    });
    engine().active_playlist.on_change(|p| {
        let what = p.as_ref().map(|p| format!("\"{}\" ({})", p.name, p.id)).unwrap_or_else(|| "no list: your liked songs + similar songs".into());
        crate::core::debuglog::info("list-chosen", &what, None, &[]);
    });
    let weak = ui.as_weak();
    engine().liked.on_change(move |_| {
        let w = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                show_now(&w, &player().now.get());
                let _ = ui;
            }
        });
    });
    let weak = ui.as_weak();
    engine().theme.on_change(move |t| {
        let (w, t) = (weak.clone(), t.clone());
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                look::apply(&ui.global::<Theme>(), &t);
            }
        });
    });
    // The playlist menu updates while it is open (sync, loading).
    for prop in [&engine().syncing, &engine().playlists_loading, &engine().genres_busy] {
        let weak = ui.as_weak();
        prop.on_change(move |_| refresh_menu(&weak));
    }
    let weak = ui.as_weak();
    engine().playlists.on_change(move |_| refresh_menu(&weak));
    // The Groups page follows the groups and what is playing.
    let weak = ui.as_weak();
    engine().genre_playlists.on_change(move |_| refresh_groups(&weak));
    let weak = ui.as_weak();
    engine().active_playlist.on_change(move |_| refresh_groups(&weak));
    let weak = ui.as_weak();
    engine().genres_busy.on_change(move |_| refresh_groups(&weak));
}

fn refresh_groups(weak: &Weak<AppWindow>) {
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = w.upgrade() {
            build_groups(&ui);
        }
    });
}

fn refresh_menu(weak: &Weak<AppWindow>) {
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = w.upgrade() {
            if ui.get_menu_open() {
                build_menu(&ui);
            }
        }
    });
}

thread_local! {
    static SHOWN_QUEUE: RefCell<(i32, i32, Option<String>)> = const { RefCell::new((-2, -1, None)) };
}

fn show_now(weak: &Weak<AppWindow>, n: &NowState) {
    let Some(ui) = weak.upgrade() else { return };
    let e = engine();
    match &n.track {
        Some(t) => {
            ui.set_song_title(t.title.clone().into());
            ui.set_song_artist(t.artist.clone().into());
            let names: Vec<SharedString> = search::split_artists(&t.artist).into_iter().map(Into::into).collect();
            ui.set_song_artists(slint::ModelRc::new(slint::VecModel::from(names)));
            let w = weak.clone();
            ui.set_art(cover(t.art.as_deref(), move || show_now(&w, &player().now.get())));
            ui.set_liked(e.liked.with(|l| l.contains(&t.id())));
            ui.set_from_label(from_label(t).into());
        }
        None => {
            ui.set_song_title("Nothing playing".into());
            ui.set_song_artist("Press play to shuffle your library".into());
            ui.set_song_artists(slint::ModelRc::default());
            ui.set_art(Image::default());
            ui.set_liked(false);
            ui.set_from_label(SharedString::new());
        }
    }
    ui.set_playing(n.play_when_ready);
    ui.set_buffering(n.buffering);
    ui.set_repeat_one(n.repeat_one);
    ui.set_progress(if n.duration_ms > 0 { n.position_ms as f32 / n.duration_ms as f32 } else { 0.0 });
    ui.set_pos_text(mmss(n.position_ms).into());
    ui.set_dur_text(if n.duration_ms > 0 { mmss(n.duration_ms).into() } else { "--:--".into() });
    // Up next: only rebuilt when the queue moves.
    let key = (n.index, n.count, n.track.as_ref().map(Track::id));
    let changed = SHOWN_QUEUE.with(|s| {
        let mut s = s.borrow_mut();
        if *s == key {
            false
        } else {
            *s = key;
            true
        }
    });
    if changed {
        show_queue(&ui, weak);
    }
}

fn show_queue(ui: &AppWindow, weak: &Weak<AppWindow>) {
    let q = player().queue();
    let start = player().index().max(0) as usize;
    let rows: Vec<SongRow> = q
        .iter()
        .enumerate()
        .skip(start)
        .take(60)
        .map(|(i, t)| {
            let w = weak.clone();
            SongRow {
                title: t.title.clone().into(),
                artist: t.artist.clone().into(),
                art: cover(t.art.as_deref(), move || {
                    if let Some(ui) = w.upgrade() {
                        show_queue(&ui, &w);
                    }
                }),
                current: i == start && player().now.get().track.is_some(),
            }
        })
        .collect();
    let model = ui.get_up_next();
    if model.row_count() == rows.len() {
        if let Some(vm) = model.as_any().downcast_ref::<VecModel<SongRow>>() {
            vm.set_vec(rows);
            return;
        }
    }
    ui.set_up_next(ModelRc::new(VecModel::from(rows)));
}

fn from_label(t: &Track) -> String {
    let e = engine();
    if crate::audio::player::player().playing_downloads() {
        return "From your downloaded songs".into();
    }
    match (t.source, e.active_playlist.get()) {
        (Source::Similar, _) => "Similar song".into(),
        (Source::Search, _) => "From search".into(),
        (_, Some(p)) => format!("From “{}”", p.name),
        (Source::Spotify, None) => "Liked on Spotify".into(),
        _ => "Liked on YouTube Music".into(),
    }
}

/// Night mode dimming and the alarm (shows the player when it rings).
fn night(ui: &AppWindow) {
    use crate::core::schedules::schedules;
    let s = schedules();
    s.start();
    let w = ui.as_weak();
    s.brightness.watch(move |b| {
        let (w, b) = (w.clone(), *b as f32);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_brightness(b);
            }
        });
    });
    let w = ui.as_weak();
    s.ringing.on_change(move |_| {
        let w = w.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_page(0);
                let _ = ui.show();
            }
        });
    });
}
