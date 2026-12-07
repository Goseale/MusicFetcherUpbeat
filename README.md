# Music Fetcher Upbeat

A terminal app for Windows and Linux that searches Deezer, plays a song with synced lyrics, and saves it as a tagged MP3
named the way Featfix names files (`Artist - Title (Feat. Other)`). It signs in to Deezer with your
own account and needs no server.

Before saving, it looks through your whole library folder. If the song is already there, it opens Explorer (or your
Linux file manager) on that file instead of downloading it again. Songs you already have also play straight from disk.

## Requirements

- Windows 10 or 11, ideally in Windows Terminal, or Linux with ALSA (PipeWire's ALSA plugin works).
- [ffmpeg](https://ffmpeg.org/download.html) on your `PATH`. It decodes audio for playback and converts saves.
  On Windows the app offers to download a private copy if it is missing; on Linux install it with your
  package manager.
- A Deezer account and its ARL cookie. A free account works, but Deezer only serves it 128 kbps audio; premium
  accounts save at 320 kbps.

## Getting your ARL

1. Sign in at [deezer.com](https://www.deezer.com) in your browser.
2. Press F12 to open the developer tools.
3. Chrome or Edge: go to Application → Cookies → `https://www.deezer.com`. Firefox: go to Storage → Cookies.
4. Copy the value of the cookie named `arl` (a long string of letters and digits).

The ARL works like a password for your Deezer account. Don't share it. If you sign out of Deezer in the browser,
the ARL may stop working and you will need to copy a new one.

## First run

The app opens a settings screen. Paste the ARL, then click the library box (or press Enter on it) to choose your
music folder in the folder picker (zenity or kdialog on Linux; you can also type the path). Save checks the ARL with Deezer before storing anything. Press F2 on
the search screen to open settings again.

New songs are saved to a `Download` folder inside the library.

## Keys

- Search: type, Enter to search, ↑↓ and Enter (or 1-5) to play, F2 settings, Ctrl+C quit.
- Player: Space play/pause, D download, O show the saved file, ↑↓ volume, ←→ seek 5 s, Esc back.

## Settings file

`%APPDATA%\MusicFetcherUpbeat\config.ini` on Windows, `~/.config/MusicFetcherUpbeat/config.ini` on Linux:

```ini
arl = <your ARL>
library = D:\Music
; optional, defaults to <library>\Download
downloads = D:\Music\New
```

The last volume is kept in `volume.txt` in the same folder.

## Building

It needs the Featfix sources next to this folder (`../Featfix`), then:

```sh
cargo build --release
```

On Linux the build also needs the ALSA development files (`libasound2-dev` or `alsa-lib`) and `pkg-config`.
