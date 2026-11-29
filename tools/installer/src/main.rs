//! Nightstand Player setup: one .exe that installs the app.
//!
//! It carries the app package (out\NightstandPlayer.msix) and the public certificate it is signed
//! with (packaging\NightstandDev.cer). Windows only installs a package whose signer it trusts, so
//! the first time the setup adds that certificate to "Trusted People" (Windows asks for
//! permission once), then installs or updates the package for this user and starts the app.
//! Build it with: tools\pack.ps1 -Version x.y.z.0 -Sign -Installer

#![windows_subsystem = "windows"]

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const MSIX: &[u8] = include_bytes!("../../../out/NightstandPlayer.msix");
const CER: &[u8] = include_bytes!("../../../packaging/NightstandDev.cer");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const APP: &str = r"shell:AppsFolder\Nightstand.Player_83hdd6c8238e4!App";
const NO_WINDOW: u32 = 0x0800_0000;

const MB_OK: u32 = 0x0;
const MB_OKCANCEL: u32 = 0x1;
const MB_ICONERROR: u32 = 0x10;
const MB_ICONQUESTION: u32 = 0x20;
const MB_ICONINFORMATION: u32 = 0x40;
const IDOK: i32 = 1;

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn msg(text: &str, kind: u32) -> i32 {
    let (t, c) = (wide(text), wide("Nightstand Player setup"));
    unsafe { MessageBoxW(0, t.as_ptr(), c.as_ptr(), kind) }
}

/// Runs a PowerShell command without a window; Ok(output) or Err(the error text).
fn ps(script: &str) -> Result<String, String> {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("PowerShell ended with code {:?}", out.status.code()) } else { err })
    }
}

/// A path as a PowerShell single-quoted string.
fn q(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', "''"))
}

fn trusted(cer: &Path) -> bool {
    let script = format!(
        "$c = New-Object Security.Cryptography.X509Certificates.X509Certificate2 {}; \
         if (Get-ChildItem Cert:\\LocalMachine\\TrustedPeople | Where-Object Thumbprint -eq $c.Thumbprint) {{ 'yes' }}",
        q(cer)
    );
    ps(&script).map(|o| o == "yes").unwrap_or(false)
}

fn run() -> Result<(), String> {
    let dir: PathBuf = std::env::temp_dir().join(format!("NightstandSetup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("couldn't make a temporary folder: {e}"))?;
    let (msix, cer) = (dir.join("NightstandPlayer.msix"), dir.join("NightstandDev.cer"));
    std::fs::write(&msix, MSIX).map_err(|e| format!("couldn't unpack the app: {e}"))?;
    std::fs::write(&cer, CER).map_err(|e| format!("couldn't unpack the certificate: {e}"))?;

    // 1. Trust the publisher (once per computer; needs permission).
    if !trusted(&cer) {
        let ok = msg(
            "Windows only installs apps from publishers it trusts.\n\n\
             Next, Windows will ask for permission to add Nightstand Player's certificate to \
             \"Trusted People\" on this computer. This is needed once.",
            MB_OKCANCEL | MB_ICONINFORMATION,
        );
        if ok != IDOK {
            let _ = std::fs::remove_dir_all(&dir);
            return Err("Setup was cancelled. Nothing was installed.".into());
        }
        let script = format!(
            "Start-Process certutil.exe -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList '-addstore TrustedPeople \"{}\"'",
            cer.display().to_string().replace('\'', "''")
        );
        let _ = ps(&script);
        if !trusted(&cer) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err("The certificate wasn't added (permission was not given), so Windows won't install the app.".into());
        }
    }

    // 2. Install or update the app for this user (closes a running copy first).
    ps(&format!("Add-AppxPackage -Path {} -ForceApplicationShutdown", q(&msix))).map_err(|e| format!("Windows couldn't install the app:\n\n{e}"))?;
    let _ = std::fs::remove_dir_all(&dir);

    // 3. Start it.
    let _ = Command::new("explorer.exe").arg(APP).creation_flags(NO_WINDOW).spawn();
    Ok(())
}

fn main() {
    let ask = format!("Install Nightstand Player {VERSION} for Windows?\n\nIf it is already installed, it will be updated and your settings are kept.");
    if msg(&ask, MB_OKCANCEL | MB_ICONQUESTION) != IDOK {
        return;
    }
    match run() {
        Ok(()) => {
            msg(&format!("Nightstand Player {VERSION} is installed. It's starting now, and you'll find it in the Start menu."), MB_OK | MB_ICONINFORMATION);
        }
        Err(e) => {
            msg(&e, MB_OK | MB_ICONERROR);
        }
    }
}
