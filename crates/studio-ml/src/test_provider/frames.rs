//! The test Provider's procedural frames: a pure function of the request,
//! each carrying a large-block stamp of the seed and the frame index that
//! survives AV1 and VP9 compression, so a test can decode any media made
//! from them and tell which Take and frame it shows. Those made from
//! images carry a second stamp, in their colour, that says which images, and
//! those that follow a Camera Path a third, beside it, that says where the
//! camera is.

use studio_core::{
    BlobHash, Camera, CameraPath, ColorMeta, ColorRange, ControlKind, EditRate, Format, Frame,
    JobRequest, MediaRef, MediaSpec, Millionths, MoveDirection, PixelFormat, ProviderError,
    Rational, VideoCodec, VideoEncoding, YuvMatrix,
};

/// The stamp's grid: 16 columns by 8 rows of cells, each one bit.
const COLUMNS: u32 = 16;
const ROWS: u32 = 8;
/// Bits 0–63 hold the seed, 64–95 the frame index, 96–111 a check over
/// both, and 112–127 a fixed pattern that marks a stamped frame.
const SYNC: u16 = 0xa5c3;

/// The smallest frame side the stamp stays readable in: cells of 4×8 pixels.
pub const MIN_SIDE: u32 = 64;

/// Luma of a cell holding 0 and 1, in limited range, before the texture.
const DARK: i32 = 48;
const BRIGHT: i32 = 200;
/// How far the texture moves luma either way.
const TEXTURE: i32 = 12;

/// The seed and frame index a frame's stamp encodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub seed: u64,
    pub frame: u32,
}

/// The input stamp's grid, over the colour of a frame: 8 by 8 cells, each
/// one bit. Bits 0–47 hold the stamp and 48–63 a check over it.
const INPUT_GRID: u32 = ROWS;
/// A cell's U and V: these for 1, and swapped for 0.
const INPUT_CHROMA: (u8, u8) = (160, 96);
/// The camera stamp shares that grid and those bits. A cell says its bit by
/// how far U and V both lie above the middle for 1, or below it for 0, which
/// leaves what lies between them to the input stamp.
const CAMERA_CHROMA: i32 = 24;

/// Which images a frame was made from: for a first image alone the start of
/// its blob's hash, and with Characters or Control Maps the start of a hash
/// over the first image, if any, the name and images of each Character, and
/// the kind, strength and image or video of each map, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InputStamp(u64);

impl InputStamp {
    /// The stamp of frames made from the image kept as `blob`.
    pub fn of(blob: &BlobHash) -> InputStamp {
        let start = u64::from_str_radix(&blob.to_hex()[..12], 16);
        InputStamp(start.expect("a hash is written in hex digits"))
    }

    /// The stamp of frames that start on `first_image`, if there is one, and
    /// were shown `characters`: the name of each, and its images.
    pub fn shown(first_image: Option<&BlobHash>, characters: &[(&str, &[BlobHash])]) -> InputStamp {
        InputStamp::given(first_image, characters, &[])
    }

    /// The stamp of frames that also follow `maps`: the kind of each, how
    /// strongly, and the map.
    pub fn given(
        first_image: Option<&BlobHash>,
        characters: &[(&str, &[BlobHash])],
        maps: &[(ControlKind, Option<Millionths>, BlobHash)],
    ) -> InputStamp {
        InputStamp::of(&BlobHash::of(&written(&(first_image, characters, maps))))
    }

    /// The stamp of a `picture` in which somebody was made to say `audio`, as it
    /// was sent: a video or an image.
    pub fn synced(picture: &BlobHash, audio: &BlobHash) -> InputStamp {
        InputStamp::of(&BlobHash::of(&written(&(picture, audio))))
    }

    /// The stamp of frames driven by `audio`, along with any `first_image`,
    /// `characters` and `maps`.
    pub fn driven(
        first_image: Option<&BlobHash>,
        characters: &[(&str, &[BlobHash])],
        maps: &[(ControlKind, Option<Millionths>, BlobHash)],
        audio: &BlobHash,
    ) -> InputStamp {
        InputStamp::of(&BlobHash::of(&written(&(
            first_image,
            characters,
            maps,
            audio,
        ))))
    }

    /// The stamp of what `request` works from, if that is any picture or
    /// driving sound.
    fn of_request(request: &JobRequest) -> Option<InputStamp> {
        let first_image = match request {
            JobRequest::ImageToVideo { first_image, .. } => Some(&first_image.blob),
            JobRequest::LipSync { video, audio, .. } => {
                return Some(InputStamp::synced(&video.blob, &audio.blob));
            }
            JobRequest::TalkingVideo { image, audio, .. } => {
                return Some(InputStamp::synced(&image.blob, &audio.blob));
            }
            _ => None,
        };
        let audio = request.driving_audio().map(|audio| &audio.blob);
        if request.characters().is_empty() && request.controls().is_empty() && audio.is_none() {
            return first_image.map(InputStamp::of);
        }
        let images = request.characters().iter().map(|character| {
            let blobs: Vec<BlobHash> = character.images.iter().map(|image| image.blob).collect();
            (character.name.as_str(), blobs)
        });
        let images: Vec<(&str, Vec<BlobHash>)> = images.collect();
        let characters: Vec<(&str, &[BlobHash])> = images
            .iter()
            .map(|(name, blobs)| (*name, &blobs[..]))
            .collect();
        let maps = request.controls().iter();
        let maps: Vec<_> = maps
            .map(|map| (map.kind, map.strength, map.media.blob))
            .collect();
        Some(match audio {
            Some(audio) => InputStamp::driven(first_image, &characters, &maps, audio),
            None => InputStamp::given(first_image, &characters, &maps),
        })
    }

    /// The 64 bits it is drawn from.
    fn bits(self) -> u64 {
        checked(self.0)
    }
}

/// The 48 bits of `stamp` with a check over them, which tells them apart from
/// a frame of one tint, as that reads as equal bits.
fn checked(stamp: u64) -> u64 {
    let check = mix(stamp ^ u64::from(SYNC)) & 0xffff;
    stamp | (check << 48)
}

/// Where the camera is in a frame, or which Move an Endpoint that knows it by
/// name was told: the start of a hash over all of that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CameraStamp(u64);

impl CameraStamp {
    /// The stamp of a frame seen by `camera`.
    pub fn of(camera: &Camera) -> CameraStamp {
        CameraStamp::over(camera)
    }

    /// The stamp of every frame of a clip whose Endpoint was told `direction`.
    pub fn told(direction: MoveDirection) -> CameraStamp {
        CameraStamp::over(&direction)
    }

    fn over(what: &impl serde::Serialize) -> CameraStamp {
        CameraStamp(mix(fold(FOLD_START, &written(what))) & 0xffff_ffff_ffff)
    }

    /// The 64 bits it is drawn from.
    fn bits(self) -> u64 {
        checked(self.0)
    }
}

/// What a hash over part of a request is made of: its serde form.
fn written(part: &impl serde::Serialize) -> Vec<u8> {
    serde_json::to_vec(part).expect("a request is plain data")
}

/// The frames the test Provider renders for one request, at its size. For a
/// video they are NV12, limited-range BT.709, at the request's rate and
/// covering its duration, frame `n` starting at `n / rate`. Those of a video
/// whose lips are synced are as many as that has, at its rate, and those of a
/// talking video last as long as its sound, at 24 a second. A still is one RGB
/// frame.
#[derive(Debug, Clone)]
pub struct Frames {
    /// Whether this is a still's one frame.
    still: bool,
    /// The images it was made from, if any.
    input: Option<InputStamp>,
    /// The Camera Path it follows, if any.
    camera: Option<CameraPath>,
    /// The Move it was told instead, if any.
    named: Option<MoveDirection>,
    seed: u64,
    width: u32,
    height: u32,
    frame_time: Rational,
    count: u32,
    /// Everything else in the request, which the texture and tint follow.
    content: u64,
}

impl Frames {
    /// The frames of `request`. Refuses a duration that holds no frame or
    /// more than `u32::MAX`, and a frame size under [`MIN_SIDE`].
    pub fn new(request: &JobRequest) -> Result<Frames, ProviderError> {
        let unsupported = |reason: String| ProviderError::Unsupported { reason };
        // A still has no time: it is one frame, shown for a second.
        let still = (Rational::whole(1), Rational::whole(1));
        let (frame_size, seed, (duration, rate)) = match request {
            JobRequest::TextToVideo {
                duration,
                frame_size,
                rate,
                seed,
                ..
            } => (*frame_size, seed, (*duration, rate_of(*rate))),
            JobRequest::TextToImage {
                frame_size, seed, ..
            } => (*frame_size, seed, still),
            JobRequest::ImageToVideo {
                duration,
                frame_size,
                rate,
                seed,
                ..
            } => (*frame_size, seed, (*duration, rate_of(*rate))),
            JobRequest::LipSync { video, seed, .. } => {
                let (size, time) = size_and_time(&video.spec)?;
                (size, seed, time)
            }
            JobRequest::TalkingVideo {
                image, audio, seed, ..
            } => (
                image_size_of(&image.spec)?,
                seed,
                (length_of(audio)?, TALKING_RATE),
            ),
            JobRequest::TextToSoundEffect { .. }
            | JobRequest::TextToMusic { .. }
            | JobRequest::VideoToAudio { .. }
            | JobRequest::TextToSpeech { .. }
            | JobRequest::ImageTo3D { .. }
            | JobRequest::VoiceClone { .. } => {
                return Err(unsupported("a sound and a shape have no frames".to_owned()));
            }
            analysis @ (JobRequest::DepthEstimation { .. }
            | JobRequest::FaceDetection { .. }
            | JobRequest::FaceEmbedding { .. }
            | JobRequest::PoseEstimation { .. }
            | JobRequest::Alignment { .. }) => {
                return Err(ProviderError::Unsupported {
                    reason: format!("the test Provider makes no {}", analysis.capability()),
                });
            }
        };
        let (width, height) = (frame_size.width(), frame_size.height());
        if width < MIN_SIDE || height < MIN_SIDE {
            return Err(unsupported(format!(
                "the test Provider renders frames at least {MIN_SIDE}x{MIN_SIDE}, not {width}x{height}"
            )));
        }
        let frames = frame_count(duration, rate).ok_or_else(|| {
            unsupported(format!(
                "a duration of {duration} s at {}/{} fps is not 1 to {} frames",
                rate.num(),
                rate.den(),
                u32::MAX
            ))
        })?;
        Ok(Frames {
            still: matches!(request, JobRequest::TextToImage { .. }),
            input: InputStamp::of_request(request),
            camera: match request {
                JobRequest::TextToVideo { camera, .. }
                | JobRequest::ImageToVideo { camera, .. } => camera.clone(),
                _ => None,
            },
            named: None,
            seed: *seed,
            width,
            height,
            frame_time: rate.recip().expect("an Edit Rate is positive"),
            count: frames,
            content: content_hash(request),
        })
    }

    /// The frames of the same request working from other media, which
    /// `digest` tells apart: everything but the stamps differs.
    pub fn made_from(self, digest: u64) -> Frames {
        Frames {
            content: mix(self.content ^ digest),
            ..self
        }
    }

    /// The frames of the same request on an Endpoint that was told
    /// `direction`.
    pub fn moving(self, direction: MoveDirection) -> Frames {
        Frames {
            content: mix(self.content ^ fold(FOLD_START, &written(&direction))),
            named: Some(direction),
            ..self
        }
    }

    /// How many frames it holds.
    pub fn len(&self) -> u32 {
        self.count
    }

    /// Always false: there is at least one frame.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether this is the one frame of a still, not a video.
    pub fn is_still(&self) -> bool {
        self.still
    }

    /// How a video's frames are written: losslessly, as FFV1.
    pub fn encoding(&self) -> VideoEncoding {
        VideoEncoding {
            codec: VideoCodec::Ffv1,
            width: self.width,
            height: self.height,
            frame_rate: self.frame_time.recip().expect("positive"),
            format: PixelFormat::Nv12,
            color: COLOR,
        }
    }

    /// Every frame, in order.
    pub fn iter(&self) -> impl Iterator<Item = Frame> + '_ {
        (0..self.count).map(|index| self.frame(index))
    }

    /// Frame `index`, which must be less than [`Frames::len`].
    pub fn frame(&self, index: u32) -> Frame {
        assert!(index < self.count, "frame {index} of {}", self.count);
        let (w, h) = (self.width as usize, self.height as usize);
        let pts = self
            .frame_time
            .checked_mul(Rational::whole(i64::from(index)))
            .expect("u32 frames at an Edit Rate fit");
        let bits = stamp_bits(Stamp {
            seed: self.seed,
            frame: index,
        });
        let frame_key = mix(self.content ^ u64::from(index).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let format = if self.still {
            PixelFormat::Rgb8
        } else {
            PixelFormat::Nv12
        };
        // One tint per frame, drifting with the index.
        let (u, v) = ((frame_key >> 8) % 128, (frame_key >> 24) % 128);
        let (u, v) = (64 + u as u8, 64 + v as u8);
        let mut data = Vec::with_capacity(format.frame_len(self.width, self.height));
        let input = self.input.map(InputStamp::bits);
        // Neighbouring lines are mostly the same, and copied.
        let mut above = None;
        for y in 0..h {
            let row = (y as u64 * u64::from(ROWS) / h as u64) as u32;
            let line = (row, y / 8);
            let len = w * if self.still { 3 } else { 1 };
            if above.replace(line) == Some(line) {
                data.extend_from_within(data.len() - len..);
                continue;
            }
            for x in 0..w {
                let column = (x as u64 * u64::from(COLUMNS) / w as u64) as u32;
                let bit = (bits >> (row * COLUMNS + column)) & 1 == 1;
                let base = if bit { BRIGHT } else { DARK };
                let block = mix(frame_key ^ (((x as u64 / 8) << 32) | (y as u64 / 8)));
                let texture = (block % (2 * TEXTURE as u64 + 1)) as i32 - TEXTURE;
                let luma = (base + texture) as u8;
                if self.still {
                    // Green, most of the brightness, holds the stamp. That of
                    // the images is in how much more blue than red there is.
                    let cell = row * INPUT_GRID + (x * INPUT_GRID as usize / w) as u32;
                    let (blue, red) = match input.map(|bits| (bits >> cell) & 1 == 1) {
                        Some(true) => INPUT_CHROMA,
                        Some(false) => (INPUT_CHROMA.1, INPUT_CHROMA.0),
                        None => (v, u),
                    };
                    data.extend_from_slice(&[red, luma, blue]);
                } else {
                    data.push(luma);
                }
            }
        }
        if !self.still {
            let (w, h) = (w.div_ceil(2), h.div_ceil(2));
            let followed = (self.camera.as_ref()).map(|path| CameraStamp::of(&path.at(pts)));
            let camera = followed.or(self.named.map(CameraStamp::told));
            let camera = camera.map(CameraStamp::bits);
            let chroma = |cell: u32| {
                let is_set = |bits: u64| (bits >> cell) & 1 == 1;
                let (u, v) = match input.map(is_set) {
                    Some(true) => INPUT_CHROMA,
                    Some(false) => (INPUT_CHROMA.1, INPUT_CHROMA.0),
                    None if camera.is_some() => (128, 128),
                    None => (u, v),
                };
                let lift = match camera.map(is_set) {
                    Some(true) => CAMERA_CHROMA,
                    Some(false) => -CAMERA_CHROMA,
                    None => 0,
                };
                [u, v].map(|chroma| (i32::from(chroma) + lift) as u8)
            };
            let cell = |at: usize, len: usize| (at * INPUT_GRID as usize / len) as u32;
            let mut above = None;
            for y in 0..h {
                let row = cell(y, h);
                if above.replace(row) == Some(row) {
                    data.extend_from_within(data.len() - w * 2..);
                    continue;
                }
                data.extend((0..w).flat_map(|x| chroma(row * INPUT_GRID + cell(x, w))));
            }
        }
        Frame {
            pts,
            width: self.width,
            height: self.height,
            format,
            color: if self.still { STILL_COLOR } else { COLOR },
            data,
        }
    }
}

const COLOR: ColorMeta = ColorMeta {
    matrix: YuvMatrix::Bt709,
    range: ColorRange::Limited,
};

const STILL_COLOR: ColorMeta = ColorMeta {
    matrix: YuvMatrix::Bt709,
    range: ColorRange::Full,
};

fn rate_of(rate: EditRate) -> Rational {
    Rational::new(i64::from(rate.num()), rate.den()).expect("an Edit Rate has a non-zero den")
}

/// `ceil(duration * rate)`, if that is 1 to `u32::MAX` frames.
fn frame_count(duration: Rational, rate: Rational) -> Option<u32> {
    let exact = duration.checked_mul(rate)?;
    let (num, den) = (exact.num(), i64::from(exact.den()));
    let frames = num.checked_add(den - 1)?.div_euclid(den);
    u32::try_from(frames).ok().filter(|&frames| frames > 0)
}

/// Reads the stamp of a frame rendered by [`Frames`], after any lossless or
/// lossy encoding and in any layout, or `None` if it carries no readable
/// stamp.
pub fn read_stamp(frame: &Frame) -> Option<Stamp> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w < COLUMNS as usize
        || h < ROWS as usize
        || frame.data.len() < frame.format.frame_len(frame.width, frame.height)
    {
        return None;
    }
    let mut bits = 0u128;
    for row in 0..ROWS {
        for column in 0..COLUMNS {
            // The middle half of the cell, clear of what blurs in from its neighbours.
            let cell = |i: u32, n: u32, len: usize| i as usize * len / n as usize;
            let (x0, x1) = (cell(column, COLUMNS, w), cell(column + 1, COLUMNS, w));
            let (y0, y1) = (cell(row, ROWS, h), cell(row + 1, ROWS, h));
            let (x0, x1) = (x0 + (x1 - x0) / 4, x1 - (x1 - x0) / 4);
            let (y0, y1) = (y0 + (y1 - y0) / 4, y1 - (y1 - y0) / 4);
            let (mut sum, mut count) = (0u64, 0u64);
            for y in y0..y1.max(y0 + 1) {
                for x in x0..x1.max(x0 + 1) {
                    sum += u64::from(brightness(frame, x, y));
                    count += 1;
                }
            }
            if sum / count >= 128 {
                bits |= 1 << (row * COLUMNS + column);
            }
        }
    }
    let stamp = Stamp {
        seed: bits as u64,
        frame: (bits >> 64) as u32,
    };
    (stamp_bits(stamp) == bits).then_some(stamp)
}

/// Reads which images a frame rendered by [`Frames`] was made from, after any
/// lossless or lossy encoding and in any layout, or `None` if it was made
/// from none.
pub fn read_input_stamp(frame: &Frame) -> Option<InputStamp> {
    read_grid(frame, blueness).map(InputStamp)
}

/// Reads where the camera is in a frame rendered by [`Frames`], as
/// [`read_input_stamp`] reads its image, or `None` if it follows no path.
pub fn read_camera_stamp(frame: &Frame) -> Option<CameraStamp> {
    read_grid(frame, purpleness).map(CameraStamp)
}

/// Reads the 48 bits of a stamp over the colour of `frame`, of which `lean`
/// gives each pixel's: above 0 for 1. `None` if their check fails.
fn read_grid(frame: &Frame, lean: fn(&Frame, usize, usize) -> i32) -> Option<u64> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w < MIN_SIDE as usize
        || h < MIN_SIDE as usize
        || frame.data.len() < frame.format.frame_len(frame.width, frame.height)
    {
        return None;
    }
    let mut bits = 0u64;
    for cell in 0..INPUT_GRID * INPUT_GRID {
        let (row, column) = ((cell / INPUT_GRID) as usize, (cell % INPUT_GRID) as usize);
        // The middle half of the cell, clear of what blurs in from its neighbours.
        let middle = |i: usize, len: usize| {
            let quarter = |n: usize| (4 * i + n) * len / (4 * INPUT_GRID as usize);
            quarter(1)..quarter(3)
        };
        let leaning: i64 = middle(row, h)
            .flat_map(|y| middle(column, w).map(move |x| (x, y)))
            .map(|(x, y)| i64::from(lean(frame, x, y)))
            .sum();
        if leaning > 0 {
            bits |= 1 << cell;
        }
    }
    let stamp = bits & 0xffff_ffff_ffff;
    (checked(stamp) == bits).then_some(stamp)
}

/// How much more blue than red a pixel is, whatever the layout.
fn blueness(frame: &Frame, x: usize, y: usize) -> i32 {
    let (blue, red) = blue_and_red(frame, x, y);
    blue - red
}

/// How much more blue and red than green a pixel is, whatever the layout.
fn purpleness(frame: &Frame, x: usize, y: usize) -> i32 {
    let (blue, red) = blue_and_red(frame, x, y);
    match frame.format {
        PixelFormat::P010 | PixelFormat::Nv12 => blue + red - 256,
        PixelFormat::Rgb8 | PixelFormat::Rgba8 => {
            blue + red - 2 * i32::from(brightness(frame, x, y))
        }
        PixelFormat::Gray8 => 0,
        PixelFormat::RgbaF32 => unreachable!("no Node asks for linear light"),
    }
}

/// How blue and how red a pixel is: its U and V, or its B and R.
fn blue_and_red(frame: &Frame, x: usize, y: usize) -> (i32, i32) {
    let (w, h) = (frame.width as usize, frame.height as usize);
    // Where the pixel's pair of U and V starts, counted in samples.
    let chroma = w * h + 2 * (y / 2 * w.div_ceil(2) + x / 2);
    let (blue, red) = match frame.format {
        // The high byte of each 16-bit sample.
        PixelFormat::P010 => (2 * chroma + 1, 2 * chroma + 3),
        PixelFormat::Nv12 => (chroma, chroma + 1),
        PixelFormat::Rgb8 => (3 * (y * w + x) + 2, 3 * (y * w + x)),
        PixelFormat::Rgba8 => (4 * (y * w + x) + 2, 4 * (y * w + x)),
        PixelFormat::Gray8 => (y * w + x, y * w + x),
        PixelFormat::RgbaF32 => unreachable!("no Node asks for linear light"),
    };
    (i32::from(frame.data[blue]), i32::from(frame.data[red]))
}

/// A pixel's brightness from 0 to 255, full range, whatever the layout.
fn brightness(frame: &Frame, x: usize, y: usize) -> u8 {
    let w = frame.width as usize;
    match frame.format {
        PixelFormat::P010 => {
            // The 10-bit luma's top eight bits are the high byte.
            let luma = i32::from(frame.data[(y * w + x) * 2 + 1]);
            ((luma - 16).clamp(0, 219) * 255 / 219) as u8
        }
        PixelFormat::Nv12 => {
            let luma = i32::from(frame.data[y * w + x]);
            ((luma - 16).clamp(0, 219) * 255 / 219) as u8
        }
        PixelFormat::Rgb8 | PixelFormat::Rgba8 => {
            let size = if frame.format == PixelFormat::Rgb8 {
                3
            } else {
                4
            };
            let p = &frame.data[(y * w + x) * size..];
            ((54 * u32::from(p[0]) + 183 * u32::from(p[1]) + 19 * u32::from(p[2])) >> 8) as u8
        }
        PixelFormat::Gray8 => frame.data[y * w + x],
        PixelFormat::RgbaF32 => unreachable!("no Node asks for linear light"),
    }
}

/// The 128 bits a stamp is drawn from.
fn stamp_bits(stamp: Stamp) -> u128 {
    let payload = u128::from(stamp.seed) | (u128::from(stamp.frame) << 64);
    let check = (mix(stamp.seed ^ u64::from(stamp.frame).rotate_left(32)) & 0xffff) as u128;
    payload | (check << 96) | (u128::from(SYNC) << 112)
}

/// Folds `bytes` into `hash`, as FNV-1a does.
pub(super) fn fold(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// How large the video of this `spec` is, and for how long and at what rate its
/// Frames are shown.
fn size_and_time(spec: &MediaSpec) -> Result<(Format, (Rational, Rational)), ProviderError> {
    let unsupported = |reason: String| ProviderError::Unsupported { reason };
    let MediaSpec::Video(video) = spec else {
        return Err(unsupported(
            "no lips move in anything but a video".to_owned(),
        ));
    };
    let size = size_of(spec)?;
    let frames = i64::try_from(video.frames).unwrap_or(i64::MAX);
    let each = video.frame_rate.recip();
    let duration = each.and_then(|each| each.checked_mul(Rational::whole(frames)));
    let duration = duration.ok_or_else(|| unsupported("the video has no rate".to_owned()))?;
    Ok((size, (duration, video.frame_rate)))
}

/// How many frames a second a talking video has.
const TALKING_RATE: Rational = Rational::whole(24);

/// How large the image of this `spec` is.
fn image_size_of(spec: &MediaSpec) -> Result<Format, ProviderError> {
    if !matches!(spec, MediaSpec::Image(_)) {
        return Err(ProviderError::Unsupported {
            reason: "a talking video starts from an image".to_owned(),
        });
    }
    size_of(spec)
}

/// How large the picture of this `spec` is.
fn size_of(spec: &MediaSpec) -> Result<Format, ProviderError> {
    let unsupported = |reason: String| ProviderError::Unsupported { reason };
    let (width, height) = spec
        .size()
        .ok_or_else(|| unsupported("a sound can't be seen".to_owned()))?;
    Format::new(width, height).map_err(|error| unsupported(error.to_string()))
}

/// How long the `sound` is.
fn length_of(sound: &MediaRef) -> Result<Rational, ProviderError> {
    let spec = sound.spec.sound();
    let length = spec.map(|spec| spec.duration);
    length.ok_or_else(|| ProviderError::Unsupported {
        reason: "nobody talks without a sound".to_owned(),
    })
}

/// What [`fold`] starts from.
pub(super) const FOLD_START: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a over every field of the request, so changing any of them changes
/// every frame.
fn content_hash(request: &JobRequest) -> u64 {
    let mut hash = FOLD_START;
    let mut eat = |bytes: &[u8]| hash = fold(hash, bytes);
    // Only what a request has is hashed: a still no time, and a request
    // without a resolution, a camera, Characters or Control Maps as before there
    // were any, which `MODEL_HASH` keeps.
    if !request.characters().is_empty() {
        eat(&written(&request.characters()));
    }
    if !request.controls().is_empty() {
        eat(&written(&request.controls()));
    }
    if let Some(audio) = request.driving_audio() {
        eat(&written(&audio.blob));
    }
    let (prompt, time, size, resolution, seed, camera) = match request {
        JobRequest::LipSync { video, audio, seed } => {
            eat(&written(&(video.blob, audio.blob, seed)));
            return hash;
        }
        JobRequest::TalkingVideo {
            image,
            audio,
            prompt,
            seed,
        } => {
            eat(&written(&(image.blob, audio.blob, prompt, seed)));
            return hash;
        }
        JobRequest::TextToVideo {
            prompt,
            duration,
            frame_size,
            resolution,
            rate,
            seed,
            camera,
            ..
        } => (
            prompt,
            Some((duration, rate)),
            frame_size,
            resolution,
            seed,
            camera.as_ref(),
        ),
        JobRequest::TextToImage {
            prompt,
            frame_size,
            resolution,
            seed,
            ..
        } => (prompt, None, frame_size, resolution, seed, None),
        JobRequest::ImageToVideo {
            first_image,
            prompt,
            duration,
            frame_size,
            resolution,
            rate,
            seed,
            camera,
            ..
        } => {
            eat(first_image.blob.to_hex().as_bytes());
            (
                prompt,
                Some((duration, rate)),
                frame_size,
                resolution,
                seed,
                camera.as_ref(),
            )
        }
        JobRequest::TextToSoundEffect { .. }
        | JobRequest::TextToMusic { .. }
        | JobRequest::VideoToAudio { .. }
        | JobRequest::TextToSpeech { .. }
        | JobRequest::ImageTo3D { .. }
        | JobRequest::VoiceClone { .. } => unreachable!("a sound and a shape have no frames"),
        JobRequest::DepthEstimation { .. }
        | JobRequest::FaceDetection { .. }
        | JobRequest::FaceEmbedding { .. }
        | JobRequest::PoseEstimation { .. }
        | JobRequest::Alignment { .. } => unreachable!("Frames::new refuses it"),
    };
    eat(&(prompt.len() as u64).to_le_bytes());
    eat(prompt.as_bytes());
    if let Some((duration, _)) = time {
        eat(&duration.num().to_le_bytes());
        eat(&duration.den().to_le_bytes());
    }
    eat(&size.width().to_le_bytes());
    eat(&size.height().to_le_bytes());
    if let Some((_, rate)) = time {
        eat(&rate.num().to_le_bytes());
        eat(&rate.den().to_le_bytes());
    }
    eat(&seed.to_le_bytes());
    if let Some(resolution) = resolution {
        eat(&resolution.short_side().to_le_bytes());
    }
    if let Some(camera) = camera {
        eat(&written(camera));
    }
    hash
}

/// SplitMix64's finaliser: a well-spread 64-bit mix.
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use studio_core::{CharacterImages, ControlMap, ImageSpec, MediaRef, Resolution};

    use super::*;

    fn request() -> JobRequest {
        JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: "A lighthouse at dusk".into(),
            duration: Rational::new(1, 2).unwrap(),
            frame_size: Format::new(128, 96).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            seed: 0xdead_beef_0123_4567,
        }
    }

    fn frames(request: &JobRequest) -> Vec<Frame> {
        Frames::new(request).unwrap().iter().collect()
    }

    #[test]
    fn it_renders_nv12_frames_covering_the_duration_at_the_rate_and_size() {
        let frames = frames(&request());

        assert_eq!(frames.len(), 12);
        for (index, frame) in frames.iter().enumerate() {
            assert_eq!((frame.width, frame.height), (128, 96));
            assert_eq!(frame.format, PixelFormat::Nv12);
            assert_eq!(frame.data.len(), PixelFormat::Nv12.frame_len(128, 96));
            assert_eq!(frame.pts, Rational::new(index as i64, 24).unwrap());
        }
    }

    #[test]
    fn a_partial_last_frame_still_counts() {
        let JobRequest::TextToVideo {
            prompt,
            frame_size,
            rate,
            seed,
            ..
        } = request()
        else {
            unreachable!("it asks for a video")
        };
        let generated = Frames::new(&JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt,
            duration: Rational::new(1, 10).unwrap(),
            frame_size,
            resolution: None,
            rate,
            camera: None,
            seed,
        })
        .unwrap();

        assert_eq!(generated.len(), 3, "2.4 frames round up");
    }

    #[test]
    fn the_same_request_renders_byte_identical_frames() {
        assert_eq!(frames(&request()), frames(&request()));
    }

    #[test]
    fn changing_any_field_of_the_request_changes_every_frame() {
        let JobRequest::TextToVideo {
            prompt,
            duration,
            frame_size,
            rate,
            seed,
            ..
        } = request()
        else {
            unreachable!("it asks for a video")
        };
        let variants = [
            JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: "A lighthouse at dawn".into(),
                duration,
                frame_size,
                resolution: None,
                rate,
                camera: None,
                seed,
            },
            JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: prompt.clone(),
                duration: Rational::new(13, 24).unwrap(),
                frame_size,
                resolution: None,
                rate,
                camera: None,
                seed,
            },
            JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: prompt.clone(),
                duration,
                frame_size: Format::new(128, 128).unwrap(),
                resolution: None,
                rate,
                camera: None,
                seed,
            },
            JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: prompt.clone(),
                duration,
                frame_size,
                resolution: None,
                rate: EditRate::new(25, 1).unwrap(),
                camera: None,
                seed,
            },
            JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: prompt.clone(),
                duration,
                frame_size,
                resolution: None,
                rate,
                camera: None,
                seed: seed + 1,
            },
            JobRequest::TextToVideo {
                audio: None,
                controls: Vec::new(),
                characters: Vec::new(),
                prompt: prompt.clone(),
                duration,
                frame_size,
                resolution: Resolution::new(720),
                rate,
                camera: None,
                seed,
            },
        ];
        let original = frames(&request());

        for variant in variants {
            let changed = frames(&variant);
            for (index, frame) in original.iter().enumerate().take(changed.len()) {
                assert_ne!(frame.data, changed[index].data, "{variant:?} frame {index}");
            }
        }
    }

    #[test]
    fn every_frame_stamps_the_seed_and_its_index() {
        for (index, frame) in frames(&request()).iter().enumerate() {
            assert_eq!(
                read_stamp(frame),
                Some(Stamp {
                    seed: 0xdead_beef_0123_4567,
                    frame: index as u32
                })
            );
        }
    }

    #[test]
    fn the_stamp_survives_noise_and_blur() {
        let frame = Frames::new(&request()).unwrap().frame(5);
        let luma = (frame.width * frame.height) as usize;
        let mut noisy = frame.clone();
        let mut state = 1u64;
        for sample in &mut noisy.data[..luma] {
            state = mix(state);
            *sample = (i32::from(*sample) + (state % 61) as i32 - 30).clamp(0, 255) as u8;
        }
        let mut blurred = frame.clone();
        let w = frame.width as usize;
        for (i, sample) in blurred.data[..luma].iter_mut().enumerate() {
            let x = i % w;
            let (l, r) = (i - x.min(3), i + (w - 1 - x).min(3));
            *sample =
                ((u32::from(frame.data[l]) + u32::from(frame.data[i]) + u32::from(frame.data[r]))
                    / 3) as u8;
        }

        let expected = Some(Stamp {
            seed: 0xdead_beef_0123_4567,
            frame: 5,
        });
        assert_eq!(read_stamp(&noisy), expected);
        assert_eq!(read_stamp(&blurred), expected);
    }

    #[test]
    fn a_frame_without_a_stamp_reads_as_none() {
        let mut flat = Frames::new(&request()).unwrap().frame(0);
        flat.data.fill(128);

        assert_eq!(read_stamp(&flat), None);
    }

    #[test]
    fn frames_too_small_to_stamp_or_durations_with_no_frame_are_refused() {
        let JobRequest::TextToVideo {
            prompt,
            duration,
            rate,
            seed,
            ..
        } = request()
        else {
            unreachable!("it asks for a video")
        };
        let tiny = JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: prompt.clone(),
            duration,
            frame_size: Format::new(32, 96).unwrap(),
            resolution: None,
            rate,
            camera: None,
            seed,
        };
        let instant = JobRequest::TextToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            prompt,
            duration: Rational::ZERO,
            frame_size: Format::new(128, 96).unwrap(),
            resolution: None,
            rate,
            camera: None,
            seed,
        };

        for refused in [tiny, instant] {
            assert!(matches!(
                Frames::new(&refused),
                Err(ProviderError::Unsupported { .. })
            ));
        }
    }
    fn still_request(prompt: &str) -> JobRequest {
        JobRequest::TextToImage {
            controls: Vec::new(),
            characters: Vec::new(),
            prompt: prompt.into(),
            frame_size: Format::new(128, 96).unwrap(),
            resolution: None,
            seed: 7,
        }
    }

    /// A request to animate the image whose bytes are `image`.
    fn animate(image: &[u8]) -> JobRequest {
        JobRequest::ImageToVideo {
            audio: None,
            controls: Vec::new(),
            characters: Vec::new(),
            first_image: MediaRef {
                blob: BlobHash::of(image),
                spec: MediaSpec::Image(ImageSpec {
                    width: 128,
                    height: 96,
                    codec: "png".to_owned(),
                }),
            },
            prompt: "The lamp turns".into(),
            duration: Rational::new(1, 2).unwrap(),
            frame_size: Format::new(128, 96).unwrap(),
            resolution: None,
            rate: EditRate::new(24, 1).unwrap(),
            camera: None,
            seed: 7,
        }
    }

    #[test]
    fn a_still_is_one_stamped_rgb_frame() {
        let [still] = frames(&still_request("A lighthouse")).try_into().unwrap();

        assert_eq!((still.width, still.height), (128, 96));
        assert_eq!(still.format, PixelFormat::Rgb8);
        assert_eq!(still.data.len(), PixelFormat::Rgb8.frame_len(128, 96));
        assert_eq!(read_stamp(&still), Some(Stamp { seed: 7, frame: 0 }));
        assert_eq!(read_input_stamp(&still), None);
        assert_ne!(frames(&still_request("A harbour"))[0].data, still.data);
    }

    /// `request`, along a path that goes from the origin 6 m ahead in the
    /// half second it lasts.
    fn followed(mut request: JobRequest) -> (JobRequest, CameraPath) {
        let end = Rational::new(1, 2).unwrap();
        let ahead = studio_core::CameraMove {
            direction: studio_core::MoveDirection::DollyIn,
            amount: studio_core::Millionths::new(6.0).unwrap(),
            start: Rational::ZERO,
            end,
        };
        let path = CameraPath::default().with_moves(&[ahead]).unwrap();
        if let JobRequest::TextToVideo { camera, .. } | JobRequest::ImageToVideo { camera, .. } =
            &mut request
        {
            *camera = Some(path.clone());
        }
        (request, path)
    }

    #[test]
    fn frames_that_follow_a_path_say_where_the_camera_is_beside_the_other_stamps() {
        for (plain, image) in [
            (request(), None),
            (animate(b"one"), Some(InputStamp::of(&BlobHash::of(b"one")))),
        ] {
            let unsteered = frames(&plain);
            let (request, path) = followed(plain);
            let steered = frames(&request);

            assert_eq!(steered.len(), 12);
            for (index, (steered, unsteered)) in steered.iter().zip(&unsteered).enumerate() {
                let camera = CameraStamp::of(&path.at(steered.pts));
                assert_eq!(read_camera_stamp(steered), Some(camera), "frame {index}");
                assert_eq!(read_input_stamp(steered), image, "frame {index}");
                assert_eq!(read_stamp(steered), read_stamp(unsteered));
                assert_eq!(read_camera_stamp(unsteered), None);
            }
            let first = read_camera_stamp(&steered[0]);
            assert_ne!(first, read_camera_stamp(&steered[1]), "it moves");
        }
    }

    #[test]
    fn a_still_says_which_maps_it_follows_and_how_strongly() {
        let maps = |strength: Option<f64>| {
            let strength = strength.map(|strength| Millionths::new(strength).unwrap());
            [ControlKind::Depth, ControlKind::Edges].map(|kind| ControlMap {
                kind,
                strength,
                media: MediaRef {
                    blob: BlobHash::of(kind.input().as_bytes()),
                    spec: MediaSpec::Image(ImageSpec {
                        width: 128,
                        height: 96,
                        codec: "png".to_owned(),
                    }),
                },
            })
        };
        let plain = frames(&still_request("A quay"));
        let mut stamps = Vec::new();
        for strength in [None, Some(0.5), Some(1.0)] {
            let mut request = still_request("A quay");
            let JobRequest::TextToImage { controls, .. } = &mut request else {
                panic!("expected a still");
            };
            *controls = maps(strength).into();
            let steered = frames(&request);

            let given = maps(strength).map(|map| (map.kind, map.strength, map.media.blob));
            let stamp = InputStamp::given(None, &[], &given);
            assert_eq!(read_input_stamp(&steered[0]), Some(stamp));
            assert_eq!(read_stamp(&steered[0]), read_stamp(&plain[0]));
            assert_ne!(steered[0].data, plain[0].data);
            stamps.push(stamp);
        }
        stamps.dedup();
        assert_eq!(stamps.len(), 3);
    }

    #[test]
    fn stills_and_videos_say_who_they_were_shown_in_order() {
        let [first, front, side, dog] =
            [&b"first"[..], b"front", b"side", b"dog"].map(BlobHash::of);
        let image = |blob: &BlobHash| MediaRef {
            blob: *blob,
            spec: MediaSpec::Image(ImageSpec {
                width: 128,
                height: 96,
                codec: "png".to_owned(),
            }),
        };
        let shown = |cast: &[(&str, &[BlobHash])]| -> Vec<CharacterImages> {
            let shown = cast.iter().map(|(name, blobs)| CharacterImages {
                name: (*name).to_owned(),
                images: blobs.iter().map(image).collect(),
            });
            shown.collect()
        };
        let ana: (&str, &[BlobHash]) = ("Ana", &[front, side]);
        let rex: (&str, &[BlobHash]) = ("Rex", &[dog]);
        let mut stamps = Vec::new();
        for cast in [[ana, rex], [rex, ana]] {
            for (mut plain, start) in [
                (still_request("A quay"), None),
                (request(), None),
                (animate(b"first"), Some(&first)),
            ] {
                let without = frames(&plain);
                if let JobRequest::TextToImage { characters, .. }
                | JobRequest::TextToVideo { characters, .. }
                | JobRequest::ImageToVideo { characters, .. } = &mut plain
                {
                    *characters = shown(&cast);
                }
                let with = frames(&plain);

                let stamp = InputStamp::shown(start, &cast);
                for (with, without) in with.iter().zip(&without) {
                    assert_eq!(read_input_stamp(with), Some(stamp));
                    assert_eq!(read_stamp(with), read_stamp(without));
                    assert_ne!(with.data, without.data);
                }
                stamps.push(stamp);
            }
        }
        stamps.sort_by_key(|stamp| stamp.0);
        stamps.dedup();
        assert_eq!(stamps.len(), 4, "the order and the first image count");
    }

    #[test]
    fn frames_made_from_an_image_say_which_besides_their_own_stamp() {
        let (one, other) = (frames(&animate(b"one")), frames(&animate(b"other")));

        assert_eq!(one.len(), 12);
        for (index, (one, other)) in one.iter().zip(&other).enumerate() {
            let stamp = Stamp {
                seed: 7,
                frame: index as u32,
            };
            for (frame, image) in [(one, "one"), (other, "other")] {
                let made_from = InputStamp::of(&BlobHash::of(image.as_bytes()));
                assert_eq!(read_stamp(frame), Some(stamp));
                assert_eq!(read_input_stamp(frame), Some(made_from));
            }
        }
        for frame in frames(&request()) {
            assert_eq!(read_input_stamp(&frame), None, "made from words alone");
        }
    }

    #[test]
    fn talking_video_refuses_a_video_where_an_image_belongs() {
        let video = MediaRef {
            blob: BlobHash::of(b"video"),
            spec: MediaSpec::Video(studio_core::VideoSpec {
                width: 128,
                height: 96,
                frames: 24,
                frame_rate: Rational::whole(24),
                duration: Rational::whole(1),
                codec: "vp9".to_owned(),
                sound: None,
            }),
        };
        let audio = MediaRef {
            blob: BlobHash::of(b"audio"),
            spec: MediaSpec::Audio(studio_core::AudioSpec {
                duration: Rational::whole(1),
                sample_rate: 48_000,
                channels: 1,
                codec: "pcm_s16le".to_owned(),
            }),
        };
        let request = JobRequest::TalkingVideo {
            image: video,
            audio,
            prompt: None,
            seed: 1,
        };
        assert!(matches!(
            Frames::new(&request),
            Err(ProviderError::Unsupported { .. })
        ));
    }
}
