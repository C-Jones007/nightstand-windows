//! The app's log: %LOCALAPPDATA%\Nightstand\log.txt (cleared at 2 MB) plus the last 400 lines in
//! memory for bug reports. Never log cookies or other secrets.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;

static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

pub fn i(tag: &str, msg: impl AsRef<str>) {
    write("I", tag, msg.as_ref());
}

pub fn w(tag: &str, msg: impl AsRef<str>) {
    write("W", tag, msg.as_ref());
}

fn write(level: &str, tag: &str, msg: &str) {
    let line = format!("{} {} {}: {}", chrono::Local::now().format("%m-%d %H:%M:%S%.3f"), level, tag, msg);
    #[cfg(debug_assertions)]
    eprintln!("{line}");
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    recent.push_back(line.clone());
    while recent.len() > 400 {
        recent.pop_front();
    }
    let path = super::prefs::dir().join("log.txt");
    if std::fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}

/// The last few hundred log lines (for bug reports).
pub fn tail() -> String {
    RECENT.lock().map(|r| r.iter().cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default()
}
