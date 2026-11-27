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
}
