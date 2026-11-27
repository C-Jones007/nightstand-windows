//! The Settings page: fills the SettingsState global and handles its buttons.

use super::look::{self, color, Palette, SKINS, THEMES};
use crate::audio::player::player;
use crate::core::engine::engine;
use crate::core::schedules::{describe, schedules, NightMode, Schedule};
use crate::core::{log, startup, updates::{installed_version, updates}};
use crate::{AppWindow, NightView, ScheduleView, SettingsState, SwatchView};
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
pub fn refresh_later() {
    let _ = slint::invoke_from_event_loop(|| {
        if let Some(ui) = UI.get().and_then(|w| w.0.upgrade()) {
            refresh(&ui);
        }
    });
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
    st.set_leveler(e.leveler.get());
    st.set_crossfade(e.prefs.crossfade_sec() as i32);
    st.set_play_after_close(e.prefs.play_after_close());
    st.set_start_with_windows(e.prefs.start_with_windows());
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
    let themes: Vec<SwatchView> = THEMES.iter().map(|t| swatch(t.name, t.name, "", t, theme == t.name)).collect();
    st.set_themes(ModelRc::new(VecModel::from(themes)));
    let skin = e.skin.get();
    let cur = look::named(&theme);
    let skins: Vec<SwatchView> = SKINS.iter().map(|k| swatch(k.id, k.label, k.blurb, k.palette.as_ref().unwrap_or(&cur), skin == k.id)).collect();
    st.set_skins(ModelRc::new(VecModel::from(skins)));
    st.set_skin_label(look::skin_label(&skin).into());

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
    st.on_sign_in(|spotify| {
        // The sign-in window (WebView2) is ported in a later step.
        log::i("Settings", format!("sign-in asked for {}", if spotify { "Spotify" } else { "YouTube Music" }));
        engine().status.set("Sign-in is not in this test version yet.".into());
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
        refresh_later();
    });
    st.on_pick_skin(|id| {
        engine().set_skin(&id);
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
    schedules().sleep.on_change(|_| refresh_later());
    schedules().alarm.on_change(|_| refresh_later());
    refresh(ui);
}
