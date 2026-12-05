# Nightstand Player for Windows (Rust)

A bedside music player and clock for Windows 11: your YouTube Music and Spotify likes, skins,
clock faces, sleep timer and alarm, a Windows widget and a player on the taskbar.

What changed in each version: [CHANGELOG.md](CHANGELOG.md).

## Features

**Music**
- Your liked songs and playlists from YouTube Music and Spotify, kept in sync
- Search: your saved songs, playlists, YouTube Music results, artist and album pages
- Similar songs mixed in (only my songs, some, or lots)
- Our own sound engine: crossfade, volume leveler, high-quality rate change, Windows audio priority
- Equalizer: 10 bands with presets and a response curve; advanced studio controls (preamp, Q, bass
  and treble cut, stereo width, balance, clip guard)
- Follows Windows' default output (Bluetooth, aux, speakers) by itself
- Offline music: 1 to 10 hours of your liked songs, plus whole playlists you pick
- Media keys and the Windows media controls

**Clock and looks**
- Big bedside clock with clock faces and moving clock pictures
- Skins, colour themes and night mode (dims the window at night)
- Party mode: lights and a music-driven Geiss picture behind the clock

**Sleep and wake**
- Sleep timer that fades the music out
- Alarm that fades the music in, with a chosen playlist

**Windows**
- Player on the taskbar (every screen), hidden under full-screen apps
- Windows widget
- Start with Windows, keep playing after closing the window, tray icon
- Update popup once a day with what's new and what's fixed
- Bug reports from inside the app

## Build

- Rust (GNU toolchain) with the MinGW `dlltool`; see `env.sh` for the paths used here.
- `cargo build --release`
- Install package: `tools\pack.ps1 -Version 1.2.4.0 -Sign` makes `out\NightstandPlayer.msix`.

Bug-report links are read from a local file at build time and are not part of this repository.

## Credits

The taskbar player's placement idea comes from MechanicWB's
[now-playing-taskbar-widget](https://github.com/mechanicwb2-hub/now-playing-taskbar-widget) (MIT).

Song tempo data from [GetSongBPM.com](https://getsongbpm.com).
