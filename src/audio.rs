//! Decodes any format Deezer or the library provides through ffmpeg into interleaved
//! f32 PCM and plays it with rodio. The playback cursor is a shared atomic,
//! so position, seeking, replay and a move to another sound device never depend
//! on rodio's queue state.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rodio::{Sink, Source};

use crate::output::{self, Output};

pub const RATE: u32 = 48_000;
pub const CHANNELS: u16 = 2;

pub struct Pcm {
    pub samples: Arc<Vec<f32>>,
}

impl Pcm {
    pub fn duration(&self) -> f64 {
        self.samples.len() as f64 / (RATE as f64 * CHANNELS as f64)
    }
}

pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.stdin(Stdio::null());
    command
}

pub fn ffmpeg_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unknown error").trim().to_string()
}

pub fn decode(file: &Path) -> Result<Pcm, String> {
    let output = command(crate::ffmpeg::program())
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(file)
        .args(["-vn", "-f", "f32le", "-ac", "2", "-ar", "48000", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(crate::ffmpeg::start_error)?;
    if !output.status.success() {
        return Err(format!("ffmpeg could not decode the song: {}", ffmpeg_error(&output.stderr)));
    }
    let samples: Vec<f32> = output.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    if samples.is_empty() {
        return Err("the song decoded to silence".into());
    }
    Ok(Pcm { samples: Arc::new(samples) })
}

struct PcmSource {
    samples: Arc<Vec<f32>>,
    cursor: Arc<AtomicUsize>,
}

impl Iterator for PcmSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let index = self.cursor.fetch_add(1, Ordering::Relaxed);
        match self.samples.get(index) {
            Some(sample) => Some(*sample),
            None => {
                self.cursor.store(self.samples.len(), Ordering::Relaxed);
                None
            }
        }
    }
}

impl Source for PcmSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        CHANNELS
    }
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// How often the player looks at the sound devices: it retries a lost one, and on
/// Windows moves to the device it should play on (the chosen one plugged back in,
/// or a new system default).
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// Linux lists devices by probing every ALSA name, which is slow and prints to the
/// terminal, so there the stream moves only when it fails.
const FOLLOW_DEVICES: bool = cfg!(windows);

pub struct Player {
    output: Option<Output>,
    sink: Option<Sink>,
    samples: Option<Arc<Vec<f32>>>,
    cursor: Arc<AtomicUsize>,
    paused: bool,
    volume: f32,
    /// The chosen device's name; empty follows the system default.
    wanted: String,
    /// Why there is no output, while there is none.
    error: Option<String>,
    /// A device the stream should be on but that failed to open, so it is not retried every check.
    refused: Option<String>,
    checked: Instant,
}

impl Player {
    pub fn new(volume: f32, wanted: &str) -> Self {
        let mut player = Self {
            output: None,
            sink: None,
            samples: None,
            cursor: Arc::default(),
            paused: false,
            volume: volume.clamp(0.0, 1.0),
            wanted: wanted.to_string(),
            error: None,
            refused: None,
            checked: Instant::now(),
        };
        let _ = player.reopen();
        player
    }

    fn wanted(&self) -> Option<&str> {
        Some(self.wanted.as_str()).filter(|w| !w.is_empty())
    }

    /// Why nothing can be heard, while no device is open.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The device the sound goes to now.
    pub fn device(&self) -> Option<&str> {
        self.output.as_ref().map(Output::device)
    }

    /// Plays the current song through a fresh sink on the current output, from the
    /// shared cursor, keeping pause and volume.
    fn attach(&mut self) {
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        let (Some(output), Some(samples)) = (&self.output, &self.samples) else { return };
        let (sink, queue) = Sink::new_idle();
        output.mixer().add(queue);
        sink.set_volume(self.volume);
        if self.cursor.load(Ordering::Relaxed) < samples.len() {
            sink.append(PcmSource { samples: samples.clone(), cursor: self.cursor.clone() });
        }
        if self.paused {
            sink.pause();
        } else {
            sink.play();
        }
        self.sink = Some(sink);
    }

    /// Opens the stream again on the device it should play on and resumes the song there.
    fn reopen(&mut self) -> Result<String, String> {
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        self.output = None;
        let target = output::target(self.wanted());
        match output::open(self.wanted()) {
            Ok(out) => {
                let device = out.device().to_string();
                self.refused = target.filter(|t| *t != device);
                self.output = Some(out);
                self.error = None;
                self.attach();
                Ok(device)
            }
            Err(e) => {
                self.error = Some(e.clone());
                Err(e)
            }
        }
    }

    /// Plays on `wanted` from now on (empty follows the system default). Returns what to tell the user.
    pub fn set_device(&mut self, wanted: &str) -> String {
        self.wanted = wanted.to_string();
        self.refused = None;
        self.checked = Instant::now();
        match self.reopen() {
            Ok(device) if self.wanted().is_some_and(|w| w != device) => format!("Cannot open {wanted}. Sound plays on {device}."),
            Ok(device) => format!("Sound plays on {device}."),
            Err(e) => format!("No audio output: {e}"),
        }
    }

    /// Run every frame: notices a device that went away and reopens the stream.
    /// Returns what to tell the user, if anything changed.
    pub fn tick(&mut self) -> Option<String> {
        if let Some(lost) = self.output.as_ref().filter(|o| o.failure().is_some()).map(|o| o.device().to_string()) {
            self.refused = None;
            self.checked = Instant::now();
            return Some(match self.reopen() {
                Ok(device) => format!("Lost {lost}. Sound plays on {device}."),
                Err(_) => format!("Lost {lost}. Waiting for an audio device…"),
            });
        }
        if self.checked.elapsed() < CHECK_EVERY {
            return None;
        }
        self.checked = Instant::now();
        let Some(current) = self.device().map(str::to_string) else {
            return self.reopen().ok().map(|device| format!("Sound is back on {device}."));
        };
        if !FOLLOW_DEVICES {
            return None;
        }
        let target = output::target(self.wanted())?;
        if target == current || self.refused.as_deref() == Some(target.as_str()) {
            return None;
        }
        match self.reopen() {
            Ok(device) if device == current => None,
            Ok(device) => Some(format!("Sound moved to {device}.")),
            Err(_) => Some(format!("Lost {current}. Waiting for an audio device…")),
        }
    }

    pub fn load(&mut self, pcm: &Pcm) {
        self.stop();
        self.samples = Some(pcm.samples.clone());
        self.cursor = Arc::default();
        self.paused = false;
        self.attach();
    }

    pub fn stop(&mut self) {
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        self.samples = None;
    }

    pub fn finished(&self) -> bool {
        self.samples.as_ref().is_some_and(|s| self.cursor.load(Ordering::Relaxed) >= s.len())
    }

    pub fn is_playing(&self) -> bool {
        self.sink.is_some() && !self.paused && !self.finished()
    }

    pub fn toggle(&mut self) {
        if self.samples.is_none() {
            return;
        }
        if self.finished() {
            self.cursor.store(0, Ordering::Relaxed);
            self.paused = false;
            self.attach();
            return;
        }
        self.paused = !self.paused;
        if let Some(sink) = &self.sink {
            if self.paused { sink.pause() } else { sink.play() }
        }
    }

    pub fn position(&self) -> f64 {
        let Some(samples) = &self.samples else { return 0.0 };
        let index = self.cursor.load(Ordering::Relaxed).min(samples.len());
        index as f64 / (RATE as f64 * CHANNELS as f64)
    }

    pub fn seek_by(&mut self, delta: f64) {
        let Some(samples) = &self.samples else { return };
        let duration = samples.len() as f64 / (RATE as f64 * CHANNELS as f64);
        let target = (self.position() + delta).clamp(0.0, (duration - 0.5).max(0.0));
        let frame = (target * RATE as f64) as usize;
        self.cursor.store(frame * CHANNELS as usize, Ordering::Relaxed);
        if self.sink.as_ref().is_some_and(Sink::empty) {
            self.attach();
        }
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn change_volume(&mut self, delta: f32) {
        self.volume = ((self.volume + delta) * 20.0).round().clamp(0.0, 20.0) / 20.0;
        if let Some(sink) = &self.sink {
            sink.set_volume(self.volume);
        }
    }
}
