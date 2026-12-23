#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod core;
mod ui;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    // The GPU renderer draws a white window on this PC; the software one works everywhere.
    if std::env::var_os("SLINT_BACKEND").is_none() {
        std::env::set_var("SLINT_BACKEND", "winit-software");
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--eqtest") {
        eq_test();
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--signinfresh") {
        core::signin_fresh::now();
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--moodstest") {
        // The moods (auto groups) as the Moods page shows them, wildest first, and what plays.
        let e = core::engine::engine();
        e.load_playlists(false);
        std::thread::sleep(std::time::Duration::from_secs(5));
        let all = e.genre_playlists.get();
        println!("{} moods", all.len());
        for p in &all {
            let q = e.group_queue(&p.name);
            let next = e.next_group(&p.name).map(|n| n.name).unwrap_or_else(|| "-".into());
            let first: Vec<String> = q.iter().take(2).map(|t| format!("{} - {}", t.artist, t.title)).collect();
            println!("{:>20}: {:>4} songs, then {:<18} first: {}", p.name, q.len(), next, first.join(" | "));
        }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--resolvetest") {
        let e = core::engine::engine();
        e.load_playlists(true);
        for t in e.library.get().iter().take(3) { println!("{} -> {}", t.title, e.resolve(&t.id()).is_some()); }
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--ytprobe") {
        let e = core::engine::engine();
        e.yt.probe(args.get(1).map(String::as_str).unwrap_or("QMUJ3934iWI"));
        return Ok(());
    }
    // BETA test of signed-in downloads: `--dltest [video]` (fast way) or `--rectest [video]`
    // (background recording + making the song file). Results in %TEMP%\nightstand-dltest.txt.
    if matches!(args.first().map(String::as_str), Some("--dltest") | Some("--rectest")) {
        let rec = args[0] == "--rectest";
        let vid = args.get(1).cloned().unwrap_or_else(|| "fW3f7nK3sO8".into());
        let out = std::env::temp_dir().join("nightstand-dltest.txt");
        let mut lines = vec![];
        let t0 = std::time::Instant::now();
        if !rec {
            lines.push(format!("check: {}", core::fastdl::check_now()));
            match core::fastdl::stream(&vid) {
                Some(s) => {
                    let r = core::engine::engine().http.get(&s.url).header("User-Agent", &s.user_agent).header("Range", format!("bytes=0-{}", s.content_length.max(1) - 1)).send();
                    let n = r.ok().and_then(|r| r.bytes().ok()).map(|b| b.len()).unwrap_or(0);
                    lines.push(format!("fast: {} of {} bytes ({}) in {} ms", n, s.content_length, s.mime, t0.elapsed().as_millis()));
                }
                None => lines.push(format!("fast: failed: {}", core::fastdl::summary())),
            }
        } else {
            match audio::web::record(&vid, &|| false) {
                Ok((pcm, rate)) => {
                    let wav = std::env::temp_dir().join("nightstand-rectest.wav");
                    let m4a = wav.with_extension("m4a");
                    let _ = core::fastdl::write_wav(&wav, &pcm, rate);
                    let made = core::fastdl::wav_to_m4a(&wav, &m4a);
                    lines.push(format!("recorded {} s at {} Hz in {} s; m4a: {:?} {} KB", pcm.len() / (rate as usize * 4), rate, t0.elapsed().as_secs(), made, std::fs::metadata(&m4a).map(|m| m.len() / 1024).unwrap_or(0)));
                    let _ = std::fs::remove_file(&wav);
                    let _ = std::fs::remove_file(&m4a);
                }
                Err(e) => lines.push(format!("record failed: {e}")),
            }
        }
        lines.push(format!("health: {}", core::fastdl::summary()));
        let _ = std::fs::write(&out, lines.join("\n"));
        return Ok(());
    }
    // Test of the saved songs' file names: `--nametest <result file>` (see offline::name_test).
    if args.first().map(String::as_str) == Some("--nametest") {
        let _ = std::fs::write(args.get(1).cloned().unwrap_or_else(|| "nametest.txt".into()), core::offline::name_test());
        std::process::exit(0);
    }
    // Test of the .mp3 saving: `--mp3test <song file>` (works on a copy in the temp folder).
    if args.first().map(String::as_str) == Some("--mp3test") {
        let src = std::path::PathBuf::from(args.get(1).cloned().unwrap_or_default());
        let out = std::env::temp_dir().join("nightstand-mp3test.txt");
        let _ = std::fs::write(&out, core::offline::mp3_test(&src));
        return Ok(());
    }
    // BETA test of saving while playing: `--keeptest [video]` plays it in page 0 and keeps it at the end.
    if args.first().map(String::as_str) == Some("--keeptest") {
        let vid = args.get(1).cloned().unwrap_or_else(|| "6RRPIBUFKD8".into());
        let out = std::env::temp_dir().join("nightstand-dltest.txt");
        let _ = std::fs::remove_file(&out);
        core::fastdl::TEST_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
        audio::web::load(0, &vid, true);
        audio::web::keep(0, "__test__");
        let t0 = std::time::Instant::now();
        while !out.exists() && t0.elapsed().as_secs() < 480 {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        if !out.exists() {
            let _ = std::fs::write(&out, "nothing kept (read the downloads lines in the log)");
        }
        return Ok(());
    }
    // Sound check: `--soundtap VIDEO [SECONDS] [VOLUME 0-100]` plays one song with the speakers
    // silent, saves exactly what they would have played to %TEMP%\nightstand-tap.raw (32-bit float
    // stereo) and counts gaps, late web-player sound, cut-off frames and clip-guard work.
    // NIGHTSTAND_EQ_OFF and NIGHTSTAND_EQ (settings JSON) compare equalizer settings.
    if args.first().map(String::as_str) == Some("--soundtap") {
        sound_tap(&args);
        return Ok(());
    }
    // Listen check: `--listen [SECONDS]` records what Windows is playing right now (any app) to
    // %TEMP%\nightstand-listen.raw (32-bit float, the speakers' own rate and channels), to look
    // for gaps and clicks in what you actually hear.
    if args.first().map(String::as_str) == Some("--listen") {
        listen(args.get(1).and_then(|s| s.parse().ok()).unwrap_or(30));
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--playtest") {
        play_test();
        return Ok(());
    }
    if let Some(secs) = args.first().and_then(|a| a.strip_prefix("--audiowatch:")).and_then(|s| s.parse::<u64>().ok()) {
        audio_watch(secs);
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--audiotest") {
        audio_test();
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--skinbench") {
        ui::skin_bench();
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--selftest") {
        self_test();
        return Ok(());
    }
    // Only one Nightstand Player: a second start hands its command to the first, then quits.
    let mut cmd = args.first().cloned().unwrap_or_else(|| "--show".into());
    // Windows starts us like this when the widget board needs the widget: start quietly.
    if cmd.eq_ignore_ascii_case("-RegisterProcessAsComServer") {
        cmd = "--tray".into();
    }
    if !core::commands::first_instance() {
        core::commands::send_to_running(&cmd);
        return Ok(());
    }
    core::debuglog::start();
    audio::smtc::start();
    core::offline::start();
    core::signin_fresh::start();
    core::widget::start();
    // Look for a newer version once a day (only the installed app; test builds when pretending
    // to be an older version).
    if core::widget::packaged() || (cfg!(debug_assertions) && std::env::var_os("NIGHTSTAND_PRETEND_VERSION").is_some()) {
        core::updates::updates().check_on_start();
    }
    std::thread::spawn(|| {
        let e = core::engine::engine();
        core::extras::extras().refresh_all(&e.http);
        core::bugreports::send_pending(&e.http);
    });
    ui::run(cmd)
}

/// Checks that the saved settings and library can be read (prints counts only, never secrets).
/// Test tones through the equalizer: how much each preset turns 62 Hz, 1 kHz and 8 kHz up or down.
fn eq_test() {
    use audio::eq;
    let rate = 48000u32;
    let tone = |hz: f64| -> Vec<[f32; 2]> {
        (0..rate as usize)
            .map(|i| {
                let s = (0.2 * (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin()) as f32;
                [s, s]
            })
            .collect()
    };
    let rms = |b: &[[f32; 2]]| {
        let tail = &b[b.len() / 2..];
        (tail.iter().map(|f| (f[0] as f64).powi(2)).sum::<f64>() / tail.len() as f64).sqrt()
    };
    for preset in ["Flat", "Bass boost", "Treble boost", "Vocal"] {
        let bands = eq::PRESETS.iter().find(|p| p.0 == preset).map(|p| p.1).unwrap_or_default();
        eq::change_live(|e| {
            e.on = true;
            e.preset = preset.into();
            e.bands = bands;
            e.auto_preamp = false;
            e.preamp_db = 0.0;
            e.limiter = false;
        });
        let mut row = format!("{preset:>12}:");
        for hz in [62.0, 1000.0, 8000.0] {
            let mut p = eq::Processor::default();
            let mut b = tone(hz);
            let before = rms(&b);
            p.process(&mut b, rate);
            row += &format!("   {hz:>5} Hz {:+5.1} dB", 20.0 * (rms(&b) / before).log10());
        }
        println!("{row}");
    }
}

fn self_test() {
    let prefs = core::prefs::Prefs::new();
    let store = core::store::Store::new();
    let lib = store.library();
    let lists = store.playlists();
    println!("theme={} skin={} volume={:.2} liked={}", prefs.theme(), prefs.skin(), prefs.volume(), prefs.liked_ids().len());
    println!("youtube signed in: {}", prefs.youtube_cookie().is_some());
    println!("spotify signed in: {}", prefs.spotify_sp_dc().is_some());
    println!("library: {} songs, playlists: {}", lib.len(), lists.len());
    if let Some(p) = lists.first() {
        println!("first playlist has {} songs", store.playlist_tracks(&p.id).len());
    }
    if let Some(t) = lib.first() {
        println!("first song id kind: {}", t.id().split(':').next().unwrap_or(""));
    }
    let http = reqwest::blocking::Client::builder().gzip(true).timeout(std::time::Duration::from_secs(30)).build().unwrap();
    let prefs = std::sync::Arc::new(prefs);
    let sp = core::spotify::Spotify::new(http.clone(), prefs.clone());
    println!("spotify liked: {}", sp.liked_songs(2000).len());
    println!("spotify playlists: {}", sp.playlists().len());
    println!("spotify error: {:?}", sp.last_error.lock().unwrap());
    let yt = core::ytmusic::YtMusic::new(http, prefs);
    let found = yt.search("coldplay viva la vida");
    println!("search: {} results, first kind {:?}", found.len(), found.first().map(|r| r.kind));
    if let Some(v) = lib.iter().find_map(|t| t.video_id.clone()) {
        let s = yt.get_audio_stream(&v);
        println!("stream: {}", s.map(|s| format!("{} {} bytes gain {:.1}", s.mime, s.content_length, s.gain_db)).unwrap_or("none".into()));
    }
    println!("liked on YouTube Music: {}", yt.liked_songs(2000).len());
    println!("YouTube playlists: {}", yt.playlists().len());
    let e = core::engine::engine();
    println!("online: {}", core::engine::is_online());
    e.load_playlists(true);
    println!("engine playlists: {}, genre lists: {}", e.playlists.get().len(), e.genre_playlists.get().len());
    if let Some(p) = e.playlists.get().iter().find(|p| p.from_spotify) { println!("spotify playlist songs: {}", e.playlist_tracks(p).len()); }
    if let Some(t) = e.library.get().iter().find(|t| t.video_id.is_none()) { let s = e.resolve(&t.id()); println!("spotify song resolved on YouTube: {}", s.is_some()); }
    core::log::i("SelfTest", "ok");
}

/// Plays your library for 45 seconds and prints what happens (titles and times only).
/// Plays silently while every core is kept busy, and counts how often the speakers had to wait
/// for sound (each one is a skip you would hear): `--audiotest`.
fn audio_test() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let p = audio::player::player();
    p.mute_for_test();
    p.play();
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if p.now.with(|n| n.is_playing && n.position_ms > 1000) {
            break;
        }
    }
    p.mute_for_test();
    let calm = audio::output::short_count();
    std::thread::sleep(std::time::Duration::from_secs(10));
    println!("quiet computer, 10 s: speakers waited {} times", audio::output::short_count() - calm);
    let stop = Arc::new(AtomicBool::new(false));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    for _ in 0..cores * 2 {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut x = 1u64;
            while !stop.load(Ordering::Relaxed) {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                std::hint::black_box(x);
            }
        });
    }
    let busy = audio::output::short_count();
    std::thread::sleep(std::time::Duration::from_secs(20));
    stop.store(true, Ordering::Relaxed);
    println!("every core busy ({} threads), 20 s: speakers waited {} times", cores * 2, audio::output::short_count() - busy);
    let n = p.now.get();
    println!("song position {} s, playing={}", n.position_ms / 1000, n.is_playing);
    p.pause();
}

/// Plays silently for a while and prints, every 5 s, how often the speakers had to wait for
/// sound (for checking skips while other things happen on the PC): `--audiowatch:SECONDS`.
fn audio_watch(secs: u64) {
    let p = audio::player::player();
    p.mute_for_test();
    p.play();
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if p.now.with(|n| n.is_playing && n.position_ms > 1000) {
            break;
        }
    }
    p.mute_for_test();
    println!("watching");
    let mut last = audio::output::short_count();
    for i in 0..secs / 5 {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let now = audio::output::short_count();
        println!("{:>3}s: speakers waited {} times, longest gap between their requests {:.1} ms", (i + 1) * 5, now - last, audio::output::take_worst_gap_ms());
        last = now;
    }
    p.pause();
}

fn listen(secs: u64) {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::io::Write;
    let out = std::env::temp_dir().join("nightstand-listen.raw");
    let report = std::env::temp_dir().join("nightstand-listen.txt");
    let result = (|| -> Result<String, String> {
        let dev = cpal::default_host().default_output_device().ok_or("no speakers")?;
        let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
        if cfg.sample_format() != cpal::SampleFormat::F32 {
            return Err(format!("speakers use {:?}; only 32-bit float can be recorded", cfg.sample_format()));
        }
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        // An input stream on an output device records what it plays (WASAPI loopback).
        let stream = dev
            .build_input_stream(&cfg.clone().into(), move |d: &[f32], _| { let _ = tx.send(d.to_vec()); }, |e| eprintln!("listen error: {e}"), None)
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        let mut f = std::io::BufWriter::new(std::fs::File::create(&out).map_err(|e| e.to_string())?);
        let t0 = std::time::Instant::now();
        let mut n = 0usize;
        while t0.elapsed().as_secs() < secs {
            if let Ok(v) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
                n += v.len();
                for x in v {
                    let _ = f.write_all(&x.to_le_bytes());
                }
            }
        }
        drop(stream);
        Ok(format!("{} at {} Hz, {} channels: {:.1} s recorded to {}", dev.name().unwrap_or_default(), cfg.sample_rate().0, cfg.channels(), n as f64 / cfg.channels() as f64 / cfg.sample_rate().0 as f64, out.display()))
    })();
    let _ = std::fs::write(&report, result.unwrap_or_else(|e| format!("failed: {e}")));
}

fn sound_tap(args: &[String]) {
    use std::sync::atomic::Ordering;
    let vid = args.get(1).cloned().unwrap_or_else(|| "rty3zU57KSs".into());
    let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(60);
    let vol: f64 = args.get(3).and_then(|s| s.parse::<f64>().ok()).unwrap_or(100.0) / 100.0;
    let raw = std::env::temp_dir().join("nightstand-tap.raw");
    std::env::set_var("NIGHTSTAND_TAP", &raw);
    std::env::set_var("NIGHTSTAND_TAP_SILENT", "1");
    core::debuglog::start();
    let p = audio::player::player();
    p.set_volume_for_test(vol);
    p.set_queue(vec![core::track::Track::new("sound check", "", None, Some(vid.clone()), None, Default::default())], 0, true);
    let t0 = std::time::Instant::now();
    while !p.now.with(|n| n.is_playing && n.position_ms > 500) && t0.elapsed().as_secs() < 40 {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let web = p.now.with(|n| n.is_playing) && t0.elapsed().as_secs() < 40;
    let start = (audio::output::short_count(), audio::output::late_count(), audio::output::clipped_count(), audio::eq::FRAMES.load(Ordering::Relaxed), audio::eq::SQUASHED.load(Ordering::Relaxed));
    std::thread::sleep(std::time::Duration::from_secs(secs));
    let n = p.now.get();
    let frames = audio::eq::FRAMES.load(Ordering::Relaxed) - start.3;
    let squashed = audio::eq::SQUASHED.load(Ordering::Relaxed) - start.4;
    let lines = [
        format!("video {vid}, {secs} s at volume {:.0}, started: {web}, at {} s of {} s", vol * 100.0, n.position_ms / 1000, n.duration_ms / 1000),
        format!("speakers waited: {}", audio::output::short_count() - start.0),
        format!("web player late: {}", audio::output::late_count() - start.1),
        format!("frames cut off at full level: {}", audio::output::clipped_count() - start.2),
        format!("clip guard turning down more than 1 dB: {:.1}% of the time", if frames > 0 { squashed as f64 * 100.0 / frames as f64 } else { 0.0 }),
        format!("sound saved to {}", raw.display()),
    ];
    p.pause();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let _ = std::fs::write(std::env::temp_dir().join("nightstand-soundtap.txt"), lines.join("\n"));
}

fn play_test() {
    let p = audio::player::player();
    core::debuglog::start();
    audio::smtc::start();
    p.mute_for_test();
    p.play();
    let secs = std::env::var("NS_PLAYTEST_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(45);
    // NS_PLAYTEST_BUTTONS=1: press pause, play and next instead of jumping to the song's end.
    let buttons = std::env::var_os("NS_PLAYTEST_BUTTONS").is_some();
    for i in 0..secs {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if buttons {
            match i {
                15 => { println!("-- pause"); p.pause(); }
                20 => { println!("-- play"); p.play(); }
                25 => { println!("-- next"); p.next(); }
                _ => {}
            }
        }
        let n = p.now.get();
        if !buttons && n.is_playing && n.position_ms > 3000 && n.position_ms < 6000 && n.index == 0 { p.seek_to(n.duration_ms - 14000); }
        println!(
            "{} | playing={} buffering={} {}s/{}s [{}/{}]",
            n.track.map(|t| t.title).unwrap_or_default(),
            n.is_playing,
            n.buffering,
            n.position_ms / 1000,
            n.duration_ms / 1000,
            n.index + 1,
            n.count
        );
    }
}
