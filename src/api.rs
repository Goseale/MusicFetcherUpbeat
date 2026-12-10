//! Deezer: public search and track details, then the logged-in web gateway
//! (with the user's ARL) for the track token, `media.deezer.com` for the
//! file URL, and Blowfish to undo the stripe encryption of the download.

use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use blowfish::Blowfish;
use blowfish::cipher::generic_array::GenericArray;
use blowfish::cipher::{BlockDecrypt, KeyInit};
use serde_json::{Value, json};

/// Error prefix for a rejected ARL; the app sends the user back to setup on it.
pub const ARL_REJECTED: &str = "Deezer rejected the ARL";

const GATEWAY: &str = "https://www.deezer.com/ajax/gw-light.php";
const BROWSER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36";
const SESSION_LIFETIME: Duration = Duration::from_secs(3600);
const STRIPE: usize = 2048;
const SECRET: &[u8; 16] = b"g4el58wc0zvf9na1";
const IV: [u8; 8] = [0, 1, 2, 3, 4, 5, 6, 7];

#[derive(Debug, Clone, Default)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub explicit: bool,
    /// Deezer's edited (clean) version of an explicit song: swears are muted.
    pub edited: bool,
    pub isrc: Option<String>,
    pub album: Option<String>,
    pub date: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub cover_url: Option<String>,
    /// Length in seconds as Deezer lists it.
    pub duration: Option<u32>,
    /// Deezer's popularity score from search.
    pub rank: u64,
}

impl Song {
    pub fn artist_line(&self) -> String {
        self.artists.join(", ")
    }

    pub fn main_artist(&self) -> &str {
        self.artists.first().map(String::as_str).unwrap_or("")
    }

    /// `Artist, Co-artist - Title`, the raw form Featfix turns canonical.
    pub fn raw_stem(&self) -> String {
        format!("{} - {}", self.artist_line(), self.title)
    }

    /// `(main artist, title with (Feat. ...))`, the way Featfix names the file.
    pub fn fixed(&self) -> (String, String) {
        match featfix::naming::resolve(&self.raw_stem(), None, None) {
            Some(song) => (song.artist, song.title),
            None => (self.artist_line(), self.title.clone()),
        }
    }
}

pub struct Audio {
    pub bytes: Vec<u8>,
    pub mime: String,
}

pub struct Account {
    pub name: String,
    pub high_quality: bool,
}

struct Media {
    url: String,
    format: String,
    encrypted: bool,
    /// The recording actually served, which keys the decryption.
    id: String,
}

struct Session {
    sid: Option<String>,
    api_token: String,
    license_token: String,
    started: Instant,
}

enum GwError {
    Expired,
    Other(String),
}

pub struct Client {
    agent: ureq::Agent,
    arl: String,
    session: Mutex<Option<Session>>,
}

/// Errors carry only the status or the transport kind, never the URL or the
/// headers, so neither the ARL nor a track token can end up on screen.
fn describe(error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(code, _) => format!("Deezer answered HTTP {code}"),
        ureq::Error::Transport(transport) => format!("network error: {}", transport.kind()),
    }
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn seconds(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0)
}

fn parse_search(body: &Value) -> Vec<Song> {
    let mut songs: Vec<Song> = Vec::new();
    for item in body.get("data").and_then(Value::as_array).into_iter().flatten() {
        let (Some(id), Some(title), Some(artist)) = (text(&item["id"]), text(&item["title"]), text(&item["artist"]["name"]))
        else {
            continue;
        };
        let explicit = item["explicit_lyrics"].as_bool().unwrap_or(false);
        // The same recording often appears on several albums; keep the first.
        let duplicate = songs.iter().any(|s| {
            s.explicit == explicit && s.title.eq_ignore_ascii_case(&title) && s.main_artist().eq_ignore_ascii_case(&artist)
        });
        if !duplicate {
            songs.push(Song {
                id,
                title,
                artists: vec![artist],
                explicit,
                edited: item["explicit_content_lyrics"].as_u64() == Some(3),
                isrc: text(&item["isrc"]),
                duration: seconds(&item["duration"]),
                rank: item["rank"].as_u64().unwrap_or(0),
                ..Song::default()
            });
        }
    }
    songs
}

/// Version words that Deezer's search may not index (it often keeps them in
/// `title_version`), so a query holding them can miss the very track it names.
const VERSION_PHRASES: &[&str] = &["radio edit", "sped up", "slowed down", "extended mix", "clean version", "explicit version"];

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

fn contains_run(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Splits "joyride (Radio edit) - kesha" into the query without its version
/// ("joyride - kesha") and the version words ([["radio", "edit"]]): bracketed
/// text, plus the bare phrases in `VERSION_PHRASES`.
fn split_versions(query: &str) -> (String, Vec<Vec<String>>) {
    let mut base = String::new();
    let mut versions = Vec::new();
    let mut inner = String::new();
    let mut depth = 0usize;
    for c in query.chars() {
        match c {
            '(' | '[' => {
                if depth == 0 {
                    inner.clear();
                    base.push(' ');
                } else {
                    inner.push(' ');
                }
                depth += 1;
            }
            ')' | ']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    versions.push(words(&inner));
                } else {
                    inner.push(' ');
                }
            }
            _ if depth > 0 => inner.push(c),
            _ => base.push(c),
        }
    }
    if depth > 0 {
        versions.push(words(&inner));
    }
    let mut tokens: Vec<&str> = base.split_whitespace().collect();
    for phrase in VERSION_PHRASES {
        let phrase: Vec<String> = words(phrase);
        let mut i = 0;
        while i + phrase.len() <= tokens.len() {
            let window: Vec<String> = tokens[i..i + phrase.len()].iter().map(|t| t.to_lowercase()).collect();
            if window == phrase {
                tokens.drain(i..i + phrase.len());
                versions.push(phrase.clone());
            } else {
                i += 1;
            }
        }
    }
    versions.retain(|v| !v.is_empty());
    (tokens.join(" "), versions)
}

/// Puts the songs that carry every version and every other query word (in
/// title or artist) first, most popular first; the rest keep Deezer's order.
fn rank_versions(songs: Vec<Song>, base: &str, versions: &[Vec<String>]) -> Vec<Song> {
    let base = words(base);
    let (mut hits, rest): (Vec<Song>, Vec<Song>) = songs.into_iter().partition(|song| {
        let title = words(&song.title);
        let named = words(&format!("{} {}", song.title, song.artist_line()));
        versions.iter().all(|v| contains_run(&title, v)) && base.iter().all(|w| named.contains(w))
    });
    hits.sort_by_key(|song| std::cmp::Reverse(song.rank));
    hits.extend(rest);
    hits
}

fn gw_failed(error: &Value) -> bool {
    match error {
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        _ => false,
    }
}

impl Client {
    pub fn new(arl: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(300))
            .user_agent(BROWSER_AGENT)
            .build();
        Self { agent, arl: arl.trim().to_string(), session: Mutex::new(None) }
    }

    fn public(&self, url: &str, query: &[(&str, &str)]) -> Result<Value, String> {
        let mut request = self.agent.get(url).timeout(Duration::from_secs(20));
        for (key, value) in query {
            request = request.query(key, value);
        }
        let body: Value = request.call().map_err(describe)?.into_json().map_err(|e| format!("unexpected Deezer response ({e})"))?;
        if let Some(error) = body.get("error").filter(|e| e.is_object()) {
            let message = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
            return Err(format!("Deezer: {message}"));
        }
        Ok(body)
    }

    pub fn search(&self, query: &str) -> Result<Vec<Song>, String> {
        const SEARCH: &str = "https://api.deezer.com/search";
        let mut body = self.public(SEARCH, &[("q", query), ("limit", "25")])?;
        let (base, versions) = split_versions(query);
        if versions.is_empty() || base.is_empty() {
            return Ok(parse_search(&body));
        }
        if let Ok(wider) = self.public(SEARCH, &[("q", &base), ("limit", "25")]) {
            let extra = wider.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
            match body.get_mut("data").and_then(Value::as_array_mut) {
                Some(data) => data.extend(extra),
                None => body = json!({ "data": extra }),
            }
        }
        Ok(rank_versions(parse_search(&body), &base, &versions))
    }

    /// Adds what the search results leave out: the ISRC (used by the lyric
    /// lookup), every credited artist, and the album details for the tags.
    pub fn details(&self, song: &mut Song) -> Result<(), String> {
        let body = self.public(&format!("https://api.deezer.com/track/{}", song.id), &[])?;
        let album = &body["album"];
        song.isrc = text(&body["isrc"]).or(song.isrc.take());
        song.album = text(&album["title"]);
        song.date = text(&body["release_date"]).or_else(|| text(&album["release_date"])).filter(|d| !d.starts_with("0000"));
        song.track_number = body["track_position"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
        song.disc_number = body["disk_number"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0);
        song.cover_url = text(&album["cover_xl"]).or_else(|| text(&album["cover_big"]));
        song.duration = seconds(&body["duration"]).or(song.duration);
        let mut artists: Vec<String> = Vec::new();
        for name in body["contributors"].as_array().into_iter().flatten().filter_map(|c| text(&c["name"])) {
            if !artists.iter().any(|a| a.eq_ignore_ascii_case(&name)) {
                artists.push(name);
            }
        }
        if let Some(main) = artists.iter().position(|a| a.eq_ignore_ascii_case(song.main_artist())) {
            let name = artists.remove(main);
            artists.insert(0, name);
            song.artists = artists;
        }
        Ok(())
    }

    /// The album cover as JPEG bytes, or `None` when there is none to fetch.
    pub fn cover(&self, song: &Song) -> Option<Vec<u8>> {
        let response = self.agent.get(song.cover_url.as_deref()?).timeout(Duration::from_secs(20)).call().ok()?;
        let mut bytes = Vec::new();
        response.into_reader().take(10 << 20).read_to_end(&mut bytes).ok()?;
        (!bytes.is_empty()).then_some(bytes)
    }

    fn cookie(&self, sid: Option<&str>) -> String {
        match sid {
            Some(sid) => format!("arl={}; sid={sid}", self.arl),
            None => format!("arl={}", self.arl),
        }
    }

    fn login(&self) -> Result<(Session, Account), String> {
        if self.arl.is_empty() {
            return Err(format!("{ARL_REJECTED}: no ARL is set."));
        }
        let response = self
            .agent
            .post(GATEWAY)
            .query("method", "deezer.getUserData")
            .query("input", "3")
            .query("api_version", "1.0")
            .query("api_token", "")
            .set("Cookie", &self.cookie(None))
            .timeout(Duration::from_secs(20))
            .send_json(json!({}))
            .map_err(describe)?;
        let sid = response
            .all("set-cookie")
            .into_iter()
            .find_map(|c| c.strip_prefix("sid=").map(|rest| rest.split(';').next().unwrap_or("").to_string()));
        let body: Value = response.into_json().map_err(|e| format!("unexpected Deezer login response ({e})"))?;
        let results = &body["results"];
        let user = &results["USER"];
        let user_id = text(&user["USER_ID"]).unwrap_or_default();
        if user_id.is_empty() || user_id == "0" {
            return Err(format!("{ARL_REJECTED}. It may have expired; copy a fresh one from your browser."));
        }
        let options = &user["OPTIONS"];
        let (Some(api_token), Some(license_token)) = (text(&results["checkForm"]), text(&options["license_token"])) else {
            return Err("Deezer signed in but sent no streaming licence for this account.".into());
        };
        let flag = |key: &str| options[key].as_bool().unwrap_or(false);
        let account = Account {
            name: text(&user["BLOG_NAME"]).unwrap_or_else(|| "your account".into()),
            high_quality: flag("web_hq") || flag("mobile_hq"),
        };
        Ok((Session { sid, api_token, license_token, started: Instant::now() }, account))
    }

    /// Signs in with the ARL and reports the account, for the setup screen.
    pub fn check(&self) -> Result<Account, String> {
        let (session, account) = self.login()?;
        *self.session.lock().unwrap() = Some(session);
        Ok(account)
    }

    fn gw(&self, session: &Session, method: &str, args: Value) -> Result<Value, GwError> {
        let body: Value = self
            .agent
            .post(GATEWAY)
            .query("method", method)
            .query("input", "3")
            .query("api_version", "1.0")
            .query("api_token", &session.api_token)
            .set("Cookie", &self.cookie(session.sid.as_deref()))
            .timeout(Duration::from_secs(20))
            .send_json(args)
            .map_err(|e| GwError::Other(describe(e)))?
            .into_json()
            .map_err(|e| GwError::Other(format!("unexpected Deezer response ({e})")))?;
        let error = &body["error"];
        if gw_failed(error) {
            let message = error.to_string();
            if message.contains("VALID_TOKEN_REQUIRED") || message.contains("invalid api token") {
                return Err(GwError::Expired);
            }
            return Err(GwError::Other(format!("Deezer refused {method}: {message}")));
        }
        Ok(body["results"].clone())
    }

    /// Runs a gateway call on the cached session, signing in again once if
    /// the session is missing, old or rejected.
    fn with_session<T>(&self, call: impl Fn(&Session) -> Result<T, GwError>) -> Result<T, String> {
        let mut guard = self.session.lock().unwrap();
        for attempt in 0..2 {
            if guard.as_ref().is_none_or(|s| s.started.elapsed() > SESSION_LIFETIME) || attempt == 1 {
                *guard = Some(self.login()?.0);
            }
            match call(guard.as_ref().unwrap()) {
                Ok(value) => return Ok(value),
                Err(GwError::Expired) if attempt == 0 => continue,
                Err(GwError::Expired) => return Err("Deezer keeps rejecting the session token.".into()),
                Err(GwError::Other(message)) => return Err(message),
            }
        }
        unreachable!()
    }

    /// The file to download, trying Deezer's replacement recording when the
    /// requested one is not served.
    fn media(&self, id: &str, formats: &[&str]) -> Result<Media, String> {
        let (track, license) = self.with_session(|session| {
            Ok((self.gw(session, "song.getData", json!({ "SNG_ID": id }))?, session.license_token.clone()))
        })?;
        match self.media_for(id, &track, &license, formats) {
            Err(e) => match text(&track["FALLBACK"]["SNG_ID"]).filter(|f| f != id) {
                Some(fallback) => {
                    let track = self.with_session(|session| self.gw(session, "song.getData", json!({ "SNG_ID": fallback })))?;
                    self.media_for(&fallback, &track, &license, formats).map_err(|_| e)
                }
                None => Err(e),
            },
            found => found,
        }
    }

    fn media_for(&self, id: &str, track: &Value, license: &str, formats: &[&str]) -> Result<Media, String> {
        let token = text(&track["TRACK_TOKEN"]).ok_or("Deezer sent no track token for this song")?;
        let formats: Vec<Value> = formats.iter().map(|f| json!({ "cipher": "BF_CBC_STRIPE", "format": f })).collect();
        let body: Value = self
            .agent
            .post("https://media.deezer.com/v1/get_url")
            .timeout(Duration::from_secs(20))
            .send_json(json!({
                "license_token": license,
                "media": [{ "type": "FULL", "formats": formats }],
                "track_tokens": [token],
            }))
            .map_err(describe)?
            .into_json()
            .map_err(|e| format!("unexpected Deezer media response ({e})"))?;
        let entry = &body["data"][0];
        if let Some(media) = entry["media"].as_array().and_then(|m| m.first()) {
            let url = media["sources"].as_array().into_iter().flatten().find_map(|s| text(&s["url"]));
            if let Some(url) = url {
                let format = text(&media["format"]).unwrap_or_default();
                let encrypted = text(&media["cipher"]["type"]).is_some_and(|c| c == "BF_CBC_STRIPE");
                return Ok(Media { url, format, encrypted, id: id.to_string() });
            }
        }
        let code = entry["errors"][0]["code"].as_i64();
        Err(match code {
            Some(2002) => "Deezer does not offer this song in your country.".into(),
            Some(2001) => "Deezer says this song is not available for your account.".into(),
            Some(code) => format!("Deezer would not serve this song (error {code})."),
            None => "Deezer would not serve this song in any format your account can play.".into(),
        })
    }

    /// Downloads a recording. `stream = true` asks for the smallest format
    /// first (fast playback); `false` asks for the best the account allows.
    pub fn audio(&self, id: &str, stream: bool, mut progress: impl FnMut(u64, Option<u64>)) -> Result<Audio, String> {
        let formats: &[&str] = if stream { &["MP3_128", "MP3_320"] } else { &["MP3_320", "MP3_128"] };
        let media = self.media(id, formats)?;
        let response = self.agent.get(&media.url).call().map_err(describe)?;
        let total = response.header("content-length").and_then(|v| v.parse::<u64>().ok());
        let mut reader = response.into_reader();
        let mut bytes = Vec::with_capacity(total.unwrap_or(8 << 20) as usize);
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let read = reader.read(&mut chunk).map_err(|e| format!("download interrupted ({e})"))?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read]);
            progress(bytes.len() as u64, total);
        }
        if bytes.is_empty() {
            return Err("Deezer sent an empty file".into());
        }
        if media.encrypted {
            decrypt_stripes(&mut bytes, &media.id);
        }
        let mime = if media.format.starts_with("FLAC") { "audio/flac" } else { "audio/mpeg" };
        Ok(Audio { bytes, mime: mime.into() })
    }
}

fn blowfish_key(id: &str) -> [u8; 16] {
    let hash = format!("{:x}", md5::compute(id.as_bytes()));
    let hash = hash.as_bytes();
    std::array::from_fn(|i| hash[i] ^ hash[i + 16] ^ SECRET[i])
}

/// Every third 2048-byte chunk, starting with the first, is Blowfish-CBC
/// encrypted with a fresh IV; the rest, and a short final chunk, are plain.
fn decrypt_stripes(data: &mut [u8], id: &str) {
    let cipher: Blowfish = Blowfish::new_from_slice(&blowfish_key(id)).expect("16-byte key");
    for chunk in data.chunks_exact_mut(STRIPE).step_by(3) {
        let mut previous = IV;
        for block in chunk.chunks_exact_mut(8) {
            let encrypted: [u8; 8] = block.try_into().unwrap();
            cipher.decrypt_block(GenericArray::from_mut_slice(block));
            for (byte, mask) in block.iter_mut().zip(previous) {
                *byte ^= mask;
            }
            previous = encrypted;
        }
    }
}

#[cfg(test)]
mod tests {
    use blowfish::cipher::{BlockEncrypt, KeyInit};

    use super::*;

    #[test]
    fn header_uses_featfix_form() {
        let song = Song {
            id: "x".into(),
            title: "WITH ME".into(),
            artists: vec!["SEGA SOUND TEAM".into(), "Jun Senoue".into(), "Emma".into(), "Tinna".into()],
            ..Song::default()
        };
        assert_eq!(song.fixed(), ("SEGA SOUND TEAM".into(), "WITH ME (Feat. Jun Senoue, Emma & Tinna)".into()));
    }

    #[test]
    fn search_keeps_duration_and_drops_duplicates() {
        let body = json!({ "data": [
            { "id": 916424, "title": "Without Me", "duration": 290, "isrc": "USIR10211038", "explicit_lyrics": true, "artist": { "name": "Eminem" } },
            { "id": 1, "title": "without me", "duration": 291, "explicit_lyrics": true, "artist": { "name": "EMINEM" } },
            { "id": 2, "title": "Without Me", "duration": 0, "explicit_lyrics": false, "explicit_content_lyrics": 3, "artist": { "name": "Eminem" } },
        ]});
        let songs = parse_search(&body);
        assert_eq!(songs.len(), 2);
        assert_eq!((songs[0].id.as_str(), songs[0].duration, songs[0].isrc.as_deref()), ("916424", Some(290), Some("USIR10211038")));
        assert_eq!(songs[1].duration, None);
        assert!(!songs[0].edited && songs[1].edited);
    }

    #[test]
    fn version_queries_find_the_unindexed_edit() {
        let (base, versions) = split_versions("joyride (Radio edit) - kesha");
        assert_eq!((base.as_str(), versions.clone()), ("joyride - kesha", vec![vec!["radio".to_string(), "edit".to_string()]]));
        assert_eq!(split_versions("Joyride radio edit Kesha").0, "Joyride Kesha");
        assert_eq!(split_versions("Without Me"), ("Without Me".to_string(), vec![]));
        let body = json!({ "data": [
            { "id": 1, "title": "Levels (Radio Edit)", "rank": 900000, "artist": { "name": "Avicii" } },
            { "id": 2, "title": "JOYRIDE.", "rank": 541795, "artist": { "name": "Kesha" } },
            { "id": 3, "title": "Joyride (Radio Edit)", "rank": 100000, "artist": { "name": "Ballroom Boxer" } },
            { "id": 4, "title": "JOYRIDE. (Radio Edit)", "rank": 115103, "artist": { "name": "Kesha" } },
        ]});
        let order: Vec<String> = rank_versions(parse_search(&body), &base, &versions).into_iter().map(|s| s.id).collect();
        assert_eq!(order, ["4", "1", "2", "3"]);
        let (base, versions) = split_versions("JOYRIDE. (Radio Edit)");
        let order: Vec<String> = rank_versions(parse_search(&body), &base, &versions).into_iter().map(|s| s.id).collect();
        assert_eq!(order, ["4", "3", "1", "2"]);
    }

    /// The key and ciphertext ends come from Python's `cryptography`
    /// Blowfish, not from this crate, so a wrong key, byte order or chaining
    /// shows up here.
    #[test]
    fn decrypts_deezer_stripes() {
        assert_eq!(&blowfish_key("3135556"), b"llfk9f,7e%u`<d49");
        let plain: Vec<u8> = (0..STRIPE * 4 + 100).map(|i| (i % 256) as u8).collect();
        let cipher: Blowfish = Blowfish::new_from_slice(&blowfish_key("3135556")).unwrap();
        let mut data = plain.clone();
        for chunk in data.chunks_exact_mut(STRIPE).step_by(3) {
            let mut previous = IV;
            for block in chunk.chunks_exact_mut(8) {
                for (byte, mask) in block.iter_mut().zip(previous) {
                    *byte ^= mask;
                }
                cipher.encrypt_block(GenericArray::from_mut_slice(block));
                previous = block.try_into().unwrap();
            }
        }
        assert_eq!(data[..8], [0x36, 0x7d, 0x4c, 0xd3, 0x24, 0xec, 0x3a, 0xa1]);
        assert_eq!(data[STRIPE - 8..STRIPE], [0x39, 0x36, 0xb8, 0x6c, 0x1c, 0x9c, 0x3b, 0xbc]);
        assert_eq!(data[STRIPE..STRIPE * 3], plain[STRIPE..STRIPE * 3]);
        decrypt_stripes(&mut data, "3135556");
        assert_eq!(data, plain);
    }
}
