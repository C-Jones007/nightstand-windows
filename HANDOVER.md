# Handover: Nightstand Player for Windows

Last updated: 2026-12-15

Rust + Slint app. The Android app is in `C-Jones007/nightstand-player` (the folder above this one) and
has its own `HANDOVER.md`; most logic is kept the same in both (`ytmusic.rs` ↔ `YtMusic.kt`,
`engine.rs` ↔ `App.kt`, `player.rs` ↔ `PlaybackService.kt`, `debuglog.rs` ↔ `DebugLog.kt`).

## Current state

- 2026-12-15 14:00, branch `1.3.5-fix-crackle` (from `1.3.4-beta`, not merged): fix for choppy,
  popping sound in 1.3.4-beta. See "Crackle fix" below. Version numbers not changed (the owner builds).

- 2026-12-15: the `1.3.1` beta was merged into `master` as **1.3.4** (app and setup), on the owner's
  say-so, matching the phone app's 1.3.4. On every clash the beta's code was kept: it already held
  copies of master's releases (auto groups, moods, "not a bot" fix, 1.3.2's skip fix), and master's
  own block handling was replaced by the beta's tested block guard. The original repo owner builds
  and publishes the final versions (`tools\pack.ps1` still points at the owner's E:\ paths and test
  certificate, which aren't on this PC). The `1.3.1` branch is kept as it was.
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

## Signed-in downloads and playing (`core/fastdl.rs`, BETA, 2026-12-15)

Signed-out links are refused (bot check). When signed in, three ways, each reported in plain words:

1. **Fast** (`fastdl::stream`): InnerTube `player` on www.youtube.com, signed in (cookie +
   SAPISIDHASH, origin www.youtube.com), as TVHTML5 7.x, then 5.x ("downgraded"), then WEB_REMIX;
   the one that last gave links is tried first. `signatureTimestamp` from YouTube's player JS
   (`player_ias_tcl`, 8-digit; 5-digit for WEB_REMIX). Links are unscrambled by yt-dlp/ejs's solver
   (`assets/solver`, built in with `include_str!`, Unlicense + MIT/ISC) run in a blank WebView2
   page (`web::run_solver`, `Cmd::Solve`). `Engine::resolve_online` falls back to it, so it is
   used for **playing too**, before the web player. Test 2026-12-15 (Premium cookie): 7.x gave
   only SABR, 5.x gave itag 774/141; first unscramble 2.3 s, then 0.4 s; 9.9 MB in 6 s.
2. **Saved while playing** (`web::keep`/`finish_rec`): a web-player song the offline list wants
   (`OfflineStore::wants`) is kept from its sound; a jump or stop drops it; ≥ length − 6 s heard
   → WAV → `.m4a` with Windows' MediaTranscoder (AAC "High") → `add_recorded`.
3. **Background recording** (`web::record`, page 2 = `RECORDER`, opened only when used): plays a
   queued song in the muted page (ads play silently, not captured), only while no music plays.

Free accounts: every fast link gets HTTP 403 (tested on the phone emulator; Premium works on the
same player versions). Each way gets its turn after a refusal (`links()`), a "link" failure also
fetches the newest solver once, and the reason says "it does this for free accounts"; free
accounts then fall back to recording. `NS_PLAYER_ID=<8 chars>` makes the test use a given player.

Health: `fastdl::report`/`summary` (prefs key `dl_health`), shown in Settings › Offline music with
"Check downloads now" (`fastdl::check_now`). On an unscramble failure yt-dlp's newest solver is
fetched from `github.com/yt-dlp/ejs/releases/latest/download/`; on "ask"/"formats" failures the TV
version/UA is read from yt-dlp's `_base.py` (raw.githubusercontent.com). At most every 12 h,
public, no account or server of ours. Saving while playing tested 02:00 (`--keeptest`): 247 s kept,
5.8 MB; the page's player briefly holds YouTube Music's next song with its length while still
looking like ours, so `poll` keeps the length from the first time it is seen. Gotchas found in testing: YouTube Music's page goes on to its
own next song at the end, so `poll` also ends ours when the page's video changed, and `record`
ends when it has the song's first-seen length and the sound stops for 5 s (the 4:09 test song gave
247 s in 253 s, then a 5.8 MB .m4a). On an unscrambler error the blank page is reloaded and the
solve tried once more (Android once saw the page refuse to run scripts). Test switches: `--dltest [video]`, `--rectest [video]`, `--keeptest [video]` (makes the file, adds nothing)
(results in `%TEMP%\nightstand-dltest.txt`). Against YouTube's terms, like any downloader.

## Crackle fix (2026-12-15, branch `1.3.5-fix-crackle`)

What the owner heard on 1.3.4-beta: choppy sound with pops, "like a record player", on every song.

- **Cause 1, Opus links.** The fast way sorted links by bitrate only, so it mostly picked itag 774
  (Opus in webm, ~260 kbps) over itag 141 (AAC, 256 kbps). symphonia has no Opus decoder ("can't
  decode the song: unsupported codec"), so ~6 in 10 songs fell back to the hidden web player.
  `fastdl::stream_once` now puts audio/mp4 first (then bitrate). `NIGHTSTAND_OPUS_FIRST` brings back
  the old order for tests (forces the web-player path).
- **Cause 2, web-player gaps.** Measured with `--listen` on what was playing: a ~5 ms hole about every
  3 s. `Song::refill` put in 256 frames of silence whenever the page's sound was late (a hard stop
  and start = click). Now it keeps `LIVE_FADE` (240) frames back, fades out over them when the sound
  runs out, waits for `LIVE_REFILL_MS` (500 ms), and fades back in. The deck starts at 750 ms
  buffered (was 250). Test: `late_web_sound_does_not_click`.
- **Cause 3, lost pieces in the page.** Clicks sat on the page's piece joins: ScriptProcessor runs on
  the page's busy main thread and drops pieces. The page script now takes the sound with an
  AudioWorklet (sound thread; pieces queue in its port). YouTube Music's CSP refused the blob worklet,
  so `make_page` calls DevTools `Page.setBypassCSP` for the hidden player pages only. ScriptProcessor
  (8192 frames) stays as the backup; the log says which: "player N: sound taken by worklet".
- **Measured (Häxprocess, 90 s, owner's equalizer, volume 74):** web player before ≈ 1 click every
  2 s (10 holes + 5 splices in 30 s); after: 3 click moments, the same 3 as the AAC version (drum hits).
  AAC way: 0 gaps, 0 cut-off frames, clip guard idle. The equalizer is not the cause.
- **New tools:**
  - `--soundtap VIDEO [SECS] [VOLUME]`: plays one song with the speakers silent and saves exactly
    what they'd get to `%TEMP%\nightstand-tap.raw` (f32 stereo), with counts in
    `%TEMP%\nightstand-soundtap.txt`. `NIGHTSTAND_EQ` (settings JSON) and `NIGHTSTAND_EQ_OFF`
    compare equalizer settings.
  - `--listen [SECS]`: records what Windows plays (WASAPI loopback, any app) to
    `%TEMP%\nightstand-listen.raw`.
  - `python tools\soundcheck.py FILE.raw` scores a tap or listen file: looks for exact-silence gaps, sample jumps 30× the local median, and runs
    where the sound stands still (that last one also flags quiet bass, so compare with the AAC way).
  - In the app: every 10 s with a problem, the log gets "sound gaps …" (`log.txt`) and a `sound`
    line in the troubleshooting log (speakers waited, web player late, frames cut off).
- Not re-tested: background recording for free accounts (same page script, so it gets the worklet
  too). The installed app and a test copy share the web player folders: close the installed app
  before testing the web player.

## Gotchas

- When YouTube refuses the audio, songs play through YouTube Music's own web player (`audio/web.rs`,
  WebView2, signed in); `on_failed` only runs when that fails too.
- Two `visitor_id` requests can go out at once at start (song load and prefetch race). Harmless.

## Open tasks / known issues

- Crackle fix on `1.3.5-fix-crackle`: test in the next beta, including background recording with a
  free account; then merge.
- Free accounts can't use the fast way (403, probably needs a PO token); they record instead.
- Check whether accounts share one library on Windows (they did on the phone before 1.3.1).
- Watch the logs from beta testers: do bot checks still come, and after how many requests an hour?
- Moods now fill in over days on a new install (300 lookups a day).
- The wild-to-calm scoring page (2026-12-06) waits for the owner's notes; not built into the apps.
