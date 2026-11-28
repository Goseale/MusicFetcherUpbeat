use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub struct Config {
    pub arl: String,
    pub library: PathBuf,
    /// Set only when `downloads` is in the file; otherwise `<library>\Download`.
    pub downloads_override: Option<PathBuf>,
}

impl Config {
    pub fn complete(&self) -> bool {
        !self.arl.is_empty() && !self.library.as_os_str().is_empty()
    }

    pub fn downloads(&self) -> PathBuf {
        self.downloads_override.clone().unwrap_or_else(|| self.library.join("Download"))
    }
}

fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("MusicFetcherUpbeat")
}

pub fn path() -> PathBuf {
    dir().join("config.ini")
}

/// Player volume used on first run, kept low so a new install never blasts.
const DEFAULT_VOLUME: f32 = 0.3;

/// The last volume, kept in its own file so saving it never rewrites the
/// settings that hold the ARL.
pub fn load_volume() -> f32 {
    fs::read_to_string(dir().join("volume.txt"))
        .ok()
        .and_then(|text| text.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(DEFAULT_VOLUME, |v| v.clamp(0.0, 1.0))
}

pub fn save_volume(volume: f32) {
    let _ = fs::create_dir_all(dir());
    let _ = fs::write(dir().join("volume.txt"), format!("{volume:.2}"));
}

/// The versionCode of the update the user chose to skip, 0 when none.
pub fn load_skipped_update() -> u64 {
    fs::read_to_string(dir().join("skipped_update.txt")).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0)
}

pub fn save_skipped_update(version_code: u64) {
    let _ = fs::create_dir_all(dir());
    let _ = fs::write(dir().join("skipped_update.txt"), version_code.to_string());
}

/// Reads `%APPDATA%\MusicFetcherUpbeat\config.ini` (`key = value` lines).
/// Missing keys stay empty; the setup screen fills them in.
pub fn load() -> Config {
    parse(&fs::read_to_string(path()).unwrap_or_default())
}

fn parse(text: &str) -> Config {
    let mut config = Config::default();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim().trim_matches('"').to_string();
        match key.trim().to_ascii_lowercase().as_str() {
            "arl" => config.arl = value,
            "library" => config.library = value.into(),
            "downloads" if !value.is_empty() => config.downloads_override = Some(value.into()),
            _ => {}
        }
    }
    config
}

pub fn save(config: &Config) -> Result<(), String> {
    fs::create_dir_all(dir()).map_err(|e| format!("cannot create {} ({e})", dir().display()))?;
    let mut text = format!("arl = {}\nlibrary = {}\n", config.arl, config.library.display());
    if let Some(downloads) = &config.downloads_override {
        text.push_str(&format!("downloads = {}\n", downloads.display()));
    }
    fs::write(path(), text).map_err(|e| format!("cannot write {} ({e})", path().display()))
}

/// A starting point for the library field on first run.
pub fn suggested_library() -> Option<PathBuf> {
    let music = Path::new(&std::env::var_os("USERPROFILE")?).join("Music");
    music.is_dir().then_some(music)
}

