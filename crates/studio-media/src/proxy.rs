//! Playback proxies: half-size MJPEG frames in a self-contained file, built
//! in the background for videos larger than playback needs. The container is
//! ours, so building and reading a proxy needs no FFmpeg muxer or demuxer.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;

use image::ImageFormat;
use studio_core::{
    Frame, FrameRequest, FrameStream, MediaError, MediaSpec, Rational, VideoSound, VideoSpec,
};

use crate::libav::Converter;

/// Identifies a proxy file by content, whatever its name.
const MAGIC: [u8; 8] = *b"STPROXY1";
/// magic, width, height, frame rate, duration, half tick and frame count.
const HEADER_LEN: usize = 60;
/// Where the frame count waits until [`ProxyWriter::finish`] patches it.
const FRAMES_OFFSET: u64 = 52;
/// A frame's pts numerator, pts denominator and JPEG length.
const ENTRY_HEADER_LEN: usize = 16;

/// A proxy file's fixed header.
#[derive(Clone, Copy)]
struct Header {
    width: u32,
    height: u32,
    frame_rate: Rational,
    duration: Rational,
    /// Half of the source container's timestamp tick: how far rounding can
    /// move a frame's stored time from its nominal start.
    half_tick: Rational,
    frames: u64,
}

/// One JPEG frame in the proxy, at its exact presentation time.
#[derive(Clone, Copy)]
struct Entry {
    pts: Rational,
    offset: u64,
    len: u32,
}

/// Writes the custom proxy container to `path`, which must not exist.
pub(crate) struct ProxyWriter {
    file: BufWriter<File>,
    frames: u64,
}

impl ProxyWriter {
    /// Creates `path` and writes a header for `width`×`height` frames with
    /// `frame_rate` and `duration`. [`ProxyWriter::finish`] fills in the
    /// frame count.
    pub(crate) fn create(
        path: &Path,
        width: u32,
        height: u32,
        frame_rate: Rational,
        duration: Rational,
        half_tick: Rational,
    ) -> Result<ProxyWriter, MediaError> {
        if width == 0 || height == 0 {
            return Err(encode_failed("a proxy frame cannot be empty"));
        }
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|error| encode_failed(format!("cannot create a proxy: {error}")))?;
        let mut file = BufWriter::new(file);
        let header = encode_header(&Header {
            width,
            height,
            frame_rate,
            duration,
            half_tick,
            frames: 0,
        });
        if let Err(error) = file.write_all(&header) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(encode_failed(format!(
                "cannot write a proxy header: {error}"
            )));
        }
        Ok(ProxyWriter { file, frames: 0 })
    }

    /// Appends one JPEG frame starting at `pts`.
    pub(crate) fn write_frame(&mut self, pts: Rational, jpeg: &[u8]) -> Result<(), MediaError> {
        let len = u32::try_from(jpeg.len()).map_err(|_| {
            encode_failed(format!(
                "a proxy frame of {} bytes is too large",
                jpeg.len()
            ))
        })?;
        let mut record = Vec::with_capacity(ENTRY_HEADER_LEN);
        record.extend_from_slice(&pts.num().to_le_bytes());
        record.extend_from_slice(&pts.den().to_le_bytes());
        record.extend_from_slice(&len.to_le_bytes());
        self.file
            .write_all(&record)
            .map_err(|error| encode_failed(format!("cannot write a proxy frame: {error}")))?;
        self.file
            .write_all(jpeg)
            .map_err(|error| encode_failed(format!("cannot write a proxy frame: {error}")))?;
        self.frames = self
            .frames
            .checked_add(1)
            .ok_or_else(|| encode_failed("too many proxy frames"))?;
        Ok(())
    }

    /// Patches the frame count into the header and closes the file.
    pub(crate) fn finish(mut self) -> Result<(), MediaError> {
        self.file
            .flush()
            .map_err(|error| encode_failed(format!("cannot flush a proxy: {error}")))?;
        let count = self.frames.to_le_bytes();
        let file = self.file.get_mut();
        file.seek(SeekFrom::Start(FRAMES_OFFSET))
            .and_then(|_| file.write_all(&count))
            .and_then(|()| file.flush())
            .map_err(|error| encode_failed(format!("cannot finish a proxy: {error}")))?;
        Ok(())
    }
}

/// A proxy file's frames: JPEG pictures decoded on demand and converted to
/// the request's layout and size, at the exact stored times.
pub(crate) struct ProxyStream {
    spec: MediaSpec,
    request: FrameRequest,
    width: u32,
    height: u32,
    duration: Rational,
    half_tick: Rational,
    file: File,
    entries: Vec<Entry>,
    /// The frame [`FrameStream::next_frame`] returns next.
    next: usize,
    /// The last frame returned, unless a seek has moved the stream since.
    position: Option<usize>,
    /// The frame `frame_at` gave last, and its index.
    held: Option<(usize, Frame)>,
    ended: bool,
    converter: Converter,
}

impl ProxyStream {
    fn locate(&self, time: Rational) -> Option<usize> {
        if self.entries.is_empty() || time >= self.duration {
            return None;
        }
        // A frame within half a source tick of `time` counts as starting
        // at it, since containers round timestamps to their time base.
        let limit = time.checked_add(self.half_tick)?;
        let shown = self.entries.partition_point(|entry| entry.pts <= limit);
        Some(shown.saturating_sub(1))
    }

    fn decode(&mut self, index: usize) -> Result<Frame, MediaError> {
        let entry = self.entries[index];
        let mut jpeg = vec![0u8; entry.len as usize];
        self.file
            .seek(SeekFrom::Start(entry.offset))
            .map_err(|error| MediaError::Decode {
                reason: format!("cannot read a proxy frame: {error}"),
            })?;
        self.file
            .read_exact(&mut jpeg)
            .map_err(|error| MediaError::Decode {
                reason: format!("cannot read a proxy frame: {error}"),
            })?;
        let decoded =
            image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg).map_err(|error| {
                MediaError::Decode {
                    reason: format!("cannot decode a proxy frame: {error}"),
                }
            })?;
        let rgba = decoded.into_rgba8();
        if (rgba.width(), rgba.height()) != (self.width, self.height) {
            return Err(MediaError::Decode {
                reason: format!(
                    "a proxy frame is {}x{}, expected {}x{}",
                    rgba.width(),
                    rgba.height(),
                    self.width,
                    self.height
                ),
            });
        }
        let picture = self
            .converter
            .rgba(self.width, self.height, rgba.as_raw())?;
        Ok(Frame {
            pts: entry.pts,
            width: picture.width,
            height: picture.height,
            format: self.request.format,
            color: picture.color,
            data: picture.data,
        })
    }
}

impl FrameStream for ProxyStream {
    fn spec(&self) -> &MediaSpec {
        &self.spec
    }

    fn seek(&mut self, time: Rational) -> Result<(), MediaError> {
        crate::reader::check_seek(time)?;
        self.held = None;
        self.position = None;
        match self.locate(time) {
            Some(index) => {
                self.next = index;
                self.ended = false;
            }
            None => {
                self.next = self.entries.len();
                self.ended = true;
            }
        }
        Ok(())
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError> {
        if self.ended || self.next >= self.entries.len() {
            self.ended = true;
            return Ok(None);
        }
        let index = self.next;
        let frame = self.decode(index)?;
        self.position = Some(index);
        self.next = index + 1;
        Ok(Some(frame))
    }

    fn frame_at(&mut self, time: Rational) -> Result<Option<Frame>, MediaError> {
        crate::reader::check_seek(time)?;
        if self.entries.is_empty() {
            return Ok(None);
        }
        let last = self.entries.len() - 1;
        let target = self.locate(time).unwrap_or(last);
        if let Some((held_index, frame)) = &self.held
            && *held_index == target
            && self.position == Some(target)
            && !self.ended
        {
            return Ok(Some(frame.clone()));
        }
        let frame = self.decode(target)?;
        self.position = Some(target);
        self.next = target + 1;
        self.ended = false;
        self.held = Some((target, frame.clone()));
        Ok(Some(frame))
    }
}

/// What the proxy file at `file` says it is, or `None` if its content is not
/// a proxy.
pub(crate) fn probe(file: &Path) -> Result<Option<MediaSpec>, MediaError> {
    let sound = Some(VideoSound::Silent { note: None });
    Ok(parse(file)?.map(|(header, _)| {
        MediaSpec::Video(VideoSpec {
            sound,
            ..spec_of(&header)
        })
    }))
}

/// Opens `file` as a proxy stream, or `None` if its content is not a proxy.
pub(crate) fn open(file: &Path, request: FrameRequest) -> Result<Option<ProxyStream>, MediaError> {
    let Some((header, entries)) = parse(file)? else {
        return Ok(None);
    };
    let source = File::open(file).map_err(|error| MediaError::Unreadable {
        reason: error.to_string(),
    })?;
    Ok(Some(ProxyStream {
        spec: MediaSpec::Video(spec_of(&header)),
        request,
        width: header.width,
        height: header.height,
        duration: header.duration,
        half_tick: header.half_tick,
        file: source,
        entries,
        next: 0,
        position: None,
        held: None,
        ended: false,
        converter: Converter::new(request),
    }))
}

fn spec_of(header: &Header) -> VideoSpec {
    VideoSpec {
        width: header.width,
        height: header.height,
        codec: "mjpeg".to_owned(),
        frame_rate: header.frame_rate,
        frames: header.frames,
        duration: header.duration,
        sound: None,
    }
}

/// Reads a proxy's header and frame table. `None` when the file's content is
/// not a proxy.
fn parse(file: &Path) -> Result<Option<(Header, Vec<Entry>)>, MediaError> {
    let mut source = File::open(file).map_err(|error| MediaError::Unreadable {
        reason: error.to_string(),
    })?;
    let mut magic = [0u8; 8];
    match source.read_exact(&mut magic) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => {
            return Err(MediaError::Unreadable {
                reason: error.to_string(),
            });
        }
    }
    if magic != MAGIC {
        return Ok(None);
    }
    let mut raw = [0u8; HEADER_LEN];
    raw[..8].copy_from_slice(&magic);
    source
        .read_exact(&mut raw[8..])
        .map_err(|_| invalid_proxy("its header is truncated"))?;
    let header = decode_header(&raw)?;
    let file_len = source
        .metadata()
        .map_err(|error| MediaError::Unreadable {
            reason: error.to_string(),
        })?
        .len();
    let count =
        usize::try_from(header.frames).map_err(|_| invalid_proxy("it has too many frames"))?;
    let minimum = header
        .frames
        .checked_mul(ENTRY_HEADER_LEN as u64)
        .and_then(|bytes| (HEADER_LEN as u64).checked_add(bytes))
        .ok_or_else(|| invalid_proxy("it has too many frames"))?;
    if minimum > file_len {
        return Err(invalid_proxy("its frame table is truncated"));
    }
    let mut entries: Vec<Entry> = Vec::with_capacity(count);
    let mut offset = HEADER_LEN as u64;
    for _ in 0..count {
        let mut entry = [0u8; ENTRY_HEADER_LEN];
        source
            .read_exact(&mut entry)
            .map_err(|_| invalid_proxy("its frame table is truncated"))?;
        let pts = Rational::new(le_i64(&entry, 0), le_u32(&entry, 8))
            .map_err(|_| invalid_proxy("a frame's timestamp is invalid"))?;
        let len = le_u32(&entry, 12);
        let data_offset = offset + ENTRY_HEADER_LEN as u64;
        let end = data_offset
            .checked_add(u64::from(len))
            .ok_or_else(|| invalid_proxy("a frame is too large"))?;
        if end > file_len {
            return Err(invalid_proxy("a frame is truncated"));
        }
        if entries
            .last()
            .is_some_and(|previous: &Entry| pts < previous.pts)
        {
            return Err(invalid_proxy("its frames are out of order"));
        }
        entries.push(Entry {
            pts,
            offset: data_offset,
            len,
        });
        offset = end;
        source
            .seek(SeekFrom::Start(offset))
            .map_err(|error| MediaError::Unreadable {
                reason: error.to_string(),
            })?;
    }
    if offset != file_len {
        return Err(invalid_proxy("it has trailing bytes"));
    }
    Ok(Some((header, entries)))
}

fn encode_header(header: &Header) -> [u8; HEADER_LEN] {
    let mut bytes = [0u8; HEADER_LEN];
    bytes[..8].copy_from_slice(&MAGIC);
    bytes[8..12].copy_from_slice(&header.width.to_le_bytes());
    bytes[12..16].copy_from_slice(&header.height.to_le_bytes());
    bytes[16..24].copy_from_slice(&header.frame_rate.num().to_le_bytes());
    bytes[24..28].copy_from_slice(&header.frame_rate.den().to_le_bytes());
    bytes[28..36].copy_from_slice(&header.duration.num().to_le_bytes());
    bytes[36..40].copy_from_slice(&header.duration.den().to_le_bytes());
    bytes[40..48].copy_from_slice(&header.half_tick.num().to_le_bytes());
    bytes[48..52].copy_from_slice(&header.half_tick.den().to_le_bytes());
    bytes[52..60].copy_from_slice(&header.frames.to_le_bytes());
    bytes
}

fn decode_header(bytes: &[u8; HEADER_LEN]) -> Result<Header, MediaError> {
    let width = le_u32(bytes, 8);
    let height = le_u32(bytes, 12);
    let frame_rate = Rational::new(le_i64(bytes, 16), le_u32(bytes, 24))
        .map_err(|_| invalid_proxy("its frame rate is invalid"))?;
    let duration = Rational::new(le_i64(bytes, 28), le_u32(bytes, 36))
        .map_err(|_| invalid_proxy("its duration is invalid"))?;
    let half_tick = Rational::new(le_i64(bytes, 40), le_u32(bytes, 48))
        .map_err(|_| invalid_proxy("its seek tolerance is invalid"))?;
    let frames = le_u64(bytes, 52);
    if width == 0 || height == 0 {
        return Err(invalid_proxy("its frame size is empty"));
    }
    if frame_rate <= Rational::ZERO {
        return Err(invalid_proxy("its frame rate is not positive"));
    }
    if duration < Rational::ZERO {
        return Err(invalid_proxy("its duration is negative"));
    }
    if half_tick < Rational::ZERO {
        return Err(invalid_proxy("its seek tolerance is negative"));
    }
    Ok(Header {
        width,
        height,
        frame_rate,
        duration,
        half_tick,
        frames,
    })
}

fn le_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn le_i64(bytes: &[u8], at: usize) -> i64 {
    i64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

fn le_u64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

fn invalid_proxy(reason: &str) -> MediaError {
    MediaError::Unsupported {
        reason: format!("its proxy file is damaged: {reason}"),
    }
}

fn encode_failed(reason: impl Into<String>) -> MediaError {
    MediaError::Encode {
        reason: reason.into(),
    }
}
