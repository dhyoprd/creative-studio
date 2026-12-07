//! The narrow safe wrapper over `ffmpeg-sys-next` (ADR-0013). This module is
//! the only place in the workspace that calls libav, and the only one allowed
//! `unsafe`.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr;

use ffmpeg_sys_next as sys;

use crate::License;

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

/// A kind of libav component, looked up by its libav name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component {
    Decoder,
    Encoder,
    Demuxer,
    Muxer,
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

/// Whether the linked libav registers a component with this name.
pub fn has(component: Component, name: &str) -> bool {
    let Ok(c_name) = CString::new(name) else {
        return false;
    };
    // SAFETY: c_name is a valid NUL-terminated string that outlives each call.
    // The lookups only read libav's static component tables.
    unsafe {
        match component {
            Component::Decoder => !sys::avcodec_find_decoder_by_name(c_name.as_ptr()).is_null(),
            Component::Encoder => !sys::avcodec_find_encoder_by_name(c_name.as_ptr()).is_null(),
            Component::Demuxer => any_named(name, |opaque| {
                let format = sys::av_demuxer_iterate(opaque);
                (!format.is_null()).then(|| (*format).name)
            }),
            Component::Muxer => any_named(name, |opaque| {
                let format = sys::av_muxer_iterate(opaque);
                (!format.is_null()).then(|| (*format).name)
            }),
        }
    }
}

/// Whether swscale can convert between these pixel formats, named as libav
/// names them (`yuv420p`, `rgba`, ...).
pub fn can_scale(from: &str, to: &str) -> bool {
    let (Some(from), Some(to)) = (pixel_format(from), pixel_format(to)) else {
        return false;
    };
    // SAFETY: both are valid pixel formats returned by av_get_pix_fmt.
    unsafe { sys::sws_isSupportedInput(from) > 0 && sys::sws_isSupportedOutput(to) > 0 }
}

fn pixel_format(name: &str) -> Option<sys::AVPixelFormat> {
    let c_name = CString::new(name).ok()?;
    // SAFETY: c_name is a valid NUL-terminated string that outlives the call.
    let format = unsafe { sys::av_get_pix_fmt(c_name.as_ptr()) };
    (format != sys::AVPixelFormat::AV_PIX_FMT_NONE).then_some(format)
}

/// Walks one of libav's format registries with `next`, which advances the
/// iterator state and returns the next format's comma-separated name list, and
/// reports whether any format lists `name`.
///
/// # Safety
///
/// `next` must call an `av_*_iterate` function with the opaque state it is
/// given, and return a pointer to that format's static name string.
unsafe fn any_named(
    name: &str,
    mut next: impl FnMut(*mut *mut c_void) -> Option<*const c_char>,
) -> bool {
    let mut opaque: *mut c_void = ptr::null_mut();
    while let Some(names) = next(&mut opaque) {
        if names.is_null() {
            continue;
        }
        // SAFETY: format names are static NUL-terminated strings (caller contract).
        let names = unsafe { CStr::from_ptr(names) };
        if names
            .to_bytes()
            .split(|&b| b == b',')
            .any(|n| n == name.as_bytes())
        {
            return true;
        }
    }
    false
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
