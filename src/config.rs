use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub struct Config {
    pub arl: String,
    pub library: PathBuf,
    /// Set only when `downloads` is in the file; otherwise `<library>\Download`.
    pub downloads_override: Option<PathBuf>,
    /// Enter in the results saves the song to the library before playing it.
    pub download_on_enter: bool,
    /// The sound device's name; empty follows the system default.
    pub output_device: String,
}

impl Config {
    pub fn complete(&self) -> bool {
        !self.arl.is_empty() && !self.library.as_os_str().is_empty()
    }

    pub fn downloads(&self) -> PathBuf {
        self.downloads_override.clone().unwrap_or_else(|| self.library.join("Download"))
    }
}

/// A non-empty absolute path from an environment variable.
pub fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// `%APPDATA%\MusicFetcherUpbeat` on Windows, `$XDG_CONFIG_HOME/MusicFetcherUpbeat` elsewhere.
fn dir() -> PathBuf {
    #[cfg(windows)]
    let base = env_dir("APPDATA");
    #[cfg(not(windows))]
    let base = env_dir("XDG_CONFIG_HOME").or_else(|| env_dir("HOME").map(|home| home.join(".config")));
    base.unwrap_or_else(std::env::temp_dir).join("MusicFetcherUpbeat")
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

/// Reads `config.ini` from the settings folder (`key = value` lines).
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
            "library" => config.library = expand_home(&value),
            "downloads" if !value.is_empty() => config.downloads_override = Some(expand_home(&value)),
            "output_device" => config.output_device = value,
            "download_on_enter" => {
                config.download_on_enter = matches!(value.to_ascii_lowercase().as_str(), "true" | "on" | "yes" | "1")
            }
            _ => {}
        }
    }
    config
}

/// `~/Music` means the home folder's Music on Linux, where shells taught people to type it.
pub fn expand_home(value: &str) -> PathBuf {
    #[cfg(not(windows))]
    if let (Some(rest), Some(home)) = (value.strip_prefix("~/"), env_dir("HOME")) {
        return home.join(rest);
    }
    PathBuf::from(value)
}

fn serialize(config: &Config) -> String {
    let mut text = format!("arl = {}\nlibrary = {}\n", config.arl, config.library.display());
    if let Some(downloads) = &config.downloads_override {
        text.push_str(&format!("downloads = {}\n", downloads.display()));
    }
    text.push_str(&format!("download_on_enter = {}\n", config.download_on_enter));
    text.push_str(&format!("output_device = {}\n", config.output_device));
    text
}

pub fn save(config: &Config) -> Result<(), String> {
    fs::create_dir_all(dir()).map_err(|e| format!("cannot create {} ({e})", dir().display()))?;
    fs::write(path(), serialize(config)).map_err(|e| format!("cannot write {} ({e})", path().display()))
}

/// A starting point for the library field on first run.
pub fn suggested_library() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = env_dir("USERPROFILE")?;
    #[cfg(not(windows))]
    let home = env_dir("HOME")?;
    let music = Path::new(&home).join("Music");
    music.is_dir().then_some(music)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_on_enter_and_output_device_default_off_and_survive_a_save() {
        let old = parse("arl = abc\nlibrary = D:\\Music\n");
        assert!(!old.download_on_enter);
        assert!(old.output_device.is_empty());
        let device = "Headphones (Galaxy Buds2 Pro)".to_string();
        let read = parse(&serialize(&Config { download_on_enter: true, output_device: device.clone(), ..old }));
        assert!(read.download_on_enter);
        assert_eq!(read.output_device, device);
        assert_eq!((read.arl.as_str(), read.library), ("abc", PathBuf::from("D:\\Music")));
        assert!(parse("download_on_enter = On").download_on_enter);
    }
}

