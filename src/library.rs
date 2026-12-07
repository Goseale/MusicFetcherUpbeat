//! The local music library: duplicate lookup across the whole library folder,
//! saving downloads as MP3 and handing them to Featfix.

use std::fs;
use std::path::{Path, PathBuf};

use lofty::config::WriteOptions;
use lofty::picture::{Picture, PictureType};
use lofty::prelude::*;
use lofty::tag::Tag;

use crate::api::{Audio, Song};
use crate::audio::{command, ffmpeg_error};

const AUDIO_EXTENSIONS: &[&str] = &["mp3", "flac", "m4a", "mp4", "aac", "opus", "ogg", "wav", "wma", "webm"];
pub const STAGING_DIR: &str = ".musicfetcher";

/// Lowercase letters and digits only, so `Don't` and `Don’t` still match.
fn key(stem: &str) -> String {
    let canonical = featfix::canonical_stem(stem).unwrap_or_else(|| stem.to_string());
    canonical.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

pub fn song_key(song: &Song) -> String {
    key(&song.raw_stem())
}

pub struct Index {
    entries: Vec<(String, PathBuf)>,
}

impl Index {
    pub fn scan(root: &Path) -> Self {
        let mut entries = Vec::new();
        walk(root, &mut entries);
        Self { entries }
    }

    pub fn find(&self, song: &Song) -> Option<&Path> {
        let wanted = song_key(song);
        self.entries.iter().find(|(k, _)| *k == wanted).map(|(_, p)| p.as_path())
    }
}

fn walk(dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&path, out);
            continue;
        }
        let audio = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(e)));
        if let (true, Some(stem)) = (audio, path.file_stem().and_then(|s| s.to_str())) {
            out.push((key(stem), path));
        }
    }
}

fn is_mp3(audio: &Audio) -> bool {
    let b = &audio.bytes;
    audio.mime == "audio/mpeg" || b.starts_with(b"ID3") || (b.len() > 1 && b[0] == 0xFF && b[1] & 0xE0 == 0xE0 && b[1] & 0x06 != 0)
}

pub fn extension_for(mime: &str) -> &'static str {
    match mime {
        "audio/mpeg" => "mp3",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/ogg" | "audio/opus" => "opus",
        "audio/webm" => "webm",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/aac" => "aac",
        _ => "bin",
    }
}

fn convert_to_mp3(input: &Path, output: &Path) -> Result<(), String> {
    let run = |with_cover: bool| {
        let mut cmd = command(crate::ffmpeg::program());
        cmd.args(["-v", "error", "-nostdin", "-y", "-i"]).arg(input).args(["-map", "0:a:0"]);
        if with_cover {
            cmd.args(["-map", "0:v:0?", "-c:v", "copy", "-disposition:v:0", "attached_pic"]);
        }
        cmd.args(["-map_metadata", "0", "-c:a", "libmp3lame", "-b:a", "320k", "-id3v2_version", "3"])
            .arg(output)
            .output()
            .map_err(crate::ffmpeg::start_error)
    };
    let first = run(true)?;
    if first.status.success() {
        return Ok(());
    }
    let second = run(false)?;
    if second.status.success() {
        return Ok(());
    }
    Err(format!("MP3 conversion failed: {}", ffmpeg_error(&second.stderr)))
}

fn free_name(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.mp3"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem} ({n}).mp3"))).find(|p| !p.exists()).expect("unbounded")
}

/// Album, date, track and disc numbers, ISRC and cover. Title and artist are
/// left to Featfix, which keeps every frame it does not set.
fn write_details(path: &Path, song: &Song, cover: Option<Vec<u8>>) -> Result<(), String> {
    let mut file = lofty::read_from_path(path).map_err(|e| e.to_string())?;
    if file.primary_tag().is_none() {
        file.insert_tag(Tag::new(file.primary_tag_type()));
    }
    let tag = file.primary_tag_mut().ok_or("no tag")?;
    let mut set = |key: ItemKey, value: Option<String>| {
        if let Some(value) = value {
            tag.insert_text(key, value);
        }
    };
    set(ItemKey::AlbumTitle, song.album.clone());
    set(ItemKey::AlbumArtist, (!song.main_artist().is_empty()).then(|| song.main_artist().to_string()));
    set(ItemKey::RecordingDate, song.date.clone());
    set(ItemKey::TrackNumber, song.track_number.map(|n| n.to_string()));
    set(ItemKey::DiscNumber, song.disc_number.map(|n| n.to_string()));
    set(ItemKey::Isrc, song.isrc.clone());
    if let Some(mut picture) = cover.and_then(|bytes| Picture::from_reader(&mut bytes.as_slice()).ok()) {
        picture.set_pic_type(PictureType::CoverFront);
        tag.remove_picture_type(PictureType::CoverFront);
        tag.push_picture(picture);
    }
    tag.save_to_path(path, WriteOptions::default().use_id3v23(true)).map_err(|e| e.to_string())
}

/// Writes the download as an MP3 in `downloads`, adds the album details and
/// cover, and lets Featfix fix its name, title and artist. Returns the final path.
pub fn save(audio: Audio, song: &Song, cover: Option<Vec<u8>>, staging: &Path, downloads: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(staging).map_err(|e| format!("cannot create {} ({e})", staging.display()))?;
    fs::create_dir_all(downloads).map_err(|e| format!("cannot create {} ({e})", downloads.display()))?;
    let mp3 = staging.join(format!("save-{}.mp3", song.id));
    if is_mp3(&audio) {
        fs::write(&mp3, &audio.bytes).map_err(|e| format!("cannot write the song ({e})"))?;
    } else {
        let source = staging.join(format!("save-{}.{}", song.id, extension_for(&audio.mime)));
        fs::write(&source, &audio.bytes).map_err(|e| format!("cannot write the song ({e})"))?;
        let converted = convert_to_mp3(&source, &mp3);
        let _ = fs::remove_file(&source);
        converted?;
    }
    if let Err(e) = write_details(&mp3, song, cover) {
        let _ = fs::remove_file(&mp3);
        return Err(format!("cannot write the album tags ({e})"));
    }
    let target = free_name(downloads, &featfix::naming::sanitize_file_name(&song.raw_stem()));
    fs::rename(&mp3, &target).map_err(|e| {
        let _ = fs::remove_file(&mp3);
        format!("cannot move the song into {} ({e})", downloads.display())
    })?;
    featfix::fix_file(&target).map_err(|e| format!("saved as {}, but Featfix failed: {e}", target.display()))
}

/// What `reveal` opens, as the footer names it.
pub const FILE_MANAGER: &str = if cfg!(windows) { "Explorer" } else { "file manager" };

/// Opens Explorer with the file selected.
#[cfg(windows)]
pub fn reveal(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}

/// Asks the file manager to select the file (FileManager1 over D-Bus, which Nautilus, Dolphin and Thunar
/// answer), else opens its folder with xdg-open. Output is discarded so nothing lands on the TUI.
#[cfg(not(windows))]
pub fn reveal(path: &Path) {
    use std::process::{Command, Stdio};
    let quiet = |command: &mut Command| {
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    };
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let uri = file_uri(&path);
        let mut show = Command::new("dbus-send");
        show.args([
            "--session",
            "--print-reply",
            "--dest=org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
        ])
        .arg(format!("array:string:{uri}"))
        .arg("string:");
        quiet(&mut show);
        if show.status().is_ok_and(|s| s.success()) {
            return;
        }
        let folder = path.parent().unwrap_or(&path);
        let mut open = Command::new("xdg-open");
        open.arg(folder);
        quiet(&mut open);
        let _ = open.spawn().and_then(|mut child| child.wait());
    });
}

#[cfg(not(windows))]
fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}
