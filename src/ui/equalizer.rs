//! The equalizer part of Settings: the preset list, the 10 band sliders, the response curve and
//! the advanced (studio) controls.

use crate::audio::eq::{self, Eq, FREQ_LABELS, HIGH_CUTS, LOW_CUTS, PRESETS, RANGE_DB};
use crate::{AppWindow, SettingsState};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

const QS: [f32; 8] = [0.5, 0.7, 1.0, 1.4, 2.0, 3.0, 4.5, 6.0];

fn db_text(v: f32) -> String {
    if v.abs() < 0.05 {
        "0 dB".into()
    } else {
        format!("{v:+.1} dB")
    }
}

fn cut_text(hz: u32) -> String {
    match hz {
        0 => "Off".into(),
        h if h >= 1000 => format!("{} kHz", h / 1000),
        h => format!("{h} Hz"),
    }
}

/// The curve box's width / height (set by the page when it is laid out), as f32 bits.
static ASPECT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x40A0_0000); // 5.0

fn curve_w() -> f64 {
    200.0 * f32::from_bits(ASPECT.load(std::sync::atomic::Ordering::Relaxed)).clamp(1.0, 30.0) as f64
}

/// The response curve as path commands, in a curve_w() x 200 box (+15 dB at the top, -15 at the
/// bottom), from 20 Hz to 20 kHz on a log scale.
fn curve(e: &Eq) -> String {
    let w = curve_w();
    let mut s = String::new();
    for i in 0..=120 {
        let x = i as f64 / 120.0;
        let hz = 20.0 * 1000f64.powf(x);
        let db = if e.on { e.response_db(hz, 48000.0).clamp(-15.0, 15.0) } else { 0.0 };
        let y = 100.0 - db / 15.0 * 100.0;
        s.push_str(&format!("{} {:.1} {:.1} ", if i == 0 { "M" } else { "L" }, x * w, y));
    }
    s
}

/// Fills the equalizer's values. full also replaces the band sliders (not while one is dragged).
pub fn refresh(ui: &AppWindow, full: bool) {
    let st = ui.global::<SettingsState>();
    let e = eq::get();
    st.set_eq_on(e.on);
    st.set_eq_preset(e.preset.clone().into());
    st.set_eq_summary(if e.on { format!("On · {}{}", e.preset, if e.advanced { " · studio" } else { "" }) } else { "Off".into() }.into());
    if full {
        let names: Vec<SharedString> = PRESETS.iter().map(|p| p.0.into()).chain(std::iter::once("Custom".into())).collect();
        st.set_eq_presets(ModelRc::new(VecModel::from(names)));
        // Only when they changed: a new list rebuilds the sliders (and would drop one being dragged).
        let bands: Vec<f32> = e.bands.iter().map(|b| b / RANGE_DB).collect();
        let now: Vec<f32> = st.get_eq_bands().iter().collect();
        if now != bands {
            st.set_eq_bands(ModelRc::new(VecModel::from(bands)));
        }
        st.set_eq_labels(ModelRc::new(VecModel::from(FREQ_LABELS.iter().map(|l| SharedString::from(*l)).collect::<Vec<_>>())));
    }
    st.set_eq_advanced(e.advanced);
    st.set_eq_auto_preamp(e.auto_preamp);
    st.set_eq_preamp((e.preamp() / RANGE_DB + 1.0).clamp(0.0, 2.0) / 2.0);
    st.set_eq_preamp_text(db_text(e.preamp()).into());
    st.set_eq_q_text(format!("Q {:.1}", e.q).into());
    st.set_eq_low_cut(cut_text(e.low_cut_hz).into());
    st.set_eq_high_cut(cut_text(e.high_cut_hz).into());
    st.set_eq_width(e.width as f32 / 200.0);
    st.set_eq_width_text(match e.width {
        0 => "Mono".into(),
        100 => "As recorded".into(),
        w => format!("{w}%"),
    }
    .into());
    st.set_eq_balance((e.balance as f32 / 100.0 + 1.0) / 2.0);
    st.set_eq_balance_text(match e.balance {
        0 => "Centre".into(),
        b if b < 0 => format!("Left {}", -b),
        b => format!("Right {b}"),
    }
    .into());
    st.set_eq_limiter(e.limiter);
    st.set_eq_curve_w(curve_w() as f32);
    st.set_eq_curve(curve(&e).into());
}

/// The next value in a list (by its index), staying at the ends.
fn step_in<T: PartialEq + Copy>(list: &[T], now: T, by: i32) -> T {
    let i = list.iter().position(|v| *v == now).unwrap_or(0) as i32;
    list[(i + by).clamp(0, list.len() as i32 - 1) as usize]
}

pub fn wire(ui: &AppWindow) {
    let st = ui.global::<SettingsState>();
    let w = ui.as_weak();
    let redraw = move |full: bool| {
        if let Some(ui) = w.upgrade() {
            refresh(&ui, full);
        }
    };
    let r = redraw.clone();
    st.on_eq_curve_size(move |w, h| {
        if h > 1.0 {
            ASPECT.store((w / h).to_bits(), std::sync::atomic::Ordering::Relaxed);
            r(false);
        }
    });
    let r = redraw.clone();
    st.on_eq_pick_preset(move |name| {
        eq::change(|e| {
            if let Some(p) = PRESETS.iter().find(|p| p.0 == name.as_str()) {
                e.bands = p.1;
            }
            e.preset = name.to_string();
            e.on = true;
        });
        r(true);
    });
    let r = redraw.clone();
    // A band slider: v is -1..1 of the range; done when the mouse is let go.
    st.on_eq_band(move |i, v, done| {
        let db = ((v.clamp(-1.0, 1.0) * RANGE_DB) * 2.0).round() / 2.0;
        let f = |e: &mut Eq| {
            if let Some(b) = e.bands.get_mut(i as usize) {
                *b = db;
            }
            e.preset = PRESETS.iter().find(|p| p.1 == e.bands).map(|p| p.0.to_string()).unwrap_or_else(|| "Custom".into());
            e.on = true;
        };
        if done {
            eq::change(f);
        } else {
            eq::change_live(f);
        }
        r(done);
    });
    let r = redraw.clone();
    // Switches and steppers: what, and a value (on/off as 0/1, or a step of -1 / +1).
    st.on_eq_set(move |what, v, done| {
        let f = |e: &mut Eq| match what.as_str() {
            "on" => e.on = v > 0.5,
            "advanced" => e.advanced = v > 0.5,
            "auto-preamp" => e.auto_preamp = v > 0.5,
            "limiter" => e.limiter = v > 0.5,
            "preamp" => {
                e.preamp_db = ((v.clamp(0.0, 1.0) * 2.0 - 1.0) * RANGE_DB * 2.0).round() / 2.0;
                e.auto_preamp = false;
            }
            "width" => e.width = ((v.clamp(0.0, 1.0) * 200.0 / 5.0).round() * 5.0) as u32,
            "balance" => e.balance = ((v.clamp(0.0, 1.0) * 2.0 - 1.0) * 100.0 / 5.0).round() as i32 * 5,
            "q" => e.q = step_in(&QS, e.q, v as i32),
            "low-cut" => e.low_cut_hz = step_in(&LOW_CUTS, e.low_cut_hz, v as i32),
            "high-cut" => e.high_cut_hz = step_in(&HIGH_CUTS, e.high_cut_hz, v as i32),
            "reset" => {
                *e = Eq { on: e.on, advanced: e.advanced, ..Default::default() };
            }
            _ => {}
        };
        if done {
            eq::change(f);
        } else {
            eq::change_live(f);
        }
        r(done);
    });
}
