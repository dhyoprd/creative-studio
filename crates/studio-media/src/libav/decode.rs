//! Decoding a stream's packets into frames.

use std::ptr;

use ffmpeg_sys_next as sys;
use studio_core::MediaError;

use super::demux::{Input, Packet};
use super::error_text;
use super::picture::{PictureCodec, marked_buffer};
use crate::Decoding;

/// A decoder for one video or audio stream.
pub(crate) struct Decoder {
    ctx: *mut sys::AVCodecContext,
}

// SAFETY: a `Decoder` owns its codec context outright, used by one thread
// at a time through `&mut self`.
unsafe impl Send for Decoder {}

/// What [`Decoder::receive`] got.
pub(crate) enum Received {
    Frame,
    /// The decoder needs another packet first.
    NeedsInput,
    /// Every frame has been returned since the last flush.
    Ended,
}

impl Decoder {
    /// Opens a decoder for `input`'s stream. Only software decoding
    /// exists in M1; hardware decoding is another [`Decoding`] variant.
    pub(crate) fn open(input: &Input, decoding: Decoding) -> Result<Decoder, MediaError> {
        let stream = input.av_stream();
        let unsupported = |reason: String| MediaError::Unsupported { reason };
        // SAFETY: `codecpar` is valid for the open input's streams.
        let codec = unsafe { sys::avcodec_find_decoder((*stream.codecpar).codec_id) };
        if codec.is_null() {
            return Err(unsupported(format!(
                "this engine has no {} decoder",
                input.codec_name()
            )));
        }
        let decoder = Decoder::of(codec);
        let ctx = decoder.ctx;
        // SAFETY: `ctx` is freshly allocated and `codecpar` valid.
        let copied = unsafe { sys::avcodec_parameters_to_context(ctx, stream.codecpar) };
        if copied < 0 {
            return Err(unsupported(error_text(copied)));
        }
        // SAFETY: `ctx` is ours and not yet opened.
        unsafe {
            (*ctx).pkt_timebase = stream.time_base;
            match decoding {
                // Let libav pick a thread count for the machine.
                Decoding::Software => (*ctx).thread_count = 0,
            }
        }
        decoder.opened(codec)
    }

    /// A decoder for one picture of at most `most` pixels, whose bytes come in
    /// one packet. What it can't read of the picture it leaves marked, see
    /// [`marked_buffer`].
    pub(super) fn of_picture(
        picture: &PictureCodec,
        name: &str,
        most: u64,
    ) -> Result<Decoder, MediaError> {
        // SAFETY: looks the id up in a static table.
        let codec = unsafe { sys::avcodec_find_decoder(picture.id()) };
        if codec.is_null() {
            return Err(MediaError::Unsupported {
                reason: format!("this engine has no {name} decoder"),
            });
        }
        let decoder = Decoder::of(codec);
        // SAFETY: the context is ours and not yet opened.
        unsafe {
            (*decoder.ctx).thread_count = 0;
            // One picture has no others to be decoded beside.
            (*decoder.ctx).thread_type = sys::FF_THREAD_SLICE;
            (*decoder.ctx).max_pixels = most as i64;
            (*decoder.ctx).get_buffer2 = Some(marked_buffer);
        }
        for (option, value) in picture.options() {
            // SAFETY: the decoder's own options are where its context points to,
            // and it copies both strings.
            let set = unsafe {
                sys::av_opt_set((*decoder.ctx).priv_data, option.as_ptr(), value.as_ptr(), 0)
            };
            if set < 0 {
                return Err(MediaError::Unsupported {
                    reason: error_text(set),
                });
            }
        }
        decoder.opened(codec)
    }

    /// A context for `codec`, a registered decoder, which isn't opened yet.
    fn of(codec: *const sys::AVCodec) -> Decoder {
        // SAFETY: `codec` is a registered decoder.
        let ctx = unsafe { sys::avcodec_alloc_context3(codec) };
        assert!(!ctx.is_null(), "out of memory allocating a decoder");
        Decoder { ctx }
    }

    /// The same, opened for the `codec` that it was made for.
    fn opened(self, codec: *const sys::AVCodec) -> Result<Decoder, MediaError> {
        // SAFETY: the context was allocated for `codec`; no options are passed.
        let opened = unsafe { sys::avcodec_open2(self.ctx, codec, ptr::null_mut()) };
        if opened < 0 {
            return Err(MediaError::Unsupported {
                reason: error_text(opened),
            });
        }
        Ok(self)
    }

    /// Sends a packet, or `None` to drain the decoder at the end of input.
    pub(crate) fn send(&mut self, packet: Option<&Packet>) -> Result<(), MediaError> {
        let packet = packet.map_or(ptr::null(), |p| p.0.cast_const());
        // SAFETY: `ctx` is an open decoder; a null packet starts draining.
        let sent = unsafe { sys::avcodec_send_packet(self.ctx, packet) };
        // EOF: already draining, which is where a null packet leads anyway.
        if sent < 0 && sent != sys::AVERROR_EOF {
            return Err(MediaError::Decode {
                reason: error_text(sent),
            });
        }
        Ok(())
    }

    /// Takes the next decoded frame into `frame`, if one is ready.
    pub(crate) fn receive(&mut self, frame: &mut RawFrame) -> Result<Received, MediaError> {
        // SAFETY: both are valid; libav unrefs `frame` before filling it.
        let received = unsafe { sys::avcodec_receive_frame(self.ctx, frame.0) };
        match received {
            0 => Ok(Received::Frame),
            r if r == sys::AVERROR(libc::EAGAIN) => Ok(Received::NeedsInput),
            sys::AVERROR_EOF => Ok(Received::Ended),
            r => Err(MediaError::Decode {
                reason: error_text(r),
            }),
        }
    }

    /// The pixel format of the frames it decodes.
    pub(super) fn pixel_format(&self) -> sys::AVPixelFormat {
        // SAFETY: `ctx` is an open decoder.
        unsafe { (*self.ctx).pix_fmt }
    }

    /// Drops everything buffered, as after a seek.
    pub(crate) fn flush(&mut self) {
        // SAFETY: `ctx` is an open decoder.
        unsafe { sys::avcodec_flush_buffers(self.ctx) };
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: allocated by avcodec_alloc_context3 and freed once.
        unsafe { sys::avcodec_free_context(&mut self.ctx) };
    }
}

/// Where a channel is heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Speaker {
    Left,
    Right,
    Centre,
    /// Beside or behind the listener.
    SurroundLeft,
    SurroundRight,
    SurroundCentre,
    /// A subwoofer.
    LowFrequency,
    /// The container doesn't say, or it is somewhere rarer.
    Elsewhere,
}

/// A decoded frame in libav's own layout.
pub(crate) struct RawFrame(pub(super) *mut sys::AVFrame);

// SAFETY: a `RawFrame` owns its AVFrame outright.
unsafe impl Send for RawFrame {}

impl RawFrame {
    pub(crate) fn new() -> RawFrame {
        // SAFETY: plain allocation; null only when out of memory.
        let frame = unsafe { sys::av_frame_alloc() };
        assert!(!frame.is_null(), "out of memory allocating a frame");
        RawFrame(frame)
    }

    pub(super) fn get(&self) -> &sys::AVFrame {
        // SAFETY: allocated in `new` and freed only on drop.
        unsafe { &*self.0 }
    }

    /// Its presentation time in the stream's time base, as libav best
    /// estimates it.
    pub(crate) fn timestamp(&self) -> Option<i64> {
        let frame = self.get();
        [frame.best_effort_timestamp, frame.pts]
            .into_iter()
            .find(|&t| t != sys::AV_NOPTS_VALUE)
    }

    /// The samples in each channel of an audio frame, without any padding the
    /// encoder added.
    pub(crate) fn samples(&self) -> u32 {
        u32::try_from(self.get().nb_samples).unwrap_or(0)
    }

    /// The samples a second in each channel of an audio frame.
    pub(crate) fn sample_rate(&self) -> u32 {
        u32::try_from(self.get().sample_rate).unwrap_or(0)
    }

    /// Where each channel of an audio frame is heard, in their order.
    pub(crate) fn speakers(&self) -> Vec<Speaker> {
        let layout = &self.get().ch_layout;
        let count = usize::try_from(layout.nb_channels).unwrap_or(0);
        let mut speakers = Vec::with_capacity(count);
        if layout.order == sys::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE {
            // SAFETY: a layout in native order holds a mask, whose bits are the
            // channels in their order. It is read as a number because a file
            // may set bits that no `AVChannel` names.
            let mask = unsafe { layout.u.mask };
            let named = (0..u64::BITS).filter(|bit| mask & 1 << bit != 0);
            speakers.extend(named.map(speaker_of));
        }
        speakers.resize(count, Speaker::Elsewhere);
        speakers
    }
}

/// Who plays the channel at `bit` of a native layout's mask.
fn speaker_of(bit: u32) -> Speaker {
    use sys::AVChannel::*;
    let is = |channels: &[sys::AVChannel]| channels.iter().any(|&channel| channel as u32 == bit);
    if is(&[AV_CHAN_FRONT_LEFT]) {
        Speaker::Left
    } else if is(&[AV_CHAN_FRONT_RIGHT]) {
        Speaker::Right
    } else if is(&[AV_CHAN_FRONT_CENTER]) {
        Speaker::Centre
    } else if is(&[AV_CHAN_BACK_LEFT, AV_CHAN_SIDE_LEFT]) {
        Speaker::SurroundLeft
    } else if is(&[AV_CHAN_BACK_RIGHT, AV_CHAN_SIDE_RIGHT]) {
        Speaker::SurroundRight
    } else if is(&[AV_CHAN_BACK_CENTER]) {
        Speaker::SurroundCentre
    } else if is(&[AV_CHAN_LOW_FREQUENCY, AV_CHAN_LOW_FREQUENCY_2]) {
        Speaker::LowFrequency
    } else {
        Speaker::Elsewhere
    }
}

impl Drop for RawFrame {
    fn drop(&mut self) {
        // SAFETY: allocated by av_frame_alloc and freed once.
        unsafe { sys::av_frame_free(&mut self.0) };
    }
}
