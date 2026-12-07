//! Engine: the only crate that decodes and encodes media, through an LGPL-only FFmpeg (ADR-0013, ADR-0015).

#[allow(unsafe_code)]
pub mod libav;
mod license;

pub use license::{License, LicenseKind};
