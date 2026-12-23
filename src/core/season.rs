//! Seasonal clock pictures and colours: Christmas in December, Halloween in October. They show
//! in Settings and the clock menu only in their month; afterwards anyone using one goes back to
//! what they had before.

use chrono::Datelike;

/// Seasonal names (the same for the colour theme and the clock picture) and their month.
const SEASONS: [(&str, u32); 2] = [("Christmas", 12), ("Halloween", 10)];

/// The clock picture unlocked by a redeem code (an item with "scene": this name).
pub const SEA: &str = "Under the sea";

/// The clock background that goes with the Retro Amp skin (anyone can pick it).
pub const AMP: &str = "Retro Amp";

/// This month (1-12). Test copies can pretend with NIGHTSTAND_MONTH.
pub fn month() -> u32 {
    #[cfg(debug_assertions)]
    if let Some(m) = std::env::var("NIGHTSTAND_MONTH").ok().and_then(|v| v.parse().ok()) {
        return m;
    }
    chrono::Local::now().month()
}

pub fn is_seasonal(name: &str) -> bool {
    SEASONS.iter().any(|s| s.0 == name)
}

/// False only for a seasonal name outside its month.
pub fn in_season(name: &str) -> bool {
    SEASONS.iter().find(|s| s.0 == name).is_none_or(|s| s.1 == month())
}

/// Is the code-only clock picture unlocked (by any redeemed item)?
pub fn sea_unlocked() -> bool {
    super::extras::extras().items.with(|l| l.iter().any(|x| x.json.get("scene").and_then(|v| v.as_str()) == Some(SEA)))
}

/// Puts a theme or clock picture that is out of its month (or no longer unlocked) back to what
/// was used before it. Cheap: called often.
pub fn check() {
    let e = super::engine::engine();
    let theme = e.theme.get();
    if !in_season(&theme) {
        let before = e.prefs.theme_before();
        e.set_theme(if before.is_empty() || !in_season(&before) { "Ember" } else { &before });
    }
    let scene = e.clock_scene.get();
    if !in_season(&scene) || (scene == SEA && !sea_unlocked()) {
        let before = e.prefs.scene_before();
        let ok = in_season(&before) && (before != SEA || sea_unlocked());
        e.set_clock_scene(if ok { &before } else { "" });
    }
}
