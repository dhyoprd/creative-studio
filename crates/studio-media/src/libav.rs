//! The narrow safe wrapper over `ffmpeg-sys-next` (ADR-0013). This module is
//! the only place in the workspace that calls libav, and the only one allowed
//! `unsafe`. It reports which libav the process loaded, and demuxes, decodes,
//! seeks and converts video and sound, and encodes and muxes video for the
//! `MediaWriter`.

mod decode;
mod demux;
mod encode;
mod mjpeg;
mod picture;
mod resample;
mod scale;
mod sound;

use std::ffi::{CStr, c_char};
use std::path::Path;
use std::sync::Once;

use ffmpeg_sys_next as sys;
use studio_core::MediaError;

pub(crate) use decode::{Decoder, RawFrame, Received, Speaker};
pub(crate) use demux::{Input, Packet};
pub(crate) use encode::Encoder;
pub(crate) use mjpeg::MjpegEncoder;
pub(crate) use picture::{MAX_PICTURE_PIXELS, PictureCodec, decode_picture};
pub(crate) use resample::{Resampler, ToFloat};
pub(crate) use scale::{Converter, Picture};
pub(crate) use sound::{SoundCodec, SoundFile};

use crate::License;

/// Keeps libav's own logging to errors, once per process: the reader
/// reports every failure through its return values.
pub(crate) fn quiet_logging() {
    static ONCE: Once = Once::new();
    // SAFETY: sets a global level; libav reads it atomically.
    ONCE.call_once(|| unsafe { sys::av_log_set_level(sys::AV_LOG_ERROR) });
}

/// libav's description of an error code.
fn error_text(code: libc::c_int) -> String {
    let mut buffer = [0 as c_char; 128];
    // SAFETY: the buffer is writable for its whole length, and av_strerror
    // always NUL-terminates what it writes.
    unsafe {
        sys::av_strerror(code, buffer.as_mut_ptr(), buffer.len());
        owned(buffer.as_ptr())
    }
}

/// What the linked libavutil says about its own build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildInfo {
    /// The FFmpeg version, such as `9.1`.
    pub version: String,
    /// The licence the library was configured under.
    pub license: License,
    /// The full configure line the library was built with.
    pub configuration: String,
}

/// Reports the build of the libavutil this process loaded.
pub fn build_info() -> BuildInfo {
    // SAFETY: each function takes no arguments and returns a pointer to a
    // static, NUL-terminated string owned by libavutil.
    unsafe {
        BuildInfo {
            version: owned(sys::av_version_info()),
            license: License::new(owned(sys::avutil_license())),
            configuration: owned(sys::avutil_configuration()),
        }
    }
}

/// How many streams of every kind `file`, which holds video, has: a probe
/// reads its video alone, and this is how to tell there is nothing else.
pub fn stream_count(file: &Path) -> Result<u32, MediaError> {
    Ok(Input::open(file)?.stream_count())
}

/// Copies a static libav string. A null pointer becomes an empty string.
///
/// # Safety
///
/// `text` is null or points to a NUL-terminated string.
unsafe fn owned(text: *const c_char) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: non-null and NUL-terminated (caller contract).
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

/// Smoke test: the FFmpeg this crate links loads, and holds every component the
/// engine needs (ADR-0013, issue #41). It lives here, not in `tests/`, because the
/// probes it uses are not part of the crate's API.
#[cfg(test)]
mod smoke {
    use std::ffi::CString;

    use ffmpeg_sys_next as sys;
    use sys::AVPixelFormat::{AV_PIX_FMT_RGBA, AV_PIX_FMT_YUV420P};

    use super::*;

    fn c(name: &str) -> CString {
        CString::new(name).expect("component names have no NUL")
    }

    fn has_decoder(name: &str) -> bool {
        // SAFETY: the argument is a NUL-terminated string that outlives the call.
        unsafe { !sys::avcodec_find_decoder_by_name(c(name).as_ptr()).is_null() }
    }

    fn has_encoder(name: &str) -> bool {
        // SAFETY: the argument is a NUL-terminated string that outlives the call.
        unsafe { !sys::avcodec_find_encoder_by_name(c(name).as_ptr()).is_null() }
    }

    /// Format names are comma-separated lists, such as `matroska,webm`.
    fn lists(names: *const c_char, name: &str) -> bool {
        // SAFETY: names is null or a static NUL-terminated string from libav.
        let names = unsafe { owned(names) };
        names.split(',').any(|n| n == name)
    }

    fn has_demuxer(name: &str) -> bool {
        let mut state = std::ptr::null_mut();
        loop {
            // SAFETY: state starts null and is only advanced by this call.
            let format = unsafe { sys::av_demuxer_iterate(&mut state) };
            if format.is_null() {
                return false;
            }
            // SAFETY: non-null formats point to static AVInputFormat entries.
            if lists(unsafe { (*format).name }, name) {
                return true;
            }
        }
    }

    fn has_muxer(name: &str) -> bool {
        let mut state = std::ptr::null_mut();
        loop {
            // SAFETY: state starts null and is only advanced by this call.
            let format = unsafe { sys::av_muxer_iterate(&mut state) };
            if format.is_null() {
                return false;
            }
            // SAFETY: non-null formats point to static AVOutputFormat entries.
            if lists(unsafe { (*format).name }, name) {
                return true;
            }
        }
    }

    #[test]
    fn reports_the_linked_build() {
        let build = build_info();
        assert!(!build.version.is_empty(), "libavutil reported no version");
        assert!(
            !build.license.as_str().is_empty(),
            "libavutil reported no licence"
        );
        assert!(
            build.configuration.contains("--enable-shared"),
            "expected a shared build, got: {}",
            build.configuration
        );
    }

    #[test]
    fn decodes_common_import_formats() {
        for name in [
            "h264",
            "hevc",
            "vp8",
            "vp9",
            "libvpx-vp9",
            "libdav1d",
            "prores",
            "mpeg4",
            "mjpeg",
            "dnxhd",
            "ffv1",
            "png",
            "webp",
            "tiff",
            "bmp",
            "exr",
            "hdr",
            "gif",
            "aac",
            "mp3float",
            "opus",
            "vorbis",
            "flac",
            "ac3",
            "eac3",
            "alac",
            "pcm_u8",
            "pcm_s16le",
            "pcm_s24le",
            "pcm_f32le",
            "pcm_s16be",
            "pcm_f32be",
        ] {
            assert!(has_decoder(name), "missing decoder {name}");
        }
    }

    #[test]
    fn demuxes_common_import_formats() {
        for name in [
            "matroska",
            "webm",
            "mov",
            "mp4",
            "avi",
            "mpegts",
            "image2",
            "png_pipe",
            "jpeg_pipe",
            "gif",
            "wav",
            "aiff",
            "mp3",
            "flac",
            "ogg",
        ] {
            assert!(has_demuxer(name), "missing demuxer {name}");
        }
    }

    #[test]
    fn encodes_ffv1_av1_vp9_and_mjpeg_into_matroska_and_webm() {
        for name in ["ffv1", "libsvtav1", "libvpx-vp9", "mjpeg"] {
            assert!(has_encoder(name), "missing encoder {name}");
        }
        for name in ["matroska", "webm"] {
            assert!(has_muxer(name), "missing muxer {name}");
        }
    }

    #[test]
    fn encodes_opus_and_pcm_into_wav() {
        for name in ["libopus", "pcm_s16le", "pcm_f32le"] {
            assert!(has_encoder(name), "missing encoder {name}");
        }
        assert!(has_muxer("wav"), "missing muxer wav");
    }

    #[test]
    fn builds_only_what_the_engine_needs() {
        // ADR-0014: AAC comes with M9, from the operating system.
        assert!(!has_encoder("aac"));
        assert!(!has_encoder("libx264"));
        assert!(!has_muxer("mp4"));
        assert!(!has_decoder("no-such-decoder"));
    }

    #[test]
    fn scales_between_yuv_and_rgb() {
        // SAFETY: plain value arguments; these functions only read static tables.
        unsafe {
            assert!(sys::sws_isSupportedInput(AV_PIX_FMT_YUV420P) > 0);
            assert!(sys::sws_isSupportedOutput(AV_PIX_FMT_RGBA) > 0);
            assert!(sys::sws_isSupportedInput(AV_PIX_FMT_RGBA) > 0);
            assert!(sys::sws_isSupportedOutput(AV_PIX_FMT_YUV420P) > 0);
        }
    }
}
