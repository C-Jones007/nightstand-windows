# Handover: Nightstand Player for Windows

Last updated: 2026-12-14

Rust + Slint app. The Android app is in `C-Jones007/nightstand-player` (the folder above this one) and
has its own `HANDOVER.md`; most logic is kept the same in both (`ytmusic.rs` ↔ `YtMusic.kt`,
`engine.rs` ↔ `App.kt`, `player.rs` ↔ `PlaybackService.kt`, `debuglog.rs` ↔ `DebugLog.kt`).

## Current state

- Branch `1.3.1` (beta, Cargo version `1.3.1-beta`): 1.2.7's player plus the tested features (moods,
  "not a bot" fix, block guard, web player fallback, sign-in refresh). `master` is at 1.3.2.
- 2026-12-14: fixes for three field bugs plus beta troubleshooting tools. Release build passes and a
  `--playtest` run worked (see "Seen in testing").

## Build, test, release

- Tools: `RUSTUP_HOME=D:\Dev\toolshed\rustup`, `CARGO_HOME=D:\Dev\toolshed\cargo`, PATH plus
  `D:\Dev\toolshed\cargo\bin;D:\Dev\toolshed\winlibs\mingw64\bin`.
- `cargo build --release`. Close a running `NightstandPlayer.exe` first, or the build can't replace it.
- Quick test: `NS_PLAYTEST_SECS=40 target\release\NightstandPlayer.exe --playtest` (muted; plays the library).
- Install package: `tools\pack.ps1 -Version x.y.z.0 -Sign` → `out\NightstandPlayer.msix`. The owner
  builds and publishes releases. Signing keys are backed up in the private `Signing-keys` repository;
  never copy a key into this repo. Bug-report links come from a local file at build time.

## The 2026-12-14 fixes (why)

1. **Moods, artists and albums mixed in favourites.** The block guard put *all* downloads on; artist
   and album plays from Search had no list; `refill_items` fell back to the library. Now
   `Engine::choose_songs()` makes a `search:` list, `on_failed`/`top_up_queue` keep downloads to the
   queued list, and `refill_items` only refills from the chosen list.
2. **"Confirm you're not a bot".** Too many YouTube requests: mood lookups ran at every start at ~1 a
   second with no wait for playback; ~10 requests per song; a new visitor id on every bot check; three
   different browser names for one sign-in. Now:
   - `Engine::polite_lookup`: never in the first 5 minutes, only while no music plays (the player
     restarts lookups after 5 quiet minutes, at most every 30 min), 6–12 s apart, max 300 a day
     (`mood_lookups` pref), stops while blocked;
   - visitor id saved (`yt_visitor` pref), renewed at most once per 30 min on a bot check;
   - a bot answer stops trying the other player types; one link probe instead of two;
   - one browser name: `debuglog::web_ua()`, an Edge UA whose version follows the calendar (kept a
     version or two behind the newest), used by WEB_REMIX and the sign-in refresh. Sign-in itself
     happens in Edge / the Edge web view, so this matches it. Spotify's own requests are unchanged.
3. **Skipping song after song.** Pause after 2 failures in a row (was 8); any bot refusal starts the
   block (was: only if every player type said "bot"). "Confirm your age" is not a bot check.

## Beta troubleshooting tools

- **Red line under the song** (`ui/app.slint` `problem`, fed by `Engine::report_problem`, cleared
  after 3 minutes by the player's watch loop): why the last song was skipped or failed.
- **Troubleshooting log** (`core/debuglog.rs`): `%LOCALAPPDATA%\Nightstand\logs\nightstand-YYYY-MM-DD.log`
  (14 days, 5 MB a day). PC details at start, every song loaded, list choices, skips, failures, blocks,
  web-player fallbacks and every YouTube request (kind, player type, HTTP status, time, answer, count
  this hour). Never cookies or tokens. Bug reports attach it as `troubleshooting.txt`. The older
  `log.txt` is still written too.

## Seen in testing (2026-12-14)

- This PC's connection got the bot check on the very first song after start (4 requests in). The new
  code blocked for 2 minutes at once and played through the web player, with no skipping.
- A signed-out phone on the same Wi-Fi, with a brand-new visitor id, got the bot check on its first
  request too: YouTube has flagged the internet connection itself, not a device or a request count.
- The Edge version in `web_ua()` is anchored to Chrome 158 on 2026-12-14 (read from the phone's real
  Chrome) and counts one version per 30 days, so it never runs ahead of real releases.


## Root cause found (2026-12-14, 15:20)

- `--ytprobe BSTsnWoslP4` from the PC, and the phone on **mobile data** (a different connection):
  every signed-out player request (WEB_REMIX, TVHTML5, WEB, ANDROID_VR, IOS, VISIONOS) answers
  `LOGIN_REQUIRED "Sign in to confirm you're not a bot"`. Signed in, WEB_REMIX/TVHTML5/WEB answer OK,
  but WEB_REMIX's audio is ciphered (`signatureCipher`) and TVHTML5/WEB give no direct audio URLs.
- So the bot check is YouTube refusing **signed-out** audio requests, not a reaction to the app's
  request count. Fewer requests still help, but songs only play again through a signed-in path:
  - Windows: the signed-in YouTube Music web player fallback (`audio/web.rs`) already does this.
  - Android: nothing yet. Options: a signed-in WebView web player like Windows, or deciphering the
    signed-in WEB_REMIX formats (signature + `n` parameter from YouTube's player JS).

## Gotchas

- When YouTube refuses the audio, songs play through YouTube Music's own web player (`audio/web.rs`,
  WebView2, signed in); `on_failed` only runs when that fails too.
- Two `visitor_id` requests can go out at once at start (song load and prefetch race). Harmless.

## Open tasks / known issues

- Watch the logs from beta testers: do bot checks still come, and after how many requests an hour?
- Moods now fill in over days on a new install (300 lookups a day).
- The wild-to-calm scoring page (2026-12-06) waits for the owner's notes; not built into the apps.
