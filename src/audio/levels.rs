//! Sound levels in 16 bands (for the Retro Amp bars and party mode), from the app's own mixed
//! sound. Same bands and scale as the C# app's SoundLevels.

use super::player::player;
use std::sync::Mutex;

pub const BANDS: usize = 16;
const N: usize = 2048;

static SMOOTH: Mutex<[f32; BANDS]> = Mutex::new([0.0; BANDS]);

/// The 16 band levels now (0…1), or None if no sound is coming out.
pub fn read() -> Option<[f32; BANDS]> {
    let now = read_bands::<BANDS>()?;
    let mut smooth = SMOOTH.lock().unwrap();
    for b in 0..BANDS {
        smooth[b] = now[b].max(smooth[b] * 0.8);
    }
    Some(*smooth)
}

/// The levels right now in B bands from 40 Hz to 16 kHz, not smoothed.
pub fn read_bands<const B: usize>() -> Option<[f32; B]> {
    let (samples, rate) = player().last_samples_and_rate(N);
    if samples.len() < N || samples.iter().all(|s| s.abs() < 1e-5) {
        return None;
    }
    let mut re = vec![0f64; N];
    let mut im = vec![0f64; N];
    for i in 0..N {
        let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (N - 1) as f64).cos();
        re[i] = samples[i] as f64 * w;
    }
    fft(&mut re, &mut im);
    let mut out = [0f32; B];
    for b in 0..B {
        let f0 = 40.0 * 400f64.powf(b as f64 / B as f64);
        let f1 = 40.0 * 400f64.powf((b + 1) as f64 / B as f64);
        let i0 = ((f0 * N as f64 / rate as f64) as usize).max(1);
        let i1 = ((f1 * N as f64 / rate as f64) as usize).max(i0 + 1);
        let mut peak = 0f64;
        for i in i0..i1.min(N / 2) {
            peak = peak.max((re[i] * re[i] + im[i] * im[i]).sqrt());
        }
        let db = 20.0 * (peak + 1e-9).log10();
        out[b] = ((db + 20.0) / 50.0).clamp(0.0, 1.0) as f32;
    }
    Some(out)
}

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f64::consts::PI / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        for i in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a, b) = (i + k, i + k + len / 2);
                let vr = re[b] * cr - im[b] * ci;
                let vi = re[b] * ci + im[b] * cr;
                re[b] = re[a] - vr;
                im[b] = im[a] - vi;
                re[a] += vr;
                im[a] += vi;
                let nr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nr;
            }
        }
        len <<= 1;
    }
}
