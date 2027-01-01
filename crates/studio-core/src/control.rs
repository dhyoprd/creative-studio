//! Control Maps at compile (ADR-0022): the depth, pose and edges a Node steers
//! by, how strongly, and what an Endpoint takes of them.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::camera::Millionths;
use crate::exec::MediaRef;
use crate::fitting::{LimitUnmet, kind_name};
use crate::media::MediaKind;
use crate::time::Rational;

/// What a Control Map holds.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ControlKind {
    /// Brighter where things are nearer.
    Depth,
    /// Skeletons of the people in it.
    Pose,
    /// White lines on black.
    Edges,
}

impl ControlKind {
    pub const ALL: [ControlKind; 3] = [ControlKind::Depth, ControlKind::Pose, ControlKind::Edges];

    /// The input of a generation Node that takes a map of this kind. It is
    /// what says that a map is one: an imported map is an image or a video
    /// like any other.
    pub const fn input(self) -> &'static str {
        match self {
            ControlKind::Depth => "depth",
            ControlKind::Pose => "pose",
            ControlKind::Edges => "edges",
        }
    }

    /// The param that says how strongly such a map steers.
    pub const fn strength_param(self) -> &'static str {
        match self {
            ControlKind::Depth => "depth_strength",
            ControlKind::Pose => "pose_strength",
            ControlKind::Edges => "edges_strength",
        }
    }

    /// The kind that the input `port` takes, if it is one of theirs.
    pub fn of_input(port: &str) -> Option<ControlKind> {
        ControlKind::ALL
            .into_iter()
            .find(|kind| kind.input() == port)
    }

    /// The kind whose strength the param `name` is, if it is one of theirs.
    pub fn of_strength_param(name: &str) -> Option<ControlKind> {
        let mut kinds = ControlKind::ALL.into_iter();
        kinds.find(|kind| kind.strength_param() == name)
    }
}

impl fmt::Display for ControlKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.input())
    }
}

/// A part of something, from none of it to all: 0 to 1, in millionths.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "i64", into = "i64")]
pub struct Share(#[schemars(range(min = 0, max = 1_000_000))] i64);

impl Share {
    /// The nearest to `value`, or `None` if that isn't from 0 to 1.
    pub fn new(value: f64) -> Option<Share> {
        Share::try_from(Millionths::new(value)?.millionths()).ok()
    }

    pub fn value(self) -> f64 {
        self.0 as f64 / 1e6
    }
}

impl TryFrom<i64> for Share {
    type Error = String;

    fn try_from(millionths: i64) -> Result<Share, String> {
        let is_a_share = (0..=Millionths::ONE.millionths()).contains(&millionths);
        let refused = || format!("{millionths} millionths are not from none to all");
        is_a_share.then_some(Share(millionths)).ok_or_else(refused)
    }
}

impl From<Share> for i64 {
    fn from(share: Share) -> i64 {
        share.0
    }
}

/// How strongly a Control Map is to steer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Strength {
    /// As the Endpoint recommends, or always does if it has no setting.
    #[default]
    Auto,
    /// This much of what the Endpoint offers. One without a setting for it is
    /// ruled out.
    Share(Share),
}

impl fmt::Display for Strength {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Strength::Auto => f.write_str("auto"),
            Strength::Share(share) => share.value().fmt(f),
        }
    }
}

/// The strengths an Endpoint offers, in its own terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StrengthRange {
    pub min: Millionths,
    pub max: Millionths,
    /// What it recommends.
    pub auto: Millionths,
}

impl StrengthRange {
    fn at(&self, strength: Strength) -> Millionths {
        let Strength::Share(share) = strength else {
            return self.auto;
        };
        let (min, max) = (self.min.millionths(), self.max.millionths());
        let part = i128::from(max - min) * i128::from(share.0) / 1_000_000;
        let part = i64::try_from(part).expect("no more than the whole");
        Millionths::from_millionths(min + part).expect("between two that are in range")
    }
}

/// What an Endpoint takes of Control Maps. The default is nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ControlLimits {
    /// The kinds it takes as images, to make a still.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ControlKind>,
    /// The kinds it takes as videos, to make a video.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub videos: Vec<ControlKind>,
    /// The most maps it takes at once.
    pub most: u32,
    /// Whether it makes nothing without one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needed: bool,
    /// The strengths it offers, if that can be set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<StrengthRange>,
}

/// A Control Map that a Node steers by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlWish {
    pub kind: ControlKind,
    /// Whether it is an image or a video.
    pub media: MediaKind,
    pub strength: Strength,
    /// How many seconds of video it is, if that is known.
    pub length: Option<Rational>,
}

/// Media may be this much shorter than it has to be: containers round their
/// times, and a rate rarely divides a length. The last Frame of a video map is
/// then shown for a moment longer.
const SLACK_MILLIS: i64 = 50;

/// Whether `length` seconds of media end before `wanted` seconds do.
pub(crate) fn is_short(length: Rational, wanted: Rational) -> bool {
    let slack = Rational::new(SLACK_MILLIS, 1000).unwrap_or(Rational::ZERO);
    let covered = length.checked_add(slack);
    covered.is_some_and(|covered| covered < wanted)
}

/// The strength of a Control Map as an Endpoint is asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FittedControl {
    pub kind: ControlKind,
    /// In the Endpoint's own terms. `None` if it can't be set.
    pub strength: Option<Millionths>,
}

/// A Control Map as a request holds it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct ControlMap {
    pub kind: ControlKind,
    /// How strongly it steers, in the Endpoint's own terms. Absent if it has
    /// no setting for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<Millionths>,
    /// The map, by reference, in the frame size of the request. It is an image
    /// if that asks for a still, and else a video.
    pub media: MediaRef,
}

impl ControlLimits {
    pub(crate) fn is_nothing(&self) -> bool {
        *self == ControlLimits::default()
    }

    /// Each of `wished` with the strength this Endpoint is asked for, or why
    /// it can't take them. `clip` is how many seconds it makes, if it makes
    /// video.
    pub(crate) fn fit(
        &self,
        wished: &[ControlWish],
        clip: Option<Rational>,
    ) -> Result<Vec<FittedControl>, LimitUnmet> {
        if wished.is_empty() && self.needed {
            return Err(LimitUnmet::ControlNeeded);
        }
        let taken = |wish: &ControlWish| match wish.media {
            MediaKind::Image => self.images.contains(&wish.kind),
            MediaKind::Video => self.videos.contains(&wish.kind),
            MediaKind::Audio | MediaKind::Mesh | MediaKind::Splat => false,
        };
        if let Some(wish) = wished.iter().find(|wish| !taken(wish)) {
            let (kind, media) = (wish.kind, wish.media);
            return Err(LimitUnmet::Control { kind, media });
        }
        let asked = u32::try_from(wished.len()).unwrap_or(u32::MAX);
        if asked > self.most {
            let most = self.most;
            return Err(LimitUnmet::Controls { asked, most });
        }
        for wish in wished {
            if let (Some(given), Some(made)) = (wish.length, clip)
                && is_short(given, made)
            {
                let kind = wish.kind;
                return Err(LimitUnmet::ControlLength { kind, given, made });
            }
        }
        let fitted = wished
            .iter()
            .map(|wish| match (self.strength, wish.strength) {
                (None, Strength::Share(_)) => Err(LimitUnmet::ControlStrength { kind: wish.kind }),
                (range, strength) => Ok(FittedControl {
                    kind: wish.kind,
                    strength: range.map(|range| range.at(strength)),
                }),
            });
        fitted.collect()
    }
}

/// What is said of an Endpoint that doesn't take a map of `kind` as `media`.
pub(crate) fn takes_no(kind: ControlKind, media: MediaKind) -> String {
    let of = match media {
        MediaKind::Image => "a still",
        _ => kind_name(media),
    };
    format!("it can't make {of} by a Control Map of {kind}")
}

pub(crate) fn too_many(asked: u32, most: u32) -> String {
    match most {
        1 => format!("it takes one Control Map, not {asked}"),
        _ => format!("it takes at most {most} Control Maps, not {asked}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wish(kind: ControlKind, strength: Strength) -> ControlWish {
        ControlWish {
            kind,
            media: MediaKind::Image,
            strength,
            length: None,
        }
    }

    fn share(value: f64) -> Strength {
        Strength::Share(Share::new(value).unwrap())
    }

    fn number(value: f64) -> Millionths {
        Millionths::new(value).unwrap()
    }

    /// Takes two maps of a still, depth and edges, from 0.5 to 2.5.
    fn two() -> ControlLimits {
        ControlLimits {
            images: vec![ControlKind::Depth, ControlKind::Edges],
            most: 2,
            strength: Some(StrengthRange {
                min: number(0.5),
                max: number(2.5),
                auto: number(1.2),
            }),
            ..ControlLimits::default()
        }
    }

    #[test]
    fn a_strength_is_a_share_of_what_is_offered_or_what_is_recommended() {
        let strengths = |wished| {
            let fitted = two()
                .fit(&[wish(ControlKind::Depth, wished)], None)
                .unwrap();
            fitted[0].strength.unwrap()
        };
        assert_eq!(strengths(Strength::Auto), number(1.2));
        assert_eq!(strengths(share(0.0)), number(0.5));
        assert_eq!(strengths(share(0.25)), number(1.0));
        assert_eq!(strengths(share(1.0)), number(2.5));

        let fixed = ControlLimits {
            strength: None,
            ..two()
        };
        let auto = fixed.fit(&[wish(ControlKind::Edges, Strength::Auto)], None);
        assert_eq!(auto.unwrap()[0].strength, None);
        let kind = ControlKind::Edges;
        assert_eq!(
            fixed.fit(&[wish(kind, share(0.5))], None),
            Err(LimitUnmet::ControlStrength { kind })
        );
    }

    #[test]
    fn an_endpoint_that_cannot_take_them_or_needs_one_says_so() {
        let maps = ControlKind::ALL.map(|kind| wish(kind, Strength::Auto));
        let [depth, pose, edges] = maps;
        let nothing = ControlLimits::default();
        let refused = |kind, media| Err(LimitUnmet::Control { kind, media });

        assert_eq!(nothing.fit(&[], None), Ok(vec![]));
        let still = MediaKind::Image;
        assert_eq!(
            nothing.fit(&[depth], None),
            refused(ControlKind::Depth, still)
        );
        assert_eq!(
            two().fit(&[depth, pose], None),
            refused(ControlKind::Pose, still)
        );
        let moving = ControlWish {
            media: MediaKind::Video,
            ..depth
        };
        let video = MediaKind::Video;
        assert_eq!(
            two().fit(&[moving], None),
            refused(ControlKind::Depth, video)
        );
        assert_eq!(two().fit(&[depth, edges], None).unwrap().len(), 2);

        let one = ControlLimits {
            most: 1,
            needed: true,
            ..two()
        };
        let too_many = LimitUnmet::Controls { asked: 2, most: 1 };
        assert_eq!(one.fit(&[depth, edges], None), Err(too_many.clone()));
        assert_eq!(too_many.to_string(), "it takes one Control Map, not 2");
        assert_eq!(one.fit(&[], None), Err(LimitUnmet::ControlNeeded));
    }

    #[test]
    fn a_map_must_last_as_long_as_the_clip_that_is_made() {
        let limits = ControlLimits {
            videos: vec![ControlKind::Pose],
            most: 1,
            ..ControlLimits::default()
        };
        let clip = Some(Rational::whole(4));
        let fit = |millis| {
            let given = Rational::new(millis, 1000).unwrap();
            let pose = ControlWish {
                media: MediaKind::Video,
                length: Some(given),
                ..wish(ControlKind::Pose, Strength::Auto)
            };
            limits.fit(&[pose], clip).map_err(|unmet| unmet.to_string())
        };
        for long_enough in [9000, 4000, 3999, 3960] {
            assert!(fit(long_enough).is_ok(), "{long_enough} ms");
        }
        let short = fit(3000).unwrap_err();
        assert_eq!(
            short,
            "the video it makes is 4 s, and the pose map only 3 s"
        );
    }

    #[test]
    fn a_share_is_from_none_to_all() {
        assert_eq!(Share::new(1.1), None);
        assert_eq!(Share::new(-0.1), None);
        assert!(serde_json::from_str::<Share>("1000001").is_err());
        assert_eq!(
            serde_json::from_str::<Share>("500000").unwrap(),
            Share(500_000)
        );
        assert_eq!(share(0.25).to_string(), "0.25");
    }
}
