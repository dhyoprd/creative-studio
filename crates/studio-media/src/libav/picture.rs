//! Decoding the pictures whose samples are numbers in linear light. libav gets
//! their bytes as they are: there is nothing around them to take apart.

use std::ffi::{CStr, CString};
use std::ptr;

use ffmpeg_sys_next as sys;
use half::f16;
use libc::c_int;
use studio_core::MediaError;

use super::decode::{Decoder, RawFrame, Received};
use super::demux::Packet;
use crate::linear::LinearPicture;

/// The most pixels that one may have: 8192 by 8192. Each takes 16 bytes, and
/// several copies of them are there at times.
pub(crate) const MAX_PICTURE_PIXELS: u64 = 1 << 26;

/// What a file of one picture is in, and what of it to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PictureCodec {
    OpenExr {
        /// Whose channels, by the name before theirs. Empty for those without.
        layer: String,
    },
    Radiance,
}

impl PictureCodec {
    pub(super) fn id(&self) -> sys::AVCodecID {
        match self {
            PictureCodec::OpenExr { .. } => sys::AVCodecID::AV_CODEC_ID_EXR,
            PictureCodec::Radiance => sys::AVCodecID::AV_CODEC_ID_RADIANCE_HDR,
        }
    }

    /// What its decoder is told, by libav's names.
    pub(super) fn options(&self) -> Vec<(&'static CStr, CString)> {
        match self {
            PictureCodec::OpenExr { layer } => {
                // A name ends at the first zero, in a file too.
                let layer = CString::new(layer.clone()).unwrap_or_default();
                vec![(c"layer", layer)]
            }
            PictureCodec::Radiance => Vec::new(),
        }
    }
}

/// Decodes `file`, which is a whole picture in `codec`, or `name` to people.
pub(crate) fn decode_picture(
    codec: &PictureCodec,
    name: &str,
    file: &[u8],
) -> Result<LinearPicture, MediaError> {
    let undecoded = |why: &dyn std::fmt::Display| MediaError::Unsupported {
        reason: format!("it looks like {name} but does not decode: {why}"),
    };
    let explained = |error: MediaError| match error {
        MediaError::Decode { reason } => undecoded(&reason),
        error => error,
    };
    let mut decoder = Decoder::of_picture(codec, name, MAX_PICTURE_PIXELS)?;
    let packet = Packet::of(file).ok_or_else(|| undecoded(&"it is too large"))?;
    let mut frame = RawFrame::new();
    decoder.send(Some(&packet)).map_err(explained)?;
    decoder.send(None).map_err(explained)?;
    match decoder.receive(&mut frame).map_err(explained)? {
        Received::Frame => read(&frame, decoder.pixel_format()).map_err(|why| undecoded(&why)),
        _ => Err(undecoded(&"there is no picture in it")),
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

/// Two of these are no number, and not the one that programs write for none.
/// Four are more light than there is.
const UNREAD: u8 = 0x7F;

/// Where a frame keeps the numbers of one channel.
struct Channel {
    plane: usize,
    offset: usize,
    step: usize,
    size: usize,
}

/// The numbers of one row of a channel.
struct Row<'a> {
    channel: &'a Channel,
    bytes: &'a [u8],
}

impl Channel {
    /// Its numbers in row `y` of `frame`, a decoded one that has it.
    fn row<'a>(&'a self, frame: &'a RawFrame, y: usize) -> Row<'a> {
        let raw = frame.get();
        // SAFETY: libav filled `height` rows of `width` numbers, `step` apart
        // from `offset` on, in each channel's plane. The rows of its own
        // buffers run downwards.
        let bytes = unsafe {
            let start = raw.data[self.plane].add(y * raw.linesize[self.plane] as usize);
            std::slice::from_raw_parts(start, raw.width as usize * self.step)
        };
        Row {
            channel: self,
            bytes,
        }
    }
}

impl Row<'_> {
    /// The number at `x`, which has to be there.
    fn at(&self, x: usize) -> Result<f32, String> {
        let Channel {
            step, offset, size, ..
        } = *self.channel;
        let bytes = &self.bytes[x * step + offset..][..size];
        let missing = || "a part of it is missing or damaged".to_owned();
        if bytes.iter().all(|byte| *byte == UNREAD) {
            return Err(missing());
        }
        match *bytes {
            [a, b] => Ok(f16::from_ne_bytes([a, b]).to_f32()),
            [a, b, c, d] => Ok(f32::from_ne_bytes([a, b, c, d])),
            _ => Err(missing()),
        }
    }
}

/// The channels of samples of `format`, which are numbers.
fn channels(format: sys::AVPixelFormat) -> Result<Vec<Channel>, String> {
    // SAFETY: looks `format` up in a static table, and is null if it isn't
    // there.
    let layout = unsafe { sys::av_pix_fmt_desc_get(format).as_ref() };
    let layout = layout.ok_or("its samples are of no known kind")?;
    if layout.flags & sys::AV_PIX_FMT_FLAG_FLOAT as u64 == 0 {
        return Err("its samples are whole numbers, and say nothing of brightness".to_owned());
    }
    let channels = layout.comp[..usize::from(layout.nb_components)].iter();
    let channels = channels.map(|channel| Channel {
        plane: channel.plane as usize,
        offset: channel.offset as usize,
        step: channel.step as usize,
        size: channel.depth as usize / 8,
    });
    Ok(channels.collect())
}

/// What `frame`, whose samples are of `format`, shows.
fn read(frame: &RawFrame, format: sys::AVPixelFormat) -> Result<LinearPicture, String> {
    let channels = channels(format)?;
    let (colors, alpha) = match &channels[..] {
        [gray] => ([gray; 3], None),
        [gray, alpha] => ([gray; 3], Some(alpha)),
        [r, g, b] => ([r, g, b], None),
        [r, g, b, alpha] => ([r, g, b], Some(alpha)),
        _ => return Err("its samples are of no known kind".to_owned()),
    };
    let raw = frame.get();
    let (width, height) = (raw.width as usize, raw.height as usize);
    let mut pixels = Vec::new();
    (pixels.try_reserve_exact(width * height)).map_err(|_| "there is too little memory for it")?;
    for y in 0..height {
        let colors = colors.map(|color| color.row(frame, y));
        let alpha = alpha.map(|alpha| alpha.row(frame, y));
        for x in 0..width {
            let [r, g, b] = &colors;
            let light = [r.at(x)?, g.at(x)?, b.at(x)?];
            pixels.push(match &alpha {
                Some(alpha) => crate::linear::straight(light, alpha.at(x)?),
                None => [light[0], light[1], light[2], 1.0],
            });
        }
    }
    Ok(LinearPicture::new(
        raw.width as u32,
        raw.height as u32,
        pixels,
    ))
}
