//! The update card: shows a newer version, its changes and the download progress.

use crate::core::updates::updates;
use crate::{AppWindow, UpdateState};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};

pub fn wire(ui: &AppWindow) {
    let us = ui.global::<UpdateState>();
    us.on_later(|| updates().later());
    us.on_go(|| {
        let Some(r) = updates().offer.get() else { return };
        std::thread::spawn(move || updates().download_and_install(&r));
    });
    let w = ui.as_weak();
    updates().offer.watch(move |_| show_later(&w));
    let w = ui.as_weak();
    updates().progress.on_change(move |_| show_later(&w));
    let w = ui.as_weak();
    updates().message.on_change(move |_| show_later(&w));
}

fn show_later(w: &Weak<AppWindow>) {
    let w = w.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = w.upgrade() else { return };
        let us = ui.global::<UpdateState>();
        let u = updates();
        match u.offer.get() {
            Some(r) => {
                us.set_version(r.version.clone().into());
                let list = |v: &[String]| ModelRc::new(VecModel::from(v.iter().map(|c| SharedString::from(c.as_str())).collect::<Vec<_>>()));
                us.set_features(list(&r.features));
                us.set_fixes(list(&r.fixes));
                us.set_installed(crate::core::updates::installed_version().into());
                let prog = u.progress.get();
                us.set_busy(prog.is_some());
                us.set_status(match prog {
                    Some(v) => format!("Downloading… {:.0}%", v * 100.0),
                    None if r.size > 0 => format!("{:.0} MB download", r.size as f64 / 1_048_576.0),
                    None => String::new(),
                }
                .into());
                us.set_shown(true);
            }
            None => {
                us.set_busy(false);
                us.set_shown(false);
            }
        }
    });
}
