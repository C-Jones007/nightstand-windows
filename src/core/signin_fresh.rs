//! Keeps the YouTube Music and Spotify sign-ins fresh, so you never have to sign in again: at
//! start and every 6 hours it opens each site once with the saved sign-in, like a browser tab
//! would, and saves any updated sign-in cookies the site sends back. Cookies are never logged.

use super::engine::engine;
use super::log;
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(6 * 3600);
// The same browser name as the sign-in (Edge) and the YouTube Music requests (see debuglog::web_ua).
fn ua() -> &'static str {
    super::debuglog::web_ua()
}

pub fn start() {
    std::thread::Builder::new()
        .name("signin-fresh".into())
        .spawn(|| {
            // Not in the busy first moments after start.
            std::thread::sleep(Duration::from_secs(60));
            loop {
                youtube();
                spotify();
                std::thread::sleep(EVERY);
            }
        })
        .ok();
}

/// Test (`--signinfresh`): both checks once, now.
pub fn now() {
    youtube();
    spotify();
}

fn client() -> Option<reqwest::blocking::Client> {
    // No redirects: a cookie set on the way would be lost.
    reqwest::blocking::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(20)).build().ok()
}

fn youtube() {
    let prefs = &engine().prefs;
    let Some(cookie) = prefs.youtube_cookie() else { return };
    let Some(http) = client() else { return };
    let r = match http.get("https://music.youtube.com/").header("User-Agent", ua()).header("Cookie", &cookie).send() {
        Ok(r) => r,
        Err(e) => {
            log::w("SignIn", format!("YouTube Music: couldn't check the sign-in ({e})"));
            return;
        }
    };
    let set: Vec<String> = r.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok().map(String::from)).collect();
    let status = r.status().as_u16();
    let body = r.text().unwrap_or_default();
    let (merged, n) = merge(&cookie, &set, None);
    if n > 0 {
        prefs.set_youtube_cookie(Some(&merged));
    }
    let signed_in = body.contains("\"LOGGED_IN\":true");
    log::i("SignIn", format!("YouTube Music: HTTP {status}, still signed in: {signed_in}, {n} cookie(s) updated"));
    super::debuglog::youtube("signin-refresh", "web page", status, 0, None, &format!("still signed in: {signed_in}, {n} cookie(s) updated"));
}

fn spotify() {
    let prefs = &engine().prefs;
    let Some(dc) = prefs.spotify_sp_dc() else { return };
    let Some(http) = client() else { return };
    let r = match http.get("https://open.spotify.com/").header("User-Agent", ua()).header("Cookie", format!("sp_dc={dc}")).send() {
        Ok(r) => r,
        Err(e) => {
            log::w("SignIn", format!("Spotify: couldn't check the sign-in ({e})"));
            return;
        }
    };
    let set: Vec<String> = r.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok().map(String::from)).collect();
    let (merged, n) = merge(&format!("sp_dc={dc}"), &set, Some("sp_dc"));
    if n > 0 {
        if let Some(v) = merged.split("; ").find_map(|p| p.strip_prefix("sp_dc=")) {
            prefs.set_spotify_sp_dc(Some(v));
        }
    }
    log::i("SignIn", format!("Spotify: HTTP {}, {n} cookie(s) updated", r.status().as_u16()));
}

/// cookie ("a=1; b=2") with the values from Set-Cookie headers put in. Only the name `only` when
/// given. Cookies being deleted (empty, or Max-Age=0) are left as they were. Also how many changed.
fn merge(cookie: &str, set: &[String], only: Option<&str>) -> (String, usize) {
    let mut pairs: Vec<(String, String)> = cookie.split(';').filter_map(|p| p.trim().split_once('=').map(|(n, v)| (n.to_string(), v.to_string()))).collect();
    let mut changed = 0;
    for s in set {
        let mut parts = s.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.trim().split_once('=')) else { continue };
        let deleting = value.is_empty() || parts.any(|a| a.trim().eq_ignore_ascii_case("max-age=0"));
        if deleting || only.is_some_and(|o| o != name) {
            continue;
        }
        match pairs.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) if v == value => {}
            Some((_, v)) => {
                *v = value.to_string();
                changed += 1;
            }
            None => {
                pairs.push((name.to_string(), value.to_string()));
                changed += 1;
            }
        }
    }
    (pairs.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; "), changed)
}
