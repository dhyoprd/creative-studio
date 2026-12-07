//! Engine: the only crate that decodes and encodes media, through an LGPL-only FFmpeg (ADR-0013, ADR-0015).

#[expect(
    unsafe_code,
    reason = "ADR-0013: the narrow safe wrapper over ffmpeg-sys-next"
)]
pub mod libav;
mod license;
mod reader;
mod still;
mod video;
mod writer;

pub use license::{License, LicenseKind};
pub use reader::{Decoding, Reader};
pub use writer::Writer;
