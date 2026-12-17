//! The sound device stream. It is built here on cpal instead of through rodio's `OutputStream`, because rodio
//! prints stream errors to stderr, which lands on the TUI, and gives no way to notice a device that went away
//! (Bluetooth headphones disconnecting). Here the first error is kept in `Output::failure` and the player reopens
//! the stream. rodio's mixer still converts 48 kHz stereo to whatever the device takes.

use std::sync::{Arc, Mutex};

use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::cpal::{self, FromSample, SizedSample};
use rodio::dynamic_mixer::{self, DynamicMixer, DynamicMixerController};

type Failure = Arc<Mutex<Option<String>>>;

pub struct Output {
    _stream: cpal::Stream,
    mixer: Arc<DynamicMixerController<f32>>,
    failure: Failure,
    device: String,
}

impl Output {
    /// The stream's first error (the device was unplugged, disabled or lost), once one happened.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|f| f.clone())
    }

    /// The name of the device the stream plays on.
    pub fn device(&self) -> &str {
        &self.device
    }

    pub fn mixer(&self) -> &DynamicMixerController<f32> {
        &self.mixer
    }
}

fn name(device: &cpal::Device) -> String {
    device.name().unwrap_or_else(|_| "?".into())
}

/// The names of the output devices plugged in now.
pub fn devices() -> Vec<String> {
    let mut names: Vec<String> =
        cpal::default_host().output_devices().map(|all| all.map(|d| name(&d)).collect()).unwrap_or_default();
    names.dedup();
    names
}

/// The device a stream for `wanted` would play on: that device while it is plugged in, else the system default.
pub fn target(wanted: Option<&str>) -> Option<String> {
    let host = cpal::default_host();
    if let Some(wanted) = wanted {
        if host.output_devices().is_ok_and(|mut all| all.any(|d| name(&d) == wanted)) {
            return Some(wanted.to_string());
        }
    }
    host.default_output_device().map(|d| name(&d))
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut mixer: DynamicMixer<f32>,
    failure: Failure,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    device.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], _| data.iter_mut().for_each(|d| *d = T::from_sample(mixer.next().unwrap_or(0.0))),
        move |e| {
            if let Ok(mut f) = failure.lock() {
                f.get_or_insert_with(|| e.to_string());
            }
        },
        None,
    )
}

fn try_config(device: &cpal::Device, format: &cpal::SupportedStreamConfig) -> Result<Output, String> {
    let (controller, mixer) = dynamic_mixer::mixer::<f32>(format.channels(), format.sample_rate().0);
    let config = format.config();
    let failure: Failure = Arc::default();
    let stream = match format.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(device, &config, mixer, failure.clone()),
        cpal::SampleFormat::F64 => build::<f64>(device, &config, mixer, failure.clone()),
        cpal::SampleFormat::I16 => build::<i16>(device, &config, mixer, failure.clone()),
        cpal::SampleFormat::I32 => build::<i32>(device, &config, mixer, failure.clone()),
        cpal::SampleFormat::U16 => build::<u16>(device, &config, mixer, failure.clone()),
        cpal::SampleFormat::U8 => build::<u8>(device, &config, mixer, failure.clone()),
        cpal::SampleFormat::I8 => build::<i8>(device, &config, mixer, failure.clone()),
        other => return Err(format!("unsupported sample format {other}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(Output { _stream: stream, mixer: controller, failure, device: name(device) })
}

fn open_on(device: &cpal::Device) -> Result<Output, String> {
    let default = device.default_output_config().map_err(|e| format!("no audio output on {} ({e})", name(device)))?;
    try_config(device, &default)
        .or_else(|first| {
            // Like rodio: if the device's own format fails, any other format it lists may still work.
            device
                .supported_output_configs()
                .map_err(|_| first.clone())?
                .find_map(|range| try_config(device, &range.with_max_sample_rate()).ok())
                .ok_or(first)
        })
        .map_err(|e| format!("cannot open audio on {} ({e})", name(device)))
}

/// Opens a stream on `wanted` (a device name) when it is plugged in and opens, else on the system default.
pub fn open(wanted: Option<&str>) -> Result<Output, String> {
    let host = cpal::default_host();
    let default = host.default_output_device();
    let chosen = wanted.and_then(|wanted| host.output_devices().ok()?.find(|d| name(d) == wanted));
    match chosen {
        Some(device) => open_on(&device).or_else(|e| match &default {
            Some(fallback) if name(fallback) != name(&device) => open_on(fallback),
            _ => Err(e),
        }),
        None => open_on(default.as_ref().ok_or("no audio output device")?),
    }
}
