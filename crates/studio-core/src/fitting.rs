//! Fitting a request to an Endpoint: of the shapes, resolutions and lengths
//! an Endpoint offers, the ones that best give what a Node asks for, or the
//! limit that rules the Endpoint out.
//!
//! It is a pure function of the two, so that Routing can fit one request to
//! every candidate and compare what comes out.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::camera_fit::{CameraFit, CameraForm, CameraLoss, CameraWish, all_lost};
use crate::character::CharacterId;
use crate::character_lock::{CharacterLimits, CharacterWish, left_out};
use crate::compile::CompileWarning;
use crate::control::{self, ControlKind, ControlLimits, ControlWish, FittedControl, is_short};
use crate::error::Error;
use crate::image_to_3d::{self, SideView, ThreeDKind, ThreeDLimits, ThreeDWish};
use crate::media::MediaKind;
use crate::model::{EditRate, Format, Resolution};
use crate::pricing::Extent;
use crate::speech::{FittedVoice, SpeechLimits, SpeechWish, VoiceGap};
use crate::time::Rational;
use crate::voice::VoiceId;

/// What an Endpoint can take and make. The default is no limit at all: it
/// makes any shape, size and length it is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct Limits {
    /// The shapes it makes. Empty for any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aspects: Vec<Aspect>,
    /// The resolutions it offers. Empty if it renders the exact size asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolutions: Vec<Resolution>,
    /// The lengths it makes, and so those of the media it works from if what it
    /// makes is as long.
    #[serde(default, skip_serializing_if = "Durations::is_any")]
    pub durations: Durations,
    /// The lengths of the sound it takes along with a picture: filled up with
    /// silence to the picture's end for lip-sync and driving audio, or sent
    /// whole for talking video.
    #[serde(default, skip_serializing_if = "Durations::is_any")]
    pub sound: Durations,
    /// How many Frames it makes, if it makes video at whatever rate it is
    /// asked for. `durations` then counts for nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<FrameCounts>,
    /// The kinds of media it works from. Empty for any its Capability takes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<MediaKind>,
    /// The most Frames of a video it works from. Without it, any number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_frames: Option<u64>,
    /// The pictures it works from, and those of a video whose lips it moves.
    /// Any unless it says otherwise.
    #[serde(default, skip_serializing_if = "PictureLimits::is_any")]
    pub picture: PictureLimits,
    /// How it takes a camera, if it makes video. In words unless it says
    /// otherwise.
    #[serde(default, skip_serializing_if = "CameraForm::is_words")]
    pub camera: CameraForm,
    /// Whether it is made for a camera that moves, and makes nothing without.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub camera_needed: bool,
    /// Whether its videos have the shape of their first image, whatever shape
    /// is asked for. `aspects` then says nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_image_shapes: bool,
    /// What it takes of Characters, if it makes pictures or video. Nothing
    /// unless it says otherwise.
    #[serde(default, skip_serializing_if = "CharacterLimits::is_nothing")]
    pub characters: CharacterLimits,
    /// What it takes of Control Maps, if it makes pictures or video. Nothing
    /// unless it says otherwise.
    #[serde(default, skip_serializing_if = "ControlLimits::is_nothing")]
    pub controls: ControlLimits,
    /// The parts of a request that it takes one of each pair of, but not both.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refuses: Vec<[RequestPart; 2]>,
    /// What it takes of Voices, if it speaks, and how much text. No Voice
    /// unless it says otherwise.
    #[serde(default, skip_serializing_if = "SpeechLimits::is_nothing")]
    pub speech: SpeechLimits,
    /// Whether it can promise that nobody sings, if it makes music.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instrumental: bool,
    /// Whether a video-making Endpoint takes a driving sound on an `audio`
    /// input, and whether it makes nothing without one. Its shortest and
    /// longest length are in `sound`.
    #[serde(default, skip_serializing_if = "DrivingAudio::is_none")]
    pub driving_audio: DrivingAudio,
    /// What it makes in 3D, and from which views, if it does. Nothing unless it
    /// says otherwise.
    #[serde(default, skip_serializing_if = "ThreeDLimits::is_nothing")]
    pub three_d: ThreeDLimits,
}

/// A part of a request that not every other goes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestPart {
    /// The image a video starts on.
    FirstImage,
    /// A camera that moves.
    Camera,
    /// The reference images of Characters.
    Characters,
    /// The Control Maps that steer the layout.
    ControlMaps,
    /// Sound that drives a video while it is generated.
    DrivingAudio,
}

impl fmt::Display for RequestPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RequestPart::FirstImage => "a first image",
            RequestPart::Camera => "a camera",
            RequestPart::Characters => "Characters",
            RequestPart::ControlMaps => "Control Maps",
            RequestPart::DrivingAudio => "driving audio",
        })
    }
}

/// Whether a video-making Endpoint takes driving audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DrivingAudio {
    /// Takes no driving audio.
    #[default]
    None,
    /// Takes driving audio when given, and makes video without it too.
    Optional,
    /// Works only from driving audio, and makes nothing without it.
    Needed,
}

impl DrivingAudio {
    fn is_none(&self) -> bool {
        matches!(self, DrivingAudio::None)
    }
}

/// Which pictures an Endpoint works from, by their shape and size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct PictureLimits {
    /// The shapes it takes, from narrowest to widest. Without them, any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shapes: Option<ShapeRange>,
    /// The pixels that either side may have, from fewest to most. Without
    /// them, any number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sides: Option<SideRange>,
    /// The most pixels that the shorter side may have. Without it, as many as
    /// the longer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shorter_side: Option<u32>,
}

/// The narrowest and the widest picture shape an Endpoint works from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShapeRange {
    pub narrowest: Aspect,
    pub widest: Aspect,
}

/// The fewest and the most pixels that either side of a picture may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SideRange {
    pub fewest: u32,
    pub most: u32,
}

impl PictureLimits {
    fn is_any(&self) -> bool {
        *self == PictureLimits::default()
    }

    /// Whether an Endpoint with these limits works from a picture of `given`'s
    /// shape and size.
    pub fn take(self, given: Format) -> Result<(), LimitUnmet> {
        if let Some(ShapeRange { narrowest, widest }) = self.shapes {
            let shape = Aspect::of(given);
            let is_past = |end: Aspect, past| shape.cmp_width(end) == past && !end.is_of(given);
            if is_past(narrowest, Ordering::Less) || is_past(widest, Ordering::Greater) {
                return Err(LimitUnmet::PictureShape {
                    given,
                    narrowest,
                    widest,
                });
            }
        }
        if let Some(SideRange { fewest, most }) = self.sides
            && ![given.width(), given.height()]
                .iter()
                .all(|side| (fewest..=most).contains(side))
        {
            return Err(LimitUnmet::PictureSides {
                given,
                fewest,
                most,
            });
        }
        match self.shorter_side {
            Some(most) if given.width().min(given.height()) > most => {
                Err(LimitUnmet::PictureShorterSide { given, most })
            }
            _ => Ok(()),
        }
    }
}

/// How many Frames an Endpoint makes a video of: `min`, and every `step`
/// after it up to `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FrameCounts {
    pub min: u32,
    pub max: u32,
    pub step: u32,
}

impl FrameCounts {
    /// The lengths those are at `rate`.
    fn at(self, rate: EditRate) -> Durations {
        let seconds = |frames: u32| {
            let frames = Rational::whole(i64::from(frames));
            let each = Rational::new(i64::from(rate.den()), rate.num()).ok();
            each.and_then(|each| frames.checked_mul(each))
        };
        match (seconds(self.min), seconds(self.max), seconds(self.step)) {
            (Some(min), Some(max), step) => Durations::Between { min, max, step },
            _ => Durations::Any,
        }
    }
}

/// The end of some [`Durations`] that a length goes past.
enum Past {
    Shortest(Rational),
    Longest(Rational),
}

/// The lengths of video or audio an Endpoint makes, or takes, in seconds.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Durations {
    /// Any length.
    #[default]
    Any,
    /// These alone, in any order.
    OneOf(Vec<Rational>),
    /// From `min` to `max`. With a `step`, only `min` and whole steps after it.
    Between {
        min: Rational,
        max: Rational,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<Rational>,
    },
}

impl Durations {
    fn is_any(&self) -> bool {
        *self == Durations::Any
    }

    /// The longest of them, if there is one.
    pub(crate) fn longest(&self) -> Option<Rational> {
        match self {
            Durations::Any => None,
            Durations::OneOf(offered) => offered.iter().copied().max(),
            Durations::Between { max, .. } => Some(*max),
        }
    }

    /// The shortest of them, if there is one.
    fn shortest(&self) -> Option<Rational> {
        match self {
            Durations::Any => None,
            Durations::OneOf(offered) => offered.iter().copied().min(),
            Durations::Between { min, .. } => Some(*min),
        }
    }

    /// Whether `given` is no longer than the longest of them, give or take what
    /// containers round their times by, and else what that is.
    fn reach(&self, given: Rational) -> Result<(), Rational> {
        let longest = self.longest().filter(|&longest| is_short(longest, given));
        longest.map_or(Ok(()), Err)
    }

    /// Whether `given` lies between the shortest and the longest of them, give or
    /// take what containers round their times by.
    fn hold(&self, given: Rational) -> Result<(), Past> {
        self.reach(given).map_err(Past::Longest)?;
        match self.shortest() {
            Some(shortest) if is_short(given, shortest) => Err(Past::Shortest(shortest)),
            _ => Ok(()),
        }
    }

    /// The shortest of them that is at least `asked`, or else the longest.
    fn shortest_covering(&self, asked: Rational) -> Result<Rational, Rational> {
        match self {
            Durations::Any => Ok(asked),
            Durations::OneOf(offered) => {
                let long_enough = offered.iter().copied().filter(|&d| d >= asked).min();
                long_enough.ok_or_else(|| offered.iter().copied().max().unwrap_or(Rational::ZERO))
            }
            &Durations::Between { min, max, step } => {
                let last = whole_steps(min, max, step, i64::div_euclid).unwrap_or(max);
                if asked > last {
                    return Err(last);
                }
                if asked <= min {
                    return Ok(min);
                }
                let up = |num: i64, den: i64| num.div_euclid(den) + i64::from(num % den != 0);
                Ok(whole_steps(min, asked, step, up).unwrap_or(asked))
            }
        }
    }
}

/// `min` and as many whole steps after it as `round` makes of the numerator
/// and denominator of how many it takes to reach `to`. `None` if there is no
/// step to take, or the numbers don't fit.
fn whole_steps(
    min: Rational,
    to: Rational,
    step: Option<Rational>,
    round: impl Fn(i64, i64) -> i64,
) -> Option<Rational> {
    let step = step?;
    let steps = to.checked_sub(min)?.checked_mul(step.recip()?)?;
    let steps = Rational::whole(round(steps.num(), i64::from(steps.den())));
    min.checked_add(step.checked_mul(steps)?)
}

/// A picture's shape: its width to its height in lowest terms, such as 9:16.
/// On the wire it is written that way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RawAspect", into = "RawAspect")]
pub struct Aspect {
    width: u32,
    height: u32,
}

impl Aspect {
    /// `width` to `height`, reduced, or `None` if either is 0.
    pub const fn new(width: u32, height: u32) -> Option<Aspect> {
        if width == 0 || height == 0 {
            return None;
        }
        let (mut a, mut b) = (width, height);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        Some(Aspect {
            width: width / a,
            height: height / a,
        })
    }

    /// The exact shape of `size`.
    pub fn of(size: Format) -> Aspect {
        Aspect::new(size.width(), size.height()).expect("a Format has no side of 0")
    }

    /// The width, in lowest terms with the height.
    pub const fn width(self) -> u32 {
        self.width
    }

    /// The height, in lowest terms with the width.
    pub const fn height(self) -> u32 {
        self.height
    }

    /// Whether `size` has this shape, give or take the pixel that rounding
    /// to whole ones can cost a side: 854×480 is 16:9.
    pub fn is_of(self, size: Format) -> bool {
        let across = u64::from(size.width()) * u64::from(self.height);
        let down = u64::from(size.height()) * u64::from(self.width);
        across.abs_diff(down) < u64::from(self.width.max(self.height))
    }

    /// By how wide they are for their height.
    fn cmp_width(self, other: Aspect) -> Ordering {
        let this = u64::from(self.width) * u64::from(other.height);
        this.cmp(&(u64::from(other.width) * u64::from(self.height)))
    }

    /// The size of this shape whose shorter side is `resolution`.
    fn at(self, resolution: Resolution) -> Format {
        let short = resolution.short_side();
        let (narrow, broad) = (
            u64::from(self.width.min(self.height)),
            u64::from(self.width.max(self.height)),
        );
        let long = (u64::from(short) * broad + narrow / 2) / narrow;
        let long = u32::try_from(long).unwrap_or(u32::MAX);
        let (width, height) = match self.width <= self.height {
            true => (short, long),
            false => (long, short),
        };
        Format::new(width, height).expect("neither side is shorter than the resolution")
    }

    /// The smallest size of this shape, wider than `size`'s, that covers it.
    fn covering(self, size: Format) -> Format {
        let width = (u64::from(size.height()) * u64::from(self.width))
            .div_ceil(u64::from(self.height))
            .max(1);
        let width = u32::try_from(width).unwrap_or(u32::MAX);
        Format::new(width, size.height()).expect("neither side is 0")
    }
}

impl fmt::Display for Aspect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.width, self.height)
    }
}

impl FromStr for Aspect {
    type Err = Error;

    fn from_str(written: &str) -> Result<Aspect, Error> {
        written
            .split_once(':')
            .and_then(|(width, height)| Aspect::new(width.parse().ok()?, height.parse().ok()?))
            .ok_or_else(|| Error::InvalidArgument {
                reason: format!("an aspect is written like 16:9, not {written:?}"),
            })
    }
}

/// A picture's width to its height, such as 16:9.
#[derive(Serialize, Deserialize, JsonSchema)]
#[schemars(rename = "Aspect")]
struct RawAspect(#[schemars(regex(pattern = r"^[0-9]+:[0-9]+$"))] String);

impl TryFrom<RawAspect> for Aspect {
    type Error = Error;

    fn try_from(raw: RawAspect) -> Result<Aspect, Error> {
        raw.0.parse()
    }
}

impl From<Aspect> for RawAspect {
    fn from(aspect: Aspect) -> RawAspect {
        RawAspect(aspect.to_string())
    }
}

/// How finely a generation Node asks to be rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionChoice {
    /// The smallest resolution the Endpoint offers whose shorter side is at
    /// least the primary Format's, or its largest if none is.
    #[default]
    Auto,
    /// This one and no other: an Endpoint that doesn't offer it is ruled out.
    Named(Resolution),
}

impl fmt::Display for ResolutionChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolutionChoice::Auto => f.write_str("auto"),
            ResolutionChoice::Named(resolution) => resolution.fmt(f),
        }
    }
}

/// How many seconds of sound are sent along with a picture: filled up with
/// silence to the picture's end for lip-sync, or sent whole for talking video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundWish {
    /// As many as the sound is sent for: the picture's length for lip-sync, or
    /// the sound's own length for talking video.
    Lasts(Rational),
    /// The sound has this many before it is filled up. It isn't known how long
    /// the picture is, but it can't be shorter.
    AtLeast(Rational),
}

/// What a Node asks of whichever Endpoint takes its Job.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Wishes {
    /// The size and shape to make: the primary Format. `None` for a Node
    /// that makes no picture, or one as large as the media it works from.
    pub frame_size: Option<Format>,
    pub resolution: ResolutionChoice,
    /// At least how many seconds to make. `None` for a Node that makes a
    /// still, or something as long as the media it works from.
    pub duration: Option<Rational>,
    /// Whether the Model decides how many seconds to make. `duration` is then
    /// `None`, and the Job counts as the Endpoint's longest.
    pub any_duration: bool,
    /// The project's Edit Rate, for a Node that makes video.
    pub rate: Option<EditRate>,
    /// The kind of each piece of media it works from, where that is known.
    pub inputs: Vec<MediaKind>,
    /// How large and long that media is, for what `frame_size` and
    /// `duration` leave to it.
    pub source: Extent,
    /// How long the sound is that is sent along with a picture, as far as that
    /// is known. It isn't part of `source`.
    pub sound: Option<SoundWish>,
    /// How the camera is to move, if a Set is wired in.
    pub camera: Option<CameraWish>,
    /// Who is to be recognisable in what is made, in order.
    pub characters: Vec<CharacterWish>,
    /// Whether what is made starts on an image it is given.
    pub first_image: bool,
    /// The Control Maps that are to steer it.
    pub controls: Vec<ControlWish>,
    /// How large each picture is that it works from, where that is known and what
    /// is made has its shape but a size of its own, or is no picture, or the
    /// picture of the video whose lips are moved. They aren't part of `source`.
    pub pictures: Vec<Format>,
    /// How it is to be said, for a Node that speaks. Its text is in `source`.
    pub speech: Option<SpeechWish>,
    /// Whether nobody may sing in it, for a Node that makes music.
    pub instrumental: bool,
    /// Whether a video-making Node is driven by sound on its `audio` input.
    pub driving_audio: bool,
    /// What a Node is to make in 3D, and from which views, if it does.
    pub three_d: Option<ThreeDWish>,
}

impl Wishes {
    fn has(&self, part: RequestPart) -> bool {
        match part {
            RequestPart::FirstImage => self.first_image,
            RequestPart::Camera => self
                .camera
                .as_ref()
                .is_some_and(|camera| !camera.path.is_still()),
            RequestPart::Characters => !self.characters.is_empty(),
            RequestPart::ControlMaps => !self.controls.is_empty(),
            RequestPart::DrivingAudio => self.driving_audio,
        }
    }

    /// How large and long what an Endpoint makes of these wishes is, once
    /// they are `fitted` to it.
    pub fn made(&self, fitted: &Fitted) -> Extent {
        Extent {
            frame_size: fitted.frame_size.or(self.source.frame_size),
            duration: fitted.duration.or(self.source.duration),
            // One of a length of its own has a rate of its own too.
            frames: match fitted.duration {
                Some(_) => fitted.frames,
                None => self.source.frames,
            },
            text_length: self.source.text_length,
        }
    }
}

/// What an Endpoint will be asked for, and will bill.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fitted {
    /// The size it renders, in the shape chosen, if the wishes named one.
    pub frame_size: Option<Format>,
    /// The resolution chosen, if the Endpoint offers several.
    pub resolution: Option<Resolution>,
    /// The seconds it makes, if the wishes named a duration.
    pub duration: Option<Rational>,
    /// How many Frames that is, if the Endpoint makes them at the rate asked.
    pub frames: Option<u64>,
    /// The form it takes the camera in, if one is wired in that moves.
    pub camera: Option<CameraForm>,
    /// How many images of each Character it is sent, in the order of the
    /// wishes: always the first ones.
    pub references: Vec<u32>,
    /// The strength of each Control Map, in the order of the wishes.
    pub controls: Vec<FittedControl>,
    /// How it speaks in the Voice wished for, if there is one.
    pub voice: Option<FittedVoice>,
    /// How it differs from what was asked.
    pub warnings: Vec<CompileWarning>,
}

/// The limit of an Endpoint that a request goes past.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "limit", rename_all = "snake_case")]
pub enum LimitUnmet {
    /// It doesn't work from media of this kind.
    #[error("it doesn't take {} input", kind_name(*kind))]
    Input { kind: MediaKind },
    /// Every shape it makes is narrower than the primary Format.
    #[error("it makes nothing as wide as {asked}, only {}", list(offered))]
    Aspect { asked: Aspect, offered: Vec<Aspect> },
    /// It doesn't offer the resolution the Node names.
    #[error("it doesn't offer {asked}, only {}", list(offered))]
    Resolution {
        asked: Resolution,
        offered: Vec<Resolution>,
    },
    /// It makes nothing as long as asked, in seconds.
    #[error("it makes at most {}, not {}", seconds(*longest), seconds(*asked))]
    Duration { asked: Rational, longest: Rational },
    /// What it makes is as long as the media it works from, in seconds, and it
    /// makes nothing that short.
    #[error("it makes at least {}, not {}", seconds(*shortest), seconds(*given))]
    SourceTooShort { given: Rational, shortest: Rational },
    /// The sound it would be sent along with a picture is too long.
    #[error("it takes at most {} of sound, not {}", seconds(*longest), seconds(*given))]
    SoundTooLong { given: Rational, longest: Rational },
    /// The sound it would be sent along with a picture is too short.
    #[error("it takes at least {} of sound, not {}", seconds(*shortest), seconds(*given))]
    SoundTooShort { given: Rational, shortest: Rational },
    /// A video Node has driving audio, and the Endpoint takes none.
    #[error("it takes no driving audio")]
    NoDrivingAudio,
    /// The Endpoint works only from driving audio, and the Node has none.
    #[error("it makes nothing without driving audio")]
    DrivingAudioNeeded,
    /// The picture it would work from is too narrow or too wide.
    #[error("it takes pictures from {narrowest} to {widest}, not {}", pixels(*given))]
    PictureShape {
        given: Format,
        narrowest: Aspect,
        widest: Aspect,
    },
    /// The picture it would work from is too small or too large.
    #[error("it takes pictures of {fewest} to {most} pixels a side, not {}", pixels(*given))]
    PictureSides {
        given: Format,
        fewest: u32,
        most: u32,
    },
    /// The shorter side of the picture it would work from is too long.
    #[error("it takes pictures of at most {most} pixels on the shorter side, not {}", pixels(*given))]
    PictureShorterSide { given: Format, most: u32 },
    /// The video it would work from has too many Frames.
    #[error("it takes a video of at most {most} Frames, not {given}")]
    SourceFrames { given: u64, most: u64 },
    /// It would lose some of the camera, and the Node takes only an exact one.
    #[error("it would lose this of the camera: {}", all_lost(losses))]
    Camera { losses: Vec<CameraLoss> },
    /// It works from a camera that moves, and none is wired in.
    #[error("it makes nothing without a camera that moves")]
    CameraNeeded,
    /// Its videos have the shape of their first image, and that is another
    /// than asked for.
    #[error("its videos have the shape of their first image, and {} is not that of {}", pixels(*given), pixels(*asked))]
    FirstImageShape { given: Format, asked: Format },
    /// The Node asks for more Characters than it takes, or it takes none.
    #[error("{}", too_many_characters(*asked, *most))]
    Characters { asked: u32, most: u32 },
    /// It works from reference images, and the Node names no Character.
    #[error("it makes nothing without a Character")]
    CharacterNeeded,
    /// It needs more images of a Character than there are.
    #[error("it needs {fewest} images of each Character, and {name} has {given}")]
    CharacterImages {
        character: CharacterId,
        name: String,
        given: u32,
        fewest: u32,
    },
    /// It would be sent an image of a Character that is smaller than it takes.
    #[error("it takes images of {least}x{least} pixels at least, and one of {name} is {}x{}", size.0, size.1)]
    CharacterImageSize {
        character: CharacterId,
        name: String,
        size: (u32, u32),
        least: u32,
    },
    /// It would be sent an image of a Character that is longer, across or
    /// down, than it takes.
    #[error("it takes images of {longest} at the longest, and one of {name} is {}x{}", size.0, size.1)]
    CharacterImageShape {
        character: CharacterId,
        name: String,
        size: (u32, u32),
        longest: Aspect,
    },
    /// It takes no Control Map of this kind, or not as an image or a video.
    #[error("{}", control::takes_no(*kind, *media))]
    Control { kind: ControlKind, media: MediaKind },
    /// The Node steers by more Control Maps than it takes.
    #[error("{}", control::too_many(*asked, *most))]
    Controls { asked: u32, most: u32 },
    /// It works from a Control Map, and the Node has none.
    #[error("it makes nothing without a Control Map")]
    ControlNeeded,
    /// It has no setting for how strongly a Control Map steers.
    #[error("it has no strength to set, and the Node sets that of its {kind}")]
    ControlStrength { kind: ControlKind },
    /// It would make a longer video than the Control Map steers.
    #[error("the video it makes is {}, and the {kind} map only {}", seconds(*made), seconds(*given))]
    ControlLength {
        kind: ControlKind,
        given: Rational,
        made: Rational,
    },
    /// It takes each of these parts of the request, but not the two together.
    #[error("it doesn't take {} together with {}", parts[0], parts[1])]
    Together { parts: [RequestPart; 2] },
    /// It can't speak in the Voice.
    #[error("it can't speak as {name}: {why}")]
    Voice {
        voice: VoiceId,
        name: String,
        why: VoiceGap,
    },
    /// It doesn't speak the language, a tag such as `en`.
    #[error("it doesn't speak {asked}, only {}", list(offered))]
    Language { asked: String, offered: Vec<String> },
    /// It can't tell the language by the text, and the Node names none.
    #[error("it has to be told which language the text is in")]
    LanguageNeeded,
    /// The text is longer than it takes, in characters. No text is ever split.
    #[error("it takes at most {most} characters of text, not {given}")]
    TextLength { given: u32, most: u32 },
    /// The Node insists on Word Timings, and it gives none.
    #[error("it doesn't say when each word is said")]
    Words,
    /// The Node wants music that nobody sings in.
    #[error("it can't promise that nobody sings")]
    Instrumental,
    /// It doesn't make the kind of 3D media that the Node asks for.
    #[error("{}", image_to_3d::makes_no(*asked, offered))]
    ThreeDKind {
        asked: ThreeDKind,
        offered: Vec<ThreeDKind>,
    },
    /// The Node has views of a thing, beside its front, that it doesn't take.
    #[error("{}", image_to_3d::takes_no(refused, taken))]
    Views {
        refused: Vec<SideView>,
        taken: Vec<SideView>,
    },
    /// The Node needs physically based materials.
    #[error("it makes no physically based materials")]
    PbrMaterials,
}

impl Limits {
    /// The closest to `wishes` that stays within these limits:
    ///
    /// - **Aspect:** the shape asked for, otherwise the nearest wider one,
    ///   with a warning. Nothing is cropped: the Take is letterboxed.
    /// - **Resolution:** as [`ResolutionChoice`] says.
    /// - **Duration:** the shortest offered that is long enough, with a
    ///   warning if it is longer than asked. The Take is never trimmed. If the
    ///   Endpoint counts Frames, it is that of a count it makes. What is as
    ///   long as the media it is made from has to be as long as these limits
    ///   say, as that media is neither cut nor padded.
    /// - **Camera:** in the form these limits name, with a warning for each
    ///   thing that is lost. If the wishes insist on an exact one, no motion
    ///   and no lens change may be.
    /// - **Characters:** all of them, with the first of the images there are
    ///   of each, and a warning if that isn't all.
    /// - **Control Maps:** all of them, each as strong as asked.
    /// - **Instrumental:** only if these limits promise it.
    /// - **3D media:** of the kind asked for, from every view there is, and with
    ///   physically based materials if they are needed.
    /// - **Driving audio:** ruled out if given to an Endpoint that takes none
    ///   or omitted for one that needs it; its fitted video length is held
    ///   against `sound`.
    ///
    /// How it speaks goes by its Provider too, so
    /// [`EndpointDescriptor::quote`](crate::EndpointDescriptor::quote) says it.
    pub fn fit(&self, wishes: &Wishes) -> Result<Fitted, LimitUnmet> {
        let mut warnings = Vec::new();
        let refused = |kind: &&MediaKind| !self.inputs.is_empty() && !self.inputs.contains(kind);
        if let Some(&kind) = wishes.inputs.iter().find(refused) {
            return Err(LimitUnmet::Input { kind });
        }
        if let (Some(given), Some(most)) = (wishes.source.frames, self.source_frames)
            && given > most
        {
            return Err(LimitUnmet::SourceFrames { given, most });
        }
        self.take_three_d(wishes.three_d.as_ref())?;
        for &given in &wishes.pictures {
            self.picture.take(given)?;
        }
        if wishes.instrumental && !self.instrumental {
            return Err(LimitUnmet::Instrumental);
        }
        self.take_driving_audio(wishes.driving_audio)?;
        let both = |[a, b]: &&[RequestPart; 2]| wishes.has(*a) && wishes.has(*b);
        if let Some(&parts) = self.refuses.iter().find(both) {
            return Err(LimitUnmet::Together { parts });
        }
        let references = self.characters.fit(&wishes.characters)?;
        warnings.extend(left_out(&wishes.characters, &references));
        let moves = |camera: &CameraWish| !camera.path.is_still();
        if self.camera_needed && !wishes.camera.as_ref().is_some_and(moves) {
            return Err(LimitUnmet::CameraNeeded);
        }
        // One that isn't made yet may be of an unknown size.
        if let (true, Some(given), Some(asked)) = (
            self.first_image_shapes && wishes.first_image,
            wishes.source.frame_size,
            wishes.frame_size,
        ) && !given.is_about(asked)
        {
            return Err(LimitUnmet::FirstImageShape { given, asked });
        }
        let resolution = self.resolution(wishes.resolution, wishes.frame_size)?;
        let frame_size = match wishes.frame_size {
            Some(size) => {
                let named = match wishes.resolution {
                    ResolutionChoice::Named(resolution) => Some(resolution),
                    ResolutionChoice::Auto => None,
                };
                let aspect = self.aspect(size)?;
                if let Some(made) = aspect {
                    let asked = Aspect::of(size);
                    warnings.push(CompileWarning::WiderAspect { asked, made });
                }
                Some(match (resolution.or(named), aspect) {
                    (Some(at), None) if at.short_side() == short_side(size) => size,
                    (Some(at), aspect) => {
                        let shape = aspect.or_else(|| self.aspect_of(size));
                        shape.unwrap_or_else(|| Aspect::of(size)).at(at)
                    }
                    (None, None) => size,
                    (None, Some(wider)) => wider.covering(size),
                })
            }
            None => None,
        };
        let counted = self.frames.zip(wishes.rate);
        let counted = counted.map(|(frames, rate)| (frames.at(rate), rate));
        let duration = match wishes.duration {
            Some(asked) => {
                let made = counted
                    .as_ref()
                    .map_or(&self.durations, |(durations, _)| durations)
                    .shortest_covering(asked)
                    .map_err(|longest| LimitUnmet::Duration { asked, longest })?;
                if made > asked {
                    warnings.push(CompileWarning::LongerDuration { asked, made });
                }
                Some(made)
            }
            None => {
                if let Some(given) = wishes.source.duration {
                    self.take_length(given)?;
                }
                None
            }
        };
        if wishes.driving_audio
            && let Some(made) = duration
        {
            self.take_sound(made)?;
        }
        match wishes.sound {
            Some(SoundWish::Lasts(given)) => self.take_sound(given)?,
            Some(SoundWish::AtLeast(given)) => {
                let too_long = |longest| LimitUnmet::Duration {
                    asked: given,
                    longest,
                };
                self.durations.reach(given).map_err(too_long)?;
                let too_long = |longest| LimitUnmet::SoundTooLong { given, longest };
                self.sound.reach(given).map_err(too_long)?;
            }
            None => {}
        }
        let frames = duration.zip(counted).and_then(|(duration, (_, rate))| {
            let rate = Rational::new(i64::from(rate.num()), rate.den()).ok()?;
            let frames = duration.checked_mul(rate)?;
            u64::try_from(frames.num().div_euclid(i64::from(frames.den()))).ok()
        });
        let controls = self.controls.fit(&wishes.controls, duration)?;
        let camera = match (&wishes.camera, duration) {
            (Some(camera), Some(duration)) => {
                let losses = self.camera.losses(camera, duration);
                let motion = losses.iter().copied().filter(CameraLoss::is_of_motion);
                let motion: Vec<CameraLoss> = motion.collect();
                if camera.fit == CameraFit::Exact && !motion.is_empty() {
                    return Err(LimitUnmet::Camera { losses: motion });
                }
                let lost = |loss| CompileWarning::CameraLoss { loss };
                warnings.extend(losses.into_iter().map(lost));
                (!camera.path.is_still()).then(|| self.camera.clone())
            }
            _ => None,
        };
        Ok(Fitted {
            frame_size,
            resolution,
            duration,
            frames,
            camera,
            references,
            controls,
            voice: None,
            warnings,
        })
    }

    /// Whether it takes media of `given` seconds, for something as long. What
    /// was asked to be just as long as it takes may be a Frame more or less.
    pub fn take_length(&self, given: Rational) -> Result<(), LimitUnmet> {
        self.durations.hold(given).map_err(|past| match past {
            Past::Longest(longest) => LimitUnmet::Duration {
                asked: given,
                longest,
            },
            Past::Shortest(shortest) => LimitUnmet::SourceTooShort { given, shortest },
        })
    }

    /// Whether it accepts driving audio being `given` (or omitted).
    pub fn take_driving_audio(&self, given: bool) -> Result<(), LimitUnmet> {
        match (given, self.driving_audio) {
            (true, DrivingAudio::None) => Err(LimitUnmet::NoDrivingAudio),
            (false, DrivingAudio::Needed) => Err(LimitUnmet::DrivingAudioNeeded),
            _ => Ok(()),
        }
    }

    /// Whether it makes what is `wished` for in 3D, if anything is.
    pub fn take_three_d(&self, wished: Option<&ThreeDWish>) -> Result<(), LimitUnmet> {
        wished.map_or(Ok(()), |wished| self.three_d.take(wished))
    }

    /// Whether it takes `given` seconds of sound along with a picture, give or
    /// take what containers round their times by.
    pub fn take_sound(&self, given: Rational) -> Result<(), LimitUnmet> {
        self.sound.hold(given).map_err(|past| match past {
            Past::Longest(longest) => LimitUnmet::SoundTooLong { given, longest },
            Past::Shortest(shortest) => LimitUnmet::SoundTooShort { given, shortest },
        })
    }

    /// Which of the shapes offered `size` has, if these limits name any. An
    /// adapter finds the shape to ask its vendor for this way, from the
    /// frame size of the request it was given.
    pub fn aspect_of(&self, size: Format) -> Option<Aspect> {
        self.aspects.iter().copied().find(|a| a.is_of(size))
    }

    /// The nearest wider shape offered, or `None` if `size`'s own is.
    fn aspect(&self, size: Format) -> Result<Option<Aspect>, LimitUnmet> {
        if self.aspects.is_empty() || self.aspect_of(size).is_some() {
            return Ok(None);
        }
        let asked = Aspect::of(size);
        let wider = self.aspects.iter().copied();
        wider
            .filter(|aspect| aspect.cmp_width(asked) == Ordering::Greater)
            .min_by(|a, b| a.cmp_width(*b))
            .map(Some)
            .ok_or_else(|| LimitUnmet::Aspect {
                asked,
                offered: self.aspects.clone(),
            })
    }

    /// The resolution to choose, or `None` if there are none to choose from.
    fn resolution(
        &self,
        choice: ResolutionChoice,
        size: Option<Format>,
    ) -> Result<Option<Resolution>, LimitUnmet> {
        let offered = || self.resolutions.iter().copied();
        if self.resolutions.is_empty() {
            return Ok(None);
        }
        match choice {
            ResolutionChoice::Named(asked) if self.resolutions.contains(&asked) => Ok(Some(asked)),
            ResolutionChoice::Named(asked) => Err(LimitUnmet::Resolution {
                asked,
                offered: self.resolutions.clone(),
            }),
            ResolutionChoice::Auto => Ok(size.and_then(|size| {
                let covers = |r: &Resolution| r.short_side() >= short_side(size);
                offered().filter(covers).min().or_else(|| offered().max())
            })),
        }
    }
}

fn pixels(size: Format) -> String {
    format!("{}x{}", size.width(), size.height())
}

/// How large something is made that nothing but `format` and the `choice` of a Node
/// says the size of: as large as `format`, or in its shape and smaller.
pub(crate) fn scaled_down(format: Format, choice: ResolutionChoice) -> Format {
    match choice {
        ResolutionChoice::Named(chosen) if chosen.short_side() < short_side(format) => {
            Aspect::of(format).at(chosen)
        }
        ResolutionChoice::Named(_) | ResolutionChoice::Auto => format,
    }
}

pub(crate) fn short_side(size: Format) -> u32 {
    size.width().min(size.height())
}

/// A length for people to read, to the millisecond. A fraction whose decimals
/// would never end stays one if it is short.
pub(crate) fn seconds(time: Rational) -> String {
    match time.den() {
        1 => format!("{} s", time.num()),
        den @ (3 | 6 | 7 | 9) => format!("{}/{den} s", time.num()),
        den @ ..=10 => format!("{} s", time.num() as f64 / f64::from(den)),
        den => format!("{:.3} s", time.num() as f64 / f64::from(den)),
    }
}

fn too_many_characters(asked: u32, most: u32) -> String {
    match most {
        0 => "it doesn't take Characters".to_owned(),
        1 => format!("it takes one Character, not {asked}"),
        _ => format!("it takes at most {most} Characters, not {asked}"),
    }
}

pub(crate) fn kind_name(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "video",
        MediaKind::Image => "image",
        MediaKind::Audio => "audio",
        MediaKind::Mesh => "mesh",
        MediaKind::Splat => "splat",
    }
}

pub(crate) fn list(items: &[impl fmt::Display]) -> String {
    let items: Vec<String> = items.iter().map(ToString::to_string).collect();
    items.join(", ")
}

/// As a limit counts them.
pub(crate) fn count(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{CameraPath, Millionths};
    use crate::camera_moves::{CameraMove, MoveDirection};

    const VERTICAL: (u32, u32) = (1080, 1920);

    fn size(width: u32, height: u32) -> Format {
        Format::new(width, height).unwrap()
    }

    fn aspect(written: &str) -> Aspect {
        written.parse().unwrap()
    }

    fn resolution(short_side: u32) -> Resolution {
        Resolution::new(short_side).unwrap()
    }

    fn whole(seconds: i64) -> Rational {
        Rational::whole(seconds)
    }

    /// Limits to these aspects and resolutions.
    fn limits(aspects: &[&str], resolutions: &[u32]) -> Limits {
        Limits {
            aspects: aspects.iter().map(|written| aspect(written)).collect(),
            resolutions: resolutions.iter().map(|&short| resolution(short)).collect(),
            ..Limits::default()
        }
    }

    fn of_size((width, height): (u32, u32)) -> Wishes {
        Wishes {
            frame_size: Some(size(width, height)),
            ..Wishes::default()
        }
    }

    fn named(short_side: u32) -> Wishes {
        Wishes {
            resolution: ResolutionChoice::Named(resolution(short_side)),
            ..of_size(VERTICAL)
        }
    }

    /// The size and resolution that come of `wishes`, and the shape made
    /// instead of the one asked for.
    #[track_caller]
    fn picture(limits: &Limits, wishes: &Wishes) -> (Format, Option<u32>, Option<Aspect>) {
        let fitted = limits.fit(wishes).unwrap();
        let wider = match fitted.warnings[..] {
            [] => None,
            [CompileWarning::WiderAspect { made, .. }] => Some(made),
            ref other => panic!("unexpected {other:?}"),
        };
        let short_side = fitted.resolution.map(Resolution::short_side);
        (fitted.frame_size.unwrap(), short_side, wider)
    }

    #[test]
    fn without_limits_a_request_is_made_as_asked() {
        let wishes = Wishes {
            duration: Some(Rational::new(7, 2).unwrap()),
            inputs: vec![MediaKind::Image],
            ..of_size((1000, 333))
        };

        let fitted = Limits::default().fit(&wishes).unwrap();

        assert_eq!(
            fitted,
            Fitted {
                voice: None,
                frames: None,
                controls: Vec::new(),
                camera: None,
                references: Vec::new(),
                frame_size: wishes.frame_size,
                resolution: None,
                duration: wishes.duration,
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn the_aspect_asked_for_is_preferred_to_a_wider_one() {
        let limits = limits(&["16:9", "1:1", "9:16"], &[]);

        assert_eq!(
            picture(&limits, &of_size(VERTICAL)),
            (size(1080, 1920), None, None)
        );
    }

    #[test]
    fn otherwise_the_nearest_wider_aspect_is_made_large_enough_with_a_warning() {
        let limits = limits(&["16:9", "9:16", "1:1"], &[]);

        let fitted = limits.fit(&of_size((1080, 1350))).unwrap();

        assert_eq!(fitted.frame_size, Some(size(1350, 1350)));
        assert_eq!(
            fitted.warnings,
            [CompileWarning::WiderAspect {
                asked: aspect("4:5"),
                made: aspect("1:1"),
            }]
        );
        assert_eq!(
            fitted.warnings[0].to_string(),
            "the Endpoint makes 1:1, not 4:5: the Take will be letterboxed"
        );
    }

    #[test]
    fn a_picture_is_held_to_the_shapes_and_sides_taken() {
        let limits = Limits {
            picture: PictureLimits {
                shapes: Some(ShapeRange {
                    narrowest: aspect("2:5"),
                    widest: aspect("5:2"),
                }),
                sides: Some(SideRange {
                    fewest: 300,
                    most: 6000,
                }),
                shorter_side: Some(3000),
            },
            ..Limits::default()
        };
        let take = |(width, height)| limits.picture.take(size(width, height));
        for taken in [
            (300, 300),
            (6000, 3000),
            (3000, 6000),
            (400, 1000),
            (1000, 401),
            (853, 341),
        ] {
            assert_eq!(take(taken), Ok(()), "{taken:?}");
        }
        let said = |given| take(given).unwrap_err().to_string();
        assert_eq!(
            said((400, 1010)),
            "it takes pictures from 2:5 to 5:2, not 400x1010"
        );
        assert_eq!(
            said((1920, 400)),
            "it takes pictures from 2:5 to 5:2, not 1920x400"
        );
        assert_eq!(
            said((299, 300)),
            "it takes pictures of 300 to 6000 pixels a side, not 299x300"
        );
        assert_eq!(
            said((3001, 3001)),
            "it takes pictures of at most 3000 pixels on the shorter side, not 3001x3001"
        );

        let given = size(299, 300);
        let talking = Wishes {
            pictures: vec![given],
            ..Wishes::default()
        };
        let unmet = LimitUnmet::PictureSides {
            given,
            fewest: 300,
            most: 6000,
        };
        assert_eq!(limits.fit(&talking), Err(unmet));
    }

    #[test]
    fn driving_audio_filters_both_ways_and_holds_the_fitted_duration() {
        let mut plain = Limits::default();
        let driven = Wishes {
            duration: Some(Rational::whole(4)),
            driving_audio: true,
            ..of_size(VERTICAL)
        };
        assert_eq!(plain.fit(&driven), Err(LimitUnmet::NoDrivingAudio));
        assert_eq!(
            LimitUnmet::NoDrivingAudio.to_string(),
            "it takes no driving audio"
        );

        let needed = Limits {
            driving_audio: DrivingAudio::Needed,
            sound: Durations::Between {
                min: Rational::whole(2),
                max: Rational::whole(6),
                step: None,
            },
            durations: Durations::OneOf(vec![Rational::whole(4), Rational::whole(7)]),
            ..Limits::default()
        };
        let without = Wishes {
            duration: Some(Rational::whole(4)),
            ..of_size(VERTICAL)
        };
        assert_eq!(needed.fit(&without), Err(LimitUnmet::DrivingAudioNeeded));
        assert_eq!(
            LimitUnmet::DrivingAudioNeeded.to_string(),
            "it makes nothing without driving audio"
        );
        assert!(needed.fit(&driven).is_ok());

        // Rounding duration up to 7 s pushes the padded sound past 6 s.
        let rounded = Wishes {
            duration: Some(Rational::whole(5)),
            driving_audio: true,
            ..of_size(VERTICAL)
        };
        assert_eq!(
            needed.fit(&rounded),
            Err(LimitUnmet::SoundTooLong {
                given: Rational::whole(7),
                longest: Rational::whole(6),
            })
        );

        // Optional works with or without driving audio, and refuses incompatible
        // pairs with the two parts named.
        plain.driving_audio = DrivingAudio::Optional;
        plain.camera = CameraForm::Path { lens: true };
        plain.refuses = vec![[RequestPart::DrivingAudio, RequestPart::Camera]];
        assert!(plain.fit(&without).is_ok());
        assert!(plain.fit(&driven).is_ok());
        let pan = crate::CameraMove {
            direction: crate::MoveDirection::PanRight,
            amount: Millionths::ONE,
            start: Rational::ZERO,
            end: Rational::whole(4),
        };
        let moving = CameraWish {
            path: CameraPath::default().with_moves(&[pan]).unwrap(),
            fit: CameraFit::Any,
            opens_on_an_image: false,
        };
        let both = Wishes {
            camera: Some(moving),
            ..driven.clone()
        };
        let parts = [RequestPart::DrivingAudio, RequestPart::Camera];
        assert_eq!(plain.fit(&both), Err(LimitUnmet::Together { parts }));
        assert_eq!(
            LimitUnmet::Together { parts }.to_string(),
            "it doesn't take driving audio together with a camera"
        );

        // Refusing [DrivingAudio, Characters] wins even when there are more
        // Characters than `most`.
        plain.characters = CharacterLimits {
            most: 1,
            images_each: 1,
            images: 1,
            fewest_each: 1,
            least_side: 0,
            longest: None,
            needed: false,
        };
        plain.refuses = vec![[RequestPart::DrivingAudio, RequestPart::Characters]];
        let cast = [1, 2].map(|id| CharacterWish {
            character: CharacterId(id),
            name: format!("C{id}"),
            images: Some(1),
            sizes: Vec::new(),
        });
        let with_cast = Wishes {
            characters: cast.into(),
            ..driven
        };
        assert_eq!(
            plain.fit(&with_cast),
            Err(LimitUnmet::Together {
                parts: [RequestPart::DrivingAudio, RequestPart::Characters],
            })
        );
    }

    #[test]
    fn only_narrower_aspects_are_a_limit_unmet() {
        let limits = limits(&["9:16", "1:1"], &[]);

        let unmet = limits.fit(&of_size((1920, 1080))).unwrap_err();

        assert_eq!(
            unmet,
            LimitUnmet::Aspect {
                asked: aspect("16:9"),
                offered: vec![aspect("9:16"), aspect("1:1")],
            }
        );
        assert_eq!(
            unmet.to_string(),
            "it makes nothing as wide as 16:9, only 9:16, 1:1"
        );
    }

    #[test]
    fn a_size_rounded_to_whole_pixels_still_has_its_aspect() {
        let limits = limits(&["16:9", "21:9"], &[]);

        for rounded in [(854, 480), (853, 480), (1366, 768)] {
            assert_eq!(picture(&limits, &of_size(rounded)).2, None, "{rounded:?}");
        }
        let nearly = picture(&limits, &of_size((1920, 1088)));
        assert_eq!(nearly.2, Some(aspect("16:9")), "eight pixels off");
        assert_eq!(limits.aspect_of(size(854, 480)), Some(aspect("16:9")));
    }

    #[test]
    fn auto_is_the_smallest_resolution_that_covers_the_format() {
        let limits = limits(&["9:16"], &[2160, 720, 1080, 1440]);

        assert_eq!(
            picture(&limits, &of_size(VERTICAL)),
            (size(1080, 1920), Some(1080), None)
        );
        assert_eq!(
            picture(&limits, &of_size((900, 1600))),
            (size(1080, 1920), Some(1080), None)
        );
    }

    #[test]
    fn auto_is_the_largest_resolution_if_none_covers_the_format() {
        let limits = limits(&["9:16"], &[720, 480]);

        assert_eq!(
            picture(&limits, &of_size(VERTICAL)),
            (size(720, 1280), Some(720), None)
        );
    }

    #[test]
    fn a_wider_aspect_is_made_at_the_resolution_chosen() {
        let limits = limits(&["16:9"], &[720, 1080]);

        assert_eq!(
            picture(&limits, &of_size(VERTICAL)),
            (size(1920, 1080), Some(1080), Some(aspect("16:9")))
        );
    }

    #[test]
    fn a_named_resolution_is_the_one_made_or_a_limit_unmet() {
        let limits = limits(&["9:16"], &[720, 1080]);

        assert_eq!(
            picture(&limits, &named(720)),
            (size(720, 1280), Some(720), None)
        );
        let unmet = limits.fit(&named(480)).unwrap_err();
        assert_eq!(
            unmet,
            LimitUnmet::Resolution {
                asked: resolution(480),
                offered: vec![resolution(720), resolution(1080)],
            }
        );
        assert_eq!(unmet.to_string(), "it doesn't offer 480p, only 720p, 1080p");
    }

    #[test]
    fn an_endpoint_that_renders_any_size_renders_a_named_resolution() {
        assert_eq!(
            picture(&Limits::default(), &named(480)),
            (size(480, 853), None, None)
        );
        assert_eq!(
            picture(&limits(&["1:1"], &[]), &named(480)),
            (size(480, 480), None, Some(aspect("1:1")))
        );
    }

    /// What `durations` makes of `asked` seconds, and whether it warns.
    fn length(durations: &Durations, asked: Rational) -> Result<(Rational, bool), LimitUnmet> {
        let limits = Limits {
            durations: durations.clone(),
            ..Limits::default()
        };
        let wishes = Wishes {
            duration: Some(asked),
            ..Wishes::default()
        };
        let fitted = limits.fit(&wishes)?;
        let made = fitted.duration.unwrap();
        let warned = match fitted.warnings[..] {
            [] => false,
            [CompileWarning::LongerDuration { asked: a, made: m }] => {
                assert_eq!((a, m), (asked, made));
                true
            }
            ref other => panic!("unexpected {other:?}"),
        };
        Ok((made, warned))
    }

    #[test]
    fn the_shortest_duration_long_enough_is_made_with_a_warning_if_longer() {
        let fixed = Durations::OneOf(vec![whole(10), whole(5)]);

        assert_eq!(length(&fixed, whole(5)), Ok((whole(5), false)));
        assert_eq!(length(&fixed, whole(4)), Ok((whole(5), true)));
        assert_eq!(length(&fixed, whole(6)), Ok((whole(10), true)));
        assert_eq!(
            length(&fixed, whole(11)),
            Err(LimitUnmet::Duration {
                asked: whole(11),
                longest: whole(10),
            })
        );
    }

    #[test]
    fn a_range_makes_what_was_asked_within_it() {
        let range = Durations::Between {
            min: whole(2),
            max: whole(12),
            step: None,
        };
        let half_over = Rational::new(9, 2).unwrap();

        assert_eq!(length(&range, half_over), Ok((half_over, false)));
        assert_eq!(length(&range, whole(1)), Ok((whole(2), true)));
        assert_eq!(length(&range, whole(12)), Ok((whole(12), false)));
        assert!(length(&range, whole(13)).is_err());
    }

    #[test]
    fn a_range_in_steps_makes_whole_steps() {
        let stepped = Durations::Between {
            min: whole(3),
            max: whole(8),
            step: Some(whole(2)),
        };

        assert_eq!(length(&stepped, whole(1)), Ok((whole(3), true)));
        assert_eq!(length(&stepped, whole(5)), Ok((whole(5), false)));
        let half_over = Rational::new(11, 2).unwrap();
        assert_eq!(length(&stepped, half_over), Ok((whole(7), true)));
        assert_eq!(
            length(&stepped, whole(8)),
            Err(LimitUnmet::Duration {
                asked: whole(8),
                longest: whole(7),
            }),
            "the step after 7 is 9"
        );
    }

    #[test]
    fn a_duration_is_read_in_seconds() {
        let unmet = LimitUnmet::Duration {
            asked: Rational::new(21, 2).unwrap(),
            longest: whole(10),
        };

        assert_eq!(unmet.to_string(), "it makes at most 10 s, not 10.5 s");
    }

    #[test]
    fn media_of_a_kind_the_endpoint_does_not_take_is_a_limit_unmet() {
        let limits = Limits {
            inputs: vec![MediaKind::Image],
            ..Limits::default()
        };
        let given = |kinds: &[MediaKind]| Wishes {
            inputs: kinds.to_vec(),
            ..Wishes::default()
        };

        assert!(limits.fit(&given(&[MediaKind::Image])).is_ok());
        assert!(limits.fit(&given(&[])).is_ok());
        assert_eq!(
            limits.fit(&given(&[MediaKind::Image, MediaKind::Video])),
            Err(LimitUnmet::Input {
                kind: MediaKind::Video
            })
        );
    }

    #[test]
    fn what_takes_its_size_and_length_from_its_source_is_as_large_and_long() {
        let source = Extent {
            text_length: None,
            frame_size: Some(size(640, 360)),
            duration: Some(whole(7)),
            frames: Some(168),
        };
        let wishes = Wishes {
            source,
            ..Wishes::default()
        };

        let fitted = limits(&["1:1"], &[720]).fit(&wishes).unwrap();

        assert_eq!(fitted, Fitted::default(), "nothing to choose");
        assert_eq!(wishes.made(&fitted), source);
        let longer = Wishes {
            duration: Some(whole(8)),
            ..wishes
        };
        let fitted = Limits::default().fit(&longer).unwrap();
        assert_eq!(longer.made(&fitted).frames, None, "at a rate of its own");
    }

    #[test]
    fn what_is_as_long_as_its_source_is_held_to_the_lengths_made() {
        let limits = Limits {
            durations: Durations::Between {
                min: whole(1),
                max: whole(10),
                step: None,
            },
            ..Limits::default()
        };
        let fitted = |duration| {
            let wishes = Wishes {
                source: Extent {
                    duration,
                    ..Extent::default()
                },
                ..Wishes::default()
            };
            limits.fit(&wishes).map(|fitted| fitted.duration)
        };

        for taken in [None, Some(whole(1)), Some(whole(10))] {
            assert_eq!(fitted(taken), Ok(None), "{taken:?}");
        }
        // Files of 24 Frames a second that hold one more, and one less.
        for frames in [241, 23] {
            let taken = Rational::new(frames, 24).ok();
            assert_eq!(fitted(taken), Ok(None), "{frames} Frames");
        }
        let given = Rational::new(1, 2).unwrap();
        let too_short = fitted(Some(given)).unwrap_err();
        let shortest = whole(1);
        assert_eq!(too_short, LimitUnmet::SourceTooShort { given, shortest });
        assert_eq!(too_short.to_string(), "it makes at least 1 s, not 0.5 s");
        let (asked, longest) = (whole(11), whole(10));
        let too_long = LimitUnmet::Duration { asked, longest };
        assert_eq!(fitted(Some(asked)), Err(too_long));
        let too_long = fitted(Rational::new(245, 24).ok()).unwrap_err();
        assert_eq!(too_long.to_string(), "it makes at most 10 s, not 10.208 s");
    }

    #[test]
    fn music_that_nobody_may_sing_in_needs_an_endpoint_that_promises_it() {
        let instrumental = Wishes {
            instrumental: true,
            ..Wishes::default()
        };
        let sings = Limits::default();
        let promises = Limits {
            instrumental: true,
            ..Limits::default()
        };

        assert_eq!(sings.fit(&instrumental), Err(LimitUnmet::Instrumental));
        assert!(promises.fit(&instrumental).is_ok());
        assert!(promises.fit(&Wishes::default()).is_ok());
        assert!(sings.fit(&Wishes::default()).is_ok());
    }

    #[test]
    fn a_video_of_too_many_frames_is_a_limit_unmet_that_names_both_numbers() {
        let limits = Limits {
            source_frames: Some(2400),
            ..Limits::default()
        };
        let of = |frames| Wishes {
            source: Extent {
                frames,
                ..Extent::default()
            },
            ..Wishes::default()
        };

        assert!(limits.fit(&of(Some(2400))).is_ok());
        assert!(limits.fit(&of(None)).is_ok(), "nobody knows yet");
        let unmet = limits.fit(&of(Some(3000))).unwrap_err();
        assert_eq!(
            unmet.to_string(),
            "it takes a video of at most 2400 Frames, not 3000"
        );
    }

    #[test]
    fn limits_are_plain_data() {
        let limits: Limits = serde_json::from_str(
            r#"{
                "aspects": ["16:9", "18:32"],
                "resolutions": [720],
                "durations": {"one_of": [{"num": 5, "den": 1}]},
                "inputs": ["image"]
            }"#,
        )
        .unwrap();

        assert_eq!(limits.aspects, [aspect("16:9"), aspect("9:16")]);
        assert_eq!(limits.durations, Durations::OneOf(vec![whole(5)]));
        assert_eq!(
            serde_json::from_str::<Limits>("{}").unwrap(),
            Limits::default()
        );
        assert!("16x9".parse::<Aspect>().is_err());
        assert!("0:9".parse::<Aspect>().is_err());
    }

    #[test]
    fn an_endpoint_for_moving_cameras_takes_nothing_without_one() {
        let limits = Limits {
            camera_needed: true,
            ..Limits::default()
        };
        let dolly = CameraMove {
            direction: MoveDirection::DollyIn,
            amount: Millionths::ONE,
            start: Rational::ZERO,
            end: whole(1),
        };
        let moving = CameraPath::default().with_moves(&[dolly]).unwrap();
        let wishes = |path| Wishes {
            duration: Some(whole(1)),
            camera: Option::map(path, |path| CameraWish {
                path,
                fit: CameraFit::Any,
                opens_on_an_image: true,
            }),
            ..Wishes::default()
        };

        assert!(limits.fit(&wishes(Some(moving))).is_ok());
        for without in [None, Some(CameraPath::default())] {
            let refused = limits.fit(&wishes(without));
            assert_eq!(refused, Err(LimitUnmet::CameraNeeded));
        }
    }

    #[test]
    fn a_first_image_of_another_shape_rules_an_endpoint_that_keeps_it_out() {
        let limits = Limits {
            first_image_shapes: true,
            ..Limits::default()
        };
        let asked = size(1080, 1920);
        let given = |frame_size| Wishes {
            frame_size: Some(asked),
            first_image: true,
            source: Extent {
                frame_size,
                ..Extent::default()
            },
            ..Wishes::default()
        };

        for fine in [None, Some(size(720, 1280)), Some(size(481, 853))] {
            assert!(limits.fit(&given(fine)).is_ok(), "{fine:?}");
        }
        let refused = limits.fit(&given(Some(size(3000, 2000)))).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "its videos have the shape of their first image, and 3000x2000 is not that of \
             1080x1920"
        );
    }

    #[test]
    fn parts_that_do_not_go_together_rule_an_endpoint_out_only_together() {
        let parts = [RequestPart::FirstImage, RequestPart::Characters];
        let limits = Limits {
            characters: CharacterLimits {
                most: 1,
                images_each: 1,
                images: 1,
                fewest_each: 1,
                least_side: 0,
                longest: None,
                needed: false,
            },
            refuses: vec![parts],
            ..Limits::default()
        };
        let ana = CharacterWish {
            character: CharacterId(1),
            name: "Ana".to_owned(),
            images: Some(1),
            sizes: vec![(400, 300)],
        };
        let fit = |first_image, characters: &[CharacterWish]| {
            let wishes = Wishes {
                first_image,
                characters: characters.to_vec(),
                ..Wishes::default()
            };
            limits.fit(&wishes).map(|fitted| fitted.references)
        };

        assert_eq!(fit(true, &[]), Ok(vec![]));
        assert_eq!(fit(false, std::slice::from_ref(&ana)), Ok(vec![1]));
        let together = fit(true, &[ana]).unwrap_err();
        assert_eq!(together, LimitUnmet::Together { parts });
        assert_eq!(
            together.to_string(),
            "it doesn't take a first image together with Characters"
        );
    }

    /// As LTX: 9 Frames and every 8 more, at any rate.
    #[test]
    fn an_endpoint_that_counts_frames_makes_them_at_the_rate_asked() {
        let limits = Limits {
            frames: Some(FrameCounts {
                min: 9,
                max: 481,
                step: 8,
            }),
            ..Limits::default()
        };
        let fit = |seconds: i64, (num, den)| {
            let wishes = Wishes {
                duration: Some(Rational::whole(seconds)),
                rate: EditRate::new(num, den).ok(),
                frame_size: Format::new(1280, 720).ok(),
                ..Wishes::default()
            };
            let fitted = limits.fit(&wishes)?;
            Ok((wishes.made(&fitted), fitted))
        };
        // 120 Frames, 150, and 119.88.
        for (rate, frames) in [((24, 1), 121_u32), ((30, 1), 153), ((24_000, 1001), 121)] {
            let (made, fitted) = fit(5, rate).unwrap();

            let length = Rational::new(i64::from(frames) * i64::from(rate.1), rate.0).unwrap();
            assert_eq!(fitted.duration, Some(length), "{rate:?}");
            assert_eq!(made.frames, Some(u64::from(frames)));
            let (asked, made) = (Rational::whole(5), length);
            let warning = CompileWarning::LongerDuration { asked, made };
            assert_eq!(fitted.warnings, [warning]);
        }
        let longest = Rational::new(481, 24).unwrap();
        let asked = Rational::whole(21);
        let unmet = LimitUnmet::Duration { asked, longest };
        assert_eq!(fit(21, (24, 1)), Err(unmet));
        assert!(fit(8, (60, 1)).is_ok_and(|(made, _)| made.frames == Some(481)));
        assert!(fit(9, (60, 1)).is_err(), "the same Frames are over sooner");
    }
}
