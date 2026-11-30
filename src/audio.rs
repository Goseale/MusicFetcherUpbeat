//! Decodes any format Deezer or the library provides through ffmpeg into interleaved
//! f32 PCM and plays it with rodio. The playback cursor is a shared atomic,
//! so position, seeking and replay never depend on rodio's queue state.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rodio::{OutputStream, OutputStreamHandle, Sink, Source};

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

pub struct Player {
    _stream: OutputStream,
    handle: OutputStreamHandle,
    sink: Option<Sink>,
    samples: Option<Arc<Vec<f32>>>,
    cursor: Arc<AtomicUsize>,
    volume: f32,
}

impl Player {
    pub fn new(volume: f32) -> Result<Self, String> {
        let (stream, handle) = OutputStream::try_default().map_err(|e| format!("no audio output ({e})"))?;
        Ok(Self { _stream: stream, handle, sink: None, samples: None, cursor: Arc::default(), volume: volume.clamp(0.0, 1.0) })
    }

    fn append(&self, sink: &Sink) {
        if let Some(samples) = &self.samples {
            sink.append(PcmSource { samples: samples.clone(), cursor: self.cursor.clone() });
        }
    }

    pub fn load(&mut self, pcm: &Pcm) -> Result<(), String> {
        self.stop();
        let sink = Sink::try_new(&self.handle).map_err(|e| format!("cannot open audio ({e})"))?;
        sink.set_volume(self.volume);
        self.samples = Some(pcm.samples.clone());
        self.cursor = Arc::default();
        self.append(&sink);
        sink.play();
        self.sink = Some(sink);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        self.samples = None;
    }

    pub fn finished(&self) -> bool {
        self.sink.as_ref().is_some_and(Sink::empty)
    }

    pub fn is_playing(&self) -> bool {
        self.sink.as_ref().is_some_and(|s| !s.is_paused() && !s.empty())
    }

    pub fn toggle(&mut self) {
        let Some(sink) = &self.sink else { return };
        if sink.empty() {
            self.cursor.store(0, Ordering::Relaxed);
            self.append(sink);
            sink.play();
        } else if sink.is_paused() {
            sink.play();
        } else {
            sink.pause();
        }
    }

    pub fn position(&self) -> f64 {
        let Some(samples) = &self.samples else { return 0.0 };
        let index = self.cursor.load(Ordering::Relaxed).min(samples.len());
        index as f64 / (RATE as f64 * CHANNELS as f64)
    }

    pub fn seek_by(&mut self, delta: f64) {
        let (Some(sink), Some(samples)) = (&self.sink, &self.samples) else { return };
        let duration = samples.len() as f64 / (RATE as f64 * CHANNELS as f64);
        let target = (self.position() + delta).clamp(0.0, (duration - 0.5).max(0.0));
        let frame = (target * RATE as f64) as usize;
        self.cursor.store(frame * CHANNELS as usize, Ordering::Relaxed);
        if sink.empty() {
            let paused = sink.is_paused();
            self.append(sink);
            if !paused {
                sink.play();
            }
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
