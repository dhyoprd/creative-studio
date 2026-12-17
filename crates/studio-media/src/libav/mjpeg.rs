//! Encoding packed NV12 pictures as JPEG, for playback proxies.

use std::ffi::CString;
use std::ptr;

use ffmpeg_sys_next as sys;
use libc::c_int;
use studio_core::{MediaError, YuvMatrix};

use super::error_text;
use super::scale::sws_matrix;

fn encode_error(what: &str, code: c_int) -> MediaError {
    MediaError::Encode {
        reason: format!("{what}: {}", error_text(code)),
    }
}

/// Encodes packed NV12 frames as single JPEG pictures with libav's native
/// `mjpeg` encoder.
pub(crate) struct MjpegEncoder {
    codec: *mut sys::AVCodecContext,
    scaler: *mut sys::SwsContext,
    frame: *mut sys::AVFrame,
    packet: *mut sys::AVPacket,
    width: c_int,
    height: c_int,
    index: i64,
}

// SAFETY: an `MjpegEncoder` owns every libav object it points at, used by one
// thread at a time through `&mut self`.
unsafe impl Send for MjpegEncoder {}

impl MjpegEncoder {
    /// Creates an encoder for packed NV12 frames of `width` by `height`,
    /// limited range with `matrix`.
    pub(crate) fn new(
        width: u32,
        height: u32,
        matrix: YuvMatrix,
    ) -> Result<MjpegEncoder, MediaError> {
        let too_large = |reason: String| MediaError::Encode { reason };
        let width_int = c_int::try_from(width)
            .map_err(|_| too_large(format!("a width of {width} is too large")))?;
        let height_int = c_int::try_from(height)
            .map_err(|_| too_large(format!("a height of {height} is too large")))?;
        // Full-range YUV 4:2:0 requires even dimensions; 4:4:4 takes any size.
        let pixel_format = if width.is_multiple_of(2) && height.is_multiple_of(2) {
            sys::AVPixelFormat::AV_PIX_FMT_YUVJ420P
        } else {
            sys::AVPixelFormat::AV_PIX_FMT_YUVJ444P
        };
        let encoder_name = CString::new("mjpeg").expect("no NUL");
        // SAFETY: a static name; null if this build lacks the encoder.
        let codec = unsafe { sys::avcodec_find_encoder_by_name(encoder_name.as_ptr()) };
        if codec.is_null() {
            return Err(MediaError::Encode {
                reason: "this engine has no mjpeg encoder".to_owned(),
            });
        }
        let mut encoder = MjpegEncoder {
            codec: ptr::null_mut(),
            scaler: ptr::null_mut(),
            frame: ptr::null_mut(),
            packet: ptr::null_mut(),
            width: width_int,
            height: height_int,
            index: 0,
        };

        // SAFETY: `codec` is a registered encoder; allocations are checked.
        unsafe {
            encoder.codec = sys::avcodec_alloc_context3(codec);
            assert!(
                !encoder.codec.is_null(),
                "out of memory allocating an encoder"
            );
            encoder.packet = sys::av_packet_alloc();
            assert!(
                !encoder.packet.is_null(),
                "out of memory allocating a packet"
            );
            let ctx = &mut *encoder.codec;
            ctx.width = width_int;
            ctx.height = height_int;
            ctx.pix_fmt = pixel_format;
            ctx.time_base = sys::AVRational { num: 1, den: 25 };
            ctx.framerate = sys::AVRational { num: 25, den: 1 };
            ctx.thread_count = 0;
            // JPEG carries no matrix tag here, and ProxyStream decodes these
            // pictures as BT.601, so encode full-range BT.601 below.
            ctx.colorspace = sys::AVColorSpace::AVCOL_SPC_SMPTE170M;
            ctx.color_range = sys::AVColorRange::AVCOL_RANGE_JPEG;
        }

        // SAFETY: `codec` was allocated for this encoder and is not yet open.
        let opened = unsafe { sys::avcodec_open2(encoder.codec, codec, ptr::null_mut()) };
        if opened < 0 {
            return Err(encode_error("cannot open the mjpeg encoder", opened));
        }

        // SAFETY: plain allocation, then a buffer for the encoder's size and
        // pixel format.
        unsafe {
            encoder.frame = sys::av_frame_alloc();
            assert!(!encoder.frame.is_null(), "out of memory allocating a frame");
            (*encoder.frame).width = width_int;
            (*encoder.frame).height = height_int;
            (*encoder.frame).format = pixel_format as c_int;
            (*encoder.frame).colorspace = (*encoder.codec).colorspace;
            (*encoder.frame).color_range = (*encoder.codec).color_range;
            let buffered = sys::av_frame_get_buffer(encoder.frame, 0);
            if buffered < 0 {
                return Err(encode_error("cannot allocate a frame", buffered));
            }
        }

        let flags = sys::SwsFlags::SWS_BILINEAR as c_int | sys::SwsFlags::SWS_ACCURATE_RND as c_int;
        // SAFETY: plain values; no filters or parameters.
        encoder.scaler = unsafe {
            sys::sws_getContext(
                width_int,
                height_int,
                sys::AVPixelFormat::AV_PIX_FMT_NV12,
                width_int,
                height_int,
                pixel_format,
                flags,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if encoder.scaler.is_null() {
            return Err(MediaError::Encode {
                reason: format!("cannot convert NV12 frames to {pixel_format:?}"),
            });
        }
        // NV12 is limited range in `matrix`; ProxyStream decodes the JPEG with
        // the `image` crate and its Converter::rgba interprets RGB as BT.601,
        // so convert the source matrix to full-range BT.601 here.
        // SAFETY: a fresh context and static tables.
        unsafe {
            let source = sys::sws_getCoefficients(sws_matrix(matrix));
            let destination = sys::sws_getCoefficients(sys::SWS_CS_ITU601);
            sys::sws_setColorspaceDetails(
                encoder.scaler,
                source,
                0,
                destination,
                1,
                0,
                1 << 16,
                1 << 16,
            );
        }

        Ok(encoder)
    }

    /// Encodes one packed, limited-range NV12 frame as JPEG bytes.
    pub(crate) fn encode_nv12(&mut self, data: &[u8]) -> Result<Vec<u8>, MediaError> {
        let (width, height) = (self.width, self.height);
        let (w, h) = (width as usize, height as usize);
        let expected = w * h + 2 * w.div_ceil(2) * h.div_ceil(2);
        if data.len() != expected {
            return Err(MediaError::Encode {
                reason: format!(
                    "an NV12 frame of {width}x{height} is {expected} bytes, got {}",
                    data.len()
                ),
            });
        }
        let base = data.as_ptr();
        // SAFETY: `data` holds `w * h` luma bytes followed by interleaved
        // chroma samples, as the length check guarantees.
        let planes: [*const u8; 4] = [base, unsafe { base.add(w * h) }, ptr::null(), ptr::null()];
        let strides: [c_int; 4] = [width, 2 * ((width + 1) / 2), 0, 0];
        // SAFETY: the planes describe a packed picture of the encoder's size
        // and input layout, and `frame` was allocated for the codec's.
        unsafe {
            let writable = sys::av_frame_make_writable(self.frame);
            if writable < 0 {
                return Err(encode_error("cannot reuse the frame", writable));
            }
            let scaled = sys::sws_scale(
                self.scaler,
                planes.as_ptr(),
                strides.as_ptr(),
                0,
                height,
                (*self.frame).data.as_ptr(),
                (*self.frame).linesize.as_ptr(),
            );
            if scaled < 0 {
                return Err(encode_error("cannot convert the frame", scaled));
            }
            (*self.frame).pts = self.index;
            (*self.frame).duration = 1;
        }

        // SAFETY: the encoder is open and `frame` is ours.
        let sent = unsafe { sys::avcodec_send_frame(self.codec, self.frame) };
        if sent < 0 {
            return Err(encode_error("cannot encode the frame", sent));
        }
        let mut output = None;
        loop {
            // SAFETY: the encoder is open and the packet ours.
            let received = unsafe { sys::avcodec_receive_packet(self.codec, self.packet) };
            if received == sys::AVERROR(libc::EAGAIN) || received == sys::AVERROR_EOF {
                break;
            }
            if received < 0 {
                return Err(encode_error("cannot encode the frame", received));
            }
            // SAFETY: the packet holds what the encoder just returned; copy
            // its bytes, then release it.
            let bytes = unsafe {
                let packet = &*self.packet;
                let len = packet.size.max(0) as usize;
                let bytes = if packet.data.is_null() || len == 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(packet.data, len).to_vec()
                };
                sys::av_packet_unref(self.packet);
                bytes
            };
            if output.is_some() {
                return Err(MediaError::Encode {
                    reason: "the mjpeg encoder produced more than one packet for one frame"
                        .to_owned(),
                });
            }
            output = Some(bytes);
        }
        let bytes = output.ok_or_else(|| MediaError::Encode {
            reason: "the mjpeg encoder produced no frame".to_owned(),
        })?;
        if bytes.is_empty() {
            return Err(MediaError::Encode {
                reason: "the mjpeg encoder produced an empty frame".to_owned(),
            });
        }
        self.index += 1;
        Ok(bytes)
    }
}

impl Drop for MjpegEncoder {
    fn drop(&mut self) {
        // SAFETY: each pointer is null or was allocated in `new`, and is
        // freed once here.
        unsafe {
            sys::sws_freeContext(self.scaler);
            sys::av_frame_free(&mut self.frame);
            sys::av_packet_free(&mut self.packet);
            sys::avcodec_free_context(&mut self.codec);
        }
    }
}
