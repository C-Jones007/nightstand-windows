//! Our own sound pipeline: songs are decoded here (symphonia) and mixed into the speakers
//! (WASAPI through cpal). Two decks for crossfades, a volume per deck, and the last samples kept
//! for the spectrum bars. This does not use Windows' media player at all.

use crate::core::log;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::io::Cursor;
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
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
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
    last: [f32; 2],
}

impl Song {
    pub fn open(data: Vec<u8>, ext: &str, duration_hint_ms: i64) -> Result<Song, String> {
        let mss = MediaSourceStream::new(Box::new(Cursor::new(data)), Default::default());
        let mut hint = Hint::new();
        hint.with_extension(if ext == "webm" { "webm" } else { "m4a" });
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
            format,
            decoder,
            rate,
            channels: params.channels.map(|c| c.count()).unwrap_or(2).max(1),
            pending: vec![],
            pending_pos: 0,
            played: 0,
            duration_ms,
            ended: false,
            frac: 0.0,
            last: [0.0; 2],
        })
    }

    pub fn position_ms(&self) -> i64 {
        (self.played as i64 * 1000) / self.rate as i64
    }

    pub fn seek(&mut self, ms: i64) {
        let to = SeekTo::Time { time: Time::from(ms.max(0) as f64 / 1000.0), track_id: Some(self.track_id) };
        match self.format.seek(SeekMode::Accurate, to) {
            Ok(done) => {
                self.decoder.reset();
                self.pending.clear();
                self.pending_pos = 0;
                self.played = done.actual_ts;
                self.ended = false;
            }
            Err(e) => log::w("Audio", format!("seek failed: {e}")),
        }
    }

    /// Decodes the next packet into pending. False at the end of the song.
    fn refill(&mut self) -> bool {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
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
        self.played += 1;
        Some(f)
    }

    /// Adds this song's sound into out (stereo, at out_rate) times vol.
    fn mix_into(&mut self, out: &mut [[f32; 2]], out_rate: u32, vol: f32) {
        let step = self.rate as f64 / out_rate as f64;
        for o in out.iter_mut() {
            if self.ended {
                return;
            }
            // Linear interpolation between the last frame and the next one.
            while self.frac >= 1.0 {
                match self.next_frame() {
                    Some(f) => self.last = f,
                    None => {
                        self.ended = true;
                        return;
                    }
                }
                self.frac -= 1.0;
            }
            o[0] += self.last[0] * vol;
            o[1] += self.last[1] * vol;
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
    /// The last 2048 mixed mono samples, for the spectrum bars.
    pub recent: Vec<f32>,
    recent_pos: usize,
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
        for f in out.iter_mut() {
            f[0] = f[0].clamp(-1.0, 1.0);
            f[1] = f[1].clamp(-1.0, 1.0);
            self.recent[self.recent_pos] = (f[0] + f[1]) * 0.5;
            self.recent_pos = (self.recent_pos + 1) % self.recent.len();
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

/// Starts the sound output on its own thread. It reopens the speakers if they change or fail.
pub fn start() -> SharedMixer {
    let mixer = Arc::new(Mutex::new(Mixer { decks: Default::default(), out_rate: 48000, recent: vec![0.0; 2048], recent_pos: 0 }));
    let m = mixer.clone();
    std::thread::Builder::new()
        .name("sound-out".into())
        .spawn(move || loop {
            let (tx, rx) = channel::<()>();
            match open_stream(&m, tx) {
                Ok(stream) => {
                    let _ = rx.recv(); // wait for a device error, then reopen
                    drop(stream);
                    log::w("Audio", "sound device changed or failed, reopening");
                }
                Err(e) => log::w("Audio", format!("can't open the speakers: {e}")),
            }
            std::thread::sleep(std::time::Duration::from_millis(1000));
        })
        .expect("sound thread");
    mixer
}

fn open_stream(mixer: &SharedMixer, failed: Sender<()>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let dev = host.default_output_device().ok_or("no speakers")?;
    let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    let rate = cfg.sample_rate().0;
    let channels = cfg.channels() as usize;
    mixer.lock().unwrap().out_rate = rate;
    log::i("Audio", format!("speakers: {} at {rate} Hz, {channels} channels, {:?}", dev.name().unwrap_or_default(), cfg.sample_format()));
    let m = mixer.clone();
    let mut frames: Vec<[f32; 2]> = vec![];
    let mut fill = move |n: usize| -> Vec<[f32; 2]> {
        frames.resize(n, [0.0; 2]);
        if let Ok(mut mx) = m.lock() {
            mx.render(&mut frames);
        } else {
            frames.fill([0.0; 2]);
        }
        frames.clone()
    };
    let err = move |e: cpal::StreamError| {
        log::w("Audio", format!("sound output error: {e}"));
        let _ = failed.send(());
    };
    let config: cpal::StreamConfig = cfg.clone().into();
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_output_stream(
            &config,
            move |data: &mut [f32], _| {
                let fr = fill(data.len() / channels);
                for (i, f) in fr.iter().enumerate() {
                    for c in 0..channels {
                        data[i * channels + c] = if c < 2 { f[c] } else { 0.0 };
                    }
                }
            },
            err,
            None,
        ),
        cpal::SampleFormat::I16 => dev.build_output_stream(
            &config,
            move |data: &mut [i16], _| {
                let fr = fill(data.len() / channels);
                for (i, f) in fr.iter().enumerate() {
                    for c in 0..channels {
                        data[i * channels + c] = if c < 2 { (f[c] * 32767.0) as i16 } else { 0 };
                    }
                }
            },
            err,
            None,
        ),
        other => return Err(format!("sound format {other:?} not supported")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}
