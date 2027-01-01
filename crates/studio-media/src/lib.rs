//! Engine: the only crate that decodes and encodes media, through an LGPL-only FFmpeg (ADR-0013, ADR-0015).

mod audio;
mod bright;
mod device;
mod jpeg;
#[expect(
    unsafe_code,
    reason = "ADR-0013: the narrow safe wrapper over ffmpeg-sys-next"
)]
pub mod libav;
mod license;
mod linear;
mod mixer;
mod playback;
mod proxy;
mod reader;
mod size;
mod still;
mod video;
mod writer;

pub use device::{DeviceError, ManualDevice, SoundDevice, SoundFeed, SoundOutput, SystemDevice};
pub use jpeg::{JpegImage, encode_jpeg};
pub use license::{License, LicenseKind};
pub use mixer::Mixer;
pub use playback::{ManualClock, PlaybackClock, Player, SystemClock};
pub use reader::{Decoding, Reader};
pub use writer::Writer;

/// Locks `mutex` even if a thread panicked with it: nothing here is ever left
/// half changed.
pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
