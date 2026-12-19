//! Synced lyrics, looked up the way the website does it: BiniLyrics TTML
//! (word- or line-timed) first, LRCLIB line-synced LRC as the fallback.

use std::time::Duration;

use serde::Deserialize;

/// Better Lyrics' corrections, matching the website's lyric clock.
const WORD_SYNC_OFFSET: f64 = 0.15;
const LINE_SYNC_OFFSET: f64 = 0.115;
/// Search hits whose length differs more than this are a different edit.
const MAX_DURATION_DRIFT: f64 = 15.0;

#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    pub time: f64,
    pub duration: f64,
    pub background: bool,
    /// Char ranges of `text` that belong to an explicit word.
    pub explicit: Vec<(usize, usize)>,
}

#[derive(Debug, Clone)]
pub struct Line {
    pub time: f64,
    pub duration: f64,
    pub text: String,
    pub words: Vec<Word>,
    pub instrumental: bool,
    /// Char ranges of `text` that are explicit words.
    pub explicit: Vec<(usize, usize)>,
}

impl Line {
    pub fn end(&self) -> f64 {
        self.time + self.duration
    }
}

#[derive(Debug, Clone)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub word_synced: bool,
    pub source: &'static str,
    /// Lyric-clock times where an explicit word starts.
    pub explicit_times: Vec<f64>,
}

impl Lyrics {
    fn new(mut lines: Vec<Line>, word_synced: bool, source: &'static str) -> Self {
        let explicit_times = mark_explicit(&mut lines);
        Lyrics { lines, word_synced, source, explicit_times }
    }

    pub fn offset(&self) -> f64 {
        if self.word_synced { WORD_SYNC_OFFSET } else { LINE_SYNC_OFFSET }
    }

    /// Indexes of the lines to highlight, in order: every started line that is
    /// still being sung (background vocals can outlast the next line's start),
    /// else the latest started line. Empty before the first line.
    pub fn active(&self, time: f64) -> Vec<usize> {
        let started = self.lines.partition_point(|line| line.time <= time);
        if started == 0 {
            return Vec::new();
        }
        let singing: Vec<usize> = (0..started).filter(|&i| time < self.lines[i].end()).collect();
        if singing.is_empty() { vec![started - 1] } else { singing }
    }
}

pub struct Query<'a> {
    pub artist: &'a str,
    pub title: &'a str,
    pub duration: f64,
    pub isrc: Option<&'a str>,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .user_agent("MusicFetcherUpbeat/0.1")
        .build()
}

pub fn fetch(query: &Query) -> Option<Lyrics> {
    let agent = agent();
    let bini = fetch_bini(&agent, query);
    if let Some(lyrics) = &bini {
        if lyrics.word_synced {
            return bini;
        }
    }
    bini.or_else(|| fetch_lrclib(&agent, query))
}

fn get_text(agent: &ureq::Agent, url: &str, params: &[(&str, &str)]) -> Option<String> {
    let mut request = agent.get(url);
    for (key, value) in params {
        request = request.query(key, value);
    }
    request.call().ok()?.into_string().ok()
}

#[derive(Deserialize)]
struct BiniResults {
    #[serde(default)]
    results: Vec<BiniResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
struct BiniResult {
    track_name: Option<String>,
    artist_name: Option<String>,
    duration: Option<f64>,
    isrc: Option<String>,
    #[serde(rename = "lyricsUrl")]
    lyrics_url: Option<String>,
}

fn normalize(value: &str) -> String {
    let mapped: String = value.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn trusted_lyrics_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_ascii_lowercase();
    host.ends_with(".binimum.org") || host == "lrc.red" || host.ends_with(".lrc.red")
}

fn fetch_bini(agent: &ureq::Agent, query: &Query) -> Option<Lyrics> {
    let isrc = query.isrc.map(|v| v.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase());
    if let Some(isrc) = isrc.as_deref().filter(|v| !v.is_empty()) {
        let url = format!("https://lyrics-storage.binimum.org/{isrc}.ttml");
        if let Some(lyrics) = get_text(agent, &url, &[]).and_then(|t| parse_ttml(&t, query.duration)) {
            return Some(lyrics);
        }
    }

    let search = format!("{} {}", query.title, query.artist);
    let mut lookups: Vec<Vec<(&str, &str)>> = vec![vec![("q", search.as_str())]];
    if let Some(isrc) = isrc.as_deref().filter(|v| !v.is_empty()) {
        lookups.push(vec![("isrc", isrc)]);
    }
    let mut candidates = Vec::new();
    for params in lookups {
        let Some(body) = get_text(agent, "https://lyrics-api.binimum.org/", &params) else { continue };
        let Ok(found) = serde_json::from_str::<BiniResults>(&body) else { continue };
        candidates = found.results.into_iter().filter(|r| r.lyrics_url.is_some()).collect();
        if !candidates.is_empty() {
            break;
        }
    }

    let wanted_title = normalize(query.title);
    let wanted_artist = normalize(query.artist);
    let first_artist_word = wanted_artist.split(' ').next().unwrap_or("").to_string();
    let score = |c: &BiniResult| -> f64 {
        let mut value = 0.0;
        if let (Some(want), Some(have)) = (isrc.as_deref(), c.isrc.as_deref()) {
            if have.eq_ignore_ascii_case(want) {
                value += 10_000.0;
            }
        }
        let title = normalize(c.track_name.as_deref().unwrap_or(""));
        if !title.is_empty() && (title.contains(&wanted_title) || wanted_title.contains(&title)) {
            value += 500.0;
        }
        if normalize(c.artist_name.as_deref().unwrap_or("")).contains(&first_artist_word) {
            value += 200.0;
        }
        if let Some(d) = c.duration.filter(|_| query.duration > 0.0) {
            value -= (query.duration - d).abs() * 5.0;
        }
        value
    };
    candidates.retain(|c| match c.duration {
        Some(d) if query.duration > 0.0 && d > 0.0 => (query.duration - d).abs() <= MAX_DURATION_DRIFT,
        _ => true,
    });
    candidates.sort_by(|a, b| score(b).total_cmp(&score(a)));
    let url = candidates.first()?.lyrics_url.clone()?;
    if !trusted_lyrics_url(&url) {
        return None;
    }
    parse_ttml(&get_text(agent, &url, &[])?, query.duration)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibTrack {
    synced_lyrics: Option<String>,
    duration: Option<f64>,
}

fn fetch_lrclib(agent: &ureq::Agent, query: &Query) -> Option<Lyrics> {
    let duration = format!("{}", query.duration.round() as i64);
    let mut params = vec![("artist_name", query.artist), ("track_name", query.title)];
    if query.duration > 0.0 {
        params.push(("duration", duration.as_str()));
    }
    let direct = get_text(agent, "https://lrclib.net/api/get", &params)
        .and_then(|body| serde_json::from_str::<LrclibTrack>(&body).ok())
        .and_then(|track| track.synced_lyrics);
    let synced = direct.or_else(|| {
        let body = get_text(agent, "https://lrclib.net/api/search", &params[..2])?;
        let mut tracks: Vec<LrclibTrack> = serde_json::from_str(&body).ok()?;
        tracks.retain(|t| t.synced_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty()));
        if query.duration > 0.0 {
            tracks.retain(|t| t.duration.is_none_or(|d| (d - query.duration).abs() <= MAX_DURATION_DRIFT));
            tracks.sort_by(|a, b| {
                let gap = |t: &LrclibTrack| t.duration.map_or(f64::MAX, |d| (d - query.duration).abs());
                gap(a).total_cmp(&gap(b))
            });
        }
        tracks.into_iter().next()?.synced_lyrics
    })?;
    let lines = parse_lrc(&synced, query.duration);
    (!lines.is_empty()).then_some(Lyrics::new(lines, false, "LRCLIB"))
}

pub fn parse_lrc(lrc: &str, song_duration: f64) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in lrc.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(inner) = rest.strip_prefix('[') {
            let Some(close) = inner.find(']') else { break };
            let Some(time) = parse_clock(&inner[..close]) else { break };
            times.push(time);
            rest = inner[close + 1..].trim_start();
        }
        let text = rest.trim();
        if text.is_empty() {
            continue;
        }
        for time in times {
            lines.push(Line { time, duration: 0.0, text: text.to_string(), words: Vec::new(), instrumental: false, explicit: Vec::new() });
        }
    }
    finalize(lines, song_duration)
}

fn parse_clock(value: &str) -> Option<f64> {
    let (minutes, seconds) = value.split_once(':')?;
    let minutes: f64 = minutes.trim().parse().ok()?;
    let seconds: f64 = seconds.trim().replace(':', ".").parse().ok()?;
    Some(minutes * 60.0 + seconds)
}

fn parse_ttml_time(value: Option<&str>) -> Option<f64> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    for (suffix, scale) in [("ms", 0.001), ("h", 3600.0), ("m", 60.0), ("s", 1.0)] {
        if let Some(amount) = value.strip_suffix(suffix) {
            if let Ok(amount) = amount.parse::<f64>() {
                return Some(amount * scale);
            }
        }
    }
    let parts: Vec<f64> = value.split(':').map(|p| p.parse::<f64>()).collect::<Result<_, _>>().ok()?;
    match parts.as_slice() {
        [h, m, s] => Some(h * 3600.0 + m * 60.0 + s),
        [m, s] => Some(m * 60.0 + s),
        [s] => Some(*s),
        _ => None,
    }
}

fn attr<'a>(node: roxmltree::Node<'a, '_>, local: &str) -> Option<&'a str> {
    node.attributes().find(|a| a.name() == local).map(|a| a.value())
}

fn collect_words(node: roxmltree::Node, background: bool, begin: f64, end: f64, words: &mut Vec<Word>, pending: &mut String) {
    for child in node.children() {
        if child.is_text() {
            let text = child.text().unwrap_or("");
            match words.last_mut() {
                Some(last) => last.text.push_str(text),
                None => pending.push_str(text.trim_start()),
            }
            continue;
        }
        if !child.is_element() || child.tag_name().name() != "span" {
            continue;
        }
        let role = attr(child, "role").unwrap_or("");
        if role == "x-translation" || role == "x-roman" {
            continue;
        }
        let bg = background || role == "x-bg";
        let start = parse_ttml_time(attr(child, "begin")).unwrap_or(begin);
        let stop = parse_ttml_time(attr(child, "end")).unwrap_or(end);
        if child.children().any(|c| c.is_element()) {
            collect_words(child, bg, start, stop, words, pending);
            continue;
        }
        let text: String = child.children().filter_map(|c| c.text()).collect();
        if text.is_empty() {
            continue;
        }
        let text = format!("{}{text}", std::mem::take(pending));
        words.push(Word { text, time: start, duration: (stop - start).max(0.0), background: bg, explicit: Vec::new() });
    }
}

pub fn parse_ttml(ttml: &str, song_duration: f64) -> Option<Lyrics> {
    let document = roxmltree::Document::parse(ttml).ok()?;
    let mut lines = Vec::new();
    for paragraph in document.descendants().filter(|n| n.is_element() && n.tag_name().name() == "p") {
        let begin = parse_ttml_time(attr(paragraph, "begin"));
        let end = parse_ttml_time(attr(paragraph, "end"));
        let mut words = Vec::new();
        let mut pending = String::new();
        let background = attr(paragraph, "role") == Some("x-bg");
        collect_words(paragraph, background, begin.unwrap_or(0.0), end.unwrap_or(0.0), &mut words, &mut pending);
        let text = if words.is_empty() {
            paragraph.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect::<String>()
        } else {
            words.iter().map(|w| w.text.as_str()).collect::<String>()
        };
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            continue;
        }
        let time = begin.or_else(|| words.first().map(|w| w.time)).unwrap_or(0.0);
        let duration = end.or_else(|| words.last().map(|w| w.time + w.duration)).map_or(0.0, |e| (e - time).max(0.0));
        lines.push(Line { time, duration, text, words, instrumental: false, explicit: Vec::new() });
    }
    let lines = finalize(lines, song_duration);
    if lines.is_empty() {
        return None;
    }
    let word_synced = lines.iter().any(|l| l.words.iter().any(|w| w.duration > 0.0 && !w.text.trim().is_empty()));
    let mut lines = with_instrumental_gaps(lines, song_duration);
    if !word_synced {
        lines.iter_mut().for_each(|l| l.words.clear());
    }
    Some(Lyrics::new(lines, word_synced, "BiniLyrics"))
}

fn is_note_only(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().all(|c| c.is_whitespace() || "♪♫♬♩🎵🎶".contains(c))
}

fn finalize(mut lines: Vec<Line>, song_duration: f64) -> Vec<Line> {
    lines.retain(|l| l.time.is_finite() && !l.text.trim().is_empty());
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    let starts: Vec<f64> = lines.iter().map(|l| l.time).collect();
    for (index, line) in lines.iter_mut().enumerate() {
        let next = starts.get(index + 1).copied().unwrap_or(song_duration);
        if line.duration <= 0.0 {
            line.duration = if next > line.time { (next - line.time).max(0.25) } else { 4.0 };
        }
        line.words.retain(|w| !w.text.is_empty());
        let word_starts: Vec<f64> = line.words.iter().map(|w| w.time).collect();
        let line_end = line.time + line.duration;
        for (i, word) in line.words.iter_mut().enumerate() {
            if word.duration <= 0.0 {
                let next_word = word_starts.get(i + 1).copied().unwrap_or(line_end);
                word.duration = (next_word - word.time).max(0.08);
            }
        }
        if is_note_only(&line.text) {
            line.instrumental = true;
            line.text.clear();
            line.words.clear();
        }
    }
    lines
}

fn with_instrumental_gaps(lines: Vec<Line>, song_duration: f64) -> Vec<Line> {
    let gap_line = |time: f64, duration: f64| Line { time, duration, text: String::new(), words: Vec::new(), instrumental: true, explicit: Vec::new() };
    let mut out = Vec::with_capacity(lines.len() + 4);
    let mut previous_end: Option<f64> = None;
    for line in lines {
        match previous_end {
            None if line.time > 4.0 => out.push(gap_line(0.0, line.time)),
            Some(end) if line.time - end > 4.0 => out.push(gap_line(end, line.time - end)),
            _ => {}
        }
        previous_end = Some(previous_end.map_or(line.end(), |e| e.max(line.end())));
        out.push(line);
    }
    if let Some(end) = previous_end {
        if song_duration > end + 4.0 {
            out.push(gap_line(end, song_duration - end));
        }
    }
    out
}

/// Whole words that are explicit only on their own.
const EXPLICIT_WORDS: &[&str] = &[
    "ass", "asses", "badass", "dumbass", "jackass", "dick", "dicks", "dickhead", "cock", "cocks", "hoe", "hoes", "piss",
    "pissed", "fag", "fags", "twat", "cum", "tits", "titties", "dildo", "wank", "wanker", "bollocks", "joder", "jodido",
    "jodida", "culo", "culos", "polla", "puta", "putas", "puto", "putos", "putita", "perra", "perras", "zorra", "carajo",
    "coño", "follar", "mamada", "culiao", "culiado", "culero", "culera",
];
/// Words that are explicit whatever follows them.
const EXPLICIT_PREFIXES: &[&str] = &[
    "nigg", "cunt", "pussy", "asshole", "bastard", "whore", "slut", "fagg", "goddamn", "cocksuck", "chinga", "pendej",
    "cabron", "verga", "hijueput", "hijoput", "gilipoll", "maric", "mierd", "malparid",
];
/// Words that are explicit wherever they appear in a word (bullshit, clusterfuck).
const EXPLICIT_PARTS: &[&str] = &["fuck", "shit", "bitch"];

fn explicit_token(token: &str) -> bool {
    let word: String = token
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '\'' | '’'))
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            other => other,
        })
        .collect();
    if word.contains('*') {
        // Censored spellings such as f*ck or n***a.
        return word.chars().any(char::is_alphabetic);
    }
    EXPLICIT_WORDS.contains(&word.as_str())
        || EXPLICIT_PREFIXES.iter().any(|p| word.starts_with(p))
        || EXPLICIT_PARTS.iter().any(|p| word.contains(p))
}

/// Char ranges of the explicit words in `text`.
pub fn explicit_ranges(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let in_word = |c: char| c.is_alphanumeric() || matches!(c, '\'' | '’' | '*');
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !in_word(chars[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && in_word(chars[i]) {
            i += 1;
        }
        let token: String = chars[start..i].iter().collect();
        if explicit_token(&token) {
            ranges.push((start, i));
        }
    }
    ranges
}

/// Marks explicit words on every line and word; returns when each one starts.
/// Words are joined before matching, so a swear split into syllables is found.
fn mark_explicit(lines: &mut [Line]) -> Vec<f64> {
    let mut times = Vec::new();
    for line in lines.iter_mut() {
        line.explicit = explicit_ranges(&line.text);
        if line.words.is_empty() {
            let length = line.text.chars().count().max(1) as f64;
            times.extend(line.explicit.iter().map(|&(start, _)| line.time + line.duration * start as f64 / length));
            continue;
        }
        let joined: String = line.words.iter().map(|w| w.text.as_str()).collect();
        let ranges = explicit_ranges(&joined);
        let mut offset = 0;
        for word in line.words.iter_mut() {
            let length = word.text.chars().count();
            let end = offset + length;
            for &(start, stop) in &ranges {
                if start < end && stop > offset {
                    word.explicit.push((start.max(offset) - offset, stop.min(end) - offset));
                }
                if (offset..end).contains(&start) {
                    times.push(word.time + word.duration * (start - offset) as f64 / length.max(1) as f64);
                }
            }
            offset = end;
        }
    }
    times.sort_by(f64::total_cmp);
    times
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>
<p begin="0:05.000" end="0:07.000"><span begin="0:05.000" end="0:05.500">Two</span> <span begin="0:05.500" end="0:05.800">trail</span><span begin="0:05.800" end="0:06.000">er-</span><span begin="0:06.000" end="0:06.400">park</span> <span ttm:role="x-bg"><span begin="0:06.400" end="0:07.000">(girls)</span></span></p>
<p begin="0:08.000" end="0:09.000">Plain line</p>
</div></body></tt>"#;

    #[test]
    fn ttml_keeps_spacing_syllables_and_background() {
        let lyrics = parse_ttml(SAMPLE, 200.0).expect("parsed");
        assert!(lyrics.word_synced);
        let sung: Vec<&Line> = lyrics.lines.iter().filter(|l| !l.instrumental).collect();
        assert_eq!(sung[0].text, "Two trailer-park (girls)");
        let texts: Vec<&str> = sung[0].words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Two ", "trail", "er-", "park ", "(girls)"]);
        assert!(sung[0].words[4].background);
        assert_eq!(sung[1].text, "Plain line");
        assert!(lyrics.lines[0].instrumental, "intro gap before 5 s");
        assert!(lyrics.lines.last().unwrap().instrumental, "outro gap after 9 s");
    }

    #[test]
    fn lrc_lines_and_current_index() {
        let lines = parse_lrc("[00:01.00]One\n[00:03.50][00:10.00]Two\n[00:05.00]♪\n", 12.0);
        let lyrics = Lyrics::new(lines, false, "test");
        assert_eq!(lyrics.lines.len(), 4);
        assert!(lyrics.lines[2].instrumental);
        assert!(lyrics.active(0.5).is_empty());
        assert_eq!(lyrics.active(4.0), [1]);
        assert_eq!(lyrics.active(11.0), [3]);
    }

    #[test]
    fn background_vocals_keep_their_line_active_past_the_next_start() {
        let ttml = r#"<tt xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>
<p begin="1:20.093" end="1:28.809"><span begin="1:20.093" end="1:24.107">People sing songs of good cheer</span> <span ttm:role="x-bg"><span begin="1:22.501" end="1:28.809">(People sing songs of good cheer)</span></span></p>
<p begin="1:24.669" end="1:28.806"><span begin="1:24.669" end="1:28.806">Christmas time is here</span></p>
</div></body></tt>"#;
        let lyrics = parse_ttml(ttml, 172.0).expect("parsed");
        let people = lyrics.lines.iter().position(|l| l.text.starts_with("People")).unwrap();
        assert_eq!(lyrics.active(83.0), [people]);
        assert_eq!(lyrics.active(86.0), [people, people + 1]);
        assert_eq!(lyrics.active(88.807), [people]);
        assert_eq!(lyrics.active(90.0), [people + 2], "outro gap");
    }

    #[test]
    fn explicit_words_across_syllables() {
        assert_eq!(explicit_ranges("Class assassin, dumb ass, f*ck it"), [(21, 24), (26, 30)]);
        assert!(explicit_ranges("Bullshit, MOTHERFUCKER, puta, cabrón").len() == 4);
        let ttml = r#"<tt><body><div><p begin="0:01.000" end="0:03.000"><span begin="0:01.000" end="0:01.500">Oh </span><span begin="0:01.500" end="0:02.000">moth</span><span begin="0:02.000" end="0:02.500">erfuck</span><span begin="0:02.500" end="0:03.000">er</span></p></div></body></tt>"#;
        let lyrics = parse_ttml(ttml, 10.0).expect("parsed");
        let line = lyrics.lines.iter().find(|l| !l.instrumental).unwrap();
        let marked: Vec<&[(usize, usize)]> = line.words.iter().map(|w| w.explicit.as_slice()).collect();
        assert_eq!(marked, [&[][..], &[(0, 4)], &[(0, 6)], &[(0, 2)]]);
        assert_eq!(line.explicit, [(3, 15)]);
        assert_eq!(lyrics.explicit_times, [1.5]);
    }

    #[test]
    fn ttml_times() {
        let close = |value: &str, expected: f64| {
            let parsed = parse_ttml_time(Some(value)).expect(value);
            assert!((parsed - expected).abs() < 1e-9, "{value} -> {parsed}");
        };
        close("1:40.264", 100.264);
        close("1500ms", 1.5);
        close("2.5s", 2.5);
        close("01:00:01", 3601.0);
    }
}
