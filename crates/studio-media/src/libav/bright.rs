//! Decoding the pictures whose samples are numbers in linear light. libav gets
//! their bytes as they are: there is nothing around them to take apart.

use std::ptr;

use ffmpeg_sys_next as sys;
use half::f16;
use libc::c_int;
use studio_core::MediaError;

use super::decode::{Decoder, RawFrame, Received};
use super::demux::Packet;
use super::error_text;
use crate::bright;
use crate::linear::Linear;

/// The most pixels that one may have: 16384 by 8192. Each takes 16 bytes.
pub(crate) const MAX_BRIGHT_PIXELS: u64 = 1 << 27;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrightCodec {
    OpenExr,
    Radiance,
}

/// Decodes `file`, which is a whole picture of `codec`.
pub(crate) fn decode_bright(codec: BrightCodec, file: &[u8]) -> Result<Linear, MediaError> {
    let name = bright::name(codec);
    let unsupported = |reason: String| MediaError::Unsupported { reason };
    let wrong = |why: &dyn std::fmt::Display| {
        unsupported(format!("it looks like {name} but does not decode: {why}"))
    };
    let id = match codec {
        BrightCodec::OpenExr => sys::AVCodecID::AV_CODEC_ID_EXR,
        BrightCodec::Radiance => sys::AVCodecID::AV_CODEC_ID_RADIANCE_HDR,
    };
    let mut decoder = Decoder::of_picture(id, name, MAX_BRIGHT_PIXELS)?;
    let packet = Packet::of(file).ok_or_else(|| wrong(&"it is too large"))?;
    let refused = |error: MediaError| match error {
        // Nothing but a size over the limit is invalid to these decoders.
        MediaError::Decode { reason } if reason == error_text(sys::AVERROR(libc::EINVAL)) => {
            unsupported(bright::too_large())
        }
        MediaError::Decode { reason } => wrong(&reason),
        error => error,
    };
    let mut frame = RawFrame::new();
    decoder.send(Some(&packet)).map_err(refused)?;
    decoder.send(None).map_err(refused)?;
    match decoder.receive(&mut frame).map_err(refused)? {
        Received::Frame => read(&frame, decoder.pixel_format()).map_err(|why| wrong(&why)),
        _ => Err(wrong(&"there is no picture in it")),
    }
}

/// Takes every buffer from libav, filled with what no picture holds: a decoder
/// of pictures says nothing of a part that it couldn't read.
///
/// # Safety
///
/// As [`sys::avcodec_default_get_buffer2`], which it stands in for.
pub(super) unsafe extern "C" fn marked_buffer(
    ctx: *mut sys::AVCodecContext,
    frame: *mut sys::AVFrame,
    flags: c_int,
) -> c_int {
    // SAFETY: the arguments are the caller's.
    let got = unsafe { sys::avcodec_default_get_buffer2(ctx, frame, flags) };
    if got >= 0 {
        // SAFETY: on success every buffer that is there is writable for its
        // size, and nobody reads it yet.
        unsafe {
            for buffer in (*frame).buf {
                if !buffer.is_null() {
                    ptr::write_bytes((*buffer).data, UNREAD, (*buffer).size);
                }
            }
        }
    }
    got
}

/// Four, or two, of these are no number.
const UNREAD: u8 = 0xFF;

/// Where a frame keeps the numbers of one channel.
struct Channel {
    plane: usize,
    offset: usize,
    step: usize,
    size: usize,
}

/// What `frame`, whose samples are of `format`, shows. Its alpha is taken out of
/// its colours.
fn read(frame: &RawFrame, format: sys::AVPixelFormat) -> Result<Linear, String> {
    let raw = frame.get();
    // SAFETY: looks `format` up in a static table, and is null if it isn't
    // there.
    let layout = unsafe { sys::av_pix_fmt_desc_get(format).as_ref() };
    let layout = layout.ok_or("its samples are of no known kind")?;
    if layout.flags & sys::AV_PIX_FMT_FLAG_FLOAT as u64 == 0 {
        return Err("its samples are whole numbers, and say nothing of brightness".to_owned());
    }
    let channels: Vec<Channel> = layout.comp[..usize::from(layout.nb_components)]
        .iter()
        .map(|channel| Channel {
            plane: channel.plane as usize,
            offset: channel.offset as usize,
            step: channel.step as usize,
            size: channel.depth as usize / 8,
        })
        .collect();
    let (colors, alpha) = match &channels[..] {
        [gray] => ([gray; 3], None),
        [gray, alpha] => ([gray; 3], Some(alpha)),
        [r, g, b] => ([r, g, b], None),
        [r, g, b, alpha] => ([r, g, b], Some(alpha)),
        _ => return Err("its samples are of no known kind".to_owned()),
    };
    let (width, height) = (raw.width as usize, raw.height as usize);
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        let row = |channel: &Channel| {
            // SAFETY: libav filled `height` rows of `width` samples, `step`
            // apart from `offset` on, in each channel's plane. The rows of its
            // own buffers run downwards.
            unsafe {
                let start = raw.data[channel.plane].add(y * raw.linesize[channel.plane] as usize);
                std::slice::from_raw_parts(start, width * channel.step)
            }
        };
        let color_rows = colors.map(row);
        let alpha_row = alpha.map(row);
        for x in 0..width {
            let at = |channel: &Channel, row: &[u8]| {
                number(&row[x * channel.step + channel.offset..][..channel.size])
            };
            let [r, g, b] = [0, 1, 2].map(|i| at(colors[i], color_rows[i]));
            let (Some(r), Some(g), Some(b)) = (r, g, b) else {
                return Err("a part of it is missing or damaged".to_owned());
            };
            let opaque = alpha.zip(alpha_row).and_then(|(alpha, row)| at(alpha, row));
            pixels.push(match opaque {
                // What can't be seen through at all but still shines, does.
                Some(0.0) => [r, g, b, 0.0],
                Some(share) => [r / share, g / share, b / share, share],
                None => [r, g, b, 1.0],
            });
        }
    }
    Ok(Linear::new(raw.width as u32, raw.height as u32, pixels))
}

/// The number in `bytes`, or `None` if nobody wrote it.
fn number(bytes: &[u8]) -> Option<f32> {
    if bytes.iter().all(|byte| *byte == UNREAD) {
        return None;
    }
    match *bytes {
        [a, b] => Some(f16::from_ne_bytes([a, b]).to_f32()),
        [a, b, c, d] => Some(f32::from_ne_bytes([a, b, c, d])),
        _ => None,
    }
}
