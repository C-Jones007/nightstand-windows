//! The Windows 11 widget (the widget board at the bottom left of the taskbar): the song playing
//! with previous / play / next / like buttons. Windows starts the app with
//! -RegisterProcessAsComServer when the board needs us; we hand Windows our provider through COM.
//! It only works when the app is installed from its package, so outside the package it does
//! nothing. Same card and class id as the C# app.

#[allow(clippy::all, unused)]
#[path = "widget_bindings.rs"]
mod bindings;

use super::engine::engine;
use super::log;
use crate::audio::player::player;
use bindings::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use windows::core::{implement, IUnknown, Interface, Ref, BOOL, GUID, HSTRING};
use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_NOINTERFACE};
use windows::Win32::System::Com::{CoInitializeEx, CoRegisterClassObject, IClassFactory, IClassFactory_Impl, CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, REGCLS_MULTIPLEUSE};

/// Must match the CLSID in the package manifest (same as the C# app).
pub const CLASS_ID: GUID = GUID::from_u128(0x8E2C3B6A_5F0D_4A7E_9C41_2B7D6E1F9A53);

/// The widgets on the board: id → size name.
static WIDGETS: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
/// True when running from the installed package.
pub fn packaged() -> bool {
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    let mut len = 0u32;
    // ERROR_INSUFFICIENT_BUFFER (122) = there is a package; APPMODEL_ERROR_NO_PACKAGE = not.
    unsafe { GetCurrentPackageFullName(&mut len, None) }.0 == 122
}

/// Registers the widget provider (only in the package). Keeps it for the life of the app and
/// refreshes the widgets when the song, play state or likes change.
pub fn start() {
    if !packaged() {
        return;
    }
    std::thread::Builder::new()
        .name("widget".into())
        .spawn(|| {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let factory: IClassFactory = Factory.into();
            match unsafe { CoRegisterClassObject(&CLASS_ID, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) } {
                Ok(_) => log::i("Widget", "widget provider ready"),
                Err(e) => {
                    log::w("Widget", format!("register failed: {e}"));
                    return;
                }
            }
            recover();
            // Changes only mark the widgets as out of date; this thread updates them. (Updating
            // Windows' widget board right inside a change could hold up whatever thread made the
            // change, even the window, and the song position changes several times a second.)
            player().now.on_change(|_| DIRTY.store(true, Ordering::Relaxed));
            engine().liked.on_change(|_| DIRTY.store(true, Ordering::Relaxed));
            let mut last = (0u64, String::new());
            loop {
                std::thread::sleep(std::time::Duration::from_millis(400));
                // What the card shows: song, play state, like, and the minute (large widget's clock).
                let minute = chrono::Local::now().format("%H:%M").to_string();
                if !DIRTY.swap(false, Ordering::Relaxed) && last.1 == minute {
                    continue;
                }
                let key = shown_key();
                if key != last.0 || minute != last.1 {
                    last = (key, minute);
                    update_all();
                }
            }
        })
        .ok();
}

static DIRTY: AtomicBool = AtomicBool::new(true);

/// A number for what the card shows (song, playing, liked); the position is not shown.
fn shown_key() -> u64 {
    use std::hash::{Hash, Hasher};
    let n = player().now.get();
    let id = n.track.as_ref().map(|t| t.id());
    let liked = n.track.as_ref().is_some_and(|t| engine().liked.with(|l| l.contains(&t.id())));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (id, n.play_when_ready, liked, n.track.as_ref().and_then(|t| t.art.clone())).hash(&mut h);
    h.finish()
}

/// Widgets already on the board from before (after the app restarts).
fn recover() {
    let Ok(infos) = WidgetManager::GetDefault().and_then(|m| m.GetWidgetInfos()) else { return };
    let mut w = WIDGETS.lock().unwrap();
    let map = w.get_or_insert_with(HashMap::new);
    for info in infos.iter().flatten() {
        if let Ok(ctx) = info.WidgetContext() {
            if let (Ok(id), Ok(size)) = (ctx.Id(), ctx.Size()) {
                map.insert(id.to_string(), size_name(size));
            }
        }
    }
    drop(w);
    update_all();
}

fn size_name(s: WidgetSize) -> &'static str {
    match s.0 {
        0 => "Small",
        2 => "Large",
        _ => "Medium",
    }
}

fn update_all() {
    let list: Vec<(String, &'static str)> = WIDGETS.lock().unwrap().as_ref().map(|m| m.iter().map(|(k, v)| (k.clone(), *v)).collect()).unwrap_or_default();
    for (id, size) in list {
        update(&id, size);
    }
}

fn update(id: &str, size: &str) {
    let r = (|| -> windows::core::Result<()> {
        let o = WidgetUpdateRequestOptions::CreateInstance(&HSTRING::from(id))?;
        o.SetTemplate(&HSTRING::from(template(size)))?;
        o.SetData(&HSTRING::from(data()))?;
        WidgetManager::GetDefault()?.UpdateWidget(&o)
    })();
    if let Err(e) = r {
        log::w("Widget", format!("update: {e}"));
    }
}

// ---- The card ------------------------------------------------------------------------------

fn data() -> String {
    let e = engine();
    let n = player().now.get();
    let t = n.track.as_ref();
    let liked = t.is_some_and(|t| e.liked.with(|l| l.contains(&t.id())));
    let art = t.and_then(|t| t.art.clone()).unwrap_or_default();
    let fmt = if e.prefs.use_24h() { "%H:%M" } else { "%-I:%M" };
    json!({
        "title": t.map(|t| t.title.clone()).unwrap_or_else(|| "Nothing playing".into()),
        "artist": t.map(|t| t.artist.clone()).unwrap_or_else(|| if e.library.with(|l| l.is_empty()) { "Open Nightstand to sign in".into() } else { "Press play for your liked songs".into() }),
        "hasArt": !art.is_empty(),
        "art": art,
        "playIcon": if n.play_when_ready { "⏸" } else { "▶" },
        "playTip": if n.play_when_ready { "Pause" } else { "Play" },
        "likeIcon": if liked { "♥" } else { "♡" },
        "time": chrono::Local::now().format(fmt).to_string(),
    })
    .to_string()
}

fn button(title: &str, verb: &str, tip: &str) -> Value {
    json!({ "type": "Action.Execute", "title": title, "verb": verb, "tooltip": tip })
}

fn text(t: &str, size: &str, bold: bool, center: bool, subtle: bool) -> Value {
    let mut o = json!({ "type": "TextBlock", "text": t, "size": size, "wrap": false, "maxLines": 1 });
    if bold {
        o["weight"] = "Bolder".into();
    }
    if subtle {
        o["isSubtle"] = true.into();
    }
    if center {
        o["horizontalAlignment"] = "Center".into();
    }
    o
}

fn template(size: &str) -> String {
    let small = size == "Small";
    let large = size == "Large";
    let mut buttons = vec![button("⏮", "prev", "Previous"), button("${playIcon}", "play", "${playTip}"), button("⏭", "next", "Next")];
    if !small {
        buttons.push(button("${likeIcon}", "like", "Like"));
    }
    let open = json!({ "type": "Action.Execute", "verb": "open" });
    let mut body = Vec::new();
    if small {
        body.push(json!({ "type": "Image", "url": "${art}", "$when": "${hasArt}", "size": "Medium", "horizontalAlignment": "Center", "selectAction": open }));
        body.push(text("${title}", "Default", true, true, false));
    } else {
        body.push(json!({
            "type": "ColumnSet",
            "selectAction": open,
            "columns": [
                { "type": "Column", "width": "auto", "$when": "${hasArt}", "items": [ { "type": "Image", "url": "${art}", "size": if large { "Large" } else { "Medium" } } ] },
                { "type": "Column", "width": "stretch", "verticalContentAlignment": "Center", "items": [ text("${title}", "Medium", true, false, false), text("${artist}", "Default", false, false, true) ] }
            ]
        }));
        if large {
            body.push(json!({ "type": "TextBlock", "text": "${time}", "size": "ExtraLarge", "weight": "Lighter", "horizontalAlignment": "Center", "spacing": "Large" }));
        }
    }
    json!({ "type": "AdaptiveCard", "$schema": "http://adaptivecards.io/schemas/adaptive-card.json", "version": "1.5", "body": body, "actions": buttons }).to_string()
}

// ---- COM: the provider and its factory -------------------------------------------------------

#[implement(IWidgetProvider)]
struct Provider;

impl IWidgetProvider_Impl for Provider_Impl {
    fn CreateWidget(&self, ctx: Ref<'_, WidgetContext>) -> windows::core::Result<()> {
        let ctx = ctx.ok()?;
        let (id, size) = (ctx.Id()?.to_string(), size_name(ctx.Size()?));
        WIDGETS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id.clone(), size);
        log::i("Widget", format!("widget added: {size}"));
        update(&id, size);
        Ok(())
    }

    fn DeleteWidget(&self, id: &HSTRING, _state: &HSTRING) -> windows::core::Result<()> {
        if let Some(m) = WIDGETS.lock().unwrap().as_mut() {
            m.remove(&id.to_string());
        }
        Ok(())
    }

    fn OnActionInvoked(&self, args: Ref<'_, WidgetActionInvokedArgs>) -> windows::core::Result<()> {
        let verb = args.ok()?.Verb()?.to_string();
        std::thread::spawn(move || {
            let p = player();
            match verb.as_str() {
                "prev" => p.previous(),
                "next" => p.next(),
                "play" => {
                    if p.now.with(|n| n.track.is_none()) {
                        let l = engine().shuffled_library();
                        if !l.is_empty() {
                            p.set_queue(l, 0, true);
                        }
                    } else {
                        p.toggle_play();
                    }
                }
                "like" => {
                    if let Some(t) = p.now.get().track {
                        engine().toggle_like(&t);
                    }
                }
                "open" => {
                    super::commands::send_to_running("--show");
                }
                _ => {}
            }
        });
        Ok(())
    }

    fn OnWidgetContextChanged(&self, args: Ref<'_, WidgetContextChangedArgs>) -> windows::core::Result<()> {
        let ctx = args.ok()?.WidgetContext()?;
        let (id, size) = (ctx.Id()?.to_string(), size_name(ctx.Size()?));
        WIDGETS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id.clone(), size);
        update(&id, size);
        Ok(())
    }

    fn Activate(&self, ctx: Ref<'_, WidgetContext>) -> windows::core::Result<()> {
        let ctx = ctx.ok()?;
        update(&ctx.Id()?.to_string(), size_name(ctx.Size()?));
        Ok(())
    }

    fn Deactivate(&self, _id: &HSTRING) -> windows::core::Result<()> {
        Ok(())
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<'_, IUnknown>, iid: *const GUID, object: *mut *mut core::ffi::c_void) -> windows::core::Result<()> {
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let p: IWidgetProvider = Provider.into();
        unsafe {
            *object = std::ptr::null_mut();
            p.query(iid, object).ok().map_err(|_| windows::core::Error::from(E_NOINTERFACE))
        }
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}
