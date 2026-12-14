//! Sends bug reports and feature requests (text, up to 4 pictures, and optionally the app's own
//! recent log) to the developer. Ones that can't be sent are kept and sent later. Where they go
//! is set when the app is built (from local.properties) and is never shown.

use super::log;
use super::prefs::dir;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Bug,
    Feature,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sent {
    Sent,
    SavedForLater,
    Failed,
}

fn endpoint(k: Kind) -> &'static str {
    match k {
        Kind::Bug => env!("NS_BUG_WEBHOOK"),
        Kind::Feature => env!("NS_REQUEST_WEBHOOK"),
    }
}

fn reports_dir() -> PathBuf {
    dir().join("bugreports")
}

pub fn pending_count() -> usize {
    std::fs::read_dir(reports_dir()).map(|r| r.flatten().filter(|f| f.path().is_dir()).count()).unwrap_or(0)
}

/// Makes and sends a report. Blocks.
pub fn submit(http: &reqwest::blocking::Client, kind: Kind, text: &str, pictures: &[PathBuf], include_log: bool) -> Sent {
    let ms = chrono::Utc::now().timestamp_millis();
    let report = reports_dir().join(format!("r{ms}"));
    if std::fs::create_dir_all(&report).is_err() {
        return Sent::Failed;
    }
    let text: String = text.chars().take(3900).collect();
    let meta = json!({
        "kind": if kind == Kind::Bug { "BUG" } else { "FEATURE" },
        "text": text,
        "app": format!("{} (Windows)", super::updates::installed_version()),
        "phone": format!("Windows PC · {}", os_description()),
        "time": chrono::Utc::now().to_rfc3339(),
    });
    if std::fs::write(report.join("report.json"), meta.to_string()).is_err() {
        let _ = std::fs::remove_dir_all(&report);
        return Sent::Failed;
    }
    let mut i = 0;
    for p in pictures.iter().take(4) {
        if let Some(b) = shrink(p) {
            i += 1;
            let _ = std::fs::write(report.join(format!("picture{i}.jpg")), b);
        }
    }
    if include_log {
        let _ = std::fs::write(report.join("log.txt"), log::tail());
        // The troubleshooting log: every song, skip, block and YouTube request of today.
        let _ = std::fs::write(report.join("troubleshooting.txt"), super::debuglog::tail(120_000));
    }
    if endpoint(kind).trim().is_empty() {
        log::w("BugReports", "no destination in this build; kept");
        return Sent::SavedForLater;
    }
    if send(http, &report) {
        let _ = std::fs::remove_dir_all(&report);
        send_pending(http);
        Sent::Sent
    } else {
        Sent::SavedForLater
    }
}

/// Sends the reports kept for later. Blocks.
pub fn send_pending(http: &reqwest::blocking::Client) {
    let Ok(rd) = std::fs::read_dir(reports_dir()) else { return };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|f| f.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        if send(http, &d) {
            let _ = std::fs::remove_dir_all(&d);
        }
    }
}

fn send(http: &reqwest::blocking::Client, report: &Path) -> bool {
    let Some(meta) = std::fs::read_to_string(report.join("report.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return false };
    let kind = if meta["kind"].as_str() == Some("FEATURE") { Kind::Feature } else { Kind::Bug };
    let url = endpoint(kind).trim();
    if url.is_empty() {
        return false;
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(report).map(|r| r.flatten().map(|f| f.path()).filter(|p| p.file_name().is_some_and(|n| n != "report.json")).collect()).unwrap_or_default();
    files.sort();
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let text = meta["text"].as_str().unwrap_or("").trim().to_string();
    let mut embed = json!({
        "title": if kind == Kind::Bug { "🐞 Bug report" } else { "💡 Feature request" },
        "description": if text.is_empty() { "(no text)".to_string() } else { text },
        "color": if kind == Kind::Bug { 0xF28C38 } else { 0x4FA3F7 },
        "timestamp": meta["time"],
        "fields": [
            { "name": "App", "value": meta["app"], "inline": true },
            { "name": "Device", "value": meta["phone"], "inline": true },
        ],
    });
    if let Some(first) = files.iter().find(|f| f.extension().is_some_and(|e| e == "jpg")) {
        embed["image"] = json!({ "url": format!("attachment://{}", name(first)) });
    }
    let payload = json!({
        "username": if kind == Kind::Bug { "Nightstand bug report" } else { "Nightstand feature request" },
        "content": "**Sent from Nightstand Player for Windows**",
        "embeds": [embed],
    });
    let mut form = reqwest::blocking::multipart::Form::new().part("payload_json", match reqwest::blocking::multipart::Part::text(payload.to_string()).mime_str("application/json") {
        Ok(p) => p,
        Err(_) => return false,
    });
    for (i, f) in files.iter().enumerate() {
        let Ok(bytes) = std::fs::read(f) else { continue };
        let mime = if f.extension().is_some_and(|e| e == "jpg") { "image/jpeg" } else { "text/plain" };
        let Ok(part) = reqwest::blocking::multipart::Part::bytes(bytes).file_name(name(f)).mime_str(mime) else { continue };
        form = form.part(format!("files[{i}]"), part);
    }
    match http.post(url).multipart(form).send() {
        Ok(r) if r.status().is_success() => {
            log::i("BugReports", format!("{kind:?} sent ({} attachments)", files.len()));
            true
        }
        Ok(r) => {
            log::w("BugReports", format!("not accepted: HTTP {}", r.status().as_u16()));
            false
        }
        Err(_) => {
            log::w("BugReports", "not sent yet (no connection)");
            false
        }
    }
}

/// A picture made smaller (longest side 1600 px, JPEG) so it sends quickly.
fn shrink(path: &Path) -> Option<Vec<u8>> {
    let img = image::open(path).ok()?;
    let img = if img.width().max(img.height()) > 1600 { img.thumbnail(1600, 1600) } else { img };
    let mut out = std::io::Cursor::new(Vec::new());
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
    img.into_rgb8().write_with_encoder(enc).ok()?;
    Some(out.into_inner())
}

pub(crate) fn os_description() -> String {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let mut buf = [0u16; 128];
    let mut len = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows::core::w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            windows::core::w!("CurrentBuild"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as _),
            Some(&mut len),
        )
    }
    .is_ok();
    if ok {
        let s = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
        format!("Microsoft Windows 10.0.{s}")
    } else {
        "Microsoft Windows".into()
    }
}

/// Lets the user pick a folder (the Windows folder dialog). Blocks; call on the UI thread.
pub fn pick_folder(title: &str, start: &Path) -> Option<PathBuf> {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = d.GetOptions().ok()?;
        d.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let _ = d.SetTitle(&HSTRING::from(title));
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start.as_os_str()), None) {
            let _ = d.SetFolder(&item);
        }
        // Owned by the app window (the one just clicked), so it opens on top of it.
        let owner = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        d.Show(Some(owner)).ok()?;
        let p: PWSTR = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Lets the user pick up to 4 pictures (the Windows open dialog). Blocks; call on the UI thread.
pub fn pick_pictures() -> Vec<PathBuf> {
    use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OPENFILENAMEW};
    let mut buf = vec![0u16; 8192];
    let filter: Vec<u16> = "Pictures\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp\0\0".encode_utf16().collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        Flags: OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST,
        ..Default::default()
    };
    if !unsafe { GetOpenFileNameW(&mut ofn) }.as_bool() {
        return vec![];
    }
    // One file: its full path. Several: the folder, then each name, each ending in a 0.
    let parts: Vec<String> = buf.split(|c| *c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
    match parts.len() {
        0 => vec![],
        1 => vec![PathBuf::from(&parts[0])],
        _ => parts[1..].iter().map(|n| Path::new(&parts[0]).join(n)).take(4).collect(),
    }
}
