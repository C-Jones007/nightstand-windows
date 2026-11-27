//! Gets a whole song into memory before it plays (a few MB): from the downloaded file, or from
//! YouTube in 1 MB pieces, 4 at a time, each tried up to 4 times.

use crate::core::engine::Engine;
use crate::core::log;
use crate::core::track::AudioStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

pub struct Fetched {
    pub data: Vec<u8>,
    /// "m4a" or "webm".
    pub ext: String,
    pub duration_ms: i64,
}

pub fn fetch(engine: &Engine, id: &str) -> Option<Fetched> {
    let s = engine.resolve(id)?;
    if let Some(path) = s.url.strip_prefix("file:") {
        return Some(Fetched { data: std::fs::read(path).ok()?, ext: s.ext.clone(), duration_ms: s.duration_ms });
    }
    let total = if s.content_length > 0 { s.content_length } else { probe_length(engine, &s) };
    if total <= 0 {
        log::w("Fetch", format!("no size for {id}"));
        engine.forget_stream(Some(id));
        return None;
    }
    const PIECE: i64 = 1_000_000;
    let data = Mutex::new(vec![0u8; total as usize]);
    let bad = AtomicBool::new(false);
    let pieces: Vec<(i64, i64)> = (0..total).step_by(PIECE as usize).map(|a| (a, (a + PIECE).min(total) - 1)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|sc| {
        for _ in 0..4 {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= pieces.len() || bad.load(Ordering::Relaxed) {
                    return;
                }
                let (a, b) = pieces[i];
                match fetch_piece(engine, &s, id, a, b) {
                    Some(bytes) => data.lock().unwrap()[a as usize..=b as usize].copy_from_slice(&bytes),
                    None => bad.store(true, Ordering::Relaxed),
                }
            });
        }
    });
    if bad.load(Ordering::Relaxed) {
        engine.forget_stream(Some(id));
        return None;
    }
    Some(Fetched { data: data.into_inner().unwrap(), ext: s.ext.clone(), duration_ms: s.duration_ms })
}

fn fetch_piece(engine: &Engine, s: &AudioStream, id: &str, a: i64, b: i64) -> Option<Vec<u8>> {
    let want = (b - a + 1) as usize;
    let mut got: Vec<u8> = Vec::with_capacity(want);
    for tries in 0..4u64 {
        let pos = a + got.len() as i64;
        let res = engine.http.get(&s.url).header("User-Agent", &s.user_agent).header("Range", format!("bytes={pos}-{b}")).send();
        match res {
            Ok(r) if matches!(r.status().as_u16(), 200 | 206) => {
                let mut r = r;
                let mut buf = [0u8; 65536];
                loop {
                    match std::io::Read::read(&mut r, &mut buf) {
                        Ok(0) => break,
                        Ok(n) => got.extend_from_slice(&buf[..n.min(want - got.len())]),
                        Err(e) => {
                            log::w("Fetch", format!("piece {a} of {id} broke ({e}), trying again"));
                            break;
                        }
                    }
                    if got.len() >= want {
                        break;
                    }
                }
                if got.len() >= want {
                    return Some(got);
                }
            }
            Ok(r) => {
                log::w("Fetch", format!("YouTube said HTTP {} for {id}", r.status().as_u16()));
                return None;
            }
            Err(e) => log::w("Fetch", format!("piece {a} of {id} failed ({e}), trying again")),
        }
        std::thread::sleep(Duration::from_millis(300 * (tries + 1)));
    }
    log::w("Fetch", format!("gave up on {id} at {}", a + got.len() as i64));
    None
}

fn probe_length(engine: &Engine, s: &AudioStream) -> i64 {
    engine
        .http
        .get(&s.url)
        .header("User-Agent", &s.user_agent)
        .header("Range", "bytes=0-0")
        .send()
        .ok()
        .and_then(|r| r.headers().get("content-range")?.to_str().ok()?.rsplit('/').next()?.parse().ok())
        .unwrap_or(0)
}
