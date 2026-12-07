//! Finds ffmpeg and, when it is missing, downloads a private copy into
//! `%LOCALAPPDATA%\MusicFetcherUpbeat\ffmpeg.exe`. No admin rights, no PATH
//! change; deleting that folder uninstalls it.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::audio::command;

const ZIP_URL: &str = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
const MAX_ZIP: u64 = 512 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The copy this app downloaded.
    Private,
    /// On PATH or beside the exe, where Windows finds it on its own.
    System,
}

/// Whether this build can download its own ffmpeg. On Linux the package
/// manager's ffmpeg is used instead.
pub const CAN_INSTALL: bool = cfg!(windows);

fn dir() -> PathBuf {
    #[cfg(windows)]
    let base = crate::config::env_dir("LOCALAPPDATA");
    #[cfg(not(windows))]
    let base = crate::config::env_dir("XDG_DATA_HOME")
        .or_else(|| crate::config::env_dir("HOME").map(|home| home.join(".local").join("share")));
    base.unwrap_or_else(std::env::temp_dir).join("MusicFetcherUpbeat")
}

pub fn private_path() -> PathBuf {
    dir().join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" })
}

/// The program every ffmpeg call runs: the private copy when there is one.
pub fn program() -> OsString {
    let private = private_path();
    if private.is_file() { private.into_os_string() } else { "ffmpeg".into() }
}

/// Error text for a failed ffmpeg start; a missing program points to F2.
pub fn start_error(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::NotFound {
        if CAN_INSTALL {
            "ffmpeg is not installed. Press F2 in search to install it.".into()
        } else {
            "ffmpeg is not installed. Install it with your package manager.".into()
        }
    } else {
        format!("cannot run ffmpeg ({error})")
    }
}

fn runs(program: impl AsRef<std::ffi::OsStr>) -> bool {
    command(program).arg("-version").output().is_ok_and(|o| o.status.success())
}

pub fn find() -> Option<Source> {
    if private_path().is_file() && runs(private_path()) {
        Some(Source::Private)
    } else if runs("ffmpeg") {
        Some(Source::System)
    } else {
        None
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent(concat!("MusicFetcherUpbeat/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn describe(error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(code, _) => format!("the ffmpeg site answered HTTP {code}"),
        ureq::Error::Transport(transport) => format!("network error: {}", transport.kind()),
    }
}

/// Downloads the gyan.dev essentials build, checks it against its published
/// SHA-256, extracts only `ffmpeg.exe` with Windows' own tar and moves it into
/// place once it runs.
pub fn install(progress: impl Fn(u64, Option<u64>)) -> Result<PathBuf, String> {
    if !CAN_INSTALL {
        let _ = progress;
        return Err("install ffmpeg with your package manager, then restart".into());
    }
    let partial = dir().join("ffmpeg-partial");
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial).map_err(|e| format!("cannot create {} ({e})", partial.display()))?;
    let result = download_and_extract(&partial, progress);
    let _ = fs::remove_dir_all(&partial);
    result
}

fn download_and_extract(partial: &std::path::Path, progress: impl Fn(u64, Option<u64>)) -> Result<PathBuf, String> {
    let agent = agent();
    let expected = agent
        .get(&format!("{ZIP_URL}.sha256"))
        .call()
        .map_err(describe)?
        .into_string()
        .map_err(|e| format!("unreadable checksum ({e})"))?;
    let expected = expected.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("the ffmpeg site sent no usable checksum".into());
    }

    let response = agent.get(ZIP_URL).call().map_err(describe)?;
    let total = response.header("content-length").and_then(|v| v.parse::<u64>().ok());
    let zip = partial.join("ffmpeg.zip");
    let mut file = fs::File::create(&zip).map_err(|e| format!("cannot write {} ({e})", zip.display()))?;
    let mut reader = response.into_reader().take(MAX_ZIP);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let read = reader.read(&mut buffer).map_err(|e| format!("the ffmpeg download was interrupted ({e})"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read]).map_err(|e| format!("cannot write the ffmpeg download ({e})"))?;
        done += read as u64;
        progress(done, total);
    }
    file.sync_all().map_err(|e| format!("cannot write the ffmpeg download ({e})"))?;
    drop(file);
    let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if hash != expected {
        return Err("the ffmpeg download is corrupt or changed meanwhile; try again".into());
    }

    // Git's GNU tar may be first on PATH and cannot read zips, so use System32's bsdtar.
    let windows = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let tar = windows.join("System32").join("tar.exe");
    let output = command(&tar)
        .arg("-xf")
        .arg(&zip)
        .arg("-C")
        .arg(partial)
        .args(["--strip-components", "2", "*/bin/ffmpeg.exe"])
        .output()
        .map_err(|e| format!("cannot run {} ({e})", tar.display()))?;
    let extracted = partial.join("ffmpeg.exe");
    if !output.status.success() || !extracted.is_file() {
        return Err(format!("cannot extract ffmpeg.exe: {}", crate::audio::ffmpeg_error(&output.stderr)));
    }
    if !runs(&extracted) {
        return Err("the downloaded ffmpeg.exe does not run".into());
    }
    let target = private_path();
    let _ = fs::remove_file(&target);
    fs::rename(&extracted, &target).map_err(|e| format!("cannot move ffmpeg.exe into {} ({e})", dir().display()))?;
    Ok(target)
}
