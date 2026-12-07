use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const LINK: &str = "https://updates.goseale.xyz/musicfetcher-upbeat-23c9ttaeg2v4pj";
const PROJECT: &str = "musicfetcher-upbeat";
const CHANNEL: &str = "stable";
const PLATFORM: &str = if cfg!(windows) { "windows-x64" } else { "linux-x64" };
/// GosealeUpdater manifest signing keys (kid, raw Ed25519 public key in Base64).
const KEYS: [(&str, &str); 1] = [("gu-2026-11", "psqnITg8++CQAywAVOgmXIvuOdZ3fExSw2d2EqxWgws=")];
const MAX_SIZE: u64 = 256 * 1024 * 1024;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `major*10000 + minor*100 + patch`, the versionCode published with each release.
pub fn version_code() -> u64 {
    let mut parts = VERSION.split(['.', '-', '+']).map(|p| p.parse::<u64>().unwrap_or(0));
    let mut next = || parts.next().unwrap_or(0);
    let (major, minor, patch) = (next(), next(), next());
    major * 10000 + minor * 100 + patch
}

#[derive(Clone)]
pub struct Update {
    pub version_code: u64,
    pub version_name: String,
    pub notes: String,
    url: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct Envelope {
    kid: String,
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u64,
    project: String,
    channel: String,
    release: Option<Release>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    version_code: u64,
    version_name: String,
    #[serde(default)]
    notes: String,
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
    platform: String,
    size: u64,
    sha256: String,
    url: String,
}

/// No redirects: every file must come straight from the update host.
fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .user_agent(concat!("MusicFetcherUpbeat/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn get(url: &str) -> Result<ureq::Response, String> {
    let response = agent().get(url).call().map_err(|_| "cannot reach the update server".to_string())?;
    if response.status() != 200 {
        return Err(format!("the update server answered {}", response.status()));
    }
    Ok(response)
}

/// Returns the newer release for this platform, if the signed manifest has one.
pub fn check() -> Result<Option<Update>, String> {
    let current = version_code();
    let url = format!("{LINK}/{CHANNEL}/latest.json?platform={PLATFORM}&current={current}");
    let envelope: Envelope = get(&url)?.into_json().map_err(|_| "unreadable update manifest".to_string())?;
    let payload = verified_payload(&envelope)?;
    let manifest: Manifest = serde_json::from_slice(&payload).map_err(|_| "unreadable update manifest".to_string())?;
    if manifest.schema != 1 || manifest.project != PROJECT || manifest.channel != CHANNEL {
        return Err("unexpected update manifest".into());
    }
    let Some(release) = manifest.release.filter(|r| r.version_code > current) else { return Ok(None) };
    let artifact = release
        .artifacts
        .into_iter()
        .find(|a| a.platform == PLATFORM)
        .ok_or_else(|| format!("the update has no {PLATFORM} build"))?;
    let hex = artifact.sha256.len() == 64 && artifact.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let prefix = format!("{LINK}/a/{}/", artifact.sha256);
    if !hex || artifact.size == 0 || artifact.size > MAX_SIZE || !artifact.url.starts_with(&prefix) {
        return Err("the update manifest lists an invalid file".into());
    }
    Ok(Some(Update {
        version_code: release.version_code,
        version_name: release.version_name,
        notes: release.notes,
        url: artifact.url,
        size: artifact.size,
        sha256: artifact.sha256,
    }))
}

fn verified_payload(envelope: &Envelope) -> Result<Vec<u8>, String> {
    let bad = || "the update manifest signature is invalid".to_string();
    let key = KEYS.iter().find(|(kid, _)| *kid == envelope.kid).ok_or_else(bad)?.1;
    let key: [u8; 32] = base64(key).and_then(|k| k.try_into().ok()).ok_or_else(bad)?;
    let key = VerifyingKey::from_bytes(&key).map_err(|_| bad())?;
    let signature = base64(&envelope.signature).ok_or_else(bad)?;
    let signature = Signature::from_slice(&signature).map_err(|_| bad())?;
    let payload = base64(&envelope.payload).ok_or_else(bad)?;
    key.verify(&payload, &signature).map_err(|_| bad())?;
    Ok(payload)
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in text.trim_end_matches('=').bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    exe.with_file_name(name)
}

/// Removes what an earlier update left beside the exe. The old exe stays in
/// use while it waits for the new one, so it goes on the next launch.
pub fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = fs::remove_file(sibling(&exe, ".old"));
        let _ = fs::remove_file(sibling(&exe, ".new"));
    }
}

/// Downloads and verifies the update, then swaps it in for the running exe
/// (Windows lets a running exe be renamed, not deleted; Linux allows both). Returns the exe path.
pub fn install(update: &Update, progress: impl Fn(u64, u64)) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this program's file ({e})"))?;
    let staged = sibling(&exe, ".new");
    if let Err(e) = download(update, &staged, progress) {
        let _ = fs::remove_file(&staged);
        return Err(e);
    }
    let old = sibling(&exe, ".old");
    let _ = fs::remove_file(&old);
    fs::rename(&exe, &old).map_err(|e| format!("cannot replace {} ({e})", exe.display()))?;
    if let Err(e) = fs::rename(&staged, &exe) {
        let _ = fs::rename(&old, &exe);
        return Err(format!("cannot replace {} ({e})", exe.display()));
    }
    Ok(exe)
}

fn download(update: &Update, to: &Path, progress: impl Fn(u64, u64)) -> Result<(), String> {
    let mut reader = get(&update.url)?.into_reader().take(update.size + 1);
    let mut file = fs::File::create(to).map_err(|e| format!("cannot write next to this program ({e})"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let read = reader.read(&mut buffer).map_err(|_| "the update download was interrupted".to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read]).map_err(|e| format!("cannot write the update ({e})"))?;
        done += read as u64;
        progress(done, update.size);
    }
    file.sync_all().map_err(|e| format!("cannot write the update ({e})"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(to, fs::Permissions::from_mode(0o755)).map_err(|e| format!("cannot write the update ({e})"))?;
    }
    let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if done != update.size || hash != update.sha256 {
        return Err("the downloaded update is corrupt".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decodes_padded_and_unpadded() {
        assert_eq!(base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64(KEYS[0].1).unwrap().len(), 32);
        assert!(base64("a$b").is_none());
    }
}
