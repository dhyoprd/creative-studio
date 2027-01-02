//! Encoding packed Frames and muxing them into Matroska or WebM.

use std::collections::HashMap;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::ptr;

use ffmpeg_sys_next as sys;
use libc::c_int;
use studio_core::{
    ColorRange, MediaError, PixelFormat, Rational, SoundFormat, VideoCodec, VideoEncoding,
    YuvMatrix,
};

use super::demux::c_path;
use super::error_text;
use super::scale::sws_matrix;
use super::sound::{SoundCodec, SoundStream};

fn encode_error(what: &str, code: c_int) -> MediaError {
    MediaError::Encode {
        reason: format!("{what}: {}", error_text(code)),
    }
}

/// How one codec is written: libav's encoder, its container and the
/// pixel format it is given, and the options that tune it.
struct Recipe {
    encoder: &'static str,
    muxer: &'static str,
    pixel_format: sys::AVPixelFormat,
    options: &'static [(&'static str, &'static str)],
}

/// The writer has refused the rest.
const NEVER: &str = "an Encoder is never made for these";

fn recipe(encoding: &VideoEncoding) -> Recipe {
    use sys::AVPixelFormat::*;
    let format = encoding.format;
    match encoding.codec {
        // Level 3: lossless, and the same bytes for the same frames whatever
        // the thread count, as the slices go by the size alone.
        VideoCodec::Ffv1 => Recipe {
            encoder: "ffv1",
            muxer: "matroska",
            pixel_format: match format {
                PixelFormat::Nv12 => AV_PIX_FMT_YUV420P,
                // FFV1's 8-bit RGB is packed; every target is little-endian.
                PixelFormat::Rgb8 => AV_PIX_FMT_BGR0,
                PixelFormat::Rgba8 => AV_PIX_FMT_BGRA,
                PixelFormat::Gray8 => AV_PIX_FMT_GRAY8,
                PixelFormat::P010 | PixelFormat::RgbaF32 => unreachable!("{NEVER}"),
            },
            // libav picks how many slices fit the size, but always at least
            // two rows of them, which the smallest pictures have no room for.
            // Up to this size it takes one slice (`ffv1enc.c`).
            options: if encoding.width <= 352 && encoding.height <= 288 {
                &[("level", "3"), ("slices", "1"), ("slicecrc", "1")]
            } else {
                &[("level", "3"), ("slicecrc", "1")]
            },
        },
        VideoCodec::Av1 => Recipe {
            encoder: "libsvtav1",
            muxer: "webm",
            pixel_format: AV_PIX_FMT_YUV420P,
            options: &[("preset", "10"), ("crf", "30")],
        },
        VideoCodec::Vp9 => Recipe {
            encoder: "libvpx-vp9",
            muxer: "webm",
            pixel_format: AV_PIX_FMT_YUV420P,
            options: &[
                ("deadline", "good"),
                ("cpu-used", "5"),
                ("crf", "30"),
                ("b", "0"),
                ("row-mt", "1"),
            ],
        },
        // Without `row-mt`, which lets the threads decide some of the bytes.
        VideoCodec::Vp9Fine => Recipe {
            encoder: "libvpx-vp9",
            muxer: "webm",
            pixel_format: AV_PIX_FMT_YUV420P,
            options: &[
                ("deadline", "good"),
                ("cpu-used", "5"),
                ("crf", "12"),
                ("b", "0"),
            ],
        },
    }
}

/// libav's layout for packed Frames of `format`.
fn input_format(format: PixelFormat) -> sys::AVPixelFormat {
    match format {
        PixelFormat::Nv12 => sys::AVPixelFormat::AV_PIX_FMT_NV12,
        PixelFormat::Rgb8 => sys::AVPixelFormat::AV_PIX_FMT_RGB24,
        PixelFormat::Rgba8 => sys::AVPixelFormat::AV_PIX_FMT_RGBA,
        PixelFormat::Gray8 => sys::AVPixelFormat::AV_PIX_FMT_GRAY8,
        PixelFormat::P010 | PixelFormat::RgbaF32 => unreachable!("{NEVER}"),
    }
}

fn color_space(matrix: YuvMatrix) -> sys::AVColorSpace {
    match matrix {
        YuvMatrix::Bt601 => sys::AVColorSpace::AVCOL_SPC_SMPTE170M,
        YuvMatrix::Bt709 => sys::AVColorSpace::AVCOL_SPC_BT709,
        YuvMatrix::Bt2020 => sys::AVColorSpace::AVCOL_SPC_BT2020_NCL,
    }
}

/// Whether libav's `format` stores RGB rather than YUV.
fn is_rgb(format: sys::AVPixelFormat) -> bool {
    use sys::AVPixelFormat::*;
    matches!(
        format,
        AV_PIX_FMT_BGR0 | AV_PIX_FMT_BGRA | AV_PIX_FMT_RGB24 | AV_PIX_FMT_RGBA
    )
}

/// An output file being encoded: one video stream, written frame by frame, and
/// maybe the sound that goes with it.
pub(crate) struct Encoder {
    file: PathBuf,
    format: *mut sys::AVFormatContext,
    codec: *mut sys::AVCodecContext,
    stream: *mut sys::AVStream,
    scaler: *mut sys::SwsContext,
    frame: *mut sys::AVFrame,
    packet: *mut sys::AVPacket,
    input: PixelFormat,
    width: c_int,
    height: c_int,
    /// How long the frames show that are still in the encoder, by when they
    /// start. Not every encoder passes it on.
    lengths: HashMap<i64, i64>,
    sound: Option<SoundStream>,
    /// This encoder created the file, so dropping it unfinished removes it.
    created: bool,
    /// The file is complete; dropping must not remove it.
    finished: bool,
}

// SAFETY: an `Encoder` owns every libav object it points at, used by one
// thread at a time through `&mut self`.
unsafe impl Send for Encoder {}

impl Encoder {
    /// Creates `file` and writes its header. Frames start and last whole
    /// multiples of `tick` seconds. `encoding` has been checked: its size and
    /// rate are non-zero.
    pub(crate) fn create(
        file: &Path,
        encoding: &VideoEncoding,
        tick: Rational,
        sound: Option<(SoundCodec, SoundFormat)>,
    ) -> Result<Encoder, MediaError> {
        // As many threads as libav thinks best.
        Encoder::with_threads(file, encoding, tick, sound, 0)
    }

    fn with_threads(
        file: &Path,
        encoding: &VideoEncoding,
        tick: Rational,
        sound: Option<(SoundCodec, SoundFormat)>,
        threads: c_int,
    ) -> Result<Encoder, MediaError> {
        let invalid = |reason: String| MediaError::InvalidRequest { reason };
        let width = c_int::try_from(encoding.width)
            .map_err(|_| invalid(format!("a width of {} is too large", encoding.width)))?;
        let height = c_int::try_from(encoding.height)
            .map_err(|_| invalid(format!("a height of {} is too large", encoding.height)))?;
        let rate = encoding.frame_rate;
        let rate_num = c_int::try_from(rate.num())
            .map_err(|_| invalid(format!("a frame rate of {rate} is out of range")))?;
        let rate_den = c_int::try_from(rate.den())
            .map_err(|_| invalid(format!("a frame rate of {rate} is out of range")))?;
        let time_base = match (c_int::try_from(tick.num()), c_int::try_from(tick.den())) {
            (Ok(num), Ok(den)) => sys::AVRational { num, den },
            _ => return Err(invalid(format!("a tick of {tick} s is out of range"))),
        };
        let path = c_path(file).ok_or_else(|| MediaError::Encode {
            reason: "libav can't take its path".to_owned(),
        })?;
        let recipe = recipe(encoding);
        let muxer = CString::new(recipe.muxer).expect("no NUL");
        let encoder_name = CString::new(recipe.encoder).expect("no NUL");

        let mut format = ptr::null_mut();
        // SAFETY: `format` is null so libav allocates it; the strings
        // outlive the call.
        let allocated = unsafe {
            sys::avformat_alloc_output_context2(
                &mut format,
                ptr::null(),
                muxer.as_ptr(),
                path.as_ptr(),
            )
        };
        if allocated < 0 || format.is_null() {
            return Err(encode_error("cannot set up the container", allocated));
        }
        let mut encoder = Encoder {
            file: file.to_owned(),
            format,
            codec: ptr::null_mut(),
            stream: ptr::null_mut(),
            scaler: ptr::null_mut(),
            frame: ptr::null_mut(),
            packet: ptr::null_mut(),
            input: encoding.format,
            width,
            height,
            lengths: HashMap::new(),
            sound: None,
            created: false,
            finished: false,
        };

        // SAFETY: a static name; null if this build lacks the encoder.
        let codec = unsafe { sys::avcodec_find_encoder_by_name(encoder_name.as_ptr()) };
        if codec.is_null() {
            return Err(MediaError::Encode {
                reason: format!("this engine has no {} encoder", recipe.encoder),
            });
        }
        // SAFETY: `codec` is a registered encoder and `format` is ours.
        unsafe {
            encoder.codec = sys::avcodec_alloc_context3(codec);
            assert!(
                !encoder.codec.is_null(),
                "out of memory allocating an encoder"
            );
            encoder.stream = sys::avformat_new_stream(format, ptr::null());
            assert!(
                !encoder.stream.is_null(),
                "out of memory allocating a stream"
            );
            encoder.packet = sys::av_packet_alloc();
            assert!(
                !encoder.packet.is_null(),
                "out of memory allocating a packet"
            );
        }

        let rgb = is_rgb(recipe.pixel_format);
        // Grey keeps every step there is. Only YUV has video's limited range.
        let is_full = rgb || recipe.pixel_format == sys::AVPixelFormat::AV_PIX_FMT_GRAY8;
        // SAFETY: `codec` is freshly allocated and not yet opened.
        unsafe {
            let ctx = &mut *encoder.codec;
            ctx.width = width;
            ctx.height = height;
            ctx.pix_fmt = recipe.pixel_format;
            ctx.time_base = time_base;
            ctx.framerate = sys::AVRational {
                num: rate_num,
                den: rate_den,
            };
            ctx.thread_count = threads;
            ctx.flags |= sys::AV_CODEC_FLAG_BITEXACT as c_int;
            if (*(*format).oformat).flags & sys::AVFMT_GLOBALHEADER as c_int != 0 {
                ctx.flags |= sys::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
            }
            ctx.colorspace = match rgb {
                true => sys::AVColorSpace::AVCOL_SPC_RGB,
                false => color_space(encoding.color.matrix),
            };
            ctx.color_range = match is_full {
                true => sys::AVColorRange::AVCOL_RANGE_JPEG,
                false => sys::AVColorRange::AVCOL_RANGE_MPEG,
            };
            (*format).flags |= sys::AVFMT_FLAG_BITEXACT as c_int;
        }

        let mut options = ptr::null_mut();
        for (key, value) in recipe.options {
            let key = CString::new(*key).expect("no NUL");
            let value = CString::new(*value).expect("no NUL");
            // SAFETY: libav copies both strings into the dictionary.
            unsafe { sys::av_dict_set(&mut options, key.as_ptr(), value.as_ptr(), 0) };
        }
        // SAFETY: `codec` was allocated for this encoder; libav consumes the
        // options it recognises and leaves the rest, which are freed after.
        let opened = unsafe {
            let opened = sys::avcodec_open2(encoder.codec, codec, &mut options);
            sys::av_dict_free(&mut options);
            opened
        };
        if opened == sys::AVERROR(libc::ENOSYS) {
            return Err(MediaError::Unsupported {
                reason: format!("{} has no way to write {width}x{height}", recipe.encoder),
            });
        }
        if opened < 0 {
            return Err(encode_error(
                &format!("cannot open the {} encoder", recipe.encoder),
                opened,
            ));
        }

        // SAFETY: the stream belongs to `format`, and the encoder is open.
        unsafe {
            let copied =
                sys::avcodec_parameters_from_context((*encoder.stream).codecpar, encoder.codec);
            if copied < 0 {
                return Err(encode_error("cannot describe the stream", copied));
            }
            (*encoder.stream).time_base = (*encoder.codec).time_base;
            (*encoder.stream).avg_frame_rate = (*encoder.codec).framerate;
        }

        if let Some((codec, made_as)) = sound {
            let channels = made_as.layout.channels() as u32;
            // SAFETY: `format` is ours, and its header isn't written yet.
            let added = unsafe { SoundStream::add(format, codec, made_as.sample_rate, channels)? };
            encoder.sound = Some(added);
            // Some encoders keep more than ten seconds of frames back, after
            // which the muxer would write the sound without them.
            // SAFETY: `format` is ours.
            unsafe { (*format).max_interleave_delta = 0 };
        }

        // SAFETY: plain allocation, then a buffer for the encoder's size and
        // pixel format.
        unsafe {
            encoder.frame = sys::av_frame_alloc();
            assert!(!encoder.frame.is_null(), "out of memory allocating a frame");
            (*encoder.frame).width = width;
            (*encoder.frame).height = height;
            (*encoder.frame).format = recipe.pixel_format as c_int;
            (*encoder.frame).colorspace = (*encoder.codec).colorspace;
            (*encoder.frame).color_range = (*encoder.codec).color_range;
            let buffered = sys::av_frame_get_buffer(encoder.frame, 0);
            if buffered < 0 {
                return Err(encode_error("cannot allocate a frame", buffered));
            }
        }

        let source = input_format(encoding.format);
        // SAFETY: plain values; same size in and out, so the flags only pick
        // exact rounding.
        encoder.scaler = unsafe {
            sys::sws_getContext(
                width,
                height,
                source,
                width,
                height,
                recipe.pixel_format,
                sys::SwsFlags::SWS_POINT as c_int
                    | sys::SwsFlags::SWS_ACCURATE_RND as c_int
                    | sys::SwsFlags::SWS_BITEXACT as c_int,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if encoder.scaler.is_null() {
            return Err(MediaError::Encode {
                reason: format!(
                    "cannot convert {:?} frames for {}",
                    encoding.format, recipe.encoder
                ),
            });
        }
        // YUV output is in the encoding's matrix, limited range: RGB is
        // converted into it and YUV keeps its samples. RGB repacked into RGB
        // needs no matrix, and grey stays as it is.
        if !is_full {
            let full_in = c_int::from(encoding.color.range == ColorRange::Full);
            // SAFETY: a fresh context and static tables.
            unsafe {
                let table = sys::sws_getCoefficients(sws_matrix(encoding.color.matrix));
                sys::sws_setColorspaceDetails(
                    encoder.scaler,
                    table,
                    full_in,
                    table,
                    c_int::from(is_full),
                    0,
                    1 << 16,
                    1 << 16,
                );
            }
        }

        // SAFETY: `format` is ours; `pb` is opened for writing and closed on
        // finish or drop.
        unsafe {
            let opened = sys::avio_open(
                &mut (*format).pb,
                path.as_ptr(),
                sys::AVIO_FLAG_WRITE as c_int,
            );
            if opened < 0 {
                return Err(encode_error("cannot create the file", opened));
            }
            encoder.created = true;
            let written = sys::avformat_write_header(format, ptr::null_mut());
            if written < 0 {
                return Err(encode_error("cannot write the header", written));
            }
        }
        Ok(encoder)
    }

    /// Encodes one packed picture in the input layout, as the frame that
    /// starts at `start` and shows for `length`, in ticks. `data` holds
    /// exactly one frame of the encoder's size.
    pub(crate) fn push(&mut self, start: i64, length: i64, data: &[u8]) -> Result<(), MediaError> {
        let (w, h) = (self.width as usize, self.height as usize);
        assert_eq!(data.len(), self.input.frame_len(w as u32, h as u32));
        let base = data.as_ptr();
        let (planes, strides): ([*const u8; 4], [c_int; 4]) = match self.input {
            PixelFormat::Nv12 => (
                // SAFETY: the chroma plane starts right after w * h luma bytes.
                [base, unsafe { base.add(w * h) }, ptr::null(), ptr::null()],
                [self.width, 2 * ((self.width + 1) / 2), 0, 0],
            ),
            PixelFormat::Rgb8 => (
                [base, ptr::null(), ptr::null(), ptr::null()],
                [self.width * 3, 0, 0, 0],
            ),
            PixelFormat::Rgba8 => (
                [base, ptr::null(), ptr::null(), ptr::null()],
                [self.width * 4, 0, 0, 0],
            ),
            PixelFormat::Gray8 => (
                [base, ptr::null(), ptr::null(), ptr::null()],
                [self.width, 0, 0, 0],
            ),
            PixelFormat::P010 | PixelFormat::RgbaF32 => unreachable!("{NEVER}"),
        };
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
                self.height,
                (*self.frame).data.as_ptr(),
                (*self.frame).linesize.as_ptr(),
            );
            if scaled < 0 {
                return Err(encode_error("cannot convert the frame", scaled));
            }
            (*self.frame).pts = start;
            (*self.frame).duration = length;
        }
        self.lengths.insert(start, length);
        self.send(self.frame)
    }

    /// Encodes interleaved samples, a whole number for each channel. Refused if
    /// the file was created without sound.
    pub(crate) fn push_sound(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        let without = || MediaError::InvalidRequest {
            reason: "the file was started without sound".to_owned(),
        };
        let sound = self.sound.as_mut().ok_or_else(without)?;
        sound.check(samples)?;
        // SAFETY: the stream was added to `format`, whose header is written.
        unsafe { sound.push(self.format, samples) }
    }

    /// Flushes the encoder, writes the trailer and closes the file.
    pub(crate) fn finish(mut self) -> Result<(), MediaError> {
        self.send(ptr::null_mut())?;
        if let Some(sound) = &mut self.sound {
            // SAFETY: as in `push_sound`.
            unsafe { sound.finish(self.format)? };
        }
        // SAFETY: the header was written in `create`; `pb` is open.
        unsafe {
            let trailer = sys::av_write_trailer(self.format);
            if trailer < 0 {
                return Err(encode_error("cannot write the trailer", trailer));
            }
            let closed = sys::avio_closep(&mut (*self.format).pb);
            if closed < 0 {
                return Err(encode_error("cannot close the file", closed));
            }
        }
        self.finished = true;
        Ok(())
    }

    /// Sends a frame, or null to drain, and muxes every packet that comes out.
    fn send(&mut self, frame: *mut sys::AVFrame) -> Result<(), MediaError> {
        // SAFETY: the encoder is open; `frame` is ours or null.
        let sent = unsafe { sys::avcodec_send_frame(self.codec, frame) };
        if sent < 0 {
            return Err(encode_error("cannot encode the frame", sent));
        }
        loop {
            // SAFETY: the encoder is open and the packet ours.
            let received = unsafe { sys::avcodec_receive_packet(self.codec, self.packet) };
            if received == sys::AVERROR(libc::EAGAIN) || received == sys::AVERROR_EOF {
                return Ok(());
            }
            if received < 0 {
                return Err(encode_error("cannot encode the frame", received));
            }
            // SAFETY: the packet holds what the encoder just returned; the
            // muxer takes its reference and resets it.
            let written = unsafe {
                let shows = self.lengths.remove(&(*self.packet).pts);
                (*self.packet).duration = shows.unwrap_or(1);
                sys::av_packet_rescale_ts(
                    self.packet,
                    (*self.codec).time_base,
                    (*self.stream).time_base,
                );
                (*self.packet).stream_index = (*self.stream).index;
                sys::av_interleaved_write_frame(self.format, self.packet)
            };
            if written < 0 {
                return Err(encode_error("cannot write the frame", written));
            }
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: each pointer is null or was allocated in `create`, and is
        // freed once here.
        unsafe {
            sys::sws_freeContext(self.scaler);
            sys::av_frame_free(&mut self.frame);
            sys::av_packet_free(&mut self.packet);
            sys::avcodec_free_context(&mut self.codec);
            if !(*self.format).pb.is_null() {
                sys::avio_closep(&mut (*self.format).pb);
            }
            sys::avformat_free_context(self.format);
        }
        if self.created && !self.finished {
            // Best effort: an unfinished file is useless to anyone.
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

#[cfg(test)]
mod tests {
    use studio_core::ColorMeta;

    use super::*;

    /// Assets are kept by their content, and machines have different numbers
    /// of cores.
    #[test]
    fn ffv1_bytes_are_the_same_on_any_number_of_threads() {
        same_on_any_number_of_threads(VideoCodec::Ffv1);
    }

    #[test]
    fn fine_vp9_bytes_are_the_same_on_any_number_of_threads() {
        same_on_any_number_of_threads(VideoCodec::Vp9Fine);
    }

    fn same_on_any_number_of_threads(codec: VideoCodec) {
        let dir = tempfile::tempdir().unwrap();
        for (width, height) in [(171, 96), (855, 480), (1920, 1080)] {
            let encoding = VideoEncoding {
                codec,
                width,
                height,
                frame_rate: Rational::whole(24),
                format: PixelFormat::Nv12,
                color: ColorMeta {
                    matrix: YuvMatrix::Bt709,
                    range: ColorRange::Limited,
                },
            };
            let bytes = |threads| {
                let file = dir.path().join(format!("{threads}.mkv"));
                let tick = Rational::new(1, 24).unwrap();
                let mut encoder =
                    Encoder::with_threads(&file, &encoding, tick, None, threads).unwrap();
                for index in 0..3 {
                    let samples = 0..PixelFormat::Nv12.frame_len(width, height);
                    let data: Vec<u8> = samples
                        .map(|i| (16 + (i * i + index as usize * 7) % 200) as u8)
                        .collect();
                    encoder.push(index, 1, &data).unwrap();
                }
                encoder.finish().unwrap();
                std::fs::read(file).unwrap()
            };

            let one = bytes(1);
            for threads in [2, 7, 16] {
                assert!(bytes(threads) == one, "{width}x{height} on {threads}");
            }
        }
    }
}
