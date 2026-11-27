//! Only one Nightstand Player runs: a second start passes its command (--play, --next, --prev,
//! --show, --skin:AMP …) to the first one through a named pipe, then quits. Same names as the
//! C# app.

use super::log;
use std::io::{Read, Write};

// Test builds use their own names, so they never reach the installed app.
#[cfg(not(debug_assertions))]
const PIPE: &str = r"\\.\pipe\NightstandPlayer.Commands";
#[cfg(debug_assertions)]
const PIPE: &str = r"\\.\pipe\NightstandPlayer.Commands.Dev";
#[cfg(not(debug_assertions))]
const MUTEX: windows::core::PCWSTR = windows::core::w!("NightstandPlayer.SingleInstance");
#[cfg(debug_assertions)]
const MUTEX: windows::core::PCWSTR = windows::core::w!("NightstandPlayer.SingleInstance.Dev");

/// True if this is the first Nightstand Player (it keeps the lock until the app quits).
pub fn first_instance() -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let h = unsafe { CreateMutexW(None, true, MUTEX) };
    match h {
        Ok(h) => {
            let first = unsafe { GetLastError() } != ERROR_ALREADY_EXISTS;
            let _ = h; // never closed: held for the life of the app
            first
        }
        Err(_) => true,
    }
}

/// Sends a command to the Nightstand Player already running.
pub fn send_to_running(cmd: &str) -> bool {
    for _ in 0..15 {
        match std::fs::OpenOptions::new().write(true).open(PIPE) {
            Ok(mut f) => return writeln!(f, "{cmd}").is_ok(),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
    false
}

/// Listens for commands from later starts; calls run for each (on this listening thread).
pub fn listen(run: impl Fn(String) + Send + 'static) {
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
    use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT};
    std::thread::Builder::new()
        .name("commands".into())
        .spawn(move || loop {
            let name: Vec<u16> = PIPE.encode_utf16().chain(Some(0)).collect();
            let h = unsafe { CreateNamedPipeW(windows::core::PCWSTR(name.as_ptr()), PIPE_ACCESS_INBOUND, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, 1, 512, 512, 0, None) };
            if h.is_invalid() {
                log::w("App", "command pipe could not be made");
                std::thread::sleep(std::time::Duration::from_secs(1));
                continue;
            }
            let _ = unsafe { ConnectNamedPipe(h, None) };
            // Read the one line the other start sends.
            let mut file = unsafe { <std::fs::File as std::os::windows::io::FromRawHandle>::from_raw_handle(h.0 as _) };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 256];
            loop {
                match file.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.contains(&b'\n') || buf.len() > 2000 {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = unsafe { DisconnectNamedPipe(windows::Win32::Foundation::HANDLE(std::os::windows::io::AsRawHandle::as_raw_handle(&file) as _)) };
            drop(file);
            let cmd = String::from_utf8_lossy(&buf).lines().next().unwrap_or("").trim().to_string();
            run(cmd);
        })
        .ok();
}
