//! Engine: the only crate that decodes and encodes media, through an LGPL-only FFmpeg (ADR-0013, ADR-0015).

mod audio;
mod jpeg;
#[expect(
    unsafe_code,
    reason = "ADR-0013: the narrow safe wrapper over ffmpeg-sys-next"
)]
pub mod libav;
mod license;
mod playback;
mod proxy;
mod reader;
mod still;
mod video;
mod writer;

pub use jpeg::{JpegImage, encode_jpeg};
pub use license::{License, LicenseKind};
pub use playback::{ManualClock, PlaybackClock, SystemClock, start_playback};
pub use reader::{Decoding, Reader};
pub use writer::Writer;
