//! The system's own output, through `cpal`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, ErrorKind, OutputCallbackInfo, Stream, StreamConfig};
use studio_core::SoundFormat;

use super::{SoundDevice, SoundFeed, SoundOutput};

/// An output that asks for nothing this long has stopped.
const STALLED: Duration = Duration::from_secs(3);

/// The system's default output. `cpal` keeps an open one on it when it changes
/// on Windows and macOS, and so does the sound server on Linux.
pub struct SystemDevice;

impl SoundDevice for SystemDevice {
    fn open(&self, feed: Arc<dyn SoundFeed>) -> Result<Box<dyn SoundOutput>, String> {
        let device = cpal::default_host().default_output_device();
        let device = device.ok_or("the system has no sound output")?;
        let own_rate = device.default_output_config();
        let own_rate = own_rate.map_err(|error| error.to_string())?.sample_rate();
        // Most take the project's rate, or the system converts it for them.
        let project = open(&device, SoundFormat::PROJECT.sample_rate, feed.clone());
        let output = match project {
            Err(error) if error.kind() == ErrorKind::UnsupportedConfig => {
                open(&device, own_rate, feed)
            }
            opened => opened,
        };
        let output = output.map_err(|error| error.to_string())?;
        Ok(Box::new(output))
    }
}

struct Output {
    /// Plays until it is dropped.
    _stream: Stream,
    sample_rate: u32,
    state: Arc<Mutex<State>>,
}

struct State {
    failure: Option<String>,
    /// When it last asked for more.
    asked: Instant,
}

fn open(
    device: &Device,
    sample_rate: u32,
    feed: Arc<dyn SoundFeed>,
) -> Result<Output, cpal::Error> {
    let config = StreamConfig {
        channels: SoundFormat::PROJECT.layout.channels() as u16,
        sample_rate,
        buffer_size: BufferSize::Default,
    };
    let state = Arc::new(Mutex::new(State {
        failure: None,
        asked: Instant::now(),
    }));
    let asked = state.clone();
    let play = move |samples: &mut [f32], info: &OutputCallbackInfo| {
        let now = Instant::now();
        lock(&asked).asked = now;
        let times = info.timestamp();
        let delay = times.playback.saturating_duration_since(times.callback);
        feed.fill(samples, Some(now + delay));
    };
    let failed = state.clone();
    let fail = move |error: cpal::Error| match error.kind() {
        // It plays on.
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {
            tracing::debug!(%error, "the sound output says");
        }
        _ => {
            tracing::warn!(%error, "the sound output failed");
            lock(&failed).failure = Some(error.to_string());
        }
    };
    let stream = device.build_output_stream(config, play, fail, None)?;
    stream.play()?;
    Ok(Output {
        _stream: stream,
        sample_rate,
        state,
    })
}

impl SoundOutput for Output {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn failure(&self) -> Option<String> {
        let state = lock(&self.state);
        let has_stalled = state.asked.elapsed() > STALLED;
        let stalled = || has_stalled.then(|| "the sound output has stopped".to_owned());
        state.failure.clone().or_else(stalled)
    }
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    // Every update is a single store.
    state.lock().unwrap_or_else(|e| e.into_inner())
}
