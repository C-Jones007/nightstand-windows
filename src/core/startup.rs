//! "Start with Windows": a value under HKCU\...\Run that starts the app quietly in the tray.
//! Only written when the user turns the setting on or off.

use super::log;
use windows::core::{w, HSTRING};
use windows::Win32::System::Registry::{RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ};

pub fn set(on: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"), None, KEY_SET_VALUE, &mut key).is_err() {
            log::w("Startup", "can't open the Run key");
            return;
        }
        if on {
            let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
            let value = format!("\"{exe}\" --tray");
            let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let r = RegSetValueExW(key, &HSTRING::from("NightstandPlayer"), None, REG_SZ, Some(bytes));
            if r.is_err() {
                log::w("Startup", format!("set failed: {r:?}"));
            }
        } else {
            let _ = RegDeleteValueW(key, &HSTRING::from("NightstandPlayer"));
        }
        let _ = RegCloseKey(key);
    }
}
