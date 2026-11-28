# Music Fetcher Upbeat

Standalone Windows TUI (ratatui + crossterm) that searches Deezer, previews a song with synced lyrics and saves it
as a Featfix-named MP3, using the user's own Deezer ARL. It talks to no private server.

- `src/api.rs`: Deezer.
  - Search: public `api.deezer.com/search` (25 hits, same title/artist/rating deduplicated, top 5 shown).
  - Opening a song: `/track/<id>` adds the ISRC (lyrics), all contributors (Featfix feat. naming) and the
    album, date, track/disc number and `cover_xl` URL. Deezer files carry no tags, so `library::save` writes
    these (ID3v2.3, front cover) with lofty before `featfix::fix_file` sets title and artist.
  - Audio: `deezer.getUserData` with cookie `arl` gives `checkForm` (api token), `sid` cookie and
    `USER.OPTIONS.license_token`; `USER_ID` 0 means a bad ARL (errors start with `ARL_REJECTED`, which sends the
    app back to setup). Then `song.getData` → `TRACK_TOKEN` → POST `media.deezer.com/v1/get_url`. Deezer
    returns the first listed format the account may play: playback asks `MP3_128` first, saving `MP3_320` first
    (free accounts only get 128). If no format is served, `FALLBACK.SNG_ID` is tried once.
  - Decryption: Blowfish-CBC (IV 0..7, fresh per chunk) on every third 2048-byte chunk from the first; a short
    last chunk stays plain. Key = `md5hex(id)[i] ^ md5hex(id)[i+16] ^ "g4el58wc0zvf9na1"[i]`, using the id
    actually served.
  - Errors never include URLs, headers or bodies, so the ARL and track tokens never reach the screen.
- `src/lyrics.rs`: BiniLyrics TTML (word or line timed) first, then LRCLIB. TTML hosts `lrc.red` and
  `*.binimum.org` are accepted; search hits more than 15 s off the decoded duration are rejected.
- `src/audio.rs`: ffmpeg (on PATH) decodes every format to 48 kHz stereo f32; rodio 0.20 plays it through a custom
  source whose cursor is a shared atomic (position, seek and replay never depend on rodio's queue).
- `src/library.rs`: before saving, scans the whole library recursively for the song's Featfix canonical name; a
  match opens Explorer with that file selected instead of downloading. Non-MP3 downloads are converted to
  320 kbps MP3, then `featfix::fix_file` fixes tags and name. Temp files live in `<library>\.musicfetcher` (dot
  folders are skipped by the scan). Opening a song plays the local copy when there is one.
- Setup screen (`Screen::Setup`, `ui::setup_layout` shared by drawing and click handling): shown when `arl` or
  `library` is missing, after an ARL rejection, and on F2 from search. Masked ARL (Ctrl+R or the show label
  toggles), library box opens the folder picker on click or Enter, Save validates the ARL with getUserData first.
  Mouse capture is enabled only on this screen, so text selection works everywhere else.
- `src/picker.rs`: `IFileOpenDialog` + `FOS_PICKFOLDERS` via the `windows` crate, run on a worker thread (STA COM),
  owned by the console window; the TUI keeps drawing meanwhile.
- Settings: `%APPDATA%\MusicFetcherUpbeat\config.ini` (`arl`, `library`, optional `downloads`, default
  `<library>\Download`); the volume is written to `volume.txt` beside it on every change (first run: 30%).
  Never commit an ARL.
- `src/update.rs`: GosealeUpdater client. On launch it fetches the signed `stable` manifest for `windows-x64`
  (Ed25519 key `gu-2026-11` embedded), and a newer release opens a prompt with its notes: update now, not now
  (asks again next launch) or skip this version (`skipped_update.txt` in the settings folder). Updating downloads
  with no redirects, checks size + SHA-256, renames the running exe to `.old`, moves the new one in and `main`
  runs it in the same console. The versionCode is `major*10000 + minor*100 + patch` of the Cargo.toml version.
- Depends on `../Featfix` by path (its `src/lib.rs`), so both folders must sit side by side when building.

## Build (Overlord only)

```sh
# local (from D:\Folders\Github\Goseale\Rust): tar Featfix and MusicFetcherUpbeat without target/.git into a
# relative path (GNU tar treats "C:/..." as a remote host), copy to /root/BUILD_TASK and extract
source ~/.cargo/env && cd /root/BUILD_TASK/MusicFetcherUpbeat
XWIN_ACCEPT_LICENSE=1 XWIN_CACHE_DIR=/root/BUILD_TASK/_xwin-cache \
  cargo xwin build --release --target x86_64-pc-windows-msvc
# copy target/x86_64-pc-windows-msvc/release/music-fetcher-upbeat.exe back to target/release/
```

## Releases

Every change that reaches the user ships as an update. Bump `version` in `Cargo.toml` (versionCodes must only go
up), build on Overlord, then publish the exe there with `tools/publish.sh`. The key is in
`C:\Users\Goseale\.codex\CREDENTIALS.md`; pipe it over stdin, never put it on a command line or in a file:

```sh
ssh ... 'read -r GOSEALEUPDATER_API_KEY; export GOSEALEUPDATER_API_KEY; cd /root/BUILD_TASK/MusicFetcherUpbeat &&
  bash tools/publish.sh target/x86_64-pc-windows-msvc/release/music-fetcher-upbeat.exe notes.txt' <<< "$KEY"
```

Patch notes are shown in the app's update prompt: a few short lines, one change per line, written for the user
(what they will notice), no internals.

## Practical notes

- `cargo test` for the Linux host fails in `alsa-sys` (rodio's Linux backend). `/root/BUILD_TASK/_mfu-tests` is a
  harness crate whose `lib.rs` pulls `config.rs`, `api.rs` and `lyrics.rs` in with `#[path]`; run
  `cargo test --lib` there.
- The Blowfish test vector comes from Python `cryptography` (`hazmat.decrepit` Blowfish); Node 24's OpenSSL 3 has
  no `bf-cbc`.
- `roxmltree::Node::text()` on an element returns its first text child, so collecting text over
  `descendants()` doubled span-less TTML lines. Filter with `is_text()` first.
- `assets/app.ico` is the cropped icon tile with a rounded alpha mask, saved at 16-256 px.
- Windows Terminal draws `⏸` as a colour emoji tile; the pause state uses two half blocks (`▌▌`).
- A ratatui `List` highlight style is painted over every cell of the row, badge backgrounds included. The
  selected row's colour is set on its `ListItem` instead.
- The ratatui `Gauge` label keeps one style over both the filled and empty parts, so white time text vanished on
  the teal fill. `progress_bar` in `ui.rs` draws the bar per cell, with dark text over the filled part.
- crossterm on Windows reads input through the console API, so a paste arrives as key presses, not
  `Event::Paste`; the main loop drains all queued events before redrawing.
