//! The sleep timer, the alarm and night mode (same text formats as the phone and the C# app).

use super::engine::engine;
use super::log;
use super::prop::Prop;
use crate::audio::player::player;
use chrono::{DateTime, Datelike, Duration, Local, Timelike};
use std::sync::{Mutex, OnceLock};

/// A sleep or alarm time. days has one bit per weekday (bit 0 = Monday … bit 6 = Sunday);
/// 0 means "once", and it switches itself off after it goes off.
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    pub on: bool,
    pub minute_of_day: i32,
    pub days: i32,
    pub fade_sec: i32,
    pub playlist_id: String,
}

impl Schedule {
    pub fn new(minute_of_day: i32, fade_sec: i32) -> Self {
        Schedule { on: false, minute_of_day, days: 0, fade_sec, playlist_id: String::new() }
    }
    pub fn hour(&self) -> i32 {
        self.minute_of_day / 60
    }
    pub fn minute(&self) -> i32 {
        self.minute_of_day % 60
    }
    fn has_day(&self, t: &DateTime<Local>) -> bool {
        self.days & (1 << t.weekday().num_days_from_monday()) != 0
    }

    /// The next time this goes off after from, or None if it's off.
    pub fn next(&self, from: Option<DateTime<Local>>) -> Option<DateTime<Local>> {
        if !self.on {
            return None;
        }
        let f = from.unwrap_or_else(Local::now);
        let mut t = f
            .with_hour(self.hour() as u32)?
            .with_minute(self.minute() as u32)?
            .with_second(0)?
            .with_nanosecond(0)?;
        if t <= f {
            t += Duration::days(1);
        }
        if self.days == 0 {
            return Some(t);
        }
        for _ in 0..8 {
            if self.has_day(&t) {
                return Some(t);
            }
            t += Duration::days(1);
        }
        None
    }

    pub fn encode(&self) -> String {
        format!("{},{},{},{},{}", self.on as i32, self.minute_of_day, self.days, self.fade_sec, self.playlist_id)
    }

    pub fn decode(s: &str, fallback: Schedule) -> Schedule {
        let parts: Vec<&str> = s.splitn(5, ',').collect();
        if parts.len() < 4 {
            return fallback;
        }
        let n = |i: usize| parts[i].trim().parse::<i32>().ok();
        match (n(1), n(2), n(3)) {
            (Some(m), Some(d), Some(f)) => Schedule { on: parts[0] == "1", minute_of_day: m, days: d, fade_sec: f, playlist_id: parts.get(4).unwrap_or(&"").to_string() },
            _ => fallback,
        }
    }
}

/// "Sat 07:00" style text, or "Off".
pub fn describe(t: Option<DateTime<Local>>, use_24h: bool) -> String {
    match t {
        None => "Off".into(),
        Some(t) => format!("{} {}", t.format("%a"), if use_24h { t.format("%H:%M").to_string() } else { t.format("%-I:%M %P").to_string() }),
    }
}

/// Night mode: from start_min the window slowly dims over fade_min minutes down to level_pct%,
/// stays dim through the night, and is back to normal at end_min. Only this app is dimmed.
#[derive(Clone, Debug, PartialEq)]
pub struct NightMode {
    pub on: bool,
    pub start_min: i32,
    pub end_min: i32,
    pub fade_min: i32,
    pub level_pct: i32,
}

impl Default for NightMode {
    fn default() -> Self {
        NightMode { on: false, start_min: 22 * 60, end_min: 7 * 60, fade_min: 30, level_pct: 15 }
    }
}

impl NightMode {
    pub fn encode(&self) -> String {
        format!("{},{},{},{},{}", self.on as i32, self.start_min, self.end_min, self.fade_min, self.level_pct)
    }
    pub fn decode(s: &str) -> NightMode {
        let p: Vec<i32> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        if p.len() < 5 {
            return NightMode::default();
        }
        NightMode { on: p[0] == 1, start_min: p[1], end_min: p[2], fade_min: p[3], level_pct: p[4] }
    }
    /// How bright the window should be now (1 = normal).
    pub fn factor(&self, now: DateTime<Local>) -> f64 {
        if !self.on {
            return 1.0;
        }
        let minute = now.hour() as f64 * 60.0 + now.minute() as f64 + now.second() as f64 / 60.0;
        let mut length = ((self.end_min - self.start_min + 1440) % 1440) as f64;
        if length == 0.0 {
            length = 1440.0;
        }
        let since = ((minute - self.start_min as f64) % 1440.0 + 1440.0) % 1440.0;
        if since >= length {
            return 1.0;
        }
        let progress = (since / (self.fade_min.max(1) as f64)).clamp(0.0, 1.0);
        1.0 - (1.0 - self.level_pct as f64 / 100.0) * progress
    }
}

pub struct Schedules {
    pub sleep: Prop<Schedule>,
    pub alarm: Prop<Schedule>,
    pub night: Prop<NightMode>,
    /// How bright the window should be (night mode), 0..1.
    pub brightness: Prop<f64>,
    /// Set when the alarm goes off, so the window can show itself and the clock.
    pub ringing: Prop<u64>,
    at: Mutex<(Option<DateTime<Local>>, Option<DateTime<Local>>)>,
}

pub fn schedules() -> &'static Schedules {
    static S: OnceLock<Schedules> = OnceLock::new();
    S.get_or_init(|| {
        let p = &engine().prefs;
        let sleep = Schedule::decode(&p.sleep_raw(), Schedule::new(23 * 60, 60));
        let alarm = Schedule::decode(&p.alarm_raw(), Schedule::new(7 * 60, 30));
        let at = (sleep.next(None), alarm.next(None));
        Schedules {
            sleep: Prop::new(sleep),
            alarm: Prop::new(alarm),
            night: Prop::new(NightMode::decode(&p.night_mode_raw())),
            brightness: Prop::new(1.0),
            ringing: Prop::new(0),
            at: Mutex::new(at),
        }
    })
}

impl Schedules {
    pub fn set_sleep(&self, s: Schedule) {
        engine().prefs.set_sleep_raw(&s.encode());
        self.at.lock().unwrap().0 = s.next(None);
        self.sleep.set(s);
    }
    pub fn set_alarm(&self, s: Schedule) {
        engine().prefs.set_alarm_raw(&s.encode());
        self.at.lock().unwrap().1 = s.next(None);
        self.alarm.set(s);
    }
    pub fn set_night(&self, n: NightMode) {
        engine().prefs.set_night_mode_raw(&n.encode());
        self.night.set(n);
        self.tick();
    }

    /// Starts checking every 5 seconds (on its own thread).
    pub fn start(&'static self) {
        self.tick();
        std::thread::Builder::new()
            .name("schedules".into())
            .spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                self.tick();
            })
            .ok();
    }

    fn tick(&self) {
        let now = Local::now();
        self.brightness.set((self.night.get().factor(now) * 100.0).round() / 100.0);
        let (sleep_at, alarm_at) = *self.at.lock().unwrap();
        if let Some(s) = sleep_at.filter(|s| now >= *s) {
            let sl = self.sleep.get();
            // Only if it's not hours late (the computer was asleep): then just move on.
            if (now - s).num_minutes() < 10 {
                log::i("Alarms", format!("sleep: fading out over {} s", sl.fade_sec));
                player().fade_out_and_pause(sl.fade_sec as i64 * 1000);
            }
            if sl.days == 0 {
                self.set_sleep(Schedule { on: false, ..sl });
            } else {
                self.at.lock().unwrap().0 = sl.next(Some(now + Duration::seconds(1)));
            }
        }
        if let Some(a) = alarm_at.filter(|a| now >= *a) {
            let al = self.alarm.get();
            if (now - a).num_minutes() < 10 {
                let al2 = al.clone();
                std::thread::spawn(move || ring(&al2));
            }
            if al.days == 0 {
                self.set_alarm(Schedule { on: false, ..al });
            } else {
                self.at.lock().unwrap().1 = al.next(Some(now + Duration::seconds(1)));
            }
        }
    }
}

/// The alarm: starts the music quietly and fades it up.
fn ring(al: &Schedule) {
    let e = engine();
    log::i("Alarms", "alarm: starting");
    let mut items = vec![];
    if let Some(pl) = e.playlists.get().into_iter().find(|p| p.id == al.playlist_id) {
        items = e.playlist_queue(&pl);
        if !items.is_empty() {
            e.active_playlist.set(Some(pl));
        }
    }
    if items.is_empty() {
        e.active_playlist.set(None);
        items = e.shuffled_library();
    }
    if items.is_empty() {
        return;
    }
    player().start_alarm(items, al.fade_sec as i64 * 1000);
    let s = schedules();
    s.ringing.set(s.ringing.get() + 1);
}
