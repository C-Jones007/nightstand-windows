//! Our own sound pipeline: songs are decoded here (symphonia) and mixed into the speakers
//! (WASAPI through cpal). Two decks for crossfades, a volume per deck, and the last samples kept
//! for the spectrum bars. This does not use Windows' media player at all.
//!
//! The music is decoded and mixed a little ahead (about 100 ms) on its own high-priority thread
//! into a small buffer; the speakers' callback only copies from that buffer. So the sound keeps
//! playing smoothly when the computer is busy (moving windows, drawing, other apps), instead of
//! breaking up whenever a decode or a lock makes the callback late.

use crate::core::log;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// One song, decoded as it plays.
pub struct Song {
    format: Option<Box<dyn FormatReader>>,
    decoder: Option<Box<dyn Decoder>>,
    /// Sound from YouTube Music's web player i (audio/web.rs) instead of a file.
    live: Option<(usize, std::sync::Arc<super::web::Live>)>,
    /// Frames of silence left in pending while waiting for the web player (not counted as played).
    silent: usize,
    /// The web player's sound ran out: silence until enough has come again (counted once per gap).
    waiting: bool,
    /// The web player's sound level now: fades in after a wait, out before one (no clicks).
    gain: f32,
    track_id: u32,
    pub rate: u32,
    channels: usize,
    /// Decoded samples not yet played (interleaved, the song's own channels).
    pending: Vec<f32>,
    pending_pos: usize,
    /// Frames played so far (at the song's own rate).
    pub played: u64,
    pub duration_ms: i64,
    pub ended: bool,
    /// Fractional read position for the rate change.
    frac: f64,
    /// The last TAPS frames read, stored twice (so they are always one straight slice).
    win: Box<[[f32; 2]; 2 * TAPS]>,
    win_pos: usize,
    /// Frames of silence fed in after the song's end (to play out the filter).
    tail: usize,
    /// The rate-change filter, made for this song's rate and the speakers' rate.
    filter: Option<(u32, std::sync::Arc<Vec<f32>>)>,
}

/// Web player sound: frames kept back to fade out over when it runs out (5 ms at 48 kHz).
const LIVE_FADE: usize = 240;
/// Web player sound: how much must have come before playing on after it ran out.
const LIVE_REFILL_MS: usize = 500;

/// Rate-change filter length (frames on each side of the point being played: TAPS / 2).
const TAPS: usize = 48;
/// Filter steps between two frames (finer in-between points are blended from the two nearest).
const PHASES: usize = 256;

/// A windowed-sinc low-pass filter table for changing from in_rate to out_rate: PHASES + 1 rows of
/// TAPS weights. Keeps everything up to about 20 kHz and removes the harsh mirror tones that a
/// plain rate change makes.
fn make_filter(in_rate: u32, out_rate: u32) -> Vec<f32> {
    let cut = (out_rate as f64 / in_rate as f64).min(1.0) * 0.95;
    let half = TAPS as f64 / 2.0;
    let beta = 9.0;
    let bessel = |x: f64| {
        let (mut sum, mut term) = (1.0, 1.0);
        for k in 1..40 {
            term *= (x / 2.0) / k as f64;
            sum += term * term;
        }
        sum
    };
    let norm = bessel(beta);
    let mut t = Vec::with_capacity((PHASES + 1) * TAPS);
    for p in 0..=PHASES {
        let frac = p as f64 / PHASES as f64;
        let row: Vec<f64> = (0..TAPS)
            .map(|k| {
                let x = k as f64 - (half - 1.0) - frac;
                let sinc = if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * cut * x).sin() / (std::f64::consts::PI * cut * x) };
                let r = x / half;
                let w = if r.abs() >= 1.0 { 0.0 } else { bessel(beta * (1.0 - r * r).sqrt()) / norm };
                cut * sinc * w
            })
            .collect();
        let sum: f64 = row.iter().sum();
        t.extend(row.iter().map(|v| (v / sum) as f32));
    }
    t
}

impl Song {
    pub fn open(data: Vec<u8>, ext: &str, duration_hint_ms: i64) -> Result<Song, String> {
        let mss = MediaSourceStream::new(Box::new(Cursor::new(data)), Default::default());
        let mut hint = Hint::new();
        hint.with_extension(match ext { "webm" => "webm", "mp3" => "mp3", _ => "m4a" });
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
            .map_err(|e| format!("can't read the song: {e}"))?;
        let format = probed.format;
        let track = format.default_track().ok_or("no audio in the song")?;
        let params = track.codec_params.clone();
        let decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default()).map_err(|e| format!("can't decode the song: {e}"))?;
        let rate = params.sample_rate.unwrap_or(44100);
        let duration_ms = match params.n_frames {
            Some(n) if n > 0 => (n as i64 * 1000) / rate as i64,
            _ => duration_hint_ms,
        };
        Ok(Song {
            track_id: track.id,
            format: Some(format),
            decoder: Some(decoder),
            live: None,
            silent: 0,
            waiting: false,
            gain: 1.0,
            rate,
            channels: params.channels.map(|c| c.count()).unwrap_or(2).max(1),
            pending: vec![],
            pending_pos: 0,
            played: 0,
            duration_ms,
            ended: false,
            frac: 0.0,
            win: Box::new([[0.0; 2]; 2 * TAPS]),
            win_pos: 0,
            tail: 0,
            filter: None,
        })
    }

    /// A song played from web player i's sound (its rate must be known: some sound has come).
    pub fn live(i: usize, l: std::sync::Arc<super::web::Live>, duration_ms: i64) -> Song {
        let rate = l.rate.load(std::sync::atomic::Ordering::Relaxed).max(8000);
        Song {
            format: None,
            decoder: None,
            live: Some((i, l)),
            silent: 0,
            waiting: false,
            gain: 1.0,
            track_id: 0,
            rate,
            channels: 2,
            pending: vec![],
            pending_pos: 0,
            played: 0,
            duration_ms,
            ended: false,
            frac: 0.0,
            win: Box::new([[0.0; 2]; 2 * TAPS]),
            win_pos: 0,
            tail: 0,
            filter: None,
        }
    }

    pub fn is_live(&self) -> bool {
        self.live.is_some()
    }

    pub fn position_ms(&self) -> i64 {
        (self.played as i64 * 1000) / self.rate as i64
    }

    pub fn seek(&mut self, ms: i64) {
        if let Some((i, _)) = &self.live {
            super::web::seek(*i, ms);
            self.pending.clear();
            self.pending_pos = 0;
            self.silent = 0;
            self.played = (ms.max(0) as u64 * self.rate as u64) / 1000;
            // Wait for the new place's sound, then fade it in.
            self.waiting = true;
            self.gain = 0.0;
            self.ended = false;
            self.win.fill([0.0; 2]);
            self.tail = 0;
            self.frac = 0.0;
            return;
        }
        let to = SeekTo::Time { time: Time::from(ms.max(0) as f64 / 1000.0), track_id: Some(self.track_id) };
        let (Some(format), Some(decoder)) = (self.format.as_mut(), self.decoder.as_mut()) else { return };
        match format.seek(SeekMode::Accurate, to) {
            Ok(done) => {
                decoder.reset();
                self.pending.clear();
                self.pending_pos = 0;
                self.played = done.actual_ts;
                self.ended = false;
                self.win.fill([0.0; 2]);
                self.tail = 0;
                self.frac = 0.0;
            }
            Err(e) => log::w("Audio", format!("seek failed: {e}")),
        }
    }

    /// Decodes the next packet into pending. False at the end of the song.
    fn refill(&mut self) -> bool {
        if let Some((_, l)) = &self.live {
            // The web player's sound comes in pieces, sometimes late. A few frames are always kept
            // back, so when it runs out the music fades out over them instead of stopping dead
            // (a click); then it waits until LIVE_REFILL_MS has come and fades back in. Before,
            // each late piece made a 5 ms hole, about every 3 s: heard as crackle.
            let mut b = l.buf.lock().unwrap();
            let ended = l.ended.load(Ordering::Relaxed);
            self.pending.clear();
            self.pending_pos = 0;
            if b.is_empty() && ended {
                return false;
            }
            let refill = self.rate as usize * LIVE_REFILL_MS / 1000;
            if self.waiting && (b.len() >= refill || ended) {
                self.waiting = false;
            }
            if self.waiting {
                self.pending.resize(256 * 2, 0.0);
                self.silent = 256;
                return true;
            }
            let step = 1.0 / LIVE_FADE as f32;
            let running_out = b.len() <= LIVE_FADE && !ended;
            let n = if running_out { b.len() } else { (b.len() - if ended { 0 } else { LIVE_FADE }).min(1024) };
            let from = self.gain;
            for (k, f) in b.drain(..n).enumerate() {
                // Running out: from the level now down to nothing over the frames left.
                self.gain = if running_out { from * (1.0 - (k + 1) as f32 / n as f32) } else { (self.gain + step).min(1.0) };
                self.pending.push(f[0] * self.gain);
                self.pending.push(f[1] * self.gain);
            }
            if running_out {
                self.waiting = true;
                self.gain = 0.0;
                if self.played > 0 {
                    LATE.fetch_add(1, Ordering::Relaxed);
                }
            }
            if self.pending.is_empty() {
                self.pending.resize(256 * 2, 0.0);
                self.silent = 256;
            } else {
                self.silent = 0;
            }
            return true;
        }
        let (Some(format), Some(decoder)) = (self.format.as_mut(), self.decoder.as_mut()) else { return false };
        loop {
            let packet = match format.next_packet() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match decoder.decode(&packet) {
                Ok(buf) => {
                    let mut sb = SampleBuffer::<f32>::new(buf.capacity() as u64, *buf.spec());
                    sb.copy_interleaved_ref(buf);
                    self.pending.clear();
                    self.pending.extend_from_slice(sb.samples());
                    self.pending_pos = 0;
                    if !self.pending.is_empty() {
                        return true;
                    }
                }
                Err(symphonia::core::errors::Error::DecodeError(_)) => continue, // skip one bad packet
                Err(_) => return false,
            }
        }
    }

    /// The next stereo frame at the song's own rate.
    fn next_frame(&mut self) -> Option<[f32; 2]> {
        if self.pending_pos >= self.pending.len() && !self.refill() {
            return None;
        }
        let p = &self.pending[self.pending_pos..];
        let f = if self.channels == 1 { [p[0], p[0]] } else { [p[0], p[1]] };
        self.pending_pos += self.channels;
        if self.silent > 0 {
            self.silent -= 1;
        } else {
            self.played += 1;
        }
        Some(f)
    }

    /// Reads one more frame into the filter window (silence after the end). False once the
    /// filter has played out.
    fn push_frame(&mut self) -> bool {
        let f = match self.next_frame() {
            Some(f) => f,
            None => {
                self.tail += 1;
                if self.tail > TAPS / 2 {
                    return false;
                }
                [0.0; 2]
            }
        };
        self.win[self.win_pos] = f;
        self.win[self.win_pos + TAPS] = f;
        self.win_pos = (self.win_pos + 1) % TAPS;
        true
    }

    /// Adds this song's sound into out (stereo, at out_rate) times vol. Changes the rate with a
    /// high-quality windowed-sinc filter (not by repeating samples, which sounds harsh).
    fn mix_into(&mut self, out: &mut [[f32; 2]], out_rate: u32, vol: f32) {
        let step = self.rate as f64 / out_rate as f64;
        let same = self.rate == out_rate;
        if !same && self.filter.as_ref().map(|f| f.0) != Some(out_rate) {
            self.filter = Some((out_rate, std::sync::Arc::new(make_filter(self.rate, out_rate))));
        }
        let table = if same { None } else { self.filter.as_ref().map(|f| f.1.clone()) };
        for o in out.iter_mut() {
            if self.ended {
                return;
            }
            while self.frac >= 1.0 {
                if !self.push_frame() {
                    self.ended = true;
                    return;
                }
                self.frac -= 1.0;
            }
            let w = &self.win[self.win_pos..self.win_pos + TAPS];
            let (l, r) = match &table {
                // Same rate: the frame itself (the window's middle).
                None => (w[TAPS / 2 - 1][0], w[TAPS / 2 - 1][1]),
                Some(t) => {
                    let pf = self.frac * PHASES as f64;
                    let p = (pf as usize).min(PHASES - 1);
                    let a = (pf - p as f64) as f32;
                    let (r0, r1) = (&t[p * TAPS..(p + 1) * TAPS], &t[(p + 1) * TAPS..(p + 2) * TAPS]);
                    let (mut l, mut r) = (0.0f32, 0.0f32);
                    for k in 0..TAPS {
                        let c = r0[k] + (r1[k] - r0[k]) * a;
                        l += w[k][0] * c;
                        r += w[k][1] * c;
                    }
                    (l, r)
                }
            };
            o[0] += l * vol;
            o[1] += r * vol;
            self.frac += step;
        }
    }
}

/// A slot that can hold a song and plays it at a volume.
#[derive(Default)]
pub struct Deck {
    pub song: Option<Song>,
    pub playing: bool,
    pub volume: f32,
    /// Set once when the song runs out (the player picks it up).
    pub just_ended: bool,
}

pub struct Mixer {
    pub decks: [Deck; 2],
    pub out_rate: u32,
    /// Set by the player on pause, seek, play and a new song: the sound mixed ahead is thrown
    /// away, so the change is heard at once (not after the buffer).
    pub flush: bool,
    /// The last 2048 mixed mono samples, for the spectrum bars.
    pub recent: Vec<f32>,
    recent_pos: usize,
    /// The equalizer (works on the mixed music).
    eq: super::eq::Processor,
}

impl Mixer {
    fn render(&mut self, out: &mut [[f32; 2]]) {
        out.fill([0.0; 2]);
        let rate = self.out_rate;
        for d in self.decks.iter_mut() {
            if !d.playing {
                continue;
            }
            if let Some(s) = d.song.as_mut() {
                s.mix_into(out, rate, d.volume);
                if s.ended && !d.just_ended {
                    d.just_ended = true;
                    d.playing = false;
                }
            }
        }
        self.eq.process(out, rate);
        let mut clipped = 0u64;
        for f in out.iter_mut() {
            if f[0].abs() > 1.0 || f[1].abs() > 1.0 {
                clipped += 1;
            }
            f[0] = f[0].clamp(-1.0, 1.0);
            f[1] = f[1].clamp(-1.0, 1.0);
            self.recent[self.recent_pos] = (f[0] + f[1]) * 0.5;
            self.recent_pos = (self.recent_pos + 1) % self.recent.len();
        }
        if clipped > 0 {
            CLIPPED.fetch_add(clipped, Ordering::Relaxed);
        }
    }

    /// The last n mixed samples, oldest first.
    pub fn last_samples(&self, n: usize) -> Vec<f32> {
        let len = self.recent.len();
        let n = n.min(len);
        (0..n).map(|i| self.recent[(self.recent_pos + len - n + i) % len]).collect()
    }
}

pub type SharedMixer = Arc<Mutex<Mixer>>;

/// Mixed sound waiting for the speakers (stereo frames).
type Ring = Arc<Mutex<VecDeque<[f32; 2]>>>;

/// How far ahead the music is mixed (more than the speakers' buffer, so their biggest request is
/// always ready). More rides out longer busy moments; pause and seek are still quick (it is thrown
/// away).
const AHEAD_MS: u32 = 250;

/// The buffer asked for at the speakers (Windows keeps this much ready to play).
const DEVICE_MS: u32 = 100;

/// The longest wait between two of the speakers' requests for sound (microseconds), for tests.
static WORST_GAP_US: AtomicU64 = AtomicU64::new(0);

/// The longest wait between the speakers' requests since the last call (ms), for tests.
pub fn take_worst_gap_ms() -> f64 {
    WORST_GAP_US.swap(0, Ordering::Relaxed) as f64 / 1000.0
}

/// Times the speakers asked for sound before it was ready (test builds log it).
static SHORT: AtomicU64 = AtomicU64::new(0);

/// How often the speakers had to wait for sound so far (for the audio test).
pub fn short_count() -> u64 {
    SHORT.load(Ordering::Relaxed)
}

/// Times the web player's sound ran out while its song played (each one is a short gap you hear).
static LATE: AtomicU64 = AtomicU64::new(0);

/// How often the web player's sound ran out so far.
pub fn late_count() -> u64 {
    LATE.load(Ordering::Relaxed)
}

/// Frames that went past full level and were cut off (heard as crackle).
static CLIPPED: AtomicU64 = AtomicU64::new(0);

/// How many frames were cut off at full level so far.
pub fn clipped_count() -> u64 {
    CLIPPED.load(Ordering::Relaxed)
}

/// Sound check for tests: NIGHTSTAND_TAP=file saves exactly what goes to the speakers (32-bit
/// float stereo, no header); with NIGHTSTAND_TAP_SILENT the speakers get silence meanwhile.
static TAP: std::sync::OnceLock<Option<(Mutex<Sender<Vec<[f32; 2]>>>, bool)>> = std::sync::OnceLock::new();

fn tap() -> &'static Option<(Mutex<Sender<Vec<[f32; 2]>>>, bool)> {
    TAP.get_or_init(|| {
        let path = std::env::var_os("NIGHTSTAND_TAP")?;
        let mut file = std::io::BufWriter::new(std::fs::File::create(path).ok()?);
        let (tx, rx) = channel::<Vec<[f32; 2]>>();
        std::thread::spawn(move || {
            use std::io::Write;
            for v in rx {
                for f in v {
                    let _ = file.write_all(&f[0].to_le_bytes());
                    let _ = file.write_all(&f[1].to_le_bytes());
                }
                let _ = file.flush();
            }
        });
        Some((Mutex::new(tx), std::env::var_os("NIGHTSTAND_TAP_SILENT").is_some()))
    })
}

/// Gives the mixing thread the priority Windows uses for audio (MMCSS "Pro Audio"), or at least
/// a high one, so other work can't delay it.
fn boost_audio_thread() {
    use windows::core::w;
    use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    let mut task = 0u32;
    let ok = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) }.is_ok();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    if !ok {
        log::w("Audio", "no audio priority for the mixing thread; using high priority");
    }
}

/// Keeps the buffer filled: mixes 10 ms at a time until AHEAD_MS is ready, then naps briefly.
fn mix_ahead(mixer: SharedMixer, ring: Ring) {
    boost_audio_thread();
    let mut chunk: Vec<[f32; 2]> = vec![];
    let mut logged = ((0u64, 0u64, 0u64), std::time::Instant::now());
    // Tests can try a shorter buffer (about how the old way behaved): NIGHTSTAND_AHEAD_MS.
    let ahead: u32 = std::env::var("NIGHTSTAND_AHEAD_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(AHEAD_MS);
    loop {
        let rate = mixer.lock().map(|m| m.out_rate).unwrap_or(48000).max(8000);
        let have = ring.lock().map(|r| r.len()).unwrap_or(0);
        if have >= (rate * ahead / 1000) as usize {
            std::thread::sleep(std::time::Duration::from_millis(3));
            // Gaps in the sound go to the troubleshooting log (at most every 10 s), so crackle
            // can be measured, not only heard.
            let now = (SHORT.load(Ordering::Relaxed), LATE.load(Ordering::Relaxed), CLIPPED.load(Ordering::Relaxed));
            if now != logged.0 && logged.1.elapsed().as_secs() >= 10 {
                let (s, l, c) = (now.0 - logged.0 .0, now.1 - logged.0 .1, now.2 - logged.0 .2);
                logged = (now, std::time::Instant::now());
                std::thread::spawn(move || {
                    log::w("Audio", format!("sound gaps in the last 10 s: speakers waited {s}, web player late {l}; frames cut off at full level {c}"));
                    crate::core::debuglog::info("sound", "gaps or crackle in the last 10 s", None, &[("speakers_waited", s.to_string()), ("web_player_late", l.to_string()), ("frames_cut_off", c.to_string())]);
                });
            }
            continue;
        }
        chunk.resize((rate / 100) as usize, [0.0; 2]);
        let flushed = match mixer.lock() {
            Ok(mut m) => {
                let f = std::mem::take(&mut m.flush);
                if f {
                    // Drop what was mixed ahead before the change (under the mixer lock, so
                    // nothing older gets added after).
                    if let Ok(mut r) = ring.lock() {
                        r.clear();
                    }
                }
                m.render(&mut chunk);
                f
            }
            Err(_) => {
                chunk.fill([0.0; 2]);
                false
            }
        };
        let _ = flushed;
        if let Ok(mut r) = ring.lock() {
            r.extend(chunk.iter().copied());
        }
    }
}

/// Starts the sound output on its own thread. It reopens the speakers if they change or fail.
pub fn start() -> SharedMixer {
    let mixer = Arc::new(Mutex::new(Mixer { decks: Default::default(), out_rate: 48000, flush: false, recent: vec![0.0; 2048], recent_pos: 0, eq: Default::default() }));
    let ring: Ring = Arc::new(Mutex::new(VecDeque::with_capacity(48000)));
    {
        let (m, r) = (mixer.clone(), ring.clone());
        std::thread::Builder::new().name("sound-mix".into()).spawn(move || mix_ahead(m, r)).expect("sound mixing thread");
    }
    let m = mixer.clone();
    std::thread::Builder::new()
        .name("sound-out".into())
        .spawn(move || loop {
            let (tx, rx) = channel::<()>();
            match open_stream(&m, &ring, tx) {
                Ok((stream, using)) => {
                    // Follow Windows' default output: when it changes (Bluetooth connected,
                    // headphones plugged in, speakers chosen in Windows), move the sound there.
                    // Also reopen if the device fails.
                    let moved = loop {
                        match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                if let Some(now) = default_output_name() {
                                    if now != using {
                                        break Some(now);
                                    }
                                }
                            }
                            _ => break None,
                        }
                    };
                    drop(stream);
                    match moved {
                        Some(to) => {
                            log::i("Audio", format!("Windows' default output changed to {to}; switching"));
                            continue;
                        }
                        None => log::w("Audio", "sound device failed, reopening"),
                    }
                }
                Err(e) => log::w("Audio", format!("can't open the speakers: {e}")),
            }
            std::thread::sleep(std::time::Duration::from_millis(1000));
        })
        .expect("sound thread");
    mixer
}

/// The name of Windows' default output device now.
fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device().and_then(|d| d.name().ok())
}

/// Opens Windows' default output; returns the stream and the device's name.
fn open_stream(mixer: &SharedMixer, ring: &Ring, failed: Sender<()>) -> Result<(cpal::Stream, String), String> {
    let host = cpal::default_host();
    let dev = host.default_output_device().ok_or("no speakers")?;
    let using = dev.name().unwrap_or_default();
    let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    let rate = cfg.sample_rate().0;
    let channels = cfg.channels() as usize;
    {
        let mut m = mixer.lock().unwrap();
        m.out_rate = rate;
        m.flush = true; // what was mixed for the old speakers is at the wrong rate
    }
    log::i("Audio", format!("speakers: {} at {rate} Hz, {channels} channels, {:?}", dev.name().unwrap_or_default(), cfg.sample_format()));
    // The speakers' callback: copies mixed sound from the buffer. It never decodes and never waits
    // for the mixer (silence only if the buffer ran dry). Its thread gets Windows' audio priority
    // the first time it runs, so a busy PC (a browser loading pages) can't make it late.
    let r = ring.clone();
    let fill = move |out: &mut dyn FnMut(usize, [f32; 2]), n: usize| {
        thread_local! {
            static BOOSTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            static LAST: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
        }
        if !BOOSTED.with(|b| b.replace(true)) && std::env::var_os("NIGHTSTAND_NO_BOOST").is_none() {
            boost_audio_thread();
        }
        let now = std::time::Instant::now();
        if let Some(last) = LAST.with(|l| l.replace(Some(now))) {
            WORST_GAP_US.fetch_max((now - last).as_micros() as u64, Ordering::Relaxed);
        }
        let mut q = r.lock().unwrap_or_else(|e| e.into_inner());
        let mut short = false;
        let tap = tap();
        let mut tapped = if tap.is_some() { Vec::with_capacity(n) } else { vec![] };
        for i in 0..n {
            let f = match q.pop_front() {
                Some(f) => f,
                None => {
                    short = true;
                    [0.0; 2]
                }
            };
            if let Some((_, silent)) = tap {
                tapped.push(f);
                out(i, if *silent { [0.0; 2] } else { f });
            } else {
                out(i, f);
            }
        }
        drop(q);
        if let Some((tx, _)) = tap {
            let _ = tx.lock().map(|t| t.send(tapped));
        }
        if short {
            SHORT.fetch_add(1, Ordering::Relaxed);
        }
    };
    let err = move |e: cpal::StreamError| {
        log::w("Audio", format!("sound output error: {e}"));
        let _ = failed.send(());
    };
    let build = |config: &cpal::StreamConfig| match cfg.sample_format() {
        cpal::SampleFormat::F32 => {
            let fill = fill.clone();
            dev.build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    let n = data.len() / channels;
                    fill(&mut |i, f| {
                        for c in 0..channels {
                            data[i * channels + c] = if c < 2 { f[c] } else { 0.0 };
                        }
                    }, n);
                },
                err.clone(),
                None,
            )
            .map_err(|e| e.to_string())
        }
        cpal::SampleFormat::I16 => {
            let fill = fill.clone();
            dev.build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    let n = data.len() / channels;
                    fill(&mut |i, f| {
                        for c in 0..channels {
                            // 16-bit speakers: TPDF dither (two random values, about one step of
                            // noise) instead of cutting off, so quiet parts stay smooth, not grainy.
                            data[i * channels + c] = if c < 2 {
                                let d = fastrand::f32() - fastrand::f32();
                                (f[c] * 32767.0 + d).round().clamp(-32768.0, 32767.0) as i16
                            } else {
                                0
                            };
                        }
                    }, n);
                },
                err.clone(),
                None,
            )
            .map_err(|e| e.to_string())
        }
        other => Err(format!("sound format {other:?} not supported")),
    };
    // Ask Windows for a roomier buffer at the speakers (about DEVICE_MS instead of ~10 ms), so a
    // moment of delay anywhere on the PC doesn't become a gap in the music. Music doesn't need
    // the low delay games and calls do. If the device refuses, use its own size.
    let mut config: cpal::StreamConfig = cfg.clone().into();
    let want_ms: u32 = std::env::var("NIGHTSTAND_DEVICE_BUFFER_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(DEVICE_MS);
    if want_ms > 0 {
        let frames = rate * want_ms / 1000;
        let frames = match cfg.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } => frames.clamp(*min, *max),
            cpal::SupportedBufferSize::Unknown => frames,
        };
        config.buffer_size = cpal::BufferSize::Fixed(frames);
    }
    let stream = match build(&config) {
        Ok(s) => s,
        Err(e) if config.buffer_size != cpal::BufferSize::Default => {
            log::w("Audio", format!("speakers refused a {want_ms} ms buffer ({e}); using their own"));
            config.buffer_size = cpal::BufferSize::Default;
            build(&config)?
        }
        Err(e) => return Err(e),
    };
    stream.play().map_err(|e| e.to_string())?;
    log::i("Audio", format!("buffer at the speakers: {:?}", config.buffer_size));
    Ok((stream, using))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Web player sound that runs out now and then fades out and back in: no jump between two
    /// frames is bigger than the tone itself makes (before, it stopped dead: a click).
    #[test]
    fn late_web_sound_does_not_click() {
        let l = std::sync::Arc::new(crate::audio::web::Live::new());
        l.rate.store(48000, Ordering::Relaxed);
        let tone = |i: usize| ((i as f32) * 2.0 * std::f32::consts::PI * 200.0 / 48000.0).sin() * 0.5;
        let mut fed = 0usize;
        let mut feed = |n: usize| {
            let mut b = l.buf.lock().unwrap();
            for _ in 0..n {
                b.push_back([tone(fed); 2]);
                fed += 1;
            }
        };
        feed(12000);
        let mut song = Song::live(0, l.clone(), 0);
        let mut out = vec![[0.0f32; 2]; 480];
        let mut all = vec![];
        for round in 0..400 {
            // Pieces of 8192 frames arrive late now and then (rounds of 10 ms).
            if round % 17 == 0 && !(34..=68).contains(&round) {
                feed(8192);
            }
            out.fill([0.0; 2]);
            song.mix_into(&mut out, 48000, 1.0);
            all.extend(out.iter().map(|f| f[0]));
        }
        let worst = all.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        // The tone's own biggest step: 0.5 * 2π * 200 / 48000 ≈ 0.013.
        println!("ran out {} times, biggest step {worst:.4}", LATE.load(Ordering::Relaxed));
        assert!(LATE.load(Ordering::Relaxed) >= 1, "the test should run out at least once");
        assert!(worst < 0.03, "a click: step {worst}");
    }

    /// The rate-change filter rebuilds a 44.1 kHz tone at 48 kHz points almost exactly (the old
    /// way, repeating samples, was off by up to ~30% at high notes).
    #[test]
    fn filter_is_clean() {
        let t = make_filter(44100, 48000);
        for hz in [1000.0f64, 5000.0, 12000.0, 18000.0] {
            let mut worst = 0.0f64;
            for i in 0..2000 {
                let pos = 100.0 + i as f64 * 44100.0 / 48000.0;
                let base = pos.floor();
                let frac = pos - base;
                let pf = frac * PHASES as f64;
                let p = (pf as usize).min(PHASES - 1);
                let a = pf - p as f64;
                let mut v = 0.0f64;
                for k in 0..TAPS {
                    let n = base + k as f64 - (TAPS / 2 - 1) as f64;
                    let s = (2.0 * std::f64::consts::PI * hz * n / 44100.0).sin();
                    let c = t[p * TAPS + k] as f64 * (1.0 - a) + t[(p + 1) * TAPS + k] as f64 * a;
                    v += s * c;
                }
                let want = (2.0 * std::f64::consts::PI * hz * pos / 44100.0).sin();
                worst = worst.max((v - want).abs());
            }
            println!("{hz} Hz: worst error {worst:.5}");
            assert!(worst < if hz > 15000.0 { 0.06 } else { 0.01 }, "{hz} Hz error {worst}");
        }
    }
}
