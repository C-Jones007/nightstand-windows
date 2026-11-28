# Nightstand Player for Windows (Rust)

A bedside music player and clock for Windows 11: your YouTube Music and Spotify likes, skins,
clock faces, sleep timer and alarm, a Windows widget and a player on the taskbar.

## Build

- Rust (GNU toolchain) with the MinGW `dlltool`; see `env.sh` for the paths used here.
- `cargo build --release`
- Install package: `tools\pack.ps1 -Version 1.2.3.0 -Sign` makes `out\NightstandPlayer.msix`.

Bug-report links are read from a local file at build time and are not part of this repository.

## Credits

The taskbar player's placement idea comes from MechanicWB's
[now-playing-taskbar-widget](https://github.com/mechanicwb2-hub/now-playing-taskbar-widget) (MIT).
