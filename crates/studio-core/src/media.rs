//! Media by reference (ADR-0015): what a probe says about a media file, the
//! Frames a reader yields, and the [`MediaReader`] and [`MediaWriter`] seams
//! that `studio-media` implements and `studio-app` injects (ADR-0018). Core
//! never decodes or encodes.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::blobs::BlobHash;
use crate::camera::{Millionths, about, followed, normalised, rounded};
use crate::sets::TransformProblem;
use crate::time::Rational;

/// What kind of media an Asset holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Image,
    /// Sound with no picture. A video with a sound track is a video.
    Audio,
    /// Surfaces of triangles, in 3D.
    Mesh,
    /// A cloud of Gaussians, in 3D.
    Splat,
}

impl MediaKind {
    /// Whether media of this kind has a picture to show. Only what has one
    /// can be placed on a video Track.
    pub fn has_picture(self) -> bool {
        match self {
            MediaKind::Video | MediaKind::Image => true,
            MediaKind::Audio | MediaKind::Mesh | MediaKind::Splat => false,
        }
    }

    /// Whether it is placed in a Set, and has neither picture nor sound.
    pub fn is_three_d(self) -> bool {
        matches!(self, MediaKind::Mesh | MediaKind::Splat)
    }
}

/// What a probe found in a media file: its kind and the facts every consumer
/// needs before decoding it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MediaSpec {
    Video(VideoSpec),
    Image(ImageSpec),
    Audio(AudioSpec),
    Mesh(MeshSpec),
    Splat(SplatSpec),
}

impl MediaSpec {
    /// The kind of media it is of.
    pub fn kind(&self) -> MediaKind {
        match self {
            MediaSpec::Video(_) => MediaKind::Video,
            MediaSpec::Image(_) => MediaKind::Image,
            MediaSpec::Audio(_) => MediaKind::Audio,
            MediaSpec::Mesh(_) => MediaKind::Mesh,
            MediaSpec::Splat(_) => MediaKind::Splat,
        }
    }

    /// What makes it upright, by what its format says of its axes. The user may
    /// know better.
    pub(crate) fn upright(&self) -> Correction {
        match self {
            // No reader finds one that can't be, and none would refuse a file for it.
            MediaSpec::Splat(splat) => splat.upright.checked().unwrap_or_default(),
            // A glTF is upright, and nothing else has a way up.
            MediaSpec::Mesh(_)
            | MediaSpec::Video(_)
            | MediaSpec::Image(_)
            | MediaSpec::Audio(_) => Correction::NONE,
        }
    }

    /// The sound it is known to have: its own if it is audio, or a video's.
    pub fn sound(&self) -> Option<&AudioSpec> {
        match self {
            MediaSpec::Audio(audio) => Some(audio),
            MediaSpec::Video(VideoSpec {
                sound: Some(VideoSound::Heard(sound)),
                ..
            }) => Some(sound),
            MediaSpec::Video(_)
            | MediaSpec::Image(_)
            | MediaSpec::Mesh(_)
            | MediaSpec::Splat(_) => None,
        }
    }

    /// Why the sound that a video has can't be read, if it can't.
    pub fn unreadable_sound(&self) -> Option<&str> {
        match self {
            MediaSpec::Video(VideoSpec {
                sound: Some(VideoSound::Silent { note }),
                ..
            }) => note.as_deref(),
            _ => None,
        }
    }

    /// Whether it is a video that nobody has measured the sound of yet.
    pub(crate) fn is_sound_unmeasured(&self) -> bool {
        matches!(self, MediaSpec::Video(video) if video.sound.is_none())
    }

    /// Notes what sound it has, if it is a video that nobody has measured.
    /// Whether it was.
    pub(crate) fn note_sound(&mut self, sound: VideoSound) -> bool {
        match self {
            MediaSpec::Video(video) if video.sound.is_none() => {
                video.sound = Some(sound);
                true
            }
            _ => false,
        }
    }

    /// The coded frame size in pixels, or `None` for what has no picture.
    pub fn size(&self) -> Option<(u32, u32)> {
        match self {
            MediaSpec::Video(video) => Some((video.width, video.height)),
            MediaSpec::Image(image) => Some((image.width, image.height)),
            MediaSpec::Audio(_) | MediaSpec::Mesh(_) | MediaSpec::Splat(_) => None,
        }
    }
}

/// A video stream, timed exactly. Times count from its first frame, at 0.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct VideoSpec {
    /// The coded frame size in pixels.
    pub width: u32,
    pub height: u32,
    /// The codec's short name, such as `h264` or `vp9`.
    pub codec: String,
    /// Frames per second. A variable-rate stream gives its average.
    pub frame_rate: Rational,
    /// How many frames the stream holds.
    pub frames: u64,
    /// When the last frame stops showing, in seconds.
    pub duration: Rational,
    /// Whether it has sound. Absent for a video from before M5 that hasn't
    /// been measured yet, and in what a [`FrameStream`] says of itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<VideoSound>,
}

/// What is known of a video's sound.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VideoSound {
    /// It has none.
    Silent {
        /// Why it counts as having none, if it does have sound, but none that
        /// can be read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// It has this sound. Its time counts from the video's first frame, so
    /// `duration` is when it ends, which may be before or after the picture.
    Heard(AudioSpec),
}

/// A still image: one frame, shown at every time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ImageSpec {
    /// The image size in pixels.
    pub width: u32,
    pub height: u32,
    /// The format's short name, such as `png` or `jpeg`.
    pub codec: String,
}

/// Sound as it decodes: a file of it alone, where cover art doesn't count, or
/// a video's.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct AudioSpec {
    /// The codec's short name, such as `mp3` or `pcm_s16le`.
    pub codec: String,
    /// Samples per second in each channel.
    pub sample_rate: u32,
    pub channels: u32,
    /// How long it plays, in seconds, without any padding its encoder added.
    pub duration: Rational,
}

/// A box along the axes, in metres, in which the whole of some 3D media lies.
/// It is as the file has it, before any correction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct BoundingBox {
    /// The corner with the least x, y and z.
    pub from: [Millionths; 3],
    /// The one with the most.
    pub to: [Millionths; 3],
}

/// Surfaces of triangles, such as a `.glb` holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct MeshSpec {
    /// How many are drawn: what the file places twice counts twice.
    pub triangles: u64,
    pub materials: u32,
    pub bounds: BoundingBox,
    /// Whether the file moves or bends them. That is ignored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub animated: bool,
}

/// A cloud of Gaussians.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct SplatSpec {
    pub gaussians: u64,
    /// The degree of the spherical harmonics that say how its colour changes
    /// with the direction it is seen from, from 0 for not at all to 3.
    pub degree: u8,
    /// Where the Gaussians' middles are.
    pub bounds: BoundingBox,
    /// What makes it upright, by what its format says of its axes. An Asset of it
    /// starts with this, and from then on only the Asset's own correction counts.
    #[serde(default, skip_serializing_if = "Correction::is_none")]
    pub upright: Correction,
}

impl SplatSpec {
    /// The most Gaussians of one that isn't heavy. All of them are drawn, however
    /// small it is to be seen, and a GPU of the middle range draws a million in 10 to
    /// 20 ms.
    pub const BUDGET: u64 = 1_000_000;

    /// Whether it has more than are sure to be drawn smoothly.
    pub fn is_heavy(&self) -> bool {
        self.gaussians > Self::BUDGET
    }
}

/// What makes a 3D Asset upright and as large as it is, in glTF's axes and in
/// metres: everything in it is turned by `rotation` and then scaled by `scale`,
/// about its origin. So every Set Piece of it agrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Correction {
    /// The unit quaternion x, y, z, w.
    pub rotation: [Millionths; 4],
    /// Above 0.
    pub scale: Millionths,
}

impl BoundingBox {
    /// The box in which everything that was in this one lies after `correction`.
    pub fn corrected(&self, correction: &Correction) -> BoundingBox {
        let [x, y, z, w] = correction.rotation.map(Millionths::value);
        let length = x * x + y * y + z * z + w * w;
        let turn = [
            [
                1.0 - 2.0 * (y * y + z * z) / length,
                2.0 * (x * y - w * z) / length,
                2.0 * (x * z + w * y) / length,
            ],
            [
                2.0 * (x * y + w * z) / length,
                1.0 - 2.0 * (x * x + z * z) / length,
                2.0 * (y * z - w * x) / length,
            ],
            [
                2.0 * (x * z - w * y) / length,
                2.0 * (y * z + w * x) / length,
                1.0 - 2.0 * (x * x + y * y) / length,
            ],
        ];
        let side = |row: [f64; 3], pick: fn(f64, f64) -> f64| {
            let parts = (0..3).map(|axis| {
                let [from, to] = [self.from[axis], self.to[axis]].map(|side| side.value());
                pick(row[axis] * from, row[axis] * to)
            });
            let side = parts.sum::<f64>() * correction.scale.value();
            let most = Millionths::MAX.value();
            Millionths::new(side.clamp(-most, most)).unwrap_or(Millionths::MAX)
        };
        BoundingBox {
            from: turn.map(|row| side(row, f64::min)),
            to: turn.map(|row| side(row, f64::max)),
        }
    }
}

impl Correction {
    /// The one that changes nothing.
    pub const NONE: Correction = Correction {
        rotation: [
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ONE,
        ],
        scale: Millionths::ONE,
    };

    /// With everything turned on by `quarters` of a turn about the axis `axis` of glTF,
    /// of which 0 is x: by the right hand, and the other way below 0.
    pub fn turned_on(self, axis: usize, quarters: i32) -> Correction {
        let mut way = [0.0; 3];
        way[axis] = 1.0;
        let turn = about(way, f64::from(quarters) * std::f64::consts::FRAC_PI_2);
        let to = followed(self.rotation.map(Millionths::value), turn);
        // Of quarter turns alone there are only these numbers. Without what rounding
        // adds, all the way around is no change.
        let known = [0.0, 0.5, std::f64::consts::FRAC_1_SQRT_2, 1.0];
        let exact = |part: f64| {
            let mut near = known.into_iter();
            let found = near.find(|known| (known - part.abs()).abs() < 1e-5)?;
            Some(found * part.signum())
        };
        let rotation = match to.map(exact) {
            [Some(x), Some(y), Some(z), Some(w)] => rounded([x, y, z, w]),
            _ => rounded(to),
        };
        Correction { rotation, ..self }
    }

    /// As it is kept, if it is one.
    pub(crate) fn checked(self) -> Result<Correction, TransformProblem> {
        if self.scale <= Millionths::ZERO {
            return Err(TransformProblem::ScaleNotPositive);
        }
        Ok(Correction {
            rotation: normalised(self.rotation).ok_or(TransformProblem::NoRotation)?,
            ..self
        })
    }

    pub(crate) fn is_none(&self) -> bool {
        *self == Correction::NONE
    }
}

impl Default for Correction {
    fn default() -> Correction {
        Correction::NONE
    }
}

/// The pixel layout a consumer asks a reader for (ADR-0015: the consumer
/// chooses). Rows are tightly packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// R, G, B, A per pixel.
    Rgba8,
    /// R, G, B per pixel.
    Rgb8,
    /// A full-size luma plane, then one half-size plane of interleaved U, V
    /// samples, limited range, in the YUV matrix [`ColorMeta`] names.
    Nv12,
    /// [`PixelFormat::Nv12`]'s planes at 16 bits per sample, little-endian,
    /// the 10-bit value in the high bits. What hardware decoders give for
    /// 10-bit video; `studio-media` does not read or write it yet.
    P010,
    /// R, G, B, A per pixel as little-endian 32-bit floating-point numbers, in
    /// linear light: 1 is white, and what shines is above it. R, G and B are
    /// those of BT.709 and aren't multiplied by A. Where A is 0 they are the
    /// light that is there all the same, such as a flame's. Pictures are read
    /// in it, and nothing is written in it.
    RgbaF32,
    /// One sample per pixel, full range: how bright it is, from 0 for black to 255
    /// for white. Of colours that is their luma by BT.709, whatever they were kept
    /// in, and how transparent they are is left out.
    Gray8,
}

/// The YUV matrix that relates a frame's luma and chroma to RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum YuvMatrix {
    /// SD and untagged sources.
    Bt601,
    /// HD.
    Bt709,
    /// UHD, non-constant luminance.
    Bt2020,
}

/// Whether samples use the full 0–255 range or video's 16–235 (16–240 for
/// chroma).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorRange {
    Limited,
    Full,
}

/// How a frame's samples encode colour, so a consumer such as the
/// compositor converts them correctly (ADR-0015).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColorMeta {
    /// For NV12 and P010, the matrix its samples are in. For the other layouts, the
    /// matrix the source was converted from.
    pub matrix: YuvMatrix,
    /// [`ColorRange::Limited`] for NV12 and P010, [`ColorRange::Full`] for the others.
    pub range: ColorRange,
}

impl PixelFormat {
    /// The bytes of one `width`×`height` frame in this layout.
    pub fn frame_len(self, width: u32, height: u32) -> usize {
        let (w, h) = (width as usize, height as usize);
        match self {
            PixelFormat::Rgba8 => w * h * 4,
            PixelFormat::Rgb8 => w * h * 3,
            PixelFormat::Nv12 => w * h + 2 * w.div_ceil(2) * h.div_ceil(2),
            PixelFormat::RgbaF32 => w * h * 16,
            PixelFormat::Gray8 => w * h,
            PixelFormat::P010 => 2 * (w * h + 2 * w.div_ceil(2) * h.div_ceil(2)),
        }
    }
}

/// How a consumer wants its Frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRequest {
    pub format: PixelFormat,
    /// Frames larger than this (width, height) are scaled down to fit,
    /// keeping their aspect ratio. `None` keeps the coded size.
    pub max_size: Option<(u32, u32)>,
}

impl FrameRequest {
    /// Frames at their coded size in `format`.
    pub fn new(format: PixelFormat) -> FrameRequest {
        FrameRequest {
            format,
            max_size: None,
        }
    }
}

/// How many channels a consumer wants its samples in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SoundLayout {
    Mono,
    /// Left, then right.
    #[default]
    Stereo,
}

impl SoundLayout {
    pub const fn channels(self) -> usize {
        match self {
            SoundLayout::Mono => 1,
            SoundLayout::Stereo => 2,
        }
    }
}

/// What samples are read as, or written from: 32-bit float, interleaved. Full
/// scale is from -1 to 1, and what goes over it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SoundFormat {
    /// Samples per second in each channel.
    pub sample_rate: u32,
    /// Read as this, one channel becomes two alike, and two become one by
    /// their average. More than two are mixed down so that they can't go over
    /// full scale.
    pub layout: SoundLayout,
}

impl SoundFormat {
    /// The project's own sound: 48 kHz stereo.
    pub const PROJECT: SoundFormat = SoundFormat {
        sample_rate: 48_000,
        layout: SoundLayout::Stereo,
    };

    /// That of `sound` itself, or two channels if it has more.
    pub fn of(sound: &AudioSpec) -> SoundFormat {
        SoundFormat {
            sample_rate: sound.sample_rate,
            layout: match sound.channels {
                1 => SoundLayout::Mono,
                _ => SoundLayout::Stereo,
            },
        }
    }

    /// How long `samples` samples are. `None` if that can't be held exactly.
    pub fn time_of(self, samples: u64) -> Option<Rational> {
        Rational::new(i64::try_from(samples).ok()?, self.sample_rate).ok()
    }

    /// The first sample that starts at or after `time`, counted from 0.
    pub fn first_sample(self, time: Rational) -> u64 {
        self.first_sample_of(time, 1)
    }

    /// The first sample that starts at or after `times` times `time`.
    pub fn first_sample_of(self, time: Rational, times: u64) -> u64 {
        let den = i128::from(time.den());
        let samples = i128::from(time.num().max(0)) * i128::from(self.sample_rate);
        let samples = samples.saturating_mul(i128::from(times));
        u64::try_from(samples.saturating_add(den - 1) / den).unwrap_or(u64::MAX)
    }
}

/// How exactly a sound file keeps its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleDepth {
    /// Bit for bit, those over full scale too.
    Float32,
    /// As every Provider reads them. What is over full scale is cut off there.
    Int16,
}

/// One decoded picture in host memory. The Tensor Bus handle (ADR-0009)
/// replaces `data` when device frames arrive.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    /// When it starts showing, in seconds from the media's first frame.
    pub pts: Rational,
    /// The size delivered, after any scaling the request asked for.
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub color: ColorMeta,
    /// [`PixelFormat::frame_len`] bytes in `format`'s layout.
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("pts", &self.pts)
            .field("size", &(self.width, self.height))
            .field("format", &self.format)
            .field("color", &self.color)
            .field("bytes", &self.data.len())
            .finish()
    }
}

/// Why a reader could not probe, open or decode media.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    /// The file can't be read at all: it is missing, a folder, or refused.
    #[error("cannot read it: {reason}")]
    Unreadable { reason: String },
    /// The bytes are not an image, video, audio or 3D file this engine decodes.
    #[error("it is not a supported image, video, audio or 3D file: {reason}")]
    Unsupported { reason: String },
    /// It is an image, or a video without sound, and samples were asked for.
    #[error("it has no sound")]
    NoSound,
    /// The media opened but a frame could not be decoded.
    #[error("cannot decode it: {reason}")]
    Decode { reason: String },
    /// The consumer asked for something the media can't give, such as a
    /// time before its first frame, or handed a writer a Frame that doesn't
    /// match what it is writing.
    #[error("invalid request: {reason}")]
    InvalidRequest { reason: String },
    /// A writer could not encode or store the media.
    #[error("cannot encode it: {reason}")]
    Encode { reason: String },
}

/// A stream opened for playback, and whether it was opened from its Proxy.
pub struct PlaybackStream {
    /// The stream, reading the Proxy when `proxy` is true, else the original.
    pub stream: Box<dyn FrameStream>,
    /// Whether `stream` reads the Proxy rather than the original media.
    pub proxy: bool,
}

/// Decodes media files (ADR-0015). Only `studio-media` implements it, and
/// `studio-app` injects it through [`Services`](crate::Services). Core
/// resolves an Asset's blob to the file a reader is given.
pub trait MediaReader: Send + Sync {
    /// Reads enough of `file` to say what it is. Fails with
    /// [`MediaError::Unsupported`] for anything that isn't an image, a video
    /// or audio, and [`MediaError::Unreadable`] if the file can't be read.
    fn probe(&self, file: &Path) -> Result<MediaSpec, MediaError>;

    /// Opens `file` as a stream of Frames in the requested layout and size,
    /// positioned at its first frame. Audio has no Frames, so it is
    /// [`MediaError::Unsupported`] here.
    fn open(&self, file: &Path, request: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError>;

    /// Opens the sound of `file`, an audio file or a video, as a stream of
    /// samples at the rate and in the layout asked for, positioned at its
    /// first sample. Time counts from the first sample of an audio file, and
    /// from a video's first frame: sound that starts later than the picture
    /// starts with silence. What an encoder padded is left out.
    /// [`MediaError::NoSound`] for what has none.
    fn open_sound(
        &self,
        file: &Path,
        format: SoundFormat,
    ) -> Result<Box<dyn SampleStream>, MediaError> {
        let _ = (file, format);
        Err(MediaError::Unsupported {
            reason: "this reader reads no sound".to_owned(),
        })
    }

    /// Measures the sound of the video `file`, as [`MediaReader::probe`] does.
    /// Sound that can't be read is none, with a note, and an error says the
    /// file itself can't be read. `None` once `cancelled` says so, or if this
    /// reader can't tell.
    fn measure_sound(
        &self,
        file: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<VideoSound>, MediaError> {
        let _ = cancelled;
        match self.probe(file)? {
            MediaSpec::Video(video) => Ok(video.sound),
            MediaSpec::Image(_)
            | MediaSpec::Audio(_)
            | MediaSpec::Mesh(_)
            | MediaSpec::Splat(_) => Ok(None),
        }
    }

    /// Opens `file` for playback of `blob`, preferring a ready proxy when
    /// one exists. `target` is the playback size; a larger source may queue
    /// a background proxy build. The [`PlaybackStream`] says whether the
    /// stream came from the Proxy. Defaults to [`MediaReader::open`] with
    /// `proxy` false.
    fn open_for_playback(
        &self,
        file: &Path,
        blob: &BlobHash,
        request: FrameRequest,
        target: (u32, u32),
    ) -> Result<PlaybackStream, MediaError> {
        let _ = (blob, target);
        Ok(PlaybackStream {
            stream: self.open(file, request)?,
            proxy: false,
        })
    }

    /// Notes that playback of `blob` keeps missing deadlines, so a proxy may
    /// be built in the background. The default does nothing.
    fn playback_missed_deadline(&self, file: &Path, blob: &BlobHash) {
        let _ = (file, blob);
    }

    /// Whether a proxy for `blob` is ready to open. The default is `false`.
    fn proxy_ready(&self, blob: &BlobHash) -> bool {
        let _ = blob;
        false
    }

    /// The ready proxy file for `blob`, if any. The default is `None`.
    fn proxy_file(&self, blob: &BlobHash) -> Option<PathBuf> {
        let _ = blob;
        None
    }
}

/// An open media file's samples, in order. Reading is in pieces as large as
/// the caller likes, so it stops when the caller does, and it holds no more
/// than a moment of the sound however long that is.
pub trait SampleStream: Send {
    /// What it was opened as.
    fn format(&self) -> SoundFormat;

    /// Positions the stream at exactly `sample`, counted in each channel at
    /// the rate asked for. Past the end, the stream is at its end.
    fn seek(&mut self, sample: u64) -> Result<(), MediaError>;

    /// Fills `samples` with the next ones, interleaved, and returns how many
    /// it gave each channel: fewer than there is room for only at the end,
    /// and 0 from then on. A room that isn't a whole number of samples for
    /// every channel is an [`MediaError::InvalidRequest`].
    fn read(&mut self, samples: &mut [f32]) -> Result<usize, MediaError>;
}

/// An open media file's Frames, in presentation order.
pub trait FrameStream: Send {
    /// What the opened file is.
    fn spec(&self) -> &MediaSpec;

    /// Positions the stream at the frame showing at `time`: the last frame
    /// that starts at or before it. Past the last frame's end, the stream
    /// is at its end. A still shows its one frame at every time. A time
    /// before 0 is an [`MediaError::InvalidRequest`].
    fn seek(&mut self, time: Rational) -> Result<(), MediaError>;

    /// The next Frame, or `None` at the end of the stream.
    fn next_frame(&mut self) -> Result<Option<Frame>, MediaError>;

    /// The Frame showing at `time`, as [`FrameStream::seek`] then
    /// [`FrameStream::next_frame`] would give it, except that past the last
    /// frame's end it holds that frame, as a Clip longer than its media
    /// does. Cheap when the times of successive calls ascend, so a consumer
    /// conforming media to another frame rate needn't compare timestamps
    /// itself, which containers round. `None` if the stream has no frames.
    fn frame_at(&mut self, time: Rational) -> Result<Option<Frame>, MediaError>;
}

/// A video codec a [`MediaWriter`] encodes, each in its container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    /// Lossless FFV1 in Matroska: what Providers and per-frame Nodes write,
    /// so decoded Frames match what was written bit for bit.
    Ffv1,
    /// AV1 in WebM, for Export.
    Av1,
    /// VP9 in WebM, for Export.
    Vp9,
    /// VP9 in WebM that is hard to tell from what was written, for a Provider
    /// to work from. It is several times larger than [`VideoCodec::Vp9`], and
    /// not lossless: Providers take no format that is. The same Frames give
    /// the same bytes, however many threads there are.
    Vp9Fine,
}

/// What a [`MediaSink`] writes: one video stream of same-size Frames in one
/// layout, shown one after another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoEncoding {
    pub codec: VideoCodec,
    /// The size of every Frame, in pixels.
    pub width: u32,
    pub height: u32,
    /// Frames per second: all of them, or the average with
    /// [`MediaWriter::create_timed`].
    pub frame_rate: Rational,
    /// The layout of the Frames given to the sink.
    pub format: PixelFormat,
    /// How the Frames' samples encode colour. The file is tagged with it.
    pub color: ColorMeta,
}

/// Encodes media files (ADR-0015): video Frame by Frame, stills, and sound. Only
/// `studio-media` implements it, and
/// `studio-app` injects it through [`Services`](crate::Services). Whatever a
/// writer produces, a [`MediaReader`] reads back.
pub trait MediaWriter: Send + Sync {
    /// Starts writing `file` at a constant rate, replacing anything there:
    /// Frame `n` starts at `n / frame_rate`. Fails with
    /// [`MediaError::InvalidRequest`] for an encoding it can't write.
    fn create(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
    ) -> Result<Box<dyn MediaSink>, MediaError>;

    /// Starts writing `file` as [`create`](MediaWriter::create) does, with sound
    /// as the sink is given it by [`MediaSink::write_sound`]. The sound starts with
    /// the first Frame and is as long as it was given. Beside FFV1 every sample is
    /// kept as it is, at any rate. In WebM it is Opus at 192 kb/s, and what the
    /// encoder adds of its own is marked. Fails with [`MediaError::InvalidRequest`]
    /// for a sample rate it can't write.
    fn create_with_sound(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        sound: SoundFormat,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        let _ = (file, encoding, sound);
        Err(MediaError::Unsupported {
            reason: "this writer writes no sound".to_owned(),
        })
    }

    /// Starts writing `file` as [`create`](MediaWriter::create) does, with
    /// Frames that each start at a time of their own, as those of a
    /// variable-rate video do: the first at 0, no other one earlier than the
    /// one before it, and the last one stops at `end`.
    ///
    /// The containers keep times to the millisecond, so a Frame can start up
    /// to half of one before or after its time. A reader still finds it at
    /// the time it was given, and no two Frames start at the same time: one
    /// less than a millisecond after another starts a millisecond after it.
    /// Frames that this would move by more than that are too close together
    /// to write, and the sink refuses them.
    fn create_timed(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        end: Rational,
    ) -> Result<Box<dyn MediaSink>, MediaError>;

    /// Starts writing `file` as [`create_timed`](MediaWriter::create_timed) does,
    /// with sound as [`create_with_sound`](MediaWriter::create_with_sound) says.
    fn create_timed_with_sound(
        &self,
        file: &Path,
        encoding: &VideoEncoding,
        end: Rational,
        sound: SoundFormat,
    ) -> Result<Box<dyn MediaSink>, MediaError> {
        let _ = (file, encoding, end, sound);
        Err(MediaError::Unsupported {
            reason: "this writer writes no sound".to_owned(),
        })
    }

    /// Writes `frame` to `file` as a still, replacing anything there. It is
    /// lossless: a reader gives every sample back as it was, alpha too.
    /// Takes [`PixelFormat::Gray8`] and the RGB layouts of 8 bits, and fails with
    /// [`MediaError::Unsupported`] for the others, which it wouldn't keep
    /// exactly. The time the Frame starts at is not kept. Leaves no file if it
    /// fails.
    fn write_still(&self, file: &Path, frame: &Frame) -> Result<(), MediaError>;

    /// Starts writing `file` as sound alone, replacing anything there. It is
    /// uncompressed, a reader gives back the samples as `depth` keeps them, and
    /// the same samples give the same bytes. Fails with
    /// [`MediaError::InvalidRequest`] for a sample rate it can't write.
    fn create_sound(
        &self,
        file: &Path,
        format: SoundFormat,
        depth: SampleDepth,
    ) -> Result<Box<dyn SampleSink>, MediaError> {
        let _ = (file, format, depth);
        Err(MediaError::Unsupported {
            reason: "this writer writes no sound".to_owned(),
        })
    }
}

/// A sound file being written. Dropping it unfinished removes the file.
pub trait SampleSink: Send {
    /// Appends interleaved `samples`. Any number that isn't a whole one for
    /// every channel is an [`MediaError::InvalidRequest`].
    fn write(&mut self, samples: &[f32]) -> Result<(), MediaError>;

    /// Writes whatever is buffered and closes the file.
    fn finish(self: Box<Self>) -> Result<(), MediaError>;
}

/// A media file being written. Dropping it unfinished removes the file.
pub trait MediaSink: Send {
    /// Appends `frame`, which must have the encoding's size and layout and
    /// start when the method that made this sink says. Any other Frame is an
    /// [`MediaError::InvalidRequest`].
    fn write_frame(&mut self, frame: &Frame) -> Result<(), MediaError>;

    /// Appends interleaved `samples` to the sound, which starts with the first
    /// Frame. It may be ahead of the Frames or behind them, but what is ahead is
    /// kept until they catch up. A file that was started without sound, or a
    /// number that isn't a whole one for every channel, is an
    /// [`MediaError::InvalidRequest`].
    fn write_sound(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        let _ = samples;
        Err(MediaError::InvalidRequest {
            reason: "the file was started without sound".to_owned(),
        })
    }

    /// Encodes whatever is buffered and closes the file.
    fn finish(self: Box<Self>) -> Result<(), MediaError>;
}

/// Says what 3D media is, as [`MediaReader`] does of what is seen and heard.
/// Drawing it is no part of this: only `studio-render` does, and never through
/// core (ADR-0025).
pub trait ThreeDReader: Send + Sync {
    /// Reads the whole of `file`, and checks it, to say of which mesh or splat it
    /// is. `None` if it is no 3D media.
    /// Fails with [`MediaError::Unsupported`] if it is, but of a kind that isn't
    /// read, and with [`MediaError::Decode`] if it is damaged.
    fn inspect(&self, file: &Path) -> Result<Option<MediaSpec>, MediaError>;

    /// The one file that `file` and those it needs are together, without loss.
    /// `None` if it needs none, whatever it is.
    fn packed(&self, file: &Path) -> Result<Option<Vec<u8>>, MediaError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Turned by a quarter about x, and made twice as large.
    #[test]
    fn four_quarters_about_an_axis_are_no_change() {
        for axis in 0..3 {
            let mut turned = Correction::NONE;
            for _ in 0..4 {
                turned = turned.turned_on(axis, 1);
            }
            assert_eq!(turned, Correction::NONE);
            assert_eq!(turned.turned_on(axis, -1).turned_on(axis, 1), turned);
        }
    }

    #[test]
    fn a_quarter_goes_about_the_axis_of_the_world() {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let kept = |numbers: [f64; 4]| numbers.map(|it| Millionths::new(it).unwrap());
        let tilted = Correction::NONE.turned_on(0, 1);
        assert_eq!(tilted.rotation, kept([half, 0.0, 0.0, half]));
        let turned = tilted.turned_on(1, 1);
        assert_eq!(turned.rotation, kept([0.5, 0.5, -0.5, 0.5]));
    }

    #[test]
    fn a_corrected_box_still_holds_everything() {
        let corner = |metres: [f64; 3]| metres.map(|side| Millionths::new(side).unwrap());
        let bounds = BoundingBox {
            from: corner([-1.0, 0.0, -3.0]),
            to: corner([1.0, 2.0, 5.0]),
        };
        let [half, zero] = [0.5_f64.sqrt(), 0.0].map(|part| Millionths::new(part).unwrap());
        let correction = Correction {
            rotation: [half, zero, zero, half],
            scale: Millionths::whole(2),
        };

        let corrected = bounds.corrected(&correction);

        assert_eq!(bounds.corrected(&Correction::NONE), bounds);
        assert_eq!(corrected.from, corner([-2.0, -10.0, 0.0]));
        assert_eq!(corrected.to, corner([2.0, 6.0, 4.0]));
        let vast = Correction {
            scale: Millionths::MAX,
            ..Correction::NONE
        };
        let corrected = bounds.corrected(&vast);
        assert_eq!(corrected.from[0].value(), -Millionths::MAX.value());
        assert_eq!(corrected.to[0], Millionths::MAX);
    }

    /// Bundles store an Asset's spec as this JSON, so what an older project
    /// has must still read, and write back the same.
    #[test]
    fn stored_specs_read_unchanged() {
        for (stored, kind) in [
            (
                r#"{"kind":"video","codec":"vp9","width":128,"height":96,"frame_rate":{"num":24,"den":1},"duration":{"num":1,"den":1},"frames":24}"#,
                MediaKind::Video,
            ),
            (
                r#"{"kind":"image","width":64,"height":48,"codec":"png"}"#,
                MediaKind::Image,
            ),
            (
                r#"{"kind":"mesh","triangles":12,"materials":1,"bounds":{"from":[-500000,0,-500000],"to":[500000,1000000,500000]},"animated":true}"#,
                MediaKind::Mesh,
            ),
            (
                r#"{"kind":"splat","gaussians":1000,"degree":3,"bounds":{"from":[0,0,0],"to":[1,1,1]}}"#,
                MediaKind::Splat,
            ),
            (
                r#"{"kind":"splat","gaussians":1000,"degree":3,"bounds":{"from":[0,0,0],"to":[1,1,1]},"upright":{"rotation":[0,0,1000000,0],"scale":1000000}}"#,
                MediaKind::Splat,
            ),
        ] {
            let spec: MediaSpec = serde_json::from_str(stored).unwrap();

            assert_eq!(spec.kind(), kind);
            assert_eq!(
                serde_json::to_value(&spec).unwrap(),
                serde_json::from_str::<serde_json::Value>(stored).unwrap()
            );
        }
    }
}
