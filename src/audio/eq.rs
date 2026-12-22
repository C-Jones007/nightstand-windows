//! The equalizer: 10 bands (31 Hz to 16 kHz) with presets, and studio controls for the advanced
//! view (preamp, auto preamp, band width, bass cut, treble cut, stereo width, balance and a clip
//! guard). It works on the mixed music just before it goes to the speakers.

use crate::core::engine::engine;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub const FREQS: [f64; 10] = [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
pub const FREQ_LABELS: [&str; 10] = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
/// The most a band can boost or cut (dB).
pub const RANGE_DB: f32 = 12.0;

/// Presets: name and the 10 band gains in dB.
pub const PRESETS: [(&str, [f32; 10]); 13] = [
    ("Flat", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Bass boost", [6.0, 5.0, 4.0, 2.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Treble boost", [0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 1.5, 3.5, 5.0, 6.0]),
    ("Vocal", [-2.0, -2.0, -1.0, 0.0, 2.0, 3.5, 3.5, 2.5, 1.0, 0.0]),
    ("Rock", [4.0, 3.0, 2.0, 0.0, -1.0, -1.0, 0.5, 2.0, 3.0, 3.5]),
    ("Pop", [-1.0, 0.0, 1.5, 3.0, 3.0, 1.5, 0.0, -0.5, -1.0, -1.0]),
    ("Jazz", [3.0, 2.0, 1.0, 1.5, -1.0, -1.0, 0.0, 1.0, 2.0, 3.0]),
    ("Classical", [3.0, 2.0, 1.0, 0.0, 0.0, 0.0, -0.5, 0.0, 1.5, 2.5]),
    ("Electronic", [5.0, 4.0, 1.0, 0.0, -2.0, 1.0, 0.0, 1.0, 3.0, 4.0]),
    ("Hip-hop", [5.0, 4.5, 2.0, 2.5, -1.0, -1.0, 1.0, 0.0, 1.0, 2.0]),
    ("Acoustic", [3.0, 2.5, 2.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 1.0]),
    ("Loudness", [5.0, 4.0, 2.0, 0.0, 0.0, -0.5, 0.0, 1.0, 3.0, 4.0]),
    ("Late night", [-3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 2.0, 1.0, 0.0, -1.0]),
];

/// Bass cut steps (Hz, 0 = off) and treble cut steps (Hz, 0 = off).
pub const LOW_CUTS: [u32; 7] = [0, 20, 30, 40, 60, 80, 120];
pub const HIGH_CUTS: [u32; 7] = [0, 18000, 16000, 14000, 12000, 10000, 8000];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Eq {
    pub on: bool,
    /// A preset name, or "Custom".
    pub preset: String,
    pub bands: [f32; 10],
    pub advanced: bool,
    /// Extra gain before the bands (dB), used when auto_preamp is off.
    pub preamp_db: f32,
    /// Lowers the level by the biggest boost, so boosting never makes the music distort.
    pub auto_preamp: bool,
    /// Band width (Q): smaller is wider and smoother, bigger is narrower and more exact.
    pub q: f32,
    pub low_cut_hz: u32,
    pub high_cut_hz: u32,
    /// Stereo width in percent: 0 = mono, 100 = as recorded, up to 200 = wider.
    pub width: u32,
    /// Left / right balance, -100 (left) to 100 (right).
    pub balance: i32,
    /// Holds peaks just under full scale instead of letting them crackle.
    pub limiter: bool,
}

impl Default for Eq {
    fn default() -> Self {
        Eq { on: false, preset: "Flat".into(), bands: [0.0; 10], advanced: false, preamp_db: 0.0, auto_preamp: true, q: 1.4, low_cut_hz: 0, high_cut_hz: 0, width: 100, balance: 0, limiter: true }
    }
}

impl Eq {
    /// The level change before the bands (dB): the user's preamp, or minus the biggest boost.
    pub fn preamp(&self) -> f32 {
        if self.auto_preamp || !self.advanced {
            -self.bands.iter().cloned().fold(0.0f32, f32::max) * 0.85
        } else {
            self.preamp_db
        }
    }

    /// True when the settings make any difference to the sound.
    fn active(&self) -> bool {
        self.on
    }

    /// The studio settings, or their neutral values when the advanced view is off.
    fn studio(&self) -> (f32, u32, u32, u32, i32, bool) {
        if self.advanced {
            (self.q.clamp(0.3, 6.0), self.low_cut_hz, self.high_cut_hz, self.width.min(200), self.balance.clamp(-100, 100), self.limiter)
        } else {
            (1.4, 0, 0, 100, 0, true)
        }
    }

    /// The overall response in dB at hz (for the curve on the settings page).
    pub fn response_db(&self, hz: f64, rate: f64) -> f64 {
        let (q, lc, hc, ..) = self.studio();
        let mut fs: Vec<Biquad> = vec![];
        for (i, g) in self.bands.iter().enumerate() {
            if g.abs() > 0.01 && FREQS[i] < rate * 0.45 {
                fs.push(Biquad::peak(FREQS[i], *g as f64, q as f64, rate));
            }
        }
        if lc > 0 {
            fs.push(Biquad::highpass(lc as f64, rate));
        }
        if hc > 0 && (hc as f64) < rate * 0.45 {
            fs.push(Biquad::lowpass(hc as f64, rate));
        }
        self.preamp() as f64 + fs.iter().map(|f| f.gain_db(hz, rate)).sum::<f64>()
    }
}

static SETTINGS: Mutex<Option<Eq>> = Mutex::new(None);

/// Frames the equalizer has worked on, and how many of them the clip guard turned down by more
/// than 1 dB (for the sound check: a guard that works all the time squashes the music).
pub static FRAMES: AtomicU64 = AtomicU64::new(0);
pub static SQUASHED: AtomicU64 = AtomicU64::new(0);
static VERSION: AtomicU64 = AtomicU64::new(1);

/// The equalizer's settings now.
pub fn get() -> Eq {
    let mut s = SETTINGS.lock().unwrap();
    // Tests can try other settings without changing the saved ones: NIGHTSTAND_EQ (the settings
    // as JSON, as saved in prefs.json).
    s.get_or_insert_with(|| {
        let json = std::env::var("NIGHTSTAND_EQ").unwrap_or_else(|_| engine().prefs.equalizer());
        serde_json::from_str(&json).unwrap_or_default()
    })
    .clone()
}

/// Saves new settings; the sound changes within about 10 ms.
pub fn set(e: Eq) {
    engine().prefs.set_equalizer(&serde_json::to_string(&e).unwrap_or_default());
    *SETTINGS.lock().unwrap() = Some(e);
    VERSION.fetch_add(1, Ordering::Relaxed);
}

/// Changes the settings with f for the sound now, without saving (while a slider is dragged).
pub fn change_live(f: impl FnOnce(&mut Eq)) {
    let mut e = get();
    f(&mut e);
    *SETTINGS.lock().unwrap() = Some(e);
    VERSION.fetch_add(1, Ordering::Relaxed);
}

/// Changes the settings with f and saves them.
pub fn change(f: impl FnOnce(&mut Eq)) {
    let mut e = get();
    f(&mut e);
    set(e);
}

/// One second-order filter (RBJ audio EQ cookbook), worked in f64 so deep bass stays clean.
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Biquad {
    fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Biquad {
        Biquad { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    fn peak(hz: f64, db: f64, q: f64, rate: f64) -> Biquad {
        let a = 10f64.powf(db / 40.0);
        let w = 2.0 * std::f64::consts::PI * hz / rate;
        let alpha = w.sin() / (2.0 * q);
        let c = w.cos();
        Biquad::norm(1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a)
    }

    fn highpass(hz: f64, rate: f64) -> Biquad {
        let w = 2.0 * std::f64::consts::PI * hz / rate;
        let alpha = w.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let c = w.cos();
        Biquad::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    fn lowpass(hz: f64, rate: f64) -> Biquad {
        let w = 2.0 * std::f64::consts::PI * hz / rate;
        let alpha = w.sin() / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        let c = w.cos();
        Biquad::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    /// This filter's gain at hz, in dB.
    fn gain_db(&self, hz: f64, rate: f64) -> f64 {
        let w = 2.0 * std::f64::consts::PI * hz / rate;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let (nr, ni) = (self.b0 + self.b1 * c1 + self.b2 * c2, -(self.b1 * s1 + self.b2 * s2));
        let (dr, di) = (1.0 + self.a1 * c1 + self.a2 * c2, -(self.a1 * s1 + self.a2 * s2));
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).max(1e-20).log10()
    }
}

/// A filter's memory for both channels.
#[derive(Clone, Copy, Default)]
struct State {
    z1: [f64; 2],
    z2: [f64; 2],
}

/// The equalizer as it runs in the mixer: filters, their memory, and the clip guard's level.
pub struct Processor {
    version: u64,
    rate: u32,
    on: bool,
    filters: Vec<(Biquad, State)>,
    pre: f64,
    width: f64,
    gains: [f64; 2],
    limiter: bool,
    lim_gain: f64,
    lim_release: f64,
}

impl Default for Processor {
    fn default() -> Self {
        Processor { version: 0, rate: 0, on: false, filters: vec![], pre: 1.0, width: 1.0, gains: [1.0; 2], limiter: false, lim_gain: 1.0, lim_release: 0.0 }
    }
}

impl Processor {
    /// Picks up new settings or a new speaker rate. Filter memory is kept where it can be, so a
    /// change while music plays doesn't click.
    fn update(&mut self, rate: u32) {
        let v = VERSION.load(Ordering::Relaxed);
        if v == self.version && rate == self.rate {
            return;
        }
        let e = get();
        let r = rate as f64;
        let (q, lc, hc, width, balance, limiter) = e.studio();
        let mut fs: Vec<Biquad> = vec![];
        for (i, g) in e.bands.iter().enumerate() {
            if g.abs() > 0.01 && FREQS[i] < r * 0.45 {
                fs.push(Biquad::peak(FREQS[i], *g as f64, q as f64, r));
            }
        }
        if lc > 0 {
            fs.push(Biquad::highpass(lc as f64, r));
        }
        if hc > 0 && (hc as f64) < r * 0.45 {
            fs.push(Biquad::lowpass(hc as f64, r));
        }
        let keep = rate == self.rate && fs.len() == self.filters.len();
        let old: Vec<State> = self.filters.iter().map(|f| f.1).collect();
        self.filters = fs.into_iter().enumerate().map(|(i, b)| (b, if keep { old[i] } else { State::default() })).collect();
        self.pre = 10f64.powf(e.preamp() as f64 / 20.0);
        self.width = width as f64 / 100.0;
        let b = balance as f64 / 100.0;
        // Balance turns one side down (the centre stays at full level).
        self.gains = [(1.0 - b).min(1.0), (1.0 + b).min(1.0)];
        self.limiter = limiter;
        self.lim_release = 1.0 - (-1.0 / (0.15 * r)).exp();
        // Tests can hear the music without the equalizer: NIGHTSTAND_EQ_OFF.
        self.on = e.active() && std::env::var_os("NIGHTSTAND_EQ_OFF").is_none();
        self.version = v;
        self.rate = rate;
    }

    /// Runs the equalizer over mixed stereo frames.
    pub fn process(&mut self, out: &mut [[f32; 2]], rate: u32) {
        self.update(rate);
        if !self.on {
            return;
        }
        const CEIL: f64 = 0.97;
        let mut squashed = 0u64;
        for f in out.iter_mut() {
            let mut s = [f[0] as f64 * self.pre, f[1] as f64 * self.pre];
            for (b, st) in self.filters.iter_mut() {
                for c in 0..2 {
                    let x = s[c];
                    let y = b.b0 * x + st.z1[c];
                    st.z1[c] = b.b1 * x - b.a1 * y + st.z2[c];
                    st.z2[c] = b.b2 * x - b.a2 * y;
                    s[c] = y;
                }
            }
            if self.width != 1.0 {
                let (m, d) = ((s[0] + s[1]) * 0.5, (s[0] - s[1]) * 0.5 * self.width);
                s = [m + d, m - d];
            }
            s[0] *= self.gains[0];
            s[1] *= self.gains[1];
            if self.limiter {
                let peak = s[0].abs().max(s[1].abs());
                let want = if peak * self.lim_gain > CEIL { CEIL / peak } else { 1.0 };
                // Instant when a peak needs less level, slow back up (about 150 ms).
                self.lim_gain = if want < self.lim_gain { want } else { self.lim_gain + (1.0f64.min(want) - self.lim_gain) * self.lim_release };
                s[0] *= self.lim_gain;
                s[1] *= self.lim_gain;
                if self.lim_gain < 0.891 {
                    squashed += 1;
                }
            }
            if s[0].is_finite() && s[1].is_finite() {
                *f = [s[0] as f32, s[1] as f32];
            } else {
                // Never pass on a broken value (it would silence the filters for good).
                *f = [0.0; 2];
                self.filters.iter_mut().for_each(|x| x.1 = State::default());
            }
        }
        FRAMES.fetch_add(out.len() as u64, Ordering::Relaxed);
        SQUASHED.fetch_add(squashed, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_gain_is_right() {
        let b = Biquad::peak(1000.0, 6.0, 1.4, 48000.0);
        assert!((b.gain_db(1000.0, 48000.0) - 6.0).abs() < 0.01);
        assert!(b.gain_db(50.0, 48000.0).abs() < 0.3);
        let h = Biquad::highpass(80.0, 48000.0);
        assert!((h.gain_db(80.0, 48000.0) + 3.01).abs() < 0.05);
        assert!(h.gain_db(1000.0, 48000.0).abs() < 0.05);
    }
}

/// Goes up each time the settings change (to know when to draw them again).
pub fn version() -> u64 {
    VERSION.load(Ordering::Relaxed)
}
