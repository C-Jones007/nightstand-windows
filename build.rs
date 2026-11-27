fn main() {
    slint_build::compile("ui/app.slint").expect("Slint UI failed to build");
    // Where bug reports and feature requests go: read from the Android project's
    // local.properties (never in git), baked into the program, never shown.
    let props = std::env::var("NS_SECRETS_FILE").unwrap_or_else(|_| "../Nightstand/local.properties".into());
    println!("cargo:rerun-if-changed={props}");
    println!("cargo:rerun-if-env-changed=NS_SECRETS_FILE");
    let text = std::fs::read_to_string(&props).unwrap_or_default();
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(key).and_then(|r| r.trim_start().strip_prefix('=')).map(|v| v.trim().replace("\\:", ":")))
            .unwrap_or_default()
    };
    println!("cargo:rustc-env=NS_BUG_WEBHOOK={}", get("bugWebhook"));
    println!("cargo:rustc-env=NS_REQUEST_WEBHOOK={}", get("requestWebhook"));
    copy_webview_loader();
}

/// Puts WebView2Loader.dll (from the webview2-com-sys crate) next to the exe, for the sign-in window.
fn copy_webview_loader() {
    let Ok(out) = std::env::var("OUT_DIR") else { return };
    // OUT_DIR is inside target/<profile>/build/…: the exe is in the folder that holds "build".
    let Some(exe_dir) = std::path::Path::new(&out).ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(|p| p.parent()).map(|p| p.to_path_buf()) else { return };
    let home = std::env::var("CARGO_HOME").unwrap_or_default();
    let reg = std::path::Path::new(&home).join("registry").join("src");
    for idx in std::fs::read_dir(&reg).into_iter().flatten().flatten() {
        for c in std::fs::read_dir(idx.path()).into_iter().flatten().flatten() {
            let name = c.file_name().to_string_lossy().to_string();
            if name.starts_with("webview2-com-sys-") {
                let dll = c.path().join("x64").join("WebView2Loader.dll");
                if dll.exists() {
                    let _ = std::fs::copy(&dll, exe_dir.join("WebView2Loader.dll"));
                    return;
                }
            }
        }
    }
}
