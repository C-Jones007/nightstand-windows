//! Checks the public releases repo for a newer Windows version (a release with a .msix file),
//! downloads it and opens it in Windows' App Installer. Read only: no token, nothing is uploaded.

use super::engine::engine;
use super::log;
use super::prop::Prop;
use regex::Regex;
use serde_json::Value;
use std::io::{Read, Write};
use std::sync::OnceLock;

const DAY_MS: i64 = 24 * 3600_000;

pub const REPO: &str = "C-Jones007/nightstand-player-releases";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub version: String,
    pub url: String,
    pub size: i64,
    pub changes: Vec<String>,
    /// New features since the installed version.
    pub features: Vec<String>,
    /// Bugs fixed since the installed version.
    pub fixes: Vec<String>,
}

/// Splits release notes into new features and bug fixes ("Fixed: ..." lines are fixes).
pub fn split_changes(lines: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut new, mut fixed) = (vec![], vec![]);
    for l in lines {
        // A brief summary: the first sentence only; skip lines that only lead into a sub-list.
        if l.trim_end().ends_with(':') {
            continue;
        }
        let l = &match l.find(". ") {
            Some(i) => l[..i].to_string(),
            None => l.trim_end_matches('.').to_string(),
        };
        let low = l.to_lowercase();
        let cut = ["fixed:", "fix:", "bug fix:", "bugfix:"].iter().find(|p| low.starts_with(*p)).map(|p| p.len());
        match cut {
            Some(n) => {
                let rest = l[n..].trim();
                let mut c = rest.chars();
                fixed.push(c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default());
            }
            None if low.starts_with("install") || low.starts_with("also attached") => {}
            None => new.push(l.to_string()),
        }
    }
    (new, fixed)
}

pub struct Updates {
    pub offer: Prop<Option<Release>>,
    pub progress: Prop<Option<f64>>,
    pub message: Prop<String>,
    pub checking: Prop<bool>,
}

pub fn updates() -> &'static Updates {
    static U: OnceLock<Updates> = OnceLock::new();
    U.get_or_init(|| Updates { offer: Prop::new(None), progress: Prop::new(None), message: Prop::new(String::new()), checking: Prop::new(false) })
}

pub fn installed_version() -> &'static str {
    // Test builds can pretend to be an older version to see the update popup.
    #[cfg(debug_assertions)]
    {
        static V: OnceLock<Option<String>> = OnceLock::new();
        if let Some(v) = V.get_or_init(|| std::env::var("NIGHTSTAND_PRETEND_VERSION").ok()) {
            return v.as_str();
        }
    }
    env!("CARGO_PKG_VERSION")
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn parts(v: &str) -> Vec<i64> {
    v.trim_start_matches(['v', 'V']).split('-').next().unwrap_or("").split('.').map(|x| x.parse().unwrap_or(0)).collect()
}

/// True if version a is newer than b.
pub fn newer(a: &str, b: &str) -> bool {
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let d = x.get(i).unwrap_or(&0) - y.get(i).unwrap_or(&0);
        if d != 0 {
            return d > 0;
        }
    }
    false
}

fn changes_from(body: &str, max: usize) -> Vec<String> {
    let link = Regex::new(r"\[([^\]]+)\]\([^)]+\)").unwrap();
    let clean = |s: &str| link.replace_all(&s.replace("**", "").replace('`', ""), "$1").trim().to_string();
    let lines: Vec<&str> = body.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut out: Vec<String> = lines.iter().filter(|l| l.starts_with("- ") || l.starts_with("* ") || l.starts_with("• ")).map(|l| clean(l.split_once(' ').map(|x| x.1).unwrap_or(""))).collect();
    if out.is_empty() {
        out = lines.iter().map(|l| clean(l.trim_start_matches(['#', ' ']))).filter(|l| !l.is_empty() && !l.to_lowercase().starts_with("new in")).collect();
    }
    out.into_iter().filter(|l| !l.is_empty() && !l.to_lowercase().contains("sha-256")).take(max).collect()
}

impl Updates {
    /// Once a day, like the phone app: 20 s after the app opens if a day has passed, then
    /// every hour it looks whether a day has passed since the last check (own thread).
    pub fn check_on_start(&'static self) {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(20));
            loop {
                if now_ms() - engine().prefs.last_update_check() >= DAY_MS {
                    self.check(false);
                }
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        });
    }

    /// Blocking: asks GitHub for the releases and sets offer / message.
    pub fn check(&self, manual: bool) {
        self.checking.set(true);
        self.check_inner(manual);
        self.checking.set(false);
    }

    fn check_inner(&self, manual: bool) {
        let prefs = &engine().prefs;
        let r = engine()
            .http
            .get(format!("https://api.github.com/repos/{REPO}/releases?per_page=15"))
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", format!("NightstandPlayer-Windows/{}", installed_version()))
            .send();
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                self.message.set(format!("Couldn't check: {e}"));
                log::w("Updates", e.to_string());
                return;
            }
        };
        prefs.set_last_update_check(now_ms());
        let code = r.status().as_u16();
        if !r.status().is_success() {
            self.message.set(if code == 403 || code == 429 { "GitHub is busy. Try again in a while.".into() } else { format!("Couldn't check (HTTP {code}).") });
            return;
        }
        let list: Value = r.json().unwrap_or(Value::Null);
        let mut best: Option<Release> = None;
        let mut changes = vec![];
        for j in list.as_array().cloned().unwrap_or_default() {
            if j["draft"].as_bool() == Some(true) || j["prerelease"].as_bool() == Some(true) {
                continue;
            }
            let Some(asset) = j["assets"].as_array().and_then(|a| a.iter().find(|a| a["name"].as_str().unwrap_or("").to_lowercase().ends_with(".msix"))) else { continue };
            let tag = j["tag_name"].as_str().unwrap_or("").to_string();
            let ver = tag.trim_start_matches(['v', 'V']).to_string();
            if !newer(&ver, installed_version()) {
                continue;
            }
            if best.as_ref().map_or(true, |b| newer(&ver, &b.version)) {
                best = Some(Release { tag, version: ver, url: asset["browser_download_url"].as_str().unwrap_or("").into(), size: asset["size"].as_i64().unwrap_or(0), changes: vec![], features: vec![], fixes: vec![] });
            }
            changes.extend(changes_from(j["body"].as_str().unwrap_or(""), 12));
        }
        let Some(mut best) = best else {
            self.message.set(format!("You have the newest version ({}).", installed_version()));
            return;
        };
        let (f, x) = split_changes(&changes);
        best.features = if f.is_empty() && x.is_empty() { changes.iter().take(4).cloned().collect() } else { f.into_iter().take(4).collect() };
        best.fixes = x.into_iter().take(4).collect();
        best.changes = changes.into_iter().take(8).collect();
        self.message.set(format!("Version {} is available.", best.version));
        if !manual && prefs.update_snoozed_tag() == best.tag && now_ms() < prefs.update_snoozed_until() {
            return;
        }
        self.offer.set(Some(best));
    }

    /// "Later": ask again tomorrow (the daily check).
    pub fn later(&self) {
        if let Some(r) = self.offer.get() {
            engine().prefs.set_update_snoozed_tag(&r.tag);
            engine().prefs.set_update_snoozed_until(now_ms() + DAY_MS - 60_000);
        }
        self.offer.set(None);
    }

    /// Blocking: downloads the package and opens it; Windows' App Installer does the rest.
    pub fn download_and_install(&self, r: &Release) {
        let file = std::env::temp_dir().join(format!("NightstandPlayer-{}.msix", r.version));
        let res = (|| -> Result<(), String> {
            let mut resp = engine().http.get(&r.url).send().map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            let total = resp.content_length().map(|x| x as i64).unwrap_or(r.size);
            let mut out = std::fs::File::create(&file).map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; 81920];
            let mut done = 0i64;
            loop {
                let n = resp.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                done += n as i64;
                if total > 0 {
                    self.progress.set(Some((done as f64 / total as f64 * 100.0).round() / 100.0));
                }
            }
            Ok(())
        })();
        self.progress.set(None);
        match res {
            Ok(()) => {
                self.offer.set(None);
                let _ = std::process::Command::new("explorer").arg(&file).spawn();
            }
            Err(e) => self.message.set(format!("Download failed: {e}")),
        }
    }
}
