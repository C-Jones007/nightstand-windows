//! Special skins and themes unlocked with a code (same locked files and codes as the phone and
//! the C# app). The file's name and its keys both come from the code, so nothing can be found
//! or opened without it. Once redeemed, the item is kept on this computer.

use super::log;
use super::prefs::{dir, dpapi};
use super::prop::Prop;
use hmac::{Hmac, Mac};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256, Sha512};
use std::path::PathBuf;
use std::sync::OnceLock;

const BASE: &str = "https://raw.githubusercontent.com/C-Jones007/nightstand-player-releases/main/extras/";

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub blurb: String,
    pub json: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Redeemed {
    Unlocked,
    AlreadyHave,
    Invalid,
    NoInternet,
}

pub struct Extras {
    dir: PathBuf,
    pub items: Prop<Vec<Item>>,
}

static EXTRAS: OnceLock<Extras> = OnceLock::new();

pub fn extras() -> &'static Extras {
    EXTRAS.get_or_init(|| {
        let d = dir().join("extras");
        let _ = std::fs::create_dir_all(&d);
        let items = load(&d);
        Extras { dir: d, items: Prop::new(items) }
    })
}

pub fn normalize(code: &str) -> String {
    code.to_uppercase().chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).collect()
}

pub fn lookup(code: &str) -> String {
    hex::encode(Sha256::digest(format!("nightstand-extra-id:{}", normalize(code)).as_bytes()))[..32].to_string()
}

/// 16-byte IV, then AES-256-CBC data, then a 32-byte HMAC-SHA256 seal over both.
pub fn unlock(code: &str, bytes: &[u8]) -> Option<String> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    if bytes.len() < 16 + 16 + 32 {
        return None;
    }
    let keys = Sha512::digest(format!("nightstand-extra-key:{}", normalize(code)).as_bytes());
    let (body, seal) = bytes.split_at(bytes.len() - 32);
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&keys[32..64]).ok()?;
    mac.update(body);
    mac.verify_slice(seal).ok()?;
    let dec = cbc::Decryptor::<aes::Aes256>::new_from_slices(&keys[..32], &body[..16]).ok()?;
    let plain = dec.decrypt_padded_vec_mut::<Pkcs7>(&body[16..]).ok()?;
    String::from_utf8(plain).ok()
}

fn parse(text: &str) -> Option<Item> {
    let j: Map<String, Value> = serde_json::from_str(text).ok()?;
    let s = |k: &str| j.get(k).and_then(Value::as_str).map(str::to_string);
    let kind = s("kind")?;
    if kind != "theme" && kind != "skin" {
        return None;
    }
    let id: String = s("id").unwrap_or_default().chars().filter(|c| c.is_alphanumeric() || *c == '-').take(40).collect();
    if id.is_empty() {
        return None;
    }
    let name: String = s("name").unwrap_or_else(|| id.clone()).chars().take(40).collect();
    let blurb: String = s("blurb").unwrap_or_default().chars().take(160).collect();
    Some(Item { id, kind, name, blurb, json: j })
}

fn load(d: &std::path::Path) -> Vec<Item> {
    let mut v: Vec<Item> = std::fs::read_dir(d)
        .map(|rd| rd.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "json")).filter_map(|f| parse(&std::fs::read_to_string(f.path()).ok()?)).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

impl Extras {
    pub fn theme(&self, id: &str) -> Option<Item> {
        self.items.with(|l| l.iter().find(|x| x.kind == "theme" && x.id == id).cloned())
    }
    pub fn skin(&self, id: &str) -> Option<Item> {
        self.items.with(|l| l.iter().find(|x| x.kind == "skin" && x.id == id).cloned())
    }

    pub fn remove(&self, id: &str) {
        let _ = std::fs::remove_file(self.dir.join(format!("{id}.json")));
        let _ = std::fs::remove_file(self.dir.join(format!("{id}.code")));
        self.items.set(load(&self.dir));
        let e = super::engine::engine();
        if e.theme.get() == format!("x:{id}") {
            e.set_theme("Ember");
        }
        if e.skin.get() == format!("x:{id}") {
            e.set_skin("NONE");
        }
    }

    /// Checks a code online and keeps the item it unlocks. Blocks.
    pub fn redeem(&self, http: &reqwest::blocking::Client, code: &str) -> (Redeemed, Option<Item>) {
        if normalize(code).len() < 8 {
            return (Redeemed::Invalid, None);
        }
        let bytes = match http.get(format!("{BASE}{}.bin", lookup(code))).send() {
            Ok(r) if r.status().as_u16() == 404 => return (Redeemed::Invalid, None),
            Ok(r) if r.status().is_success() => match r.bytes() {
                Ok(b) => b.to_vec(),
                Err(_) => return (Redeemed::NoInternet, None),
            },
            Ok(_) => return (Redeemed::NoInternet, None),
            Err(e) => {
                log::w("Extras", format!("redeem: {e}"));
                return (Redeemed::NoInternet, None);
            }
        };
        let Some(text) = unlock(code, &bytes) else { return (Redeemed::Invalid, None) };
        let Some(item) = parse(&text) else { return (Redeemed::Invalid, None) };
        let had = self.items.with(|l| l.iter().any(|x| x.id == item.id));
        let _ = std::fs::write(self.dir.join(format!("{}.json", item.id)), &text);
        // Kept (protected for this Windows user) so the item can update itself later.
        if let Some(p) = dpapi::protect(normalize(code).as_bytes()) {
            let _ = std::fs::write(self.dir.join(format!("{}.code", item.id)), p);
        }
        self.items.set(load(&self.dir));
        log::i("Extras", format!("unlocked {} \"{}\"", item.kind, item.name));
        (if had { Redeemed::AlreadyHave } else { Redeemed::Unlocked }, Some(item))
    }

    /// At most once a day: fetches every unlocked item again, so changes to it arrive. Blocks.
    pub fn refresh_all(&self, http: &reqwest::blocking::Client) {
        let stamp = self.dir.join(".refreshed");
        if std::fs::metadata(&stamp).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() < std::time::Duration::from_secs(24 * 3600)) {
            return;
        }
        let mut changed = 0;
        for f in std::fs::read_dir(&self.dir).map(|r| r.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            if !f.path().extension().is_some_and(|e| e == "code") {
                continue;
            }
            let Some(code) = std::fs::read(f.path()).ok().and_then(|b| dpapi::unprotect(&b)).and_then(|b| String::from_utf8(b).ok()) else { continue };
            let Ok(r) = http.get(format!("{BASE}{}.bin", lookup(&code))).send() else { continue };
            if !r.status().is_success() {
                continue;
            }
            let Ok(bytes) = r.bytes() else { continue };
            let Some(text) = unlock(&code, &bytes) else { continue };
            let Some(item) = parse(&text) else { continue };
            let file = self.dir.join(format!("{}.json", item.id));
            if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
                let _ = std::fs::write(&file, &text);
                changed += 1;
            }
        }
        let _ = std::fs::write(&stamp, "");
        if changed > 0 {
            self.items.set(load(&self.dir));
        }
    }
}

/// A picture inside an item (base64, a data: link or a web link) as bytes.
pub fn image_bytes(http: &reqwest::blocking::Client, data: Option<&str>) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let d = data?.trim();
    if d.is_empty() {
        return None;
    }
    if d.starts_with("http") {
        return http.get(d).send().ok()?.bytes().ok().map(|b| b.to_vec());
    }
    let b64 = d.split_once(',').map(|x| x.1).unwrap_or(d);
    base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()
}

/// A colour like "#RRGGBB" or "#AARRGGBB" as ARGB.
pub fn hex_color(v: Option<&Value>) -> Option<u32> {
    let s = v?.as_str()?.trim().trim_start_matches('#');
    let n = u32::from_str_radix(s, 16).ok()?;
    match s.len() {
        6 => Some(0xFF00_0000 | n),
        8 => Some(n),
        3 => {
            let (r, g, b) = ((n >> 8) & 15, (n >> 4) & 15, n & 15);
            Some(0xFF00_0000 | (r * 17) << 16 | (g * 17) << 8 | b * 17)
        }
        _ => None,
    }
}
