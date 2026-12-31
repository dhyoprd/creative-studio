//! Encoding interleaved samples into an audio stream, and sound alone into a
//! file of its own.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::ptr;

use ffmpeg_sys_next as sys;
use libc::c_int;
use studio_core::MediaError;

use super::demux::c_path;
use super::error_text;

/// How sound is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SoundCodec {
    /// Lossless, and keeps what goes over full scale.
    PcmFloat,
    // Used by lip-sync and what else sends sound to a Provider (#277).
    #[cfg_attr(not(test), expect(dead_code))]
    /// What every Provider reads. Samples over full scale are cut off there.
    Pcm16,
    /// Opus at this many bits a second, for Exports (ADR-0014). It takes
    /// 48 kHz.
    Opus { bit_rate: u32 },
}

impl SoundCodec {
    fn encoder(self) -> &'static str {
        match self {
            SoundCodec::PcmFloat => "pcm_f32le",
            SoundCodec::Pcm16 => "pcm_s16le",
            SoundCodec::Opus { .. } => "libopus",
        }
    }

    /// The container for sound alone.
    fn muxer(self) -> &'static str {
        match self {
            SoundCodec::PcmFloat | SoundCodec::Pcm16 => "wav",
            SoundCodec::Opus { .. } => "webm",
        }
    }

    fn sample_format(self) -> sys::AVSampleFormat {
        match self {
            SoundCodec::PcmFloat | SoundCodec::Opus { .. } => {
                sys::AVSampleFormat::AV_SAMPLE_FMT_FLT
            }
            SoundCodec::Pcm16 => sys::AVSampleFormat::AV_SAMPLE_FMT_S16,
        }
    }
}

/// The samples of each channel in one PCM packet. Encoders with a frame size
/// of their own take that.
const PCM_FRAME: usize = 1024;

fn encode_error(what: &str, code: c_int) -> MediaError {
    MediaError::Encode {
        reason: format!("{what}: {}", error_text(code)),
    }
}

/// One audio stream of a container somebody else owns. Every method takes that
/// container, which must be the one the stream was added to.
pub(crate) struct SoundStream {
    codec: *mut sys::AVCodecContext,
    index: c_int,
    frame: *mut sys::AVFrame,
    packet: *mut sys::AVPacket,
    sample_format: sys::AVSampleFormat,
    channels: usize,
    /// Samples of each channel that the encoder takes at a time.
    frame_size: usize,
    /// Interleaved samples that don't fill a frame yet.
    waiting: Vec<f32>,
    /// Samples of each channel encoded so far.
    position: i64,
}

// SAFETY: a `SoundStream` owns every libav object it points at, used by one
// thread at a time through `&mut self`.
unsafe impl Send for SoundStream {}

impl SoundStream {
    /// Adds a stream to `format`, whose header isn't written yet.
    ///
    /// # Safety
    ///
    /// `format` is a valid output context.
    pub(crate) unsafe fn add(
        format: *mut sys::AVFormatContext,
        codec: SoundCodec,
        sample_rate: u32,
        channels: u32,
    ) -> Result<SoundStream, MediaError> {
        let invalid = |reason: String| MediaError::InvalidRequest { reason };
        let rate = c_int::try_from(sample_rate)
            .ok()
            .filter(|&rate| rate > 0)
            .ok_or_else(|| invalid(format!("a sample rate of {sample_rate} is out of range")))?;
        let count = c_int::try_from(channels)
            .ok()
            .filter(|count| (1..=2).contains(count))
            .ok_or_else(|| invalid(format!("{channels} channels can't be written")))?;
        let name = CString::new(codec.encoder()).expect("no NUL");
        // SAFETY: a static name; null if this build lacks the encoder.
        let encoder = unsafe { sys::avcodec_find_encoder_by_name(name.as_ptr()) };
        if encoder.is_null() {
            return Err(MediaError::Encode {
                reason: format!("this engine has no {} encoder", codec.encoder()),
            });
        }
        let mut sound = SoundStream {
            codec: ptr::null_mut(),
            index: 0,
            frame: ptr::null_mut(),
            packet: ptr::null_mut(),
            sample_format: codec.sample_format(),
            channels: count as usize,
            frame_size: PCM_FRAME,
            waiting: Vec::new(),
            position: 0,
        };
        // SAFETY: `encoder` is registered and `format` valid (caller contract).
        // The context is freshly allocated and set up before it is opened.
        unsafe {
            sound.codec = sys::avcodec_alloc_context3(encoder);
            sound.frame = sys::av_frame_alloc();
            sound.packet = sys::av_packet_alloc();
            assert!(
                !sound.codec.is_null() && !sound.frame.is_null() && !sound.packet.is_null(),
                "out of memory allocating an encoder"
            );
            let ctx = &mut *sound.codec;
            ctx.sample_fmt = sound.sample_format;
            ctx.sample_rate = rate;
            sys::av_channel_layout_default(&mut ctx.ch_layout, count);
            ctx.time_base = sys::AVRational { num: 1, den: rate };
            ctx.flags |= sys::AV_CODEC_FLAG_BITEXACT as c_int;
            if let SoundCodec::Opus { bit_rate } = codec {
                ctx.bit_rate = i64::from(bit_rate);
            }
            if (*(*format).oformat).flags & sys::AVFMT_GLOBALHEADER as c_int != 0 {
                ctx.flags |= sys::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
            }
            let opened = sys::avcodec_open2(sound.codec, encoder, ptr::null_mut());
            if opened < 0 {
                let what = format!("cannot open the {} encoder", codec.encoder());
                return Err(encode_error(&what, opened));
            }
            let stream = sys::avformat_new_stream(format, ptr::null());
            assert!(!stream.is_null(), "out of memory allocating a stream");
            let copied = sys::avcodec_parameters_from_context((*stream).codecpar, sound.codec);
            if copied < 0 {
                return Err(encode_error("cannot describe the stream", copied));
            }
            (*stream).time_base = (*sound.codec).time_base;
            sound.index = (*stream).index;
            if (*sound.codec).frame_size > 0 {
                sound.frame_size = (*sound.codec).frame_size as usize;
            }
        }
        Ok(sound)
    }

    /// Refuses samples that aren't a whole number for each channel.
    pub(crate) fn check(&self, samples: &[f32]) -> Result<(), MediaError> {
        let (count, channels) = (samples.len(), self.channels);
        match count.is_multiple_of(channels) {
            true => Ok(()),
            false => Err(MediaError::InvalidRequest {
                reason: format!("{count} samples for {channels} channels"),
            }),
        }
    }

    /// Encodes interleaved samples, a whole number for each channel.
    ///
    /// # Safety
    ///
    /// `format` is the context the stream was added to, with its header written.
    pub(crate) unsafe fn push(
        &mut self,
        format: *mut sys::AVFormatContext,
        samples: &[f32],
    ) -> Result<(), MediaError> {
        assert_eq!(samples.len() % self.channels, 0, "a sample lacks channels");
        let size = self.frame_size * self.channels;
        let mut rest = samples;
        if !self.waiting.is_empty() {
            let missing = (size - self.waiting.len()).min(rest.len());
            self.waiting.extend_from_slice(&rest[..missing]);
            rest = &rest[missing..];
            if self.waiting.len() < size {
                return Ok(());
            }
            let full = std::mem::take(&mut self.waiting);
            // SAFETY: the caller's contract is passed on.
            unsafe { self.encode(format, &full)? };
        }
        let mut frames = rest.chunks_exact(size);
        for frame in &mut frames {
            // SAFETY: the caller's contract is passed on.
            unsafe { self.encode(format, frame)? };
        }
        self.waiting.extend_from_slice(frames.remainder());
        Ok(())
    }

    /// Encodes what is left, which may be less than a frame, and drains the
    /// encoder. Nothing can be pushed after it.
    ///
    /// # Safety
    ///
    /// As for [`SoundStream::push`].
    pub(crate) unsafe fn finish(
        &mut self,
        format: *mut sys::AVFormatContext,
    ) -> Result<(), MediaError> {
        let left = std::mem::take(&mut self.waiting);
        // SAFETY: the caller's contract is passed on; null drains.
        unsafe {
            if !left.is_empty() {
                self.encode(format, &left)?;
            }
            self.send(format, ptr::null_mut())
        }
    }

    /// Encodes at most one frame's worth of samples.
    ///
    /// # Safety
    ///
    /// As for [`SoundStream::push`].
    unsafe fn encode(
        &mut self,
        format: *mut sys::AVFormatContext,
        samples: &[f32],
    ) -> Result<(), MediaError> {
        let count = samples.len() / self.channels;
        // SAFETY: the frame is ours. libav allocates one packed plane for
        // `count` samples in every channel, which is what is written to it.
        unsafe {
            sys::av_frame_unref(self.frame);
            let frame = &mut *self.frame;
            frame.nb_samples = count as c_int;
            frame.format = self.sample_format as c_int;
            frame.sample_rate = (*self.codec).sample_rate;
            frame.pts = self.position;
            let copied =
                sys::av_channel_layout_copy(&mut frame.ch_layout, &(*self.codec).ch_layout);
            if copied < 0 {
                return Err(encode_error("cannot describe the sound", copied));
            }
            let buffered = sys::av_frame_get_buffer(self.frame, 0);
            if buffered < 0 {
                return Err(encode_error("cannot allocate a frame", buffered));
            }
            if self.sample_format == sys::AVSampleFormat::AV_SAMPLE_FMT_S16 {
                let plane = frame.data[0].cast::<i16>();
                for (index, &sample) in samples.iter().enumerate() {
                    plane.add(index).write(to_16_bits(sample));
                }
            } else {
                ptr::copy_nonoverlapping(samples.as_ptr(), frame.data[0].cast(), samples.len());
            }
            self.position += count as i64;
            self.send(format, self.frame)
        }
    }

    /// Sends a frame, or null to drain, and muxes every packet that comes out.
    ///
    /// # Safety
    ///
    /// As for [`SoundStream::push`]; `frame` is ours or null.
    unsafe fn send(
        &mut self,
        format: *mut sys::AVFormatContext,
        frame: *mut sys::AVFrame,
    ) -> Result<(), MediaError> {
        // SAFETY: the encoder is open.
        let sent = unsafe { sys::avcodec_send_frame(self.codec, frame) };
        if sent < 0 {
            return Err(encode_error("cannot encode the sound", sent));
        }
        loop {
            // SAFETY: the encoder is open and the packet ours.
            let received = unsafe { sys::avcodec_receive_packet(self.codec, self.packet) };
            if received == sys::AVERROR(libc::EAGAIN) || received == sys::AVERROR_EOF {
                return Ok(());
            }
            if received < 0 {
                return Err(encode_error("cannot encode the sound", received));
            }
            // SAFETY: the packet holds what the encoder just returned, and
            // `index` is a stream of `format`. The muxer takes the packet's
            // reference and resets it.
            let written = unsafe {
                let stream = *(*format).streams.add(self.index as usize);
                sys::av_packet_rescale_ts(
                    self.packet,
                    (*self.codec).time_base,
                    (*stream).time_base,
                );
                (*self.packet).stream_index = self.index;
                sys::av_interleaved_write_frame(format, self.packet)
            };
            if written < 0 {
                return Err(encode_error("cannot write the sound", written));
            }
        }
    }
}

impl Drop for SoundStream {
    fn drop(&mut self) {
        // SAFETY: each pointer is null or was allocated in `add`, and is freed
        // once here.
        unsafe {
            sys::av_frame_free(&mut self.frame);
            sys::av_packet_free(&mut self.packet);
            sys::avcodec_free_context(&mut self.codec);
        }
    }
}

/// The nearest 16-bit sample.
fn to_16_bits(sample: f32) -> i16 {
    // `as` saturates, and makes NaN silent.
    (sample * 32768.0).round() as i16
}

/// A file being written that holds sound alone.
pub(crate) struct SoundFile {
    file: PathBuf,
    format: *mut sys::AVFormatContext,
    /// `None` only while `create` sets it up.
    sound: Option<SoundStream>,
    /// This created the file, so dropping it unfinished removes it.
    created: bool,
    finished: bool,
}

// SAFETY: a `SoundFile` owns every libav object it points at, used by one
// thread at a time through `&mut self`.
unsafe impl Send for SoundFile {}

impl SoundFile {
    /// Creates `file` and writes its header.
    pub(crate) fn create(
        file: &Path,
        codec: SoundCodec,
        sample_rate: u32,
        channels: u32,
    ) -> Result<SoundFile, MediaError> {
        let path = c_path(file).ok_or_else(|| MediaError::Encode {
            reason: "libav can't take its path".to_owned(),
        })?;
        let muxer = CString::new(codec.muxer()).expect("no NUL");
        let mut format = ptr::null_mut();
        // SAFETY: `format` is null so libav allocates it; the strings outlive
        // the call.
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
        let mut output = SoundFile {
            file: file.to_owned(),
            format,
            sound: None,
            created: false,
            finished: false,
        };
        // SAFETY: `format` is ours, and has no header yet. `pb` is opened for
        // writing, and closed on finish or drop.
        unsafe {
            (*format).flags |= sys::AVFMT_FLAG_BITEXACT as c_int;
            output.sound = Some(SoundStream::add(format, codec, sample_rate, channels)?);
            let opened = sys::avio_open(
                &mut (*format).pb,
                path.as_ptr(),
                sys::AVIO_FLAG_WRITE as c_int,
            );
            if opened < 0 {
                return Err(encode_error("cannot create the file", opened));
            }
            output.created = true;
            // A WAV has room for 4 GB, some three hours. This lets a longer
            // one go on as RF64. Other muxers don't know the option.
            let mut options = ptr::null_mut();
            sys::av_dict_set(&mut options, c"rf64".as_ptr(), c"auto".as_ptr(), 0);
            let written = sys::avformat_write_header(format, &mut options);
            sys::av_dict_free(&mut options);
            if written < 0 {
                return Err(encode_error("cannot write the header", written));
            }
        }
        Ok(output)
    }

    /// Writes interleaved samples. Refused if they aren't a whole number for
    /// each channel.
    pub(crate) fn push(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        let sound = self.sound.as_mut().expect("set up in `create`");
        sound.check(samples)?;
        // SAFETY: `format` is the stream's own, and `create` wrote its header.
        unsafe { sound.push(self.format, samples) }
    }

    /// Writes what is left and closes the file.
    pub(crate) fn finish(mut self) -> Result<(), MediaError> {
        let sound = self.sound.as_mut().expect("set up in `create`");
        // SAFETY: as in `push`; `pb` is open.
        unsafe {
            sound.finish(self.format)?;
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
}

impl Drop for SoundFile {
    fn drop(&mut self) {
        self.sound = None;
        // SAFETY: `format` was allocated in `create`, and is freed once here.
        unsafe {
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
    use studio_core::{AudioSpec, Rational};

    use super::*;
    use crate::{Decoding, audio};

    /// `count` samples of a stereo tone.
    fn tone(count: usize) -> Vec<f32> {
        (0..count)
            .flat_map(|index| {
                let sample = (index as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5;
                [sample, -sample]
            })
            .collect()
    }

    fn written(codec: SoundCodec, count: usize) -> AudioSpec {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tone");
        let mut output = SoundFile::create(&file, codec, 48_000, 2).unwrap();
        // In pieces that fit no encoder's frames.
        for piece in tone(count).chunks(2 * 777) {
            output.push(piece).unwrap();
        }
        output.finish().unwrap();
        audio::probe(&file, Decoding::Software).unwrap().unwrap()
    }

    #[test]
    fn a_tone_is_as_long_after_encoding_as_before() {
        for (codec, name) in [
            (SoundCodec::PcmFloat, "pcm_f32le"),
            (SoundCodec::Pcm16, "pcm_s16le"),
            (SoundCodec::Opus { bit_rate: 192_000 }, "opus"),
        ] {
            for count in [48_000, 12_345] {
                let spec = written(codec, count);
                assert_eq!(spec.codec, name);
                assert_eq!((spec.sample_rate, spec.channels), (48_000, 2));
                let duration = Rational::new(count as i64, 48_000).unwrap();
                assert_eq!(spec.duration, duration, "{name}, {count} samples");
            }
        }
    }

    #[test]
    fn an_unfinished_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tone.wav");
        let mut output = SoundFile::create(&file, SoundCodec::PcmFloat, 48_000, 2).unwrap();
        output.push(&tone(5000)).unwrap();
        assert!(file.exists());
        drop(output);
        assert!(!file.exists());
    }

    #[test]
    fn samples_over_full_scale_are_cut_off_in_16_bits() {
        assert_eq!(to_16_bits(0.0), 0);
        assert_eq!(to_16_bits(0.5), 16_384);
        assert_eq!(to_16_bits(1.5), i16::MAX);
        assert_eq!(to_16_bits(-1.5), i16::MIN);
    }
}
