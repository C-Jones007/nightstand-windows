//! Makes src/core/widget_bindings.rs from Microsoft.Windows.Widgets.winmd (run by hand when needed).
fn main() {
    let winmd = std::env::args().nth(1).expect("path to Microsoft.Windows.Widgets.winmd");
    let out = std::env::args().nth(2).expect("output .rs");
    windows_bindgen::bindgen([
        "--in", "default", &winmd,
        "--out", &out,
        "--filter", "Microsoft.Windows.Widgets.Providers", "Microsoft.Windows.Widgets.WidgetSize",
        "--reference", "windows,skip-root,Windows",
        "--flat",
    ]);
}
