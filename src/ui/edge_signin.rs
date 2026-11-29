//! Sign-in with the real Microsoft Edge browser, for when the sign-in window inside the app gets
//! stuck (Spotify trusts a real browser more, so it asks for fewer captchas). Edge opens in its
//! own private profile kept just for Nightstand; the app asks Edge (over Edge's local developer
//! connection, on this PC only) for the account's cookie, saves it the same protected way, and
//! closes Edge. Cookies are never logged.

use crate::core::engine::engine;
use crate::core::log;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SPOTIFY_URL: &str = "https://accounts.spotify.com/login?continue=https%3A%2F%2Fopen.spotify.com%2F";
const YOUTUBE_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

/// How long the person has to finish signing in.
const WAIT: Duration = Duration::from_secs(15 * 60);

/// Opens Edge and waits until the account is signed in (true) or Edge is closed (false).
pub fn sign_in(spotify: bool) -> Result<bool, String> {
    let edge = find_edge().ok_or("Microsoft Edge was not found on this PC")?;
    let profile = crate::core::prefs::dir().join("edge-signin");
    let _ = std::fs::create_dir_all(&profile);
    let port_file = profile.join("DevToolsActivePort");
    let _ = std::fs::remove_file(&port_file);
    std::process::Command::new(&edge)
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("--remote-debugging-port=0")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--new-window")
        .arg(if spotify { SPOTIFY_URL } else { YOUTUBE_URL })
        .spawn()
        .map_err(|e| format!("could not start Edge: {e}"))?;
    log::i("Login", "sign-in opened in Microsoft Edge");

    // Edge writes the port of its local connection into the profile folder.
    let start = Instant::now();
    let (port, path) = loop {
        if let Ok(t) = std::fs::read_to_string(&port_file) {
            let mut l = t.lines();
            if let (Some(p), Some(path)) = (l.next().and_then(|p| p.trim().parse::<u16>().ok()), l.next()) {
                break (p, path.trim().to_string());
            }
        }
        if start.elapsed() > Duration::from_secs(30) {
            return Err("Edge did not open its sign-in window".into());
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    let mut ws = Ws::connect(port, &path).map_err(|e| format!("could not reach Edge: {e}"))?;

    let mut id = 0u64;
    while start.elapsed() < WAIT {
        std::thread::sleep(Duration::from_secs(2));
        id += 1;
        let Ok(reply) = ws.call(id, "Storage.getCookies", json!({})) else {
            log::i("Login", "Edge was closed before signing in");
            return Ok(false);
        };
        let cookies = reply["result"]["cookies"].as_array().cloned().unwrap_or_default();
        let get = |c: &Value, k: &str| c[k].as_str().unwrap_or("").to_string();
        let saved = if spotify {
            match cookies.iter().find(|c| get(c, "name") == "sp_dc" && get(c, "domain").ends_with("spotify.com") && !get(c, "value").is_empty()) {
                Some(c) => {
                    engine().prefs.set_spotify_sp_dc(Some(&get(c, "value")));
                    true
                }
                None => false,
            }
        } else {
            let yt: Vec<&Value> = cookies.iter().filter(|c| get(c, "domain").ends_with("youtube.com")).collect();
            if yt.iter().any(|c| matches!(get(c, "name").as_str(), "SAPISID" | "__Secure-3PAPISID")) {
                let all = yt.iter().map(|c| format!("{}={}", get(c, "name"), get(c, "value"))).collect::<Vec<_>>().join("; ");
                engine().prefs.set_youtube_cookie(Some(&all));
                true
            } else {
                false
            }
        };
        if saved {
            let _ = ws.call(id + 1, "Browser.close", json!({}));
            return Ok(true);
        }
    }
    let _ = ws.call(id + 1, "Browser.close", json!({}));
    Ok(false)
}

/// msedge.exe: from Windows' list of app paths, else its usual folders.
fn find_edge() -> Option<PathBuf> {
    use windows::core::w;
    use windows::Win32::System::Registry::*;
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut buf = [0u16; 520];
        let mut n = (buf.len() * 2) as u32;
        let r = unsafe { RegGetValueW(root, w!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\msedge.exe"), None, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut n)) };
        if r.is_ok() {
            let len = (n as usize / 2).saturating_sub(1);
            let p = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .iter()
        .filter_map(|v| std::env::var_os(v))
        .map(|d| PathBuf::from(d).join(r"Microsoft\Edge\Application\msedge.exe"))
        .find(|p| p.is_file())
}

/// A tiny WebSocket client: just enough to talk to Edge on this PC (no encryption needed).
struct Ws {
    s: TcpStream,
}

impl Ws {
    fn connect(port: u16, path: &str) -> std::io::Result<Ws> {
        let mut s = TcpStream::connect(("127.0.0.1", port))?;
        s.set_read_timeout(Some(Duration::from_secs(10)))?;
        let key = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, fastrand::u128(..).to_le_bytes());
        write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n")?;
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b)?;
            head.push(b[0]);
            if head.len() > 8192 {
                break;
            }
        }
        if !head.starts_with(b"HTTP/1.1 101") {
            return Err(std::io::Error::other("Edge refused the connection"));
        }
        Ok(Ws { s })
    }

    fn send(&mut self, text: &str) -> std::io::Result<()> {
        let data = text.as_bytes();
        let mut f = vec![0x81u8];
        match data.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n < 65536 => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        let mask = fastrand::u32(..).to_be_bytes();
        f.extend_from_slice(&mask);
        f.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.s.write_all(&f)
    }

    /// The next whole text message.
    fn recv(&mut self) -> std::io::Result<String> {
        let mut msg = Vec::new();
        loop {
            let mut h = [0u8; 2];
            self.s.read_exact(&mut h)?;
            let (fin, op) = (h[0] & 0x80 != 0, h[0] & 0x0F);
            let mut len = (h[1] & 0x7F) as u64;
            if len == 126 {
                let mut e = [0u8; 2];
                self.s.read_exact(&mut e)?;
                len = u16::from_be_bytes(e) as u64;
            } else if len == 127 {
                let mut e = [0u8; 8];
                self.s.read_exact(&mut e)?;
                len = u64::from_be_bytes(e);
            }
            let mask = if h[1] & 0x80 != 0 {
                let mut m = [0u8; 4];
                self.s.read_exact(&mut m)?;
                Some(m)
            } else {
                None
            };
            let mut data = vec![0u8; len as usize];
            self.s.read_exact(&mut data)?;
            if let Some(m) = mask {
                for (i, b) in data.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
            match op {
                8 => return Err(std::io::Error::other("Edge closed the connection")),
                9 => {
                    // Ping: answer with a pong.
                    let mut f = vec![0x8Au8, 0x80 | data.len().min(125) as u8, 0, 0, 0, 0];
                    f.extend_from_slice(&data[..data.len().min(125)]);
                    self.s.write_all(&f)?;
                    continue;
                }
                10 => continue,
                _ => msg.extend_from_slice(&data),
            }
            if fin {
                return Ok(String::from_utf8_lossy(&msg).into_owned());
            }
        }
    }

    /// Sends one request and returns its answer (other messages are skipped).
    fn call(&mut self, id: u64, method: &str, params: Value) -> std::io::Result<Value> {
        self.send(&json!({ "id": id, "method": method, "params": params }).to_string())?;
        loop {
            let v: Value = serde_json::from_str(&self.recv()?).unwrap_or(Value::Null);
            if v["id"].as_u64() == Some(id) {
                return Ok(v);
            }
        }
    }
}
