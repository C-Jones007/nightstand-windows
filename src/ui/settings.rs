//! The Settings page: fills the SettingsState global and handles its buttons.

use super::look::{self, color, Palette, SKINS};
use crate::audio::player::player;
use crate::core::engine::engine;
use crate::core::schedules::{describe, schedules, NightMode, Schedule};
use crate::core::{startup, updates::{installed_version, updates}};
use crate::{AppWindow, NightView, OfflineListView, ScheduleView, SettingsState, SwatchView};
use slint::{ComponentHandle, ModelRc, VecModel, Weak};
use std::sync::OnceLock;

static UI: OnceLock<SendWeak> = OnceLock::new();
struct SendWeak(Weak<AppWindow>);
// Weak<AppWindow> is only upgraded on the UI thread (inside invoke_from_event_loop).
unsafe impl Send for SendWeak {}
unsafe impl Sync for SendWeak {}

const SLEEP_FADES: [i32; 4] = [10, 30, 60, 300];
const ALARM_FADES: [i32; 4] = [10, 30, 60, 120];
const NIGHT_FADES: [i32; 4] = [0, 15, 30, 60];

/// Redraws the page soon (safe from any thread).
/// The last "Check downloads now" result, and whether a check is running.
static CHECK: std::sync::Mutex<(String, bool)> = std::sync::Mutex::new((String::new(), false));

pub fn refresh_later() {
    let _ = slint::invoke_from_event_loop(|| {
        if let Some(ui) = UI.get().and_then(|w| w.0.upgrade()) {
            refresh(&ui);
        }
    });
}

fn hours_label(h: i64) -> String {
    if h == 1 { "1 hour".into() } else { format!("{h} hours") }
}

fn swatch(key: &str, label: &str, info: &str, p: &Palette, selected: bool) -> SwatchView {
    SwatchView { key: key.into(), label: label.into(), info: info.into(), bg: color(p.bg), surface: color(p.surface), accent: color(p.accent), muted: color(p.muted), selected }
}

fn fade_text(sec: i32) -> String {
    if sec < 60 {
        format!("{sec} s")
    } else {
        format!("{} min", sec / 60)
    }
}

fn schedule_view(s: &Schedule, alarm: bool, use_24h: bool) -> ScheduleView {
    let playlist = if alarm {
        engine().playlists.get().into_iter().find(|p| p.id == s.playlist_id).map(|p| p.name).unwrap_or_else(|| "Your liked songs".into())
    } else {
        String::new()
    };
    ScheduleView {
        on: s.on,
        hour: format!("{:02}", s.hour()).into(),
        minute: format!("{:02}", s.minute()).into(),
        days: s.days,
        fade: fade_text(s.fade_sec).into(),
        next: if s.on { format!("Next: {}", describe(s.next(None), use_24h)) } else { "Off".into() }.into(),
        playlist: playlist.into(),
    }
}

fn hhmm(min: i32) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

pub fn refresh(ui: &AppWindow) {
    let e = engine();
    let st = ui.global::<SettingsState>();
    st.set_yt_signed_in(e.yt.signed_in());
    st.set_sp_signed_in(e.spotify.signed_in());
    st.set_library_text(format!("{} liked songs", e.library.with(|l| l.len())).into());
    let ls = e.prefs.last_sync();
    st.set_last_sync(if ls > 0 {
        chrono::DateTime::from_timestamp_millis(ls).map(|t| format!("Last synced {}", t.with_timezone(&chrono::Local).format("%-d %b %Y, %H:%M"))).unwrap_or_default()
    } else {
        String::new()
    }
    .into());
    st.set_status(e.status.get().into());
    st.set_syncing(e.syncing.get());
    st.set_similar(e.prefs.similar_level() as i32);
    st.set_like_target(match e.prefs.like_target().as_str() { "youtube" => 1, "spotify" => 2, "both" => 3, _ => 0 });
    st.set_clock_motion(e.prefs.clock_motion() as i32);
    st.set_leveler(e.leveler.get());
    st.set_crossfade(e.prefs.crossfade_sec() as i32);
    super::equalizer::refresh(ui, true);
    st.set_play_after_close(e.prefs.play_after_close());
    st.set_start_with_windows(e.prefs.start_with_windows());
    st.set_taskbar_player(e.prefs.taskbar_player());
    st.set_windows_widgets_on(super::taskbar::windows_widgets_on());
    let on = e.prefs.offline_enabled();
    st.set_offline_on(on);
    st.set_downloads_health(crate::core::fastdl::summary().into());
    {
        let c = CHECK.lock().unwrap();
        st.set_downloads_check(c.0.clone().into());
        st.set_downloads_checking(c.1);
    }
    let o = crate::core::offline::offline().state.get();
    st.set_offline_text(if !on {
        "Off. Nothing is stored on this computer.".to_string()
    } else if o.busy {
        format!("{} songs ready ({} min) · {}", o.songs, o.minutes, o.note)
    } else if o.songs == 0 {
        format!("Will download about {} of your liked songs.", hours_label(e.prefs.offline_hours()))
    } else {
        format!("{} songs ready offline ({} h {} min, {} MB).", o.songs, o.minutes / 60, o.minutes % 60, o.megabytes)
    }
    .into());
    st.set_offline_hours(hours_label(e.prefs.offline_hours()).into());
    st.set_offline_hour_options(ModelRc::new(VecModel::from(crate::core::offline::HOURS.iter().map(|h| slint::SharedString::from(hours_label(*h))).collect::<Vec<_>>())));
    let chosen = crate::core::offline::chosen_lists();
    let lists: Vec<OfflineListView> = e
        .playlists
        .get()
        .iter()
        .filter(|p| !p.id.starts_with("genre:"))
        .map(|p| {
            let on = chosen.contains(&p.id);
            let info = match (on, o.lists.get(&p.id)) {
                (true, Some((have, all))) if have >= all => format!("All {all} songs downloaded"),
                (true, Some((have, all))) => format!("{have} of {all} songs downloaded"),
                (true, None) => "Waiting to download".to_string(),
                _ => String::new(),
            };
            OfflineListView { id: p.id.clone().into(), name: p.name.clone().into(), info: info.into(), on }
        })
        .collect();
    st.set_offline_lists(ModelRc::new(VecModel::from(lists)));
    let store = crate::core::offline::offline();
    let d = store.dir();
    st.set_offline_dir(d.display().to_string().into());
    st.set_offline_dir_default(d == crate::core::offline::default_dir());
    let c = store.copying.get();
    st.set_offline_copying(c.ends_with('…'));
    st.set_offline_copy(c.into());
    let use_24h = e.prefs.use_24h();
    st.set_use_24h(use_24h);

    let s = schedules();
    let (sleep, alarm, night) = (s.sleep.get(), s.alarm.get(), s.night.get());
    st.set_sleep(schedule_view(&sleep, false, use_24h));
    st.set_alarm(schedule_view(&alarm, true, use_24h));
    st.set_sleep_summary(format!("Sleep: {}  ·  Alarm: {}", describe(sleep.next(None), use_24h), describe(alarm.next(None), use_24h)).into());
    st.set_sleep_or_alarm_on(sleep.on || alarm.on);
    st.set_night(NightView {
        on: night.on,
        start: hhmm(night.start_min).into(),
        end: hhmm(night.end_min).into(),
        level: night.level_pct,
        fade: if night.fade_min <= 1 { "At once".into() } else { format!("{} min", night.fade_min).into() },
    });

    let theme = e.theme.get();
    let mut themes: Vec<SwatchView> = look::themes().iter().map(|t| swatch(t.name, t.name, "", t, theme == t.name)).collect();
    for x in crate::core::extras::extras().items.get().iter().filter(|x| x.kind == "theme") {
        let key = format!("x:{}", x.id);
        themes.push(swatch(&key, &format!("★ {}", x.name), "", &look::extra_palette(x), theme == key));
    }
    st.set_themes(ModelRc::new(VecModel::from(themes)));
    let skin = e.skin.get();
    let cur = look::named(&theme);
    let mut skins: Vec<SwatchView> = SKINS.iter().map(|k| swatch(k.id, k.label, k.blurb, k.palette.as_ref().unwrap_or(&cur), skin == k.id)).collect();
    for x in crate::core::extras::extras().items.get().iter().filter(|x| x.kind == "skin") {
        let key = format!("x:{}", x.id);
        let blurb = if x.blurb.is_empty() { "A special skin.".to_string() } else { x.blurb.clone() };
        skins.push(swatch(&key, &format!("★ {}", x.name), &blurb, &look::extra_palette(x), skin == key));
    }
    st.set_skins(ModelRc::new(VecModel::from(skins)));
    st.set_skin_label(look::skin_label_any(&skin).into());

    // Redeemed items, report form.
    let items = crate::core::extras::extras().items.get();
    st.set_redeem_summary(if items.is_empty() { "Have a code? Unlock a special skin or theme".into() } else { format!("{} special item{} unlocked", items.len(), if items.len() == 1 { "" } else { "s" }).into() });
    let rows: Vec<SwatchView> = items.iter().map(|x| swatch(&x.id, &format!("★ {} ({})", x.name, x.kind), "", &look::extra_palette(x), false)).collect();
    st.set_extras(ModelRc::new(VecModel::from(rows)));
    let f = FORMS.lock().unwrap();
    st.set_redeem_message(f.redeem_message.clone().into());
    st.set_redeem_good(f.redeem_good);
    st.set_redeem_busy(f.redeem_busy);
    st.set_report_kind(f.report_kind);
    st.set_report_pictures(f.pictures.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).collect::<Vec<_>>().join(", ").into());
    st.set_report_status(f.report_status.clone().into());
    st.set_report_busy(f.report_busy);
    let u = updates();
    st.set_version(installed_version().into());
    st.set_update_message(u.message.get().into());
    st.set_checking(u.checking.get());
}

fn step_in<T: PartialEq + Copy>(list: &[T], cur: T, d: i32) -> T {
    let i = list.iter().position(|x| *x == cur).unwrap_or(0) as i32;
    list[(i + d).clamp(0, list.len() as i32 - 1) as usize]
}

pub fn wire(ui: &AppWindow) {
    let _ = UI.set(SendWeak(ui.as_weak()));
    let st = ui.global::<SettingsState>();
    wire_forms(&st);
    super::equalizer::wire(ui);
    st.on_sign_in(|spotify| {
        super::signin::open(spotify, || {
            std::thread::spawn(|| {
                engine().resync();
                refresh_later();
            });
        });
    });
    st.on_sign_out(|spotify| {
        std::thread::spawn(move || {
            if spotify {
                engine().sign_out_spotify();
            } else {
                engine().sign_out_youtube();
            }
            refresh_later();
        });
    });
    st.on_sync(|| {
        std::thread::spawn(|| engine().sync());
    });
    let weak = ui.as_weak();
    st.on_shuffle(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_page(0);
        }
        std::thread::spawn(|| {
            let e = engine();
            let l = e.shuffled_library();
            if !l.is_empty() {
                e.active_playlist.set(None);
                player().set_queue(l, 0, true);
            }
        });
    });
    st.on_set_clock_motion(|i| {
        engine().prefs.set_clock_motion(i as i64);
        refresh_later();
    });
    st.on_set_like_target(|i| {
        engine().prefs.set_like_target(["auto", "youtube", "spotify", "both"][i.clamp(0, 3) as usize]);
        refresh_later();
    });
    st.on_set_similar(|i| {
        engine().prefs.set_similar_level(i as i64);
        refresh_later();
    });
    st.on_set_leveler(|v| {
        engine().set_leveler(v);
        refresh_later();
    });
    st.on_set_crossfade(|v| {
        let v = v.clamp(0, 12) as i64;
        if engine().prefs.crossfade_sec() != v {
            engine().prefs.set_crossfade_sec(v);
            refresh_later();
        }
    });
    st.on_set_play_after_close(|v| {
        engine().prefs.set_play_after_close(v);
        refresh_later();
    });
    st.on_set_taskbar_player(|v| {
        engine().prefs.set_taskbar_player(v);
        super::taskbar::set_enabled(v);
        refresh_later();
    });
    // Only opens Windows' taskbar settings page; the user changes Widgets there.
    st.on_open_taskbar_settings(|| {
        let _ = std::process::Command::new("explorer").arg("ms-settings:taskbar").spawn();
        refresh_later();
    });
    st.on_set_offline_hours(|v| {
        let h = crate::core::offline::HOURS.iter().copied().find(|h| hours_label(*h) == v.as_str()).unwrap_or(2);
        engine().prefs.set_offline_hours(h);
        crate::core::offline::refresh_soon();
        refresh_later();
    });
    st.on_offline_change_dir(|| {
        let store = crate::core::offline::offline();
        if let Some(p) = crate::core::bugreports::pick_folder("Where to save downloaded songs", &store.dir()) {
            std::thread::spawn(move || crate::core::offline::offline().move_to(p));
        }
    });
    st.on_offline_default_dir(|| {
        std::thread::spawn(|| crate::core::offline::offline().move_to(crate::core::offline::default_dir()));
    });
    st.on_offline_open_dir(|| {
        let d = crate::core::offline::offline().dir();
        let _ = std::fs::create_dir_all(&d);
        let _ = std::process::Command::new("explorer").arg(d).spawn();
    });
    st.on_check_downloads(|| {
        if std::mem::replace(&mut CHECK.lock().unwrap().1, true) {
            return;
        }
        refresh_later();
        std::thread::spawn(|| {
            let r = crate::core::fastdl::check_now();
            *CHECK.lock().unwrap() = (r, false);
            refresh_later();
        });
    });
    st.on_offline_copy_to(|| {
        let start = crate::core::offline::offline().dir();
        if let Some(p) = crate::core::bugreports::pick_folder("Copy the downloaded songs to…", &start) {
            if p == start {
                crate::core::offline::offline().copying.set("That's the download folder. Pick another folder.".into());
                return;
            }
            std::thread::spawn(move || crate::core::offline::offline().copy_to(p));
        }
    });
    st.on_set_offline_list(|id, on| {
        crate::core::offline::choose_list(&id, on);
        refresh_later();
    });
    st.on_set_offline(|v| {
        engine().prefs.set_offline_enabled(v);
        std::thread::spawn(move || {
            let o = crate::core::offline::offline();
            if v {
                o.refresh(engine());
            } else {
                o.clear();
            }
        });
        refresh_later();
    });
    st.on_set_start_with_windows(|v| {
        engine().prefs.set_start_with_windows(v);
        startup::set(v);
        refresh_later();
    });
    st.on_set_24h(|v| {
        engine().prefs.set_use_24h(v);
        refresh_later();
    });
    st.on_schedule(|alarm, what, v| {
        let s = schedules();
        let mut x = if alarm { s.alarm.get() } else { s.sleep.get() };
        match what.as_str() {
            "on" => x.on = v == 1,
            "hour" => x.minute_of_day = ((x.hour() + v).rem_euclid(24)) * 60 + x.minute(),
            "minute" => x.minute_of_day = x.hour() * 60 + ((x.minute() / 5 + v).rem_euclid(12)) * 5,
            "day" => x.days ^= 1 << v,
            "fade" => x.fade_sec = step_in(if alarm { &ALARM_FADES } else { &SLEEP_FADES }, x.fade_sec, v),
            "playlist" => {
                let ids: Vec<String> = std::iter::once(String::new()).chain(engine().playlists.get().into_iter().map(|p| p.id)).collect();
                let i = ids.iter().position(|id| *id == x.playlist_id).unwrap_or(0) as i32;
                x.playlist_id = ids[(i + v).rem_euclid(ids.len() as i32) as usize].clone();
            }
            _ => {}
        }
        if alarm {
            s.set_alarm(x);
        } else {
            s.set_sleep(x);
        }
        refresh_later();
    });
    st.on_night_change(|what, v| {
        let s = schedules();
        let mut n: NightMode = s.night.get();
        match what.as_str() {
            "on" => n.on = v == 1,
            "start" => n.start_min = (n.start_min + v * 30).rem_euclid(1440),
            "end" => n.end_min = (n.end_min + v * 30).rem_euclid(1440),
            "level" => n.level_pct = v.clamp(5, 80),
            "fade" => n.fade_min = step_in(&NIGHT_FADES, if n.fade_min <= 1 { 0 } else { n.fade_min }, v).max(1),
            _ => {}
        }
        if n != s.night.get() {
            s.set_night(n);
            refresh_later();
        }
    });
    st.on_pick_theme(|name| {
        engine().set_theme(&name);
        clear_scene_for(&name);
        refresh_later();
    });
    st.on_pick_skin(|id| {
        engine().set_skin(&id);
        clear_scene_for(&id);
        refresh_later();
    });
    st.on_check_updates(|| {
        std::thread::spawn(|| {
            updates().checking.set(true);
            refresh_later();
            updates().check(true);
            refresh_later();
        });
    });

    // Keep the page up to date.
    let e = engine();
    e.status.on_change(|_| refresh_later());
    e.syncing.on_change(|_| refresh_later());
    e.library.on_change(|_| refresh_later());
    e.playlists.on_change(|_| refresh_later());
    e.theme.on_change(|_| refresh_later());
    crate::core::offline::offline().state.on_change(|_| refresh_later());
    crate::core::offline::offline().copying.on_change(|_| refresh_later());
    schedules().sleep.on_change(|_| refresh_later());
    schedules().alarm.on_change(|_| refresh_later());
    refresh(ui);
}

/// What the Redeem and Report forms show (changed from worker threads).
#[derive(Default)]
struct Forms {
    redeem_message: String,
    redeem_good: bool,
    redeem_busy: bool,
    report_kind: i32,
    pictures: Vec<std::path::PathBuf>,
    report_status: String,
    report_busy: bool,
}
static FORMS: std::sync::Mutex<Forms> = std::sync::Mutex::new(Forms {
    redeem_message: String::new(),
    redeem_good: false,
    redeem_busy: false,
    report_kind: 0,
    pictures: Vec::new(),
    report_status: String::new(),
    report_busy: false,
});

fn wire_forms(st: &SettingsState<'_>) {
    use crate::core::bugreports::{self, Kind, Sent};
    use crate::core::extras::{extras, Redeemed};
    st.on_redeem(|code| {
        let code = code.trim().to_string();
        if code.is_empty() || FORMS.lock().unwrap().redeem_busy {
            return;
        }
        {
            let mut f = FORMS.lock().unwrap();
            f.redeem_busy = true;
            f.redeem_good = false;
            f.redeem_message.clear();
        }
        refresh_later();
        std::thread::spawn(move || {
            let (r, item) = extras().redeem(&engine().http, &code);
            let what = item.as_ref().map(|i| (i.name.clone(), i.kind.clone())).unwrap_or_default();
            let place = if what.1 == "skin" { "Settings → Skins" } else { "Settings → Colours" };
            let mut f = FORMS.lock().unwrap();
            f.redeem_busy = false;
            f.redeem_good = matches!(r, Redeemed::Unlocked | Redeemed::AlreadyHave);
            f.redeem_message = match r {
                Redeemed::Unlocked => format!("Unlocked: {} {}! Find it in {place}.", what.0, what.1),
                Redeemed::AlreadyHave => format!("You already have {}. It's in {place}.", what.0),
                Redeemed::Invalid => "That code isn't valid. Check it and try again.".into(),
                Redeemed::NoInternet => "Couldn't connect. Try again when you're online.".into(),
            };
            drop(f);
            refresh_later();
        });
    });
    st.on_remove_extra(|id| {
        extras().remove(&id);
        refresh_later();
    });
    st.on_set_report_kind(|k| {
        FORMS.lock().unwrap().report_kind = k;
        refresh_later();
    });
    st.on_report_pick_pictures(|| {
        let picked = bugreports::pick_pictures();
        let mut f = FORMS.lock().unwrap();
        for p in picked {
            if f.pictures.len() < 4 && !f.pictures.contains(&p) {
                f.pictures.push(p);
            }
        }
        drop(f);
        refresh_later();
    });
    st.on_report_send(|text, with_log| {
        let text = text.trim().to_string();
        let mut f = FORMS.lock().unwrap();
        if f.report_busy {
            return;
        }
        if text.chars().count() < 3 {
            f.report_status = "Please write a few words first.".into();
            drop(f);
            refresh_later();
            return;
        }
        f.report_busy = true;
        f.report_status = "Sending…".into();
        let kind = if f.report_kind == 1 { Kind::Feature } else { Kind::Bug };
        let pics = f.pictures.clone();
        drop(f);
        refresh_later();
        std::thread::spawn(move || {
            let r = bugreports::submit(&engine().http, kind, &text, &pics, with_log);
            let mut f = FORMS.lock().unwrap();
            f.report_busy = false;
            f.report_status = match r {
                Sent::Sent => "Sent. Thank you!".into(),
                Sent::SavedForLater => "No internet. Saved; it will be sent later.".into(),
                Sent::Failed => "Couldn't send. Please try again later.".into(),
            };
            if r != Sent::Failed {
                f.pictures.clear();
            }
            drop(f);
            refresh_later();
        });
    });
    crate::core::extras::extras().items.on_change(|_| refresh_later());
}

/// A redeemed item with its own clock picture takes the clock area over.
fn clear_scene_for(key: &str) {
    if let Some(id) = key.strip_prefix("x:") {
        // A theme that comes with a built-in clock picture (the code-only one) turns it on.
        let scene = crate::core::extras::extras().items.with(|l| l.iter().find(|x| x.id == id).and_then(|x| x.json.get("scene")?.as_str().map(String::from)));
        if let Some(s) = scene {
            engine().set_clock_scene(&s);
            return;
        }
        let has_clock = crate::core::extras::extras().items.with(|l| l.iter().any(|x| x.id == id && x.json.contains_key("clock")));
        if has_clock {
            engine().set_clock_scene("");
        }
    }
}
