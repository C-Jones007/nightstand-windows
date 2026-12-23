//! Windows' media controls: keyboard media keys, the volume pop-up and Quick Settings show the
//! song and drive the player. A Windows MediaPlayer object is used only to get these controls;
//! it never plays anything.

use super::player::{player, NowState};
use crate::core::log;
use std::sync::Mutex;
use windows::core::HSTRING;
use windows::Foundation::{TypedEventHandler, Uri};
use windows::Media::Playback::MediaPlayer;
use windows::Media::{MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls, SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs};
use windows::Storage::Streams::RandomAccessStreamReference;

struct Controls {
    _mp: MediaPlayer,
    smtc: SystemMediaTransportControls,
    shown_for: Option<String>,
}

// The WinRT objects are agile (usable from any thread).
unsafe impl Send for Controls {}

static CONTROLS: Mutex<Option<Controls>> = Mutex::new(None);

pub fn start() {
    match make() {
        Ok(c) => *CONTROLS.lock().unwrap() = Some(c),
        Err(e) => log::w("Smtc", format!("media keys unavailable: {e}")),
    }
    player().now.watch(|n| update(n));
}

fn make() -> windows::core::Result<Controls> {
    let mp = MediaPlayer::new()?;
    mp.CommandManager()?.SetIsEnabled(false)?;
    let smtc = mp.SystemMediaTransportControls()?;
    smtc.SetIsEnabled(true)?;
    smtc.SetIsPlayEnabled(true)?;
    smtc.SetIsPauseEnabled(true)?;
    smtc.SetIsNextEnabled(true)?;
    smtc.SetIsPreviousEnabled(true)?;
    smtc.SetIsStopEnabled(true)?;
    smtc.ButtonPressed(&TypedEventHandler::<SystemMediaTransportControls, SystemMediaTransportControlsButtonPressedEventArgs>::new(|_, args| {
        if let Some(a) = args.as_ref() {
            let b = a.Button()?;
            std::thread::spawn(move || {
                let p = player();
                match b {
                    SystemMediaTransportControlsButton::Play => p.play(),
                    SystemMediaTransportControlsButton::Pause | SystemMediaTransportControlsButton::Stop => p.pause(),
                    SystemMediaTransportControlsButton::Next => p.next(),
                    SystemMediaTransportControlsButton::Previous => p.previous(),
                    _ => {}
                }
            });
        }
        Ok(())
    }))?;
    Ok(Controls { _mp: mp, smtc, shown_for: None })
}

fn update(n: &NowState) {
    let mut guard = CONTROLS.lock().unwrap();
    let Some(c) = guard.as_mut() else { return };
    let status = if n.play_when_ready {
        MediaPlaybackStatus::Playing
    } else if n.track.is_none() {
        MediaPlaybackStatus::Closed
    } else {
        MediaPlaybackStatus::Paused
    };
    let _ = c.smtc.SetPlaybackStatus(status);
    let Some(t) = &n.track else { return };
    if c.shown_for.as_deref() == Some(&t.id()) {
        return;
    }
    c.shown_for = Some(t.id());
    let r: windows::core::Result<()> = (|| {
        let du = c.smtc.DisplayUpdater()?;
        du.SetType(MediaPlaybackType::Music)?;
        let mp = du.MusicProperties()?;
        mp.SetTitle(&HSTRING::from(&t.title))?;
        mp.SetArtist(&HSTRING::from(&t.artist))?;
        mp.SetAlbumArtist(&HSTRING::from(&t.artist))?;
        match &t.art {
            Some(a) => {
                // File names may hold % and #, which mean something else in a link.
                let a = if a.starts_with("file:") { a.replace('%', "%25").replace('#', "%23") } else { a.clone() };
                du.SetThumbnail(&RandomAccessStreamReference::CreateFromUri(&Uri::CreateUri(&HSTRING::from(&a))?)?)?
            }
            None => du.SetThumbnail(None)?,
        }
        du.Update()
    })();
    if let Err(e) = r {
        log::w("Smtc", format!("couldn't show the song: {e}"));
    }
}
