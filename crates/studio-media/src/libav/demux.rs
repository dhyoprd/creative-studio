//! Demuxing: opening a container and reading one of its streams' packets.

use std::ffi::CString;
use std::path::Path;
use std::ptr;

use ffmpeg_sys_next as sys;
use studio_core::{MediaError, Rational};

use super::{error_text, owned};

/// An open container, reading the packets of its best video stream, or for
/// [`Input::open_sound`] its best audio stream.
pub(crate) struct Input {
    ctx: *mut sys::AVFormatContext,
    stream: i32,
}

// SAFETY: an `Input` owns its format context outright, and libav allows a
// context to move between threads as long as one thread uses it at a time,
// which `&mut self` guarantees.
unsafe impl Send for Input {}

impl Input {
    /// Opens `file` and picks its video stream. Anything libav can't open,
    /// or that has no video stream, is unsupported.
    pub(crate) fn open(file: &Path) -> Result<Input, MediaError> {
        let mut input = Input::container(file)?;
        input.stream = input
            .best_stream(sys::AVMediaType::AVMEDIA_TYPE_VIDEO)
            .ok_or_else(|| unsupported("it has no video stream".to_owned()))?;
        if is_cover_art(input.av_stream()) {
            return Err(unsupported(
                "its only picture is cover art on an audio file".to_owned(),
            ));
        }
        Ok(input)
    }

    /// Opens `file` and picks its audio stream, or gives `None` if it has
    /// none. Anything libav can't open is unsupported.
    pub(crate) fn open_sound(file: &Path) -> Result<Option<Input>, MediaError> {
        let mut input = Input::container(file)?;
        let Some(stream) = input.best_stream(sys::AVMediaType::AVMEDIA_TYPE_AUDIO) else {
            return Ok(None);
        };
        input.stream = stream;
        for index in 0..input.stream_count() as usize {
            if index != stream as usize {
                // SAFETY: `index` is below the context's stream count. It
                // spares demuxers from reading the pictures.
                unsafe {
                    (**(*input.ctx).streams.add(index)).discard = sys::AVDiscard::AVDISCARD_ALL;
                }
            }
        }
        Ok(Some(input))
    }

    /// Opens `file` with no stream picked yet.
    fn container(file: &Path) -> Result<Input, MediaError> {
        let path = c_path(file).ok_or_else(|| MediaError::Unreadable {
            reason: "libav can't take its path".to_owned(),
        })?;
        let mut ctx = ptr::null_mut();
        // SAFETY: `ctx` is null, so libav allocates the context; `path`
        // outlives the call. On failure libav frees what it allocated.
        let opened = unsafe {
            sys::avformat_open_input(&mut ctx, path.as_ptr(), ptr::null(), ptr::null_mut())
        };
        if opened < 0 {
            return Err(unsupported(error_text(opened)));
        }
        let input = Input { ctx, stream: -1 };
        // SAFETY: `ctx` is an open format context.
        let found = unsafe { sys::avformat_find_stream_info(ctx, ptr::null_mut()) };
        if found < 0 {
            return Err(unsupported(error_text(found)));
        }
        Ok(input)
    }

    /// The index of the stream libav thinks best of those of `kind`.
    fn best_stream(&self, kind: sys::AVMediaType) -> Option<i32> {
        // SAFETY: `ctx` is an open format context; no decoder is requested
        // back.
        let stream =
            unsafe { sys::av_find_best_stream(self.ctx, kind, -1, -1, ptr::null_mut(), 0) };
        (stream >= 0).then_some(stream)
    }

    /// The first stream that is video other than cover art.
    fn picture(&self) -> Option<&sys::AVStream> {
        (0..self.stream_count() as usize).find_map(|index| {
            // SAFETY: `index` is below the context's stream count, and
            // `codecpar` is set for every stream of an open context.
            let (stream, kind) = unsafe {
                let stream = &**(*self.ctx).streams.add(index);
                (stream, (*stream.codecpar).codec_type)
            };
            (kind == sys::AVMediaType::AVMEDIA_TYPE_VIDEO && !is_cover_art(stream))
                .then_some(stream)
        })
    }

    /// Whether any stream is video other than cover art.
    pub(crate) fn has_picture(&self) -> bool {
        self.picture().is_some()
    }

    /// When its picture starts, in seconds of the container's own time, if it
    /// has a picture and says so.
    pub(crate) fn picture_starts(&self) -> Option<Rational> {
        let stream = self.picture()?;
        let start = Some(stream.start_time).filter(|&start| start != sys::AV_NOPTS_VALUE)?;
        rational(stream.time_base)?.checked_mul(Rational::whole(start))
    }

    /// Whether a seek may land beside the time it claims to: bare MPEG audio
    /// has no index, and libav guesses where in the file a time is.
    pub(crate) fn seeks_by_guess(&self) -> bool {
        // SAFETY: an open context has an input format with a static name.
        let name = unsafe { owned((*(*self.ctx).iformat).name) };
        ["mp3", "aac"].contains(&name.as_str())
    }

    /// Whether the stream is Opus.
    pub(crate) fn is_opus(&self) -> bool {
        self.codec() == sys::AVCodecID::AV_CODEC_ID_OPUS
    }

    /// Whether the stream is Vorbis.
    pub(crate) fn is_vorbis(&self) -> bool {
        self.codec() == sys::AVCodecID::AV_CODEC_ID_VORBIS
    }

    fn codec(&self) -> sys::AVCodecID {
        // SAFETY: `codecpar` is set for every stream of an open context.
        unsafe { (*self.av_stream().codecpar).codec_id }
    }

    /// How many streams of every kind the container holds.
    pub(crate) fn stream_count(&self) -> u32 {
        // SAFETY: `ctx` is an open format context.
        unsafe { (*self.ctx).nb_streams }
    }

    pub(super) fn av_stream(&self) -> &sys::AVStream {
        // SAFETY: `stream` is a valid index into the context's streams,
        // which live as long as the context.
        unsafe { &**(*self.ctx).streams.add(self.stream as usize) }
    }

    /// The stream's time base: the unit of its packet timestamps.
    pub(crate) fn time_base(&self) -> Rational {
        rational(self.av_stream().time_base).unwrap_or(Rational::ZERO)
    }

    /// The container's average frame rate, or its guess at the base rate.
    pub(crate) fn frame_rate(&self) -> Option<Rational> {
        let stream = self.av_stream();
        rational(stream.avg_frame_rate).or_else(|| rational(stream.r_frame_rate))
    }

    /// The coded frame size in pixels.
    pub(crate) fn coded_size(&self) -> (u32, u32) {
        // SAFETY: `codecpar` is set for every stream of an open context.
        let parameters = unsafe { &*self.av_stream().codecpar };
        (
            u32::try_from(parameters.width).unwrap_or(0),
            u32::try_from(parameters.height).unwrap_or(0),
        )
    }

    /// The codec's short name, such as `h264`.
    pub(crate) fn codec_name(&self) -> String {
        // SAFETY: `codecpar` is set for every stream of an open context, and
        // the name is a static string.
        unsafe { owned(sys::avcodec_get_name((*self.av_stream().codecpar).codec_id)) }
    }

    /// Reads the next packet of the stream into `packet`, skipping
    /// other streams. `false` at the end of the file.
    pub(crate) fn read(&mut self, packet: &mut Packet) -> Result<bool, MediaError> {
        loop {
            // SAFETY: both pointers are valid; the packet is reset before
            // libav fills it.
            let read = unsafe {
                sys::av_packet_unref(packet.0);
                sys::av_read_frame(self.ctx, packet.0)
            };
            if read == sys::AVERROR_EOF {
                return Ok(false);
            }
            if read < 0 {
                return Err(MediaError::Decode {
                    reason: error_text(read),
                });
            }
            // SAFETY: av_read_frame filled the packet.
            if unsafe { (*packet.0).stream_index } == self.stream {
                return Ok(true);
            }
        }
    }

    /// Moves to the keyframe at or before `timestamp`, in the stream's time
    /// base. Decoders must be flushed after.
    pub(crate) fn seek(&mut self, timestamp: i64) -> Result<(), MediaError> {
        // SAFETY: `ctx` is open and `stream` is one of its streams.
        let mut sought = unsafe {
            sys::av_seek_frame(self.ctx, self.stream, timestamp, sys::AVSEEK_FLAG_BACKWARD)
        };
        if sought < 0 {
            // Some demuxers only take the generic seek.
            // SAFETY: as above.
            sought = unsafe {
                sys::avformat_seek_file(self.ctx, self.stream, i64::MIN, timestamp, timestamp, 0)
            };
        }
        if sought < 0 {
            return Err(MediaError::Decode {
                reason: format!("cannot seek: {}", error_text(sought)),
            });
        }
        Ok(())
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: `ctx` was opened by avformat_open_input and is closed once.
        unsafe { sys::avformat_close_input(&mut self.ctx) };
    }
}

fn unsupported(reason: String) -> MediaError {
    MediaError::Unsupported { reason }
}

/// Whether a video stream is a picture attached to a file, not its content.
fn is_cover_art(stream: &sys::AVStream) -> bool {
    stream.disposition & sys::AV_DISPOSITION_ATTACHED_PIC != 0
}

/// A path as libav takes it: the raw bytes on Unix, UTF-8 on Windows,
/// where libav converts it to UTF-16 itself. `None` if it can't be one.
pub(super) fn c_path(file: &Path) -> Option<CString> {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(file.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = file.to_str()?.as_bytes().to_vec();
    CString::new(bytes).ok()
}

/// A libav rational as an exact value; `None` for 0/0 and the like.
fn rational(value: sys::AVRational) -> Option<Rational> {
    let den = u32::try_from(value.den).ok()?;
    let rational = Rational::new(i64::from(value.num), den).ok()?;
    (rational > Rational::ZERO).then_some(rational)
}

/// One compressed packet.
pub(crate) struct Packet(pub(super) *mut sys::AVPacket);

// SAFETY: a `Packet` owns its AVPacket outright.
unsafe impl Send for Packet {}

impl Packet {
    pub(crate) fn new() -> Packet {
        // SAFETY: plain allocation; null only when out of memory.
        let packet = unsafe { sys::av_packet_alloc() };
        assert!(!packet.is_null(), "out of memory allocating a packet");
        Packet(packet)
    }

    /// A packet of a copy of `bytes`, or `None` if they are more than one holds.
    pub(super) fn of(bytes: &[u8]) -> Option<Packet> {
        let size = i32::try_from(bytes.len()).ok()?;
        let packet = Packet::new();
        // SAFETY: the packet is ours and empty. On success it has room for
        // `size` bytes, which can't overlap with `bytes`.
        unsafe {
            if sys::av_new_packet(packet.0, size) < 0 {
                return None;
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), (*packet.0).data, bytes.len());
        }
        Some(packet)
    }

    fn get(&self) -> &sys::AVPacket {
        // SAFETY: allocated in `new` and freed only on drop.
        unsafe { &*self.0 }
    }

    /// Its presentation time, falling back to its decoding time.
    pub(crate) fn timestamp(&self) -> Option<i64> {
        let packet = self.get();
        [packet.pts, packet.dts]
            .into_iter()
            .find(|&t| t != sys::AV_NOPTS_VALUE)
    }

    /// How long it shows, in the stream's time base; 0 if unknown.
    pub(crate) fn duration(&self) -> i64 {
        self.get().duration.max(0)
    }

    pub(crate) fn is_key(&self) -> bool {
        self.get().flags & sys::AV_PKT_FLAG_KEY != 0
    }

    /// Whether the container says to decode it but never show it, as an
    /// edit list does with the frames before a clip's start.
    pub(crate) fn is_discarded(&self) -> bool {
        self.get().flags & sys::AV_PKT_FLAG_DISCARD != 0
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        // SAFETY: allocated by av_packet_alloc and freed once.
        unsafe { sys::av_packet_free(&mut self.0) };
    }
}
