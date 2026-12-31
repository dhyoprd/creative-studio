//! The system's own output, through `cpal`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, ErrorKind, OutputCallbackInfo, Stream, StreamConfig};
use studio_core::SoundFormat;

use super::{DeviceError, SoundDevice, SoundFeed, SoundOutput};
use crate::lock;

/// An output that asks for nothing this long has stopped.
const STALLED: Duration = Duration::from_secs(3);

/// The system's default output. When that changes, macOS and the sound server
/// on Linux move what is open to the new one. On Windows what is open fails.
pub struct SystemDevice;

impl SoundDevice for SystemDevice {
    fn open(&self, feed: Arc<dyn SoundFeed>) -> Result<Box<dyn SoundOutput>, DeviceError> {
        let device = cpal::default_host().default_output_device();
        let device = device.ok_or(DeviceError::Missing)?;
        let own_rate = device.default_output_config().map_err(refused)?;
        let own_rate = own_rate.sample_rate();
        // On macOS another rate would change the device's own, for every other
        // application too.
        if cfg!(target_os = "macos") {
            return Ok(Box::new(open(&device, own_rate, feed).map_err(refused)?));
        }
        // The others convert the project's rate, unless something is in the way.
        let project = open(&device, SoundFormat::PROJECT.sample_rate, feed.clone());
        let output = match project {
            Err(error) if error.kind() == ErrorKind::UnsupportedConfig => {
                open(&device, own_rate, feed)
            }
            opened => opened,
        };
        Ok(Box::new(output.map_err(refused)?))
    }
}

fn refused(error: cpal::Error) -> DeviceError {
    match error.kind() {
        ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable => DeviceError::Missing,
        _ => DeviceError::Refused {
            reason: error.to_string(),
        },
    }
}

struct Output {
    /// Plays until it is dropped.
    _stream: Stream,
    sample_rate: u32,
    state: Arc<Mutex<State>>,
}

struct State {
    failure: Option<DeviceError>,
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
            // As when it is unplugged, or another one is chosen.
            tracing::info!(%error, "the sound output is gone");
            let reason = error.to_string();
            lock(&failed).failure = Some(DeviceError::Failed { reason });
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

    fn failure(&self) -> Option<DeviceError> {
        let state = lock(&self.state);
        let has_stalled = state.asked.elapsed() > STALLED;
        let stalled = has_stalled.then_some(DeviceError::Stopped);
        state.failure.clone().or(stalled)
    }
}
