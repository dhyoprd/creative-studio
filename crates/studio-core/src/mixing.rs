//! How the Clips and Tracks of the Timeline sound: their gain, pan and mute.
//! What plays or Exports them keeps to one order: the Clip's gain, the sum of
//! the Track, the Track's gain, pan and mute, and the sum of all Tracks.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::media::SoundLayout;
use crate::time::Rational;

/// A change of level in hundredths of a decibel, from -6000 to 2400. 0 changes
/// nothing.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "i32", into = "i32")]
pub struct Gain(#[schemars(range(min = -6000, max = 2400))] i32);

impl Gain {
    pub const NONE: Gain = Gain(0);
    pub const LOWEST: Gain = Gain(-6000);
    pub const HIGHEST: Gain = Gain(2400);

    pub fn new(hundredths: i32) -> Result<Gain, Error> {
        let gain = Gain(hundredths);
        match (Gain::LOWEST..=Gain::HIGHEST).contains(&gain) {
            true => Ok(gain),
            false => Err(Error::InvalidArgument {
                reason: format!(
                    "a gain goes from {} to {} hundredths of a decibel, not {hundredths}",
                    Gain::LOWEST.0,
                    Gain::HIGHEST.0
                ),
            }),
        }
    }

    pub fn decibels(self) -> f64 {
        f64::from(self.0) / 100.0
    }

    /// What samples are multiplied by.
    pub fn factor(self) -> f32 {
        10_f64.powf(f64::from(self.0) / 2000.0) as f32
    }
}

impl TryFrom<i32> for Gain {
    type Error = Error;

    fn try_from(hundredths: i32) -> Result<Gain, Error> {
        Gain::new(hundredths)
    }
}

impl From<Gain> for i32 {
    fn from(gain: Gain) -> i32 {
        gain.0
    }
}

/// Where a Track is heard between the sides, from -100, which is only on the
/// left, to 100, which is only on the right. 0 is the centre and changes
/// nothing.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "i32", into = "i32")]
pub struct Pan(#[schemars(range(min = -100, max = 100))] i32);

impl Pan {
    pub const CENTRE: Pan = Pan(0);
    pub const LEFT: Pan = Pan(-100);
    pub const RIGHT: Pan = Pan(100);

    pub fn new(percent: i32) -> Result<Pan, Error> {
        let pan = Pan(percent);
        match (Pan::LEFT..=Pan::RIGHT).contains(&pan) {
            true => Ok(pan),
            false => Err(Error::InvalidArgument {
                reason: format!(
                    "a pan goes from {} to {}, not {percent}",
                    Pan::LEFT.0,
                    Pan::RIGHT.0
                ),
            }),
        }
    }

    /// What the left and the right are multiplied by. The side it goes to stays
    /// as it is, and the other gets that much of its level less.
    pub fn factors(self) -> [f32; 2] {
        let lowered = |by: i32| (100 - by.max(0)) as f32 / 100.0;
        [lowered(self.0), lowered(-self.0)]
    }
}

impl TryFrom<i32> for Pan {
    type Error = Error;

    fn try_from(percent: i32) -> Result<Pan, Error> {
        Pan::new(percent)
    }
}

impl From<Pan> for i32 {
    fn from(pan: Pan) -> i32 {
        pan.0
    }
}

/// How a Clip on an audio Track sounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClipSound {
    /// Changes its level before the Clips of its Track add up.
    #[serde(default)]
    pub gain: Gain,
    /// How long it rises from silence at its start, evenly, in seconds.
    #[serde(default)]
    pub fade_in: Rational,
    /// How long it falls to silence until its end, or until its media runs out
    /// before that.
    #[serde(default)]
    pub fade_out: Rational,
    /// How long the Clip before flows into it, half of that on either side of
    /// the cut. Both play what their source holds beyond the cut. It counts for
    /// nothing while the two don't touch.
    #[serde(default)]
    pub crossfade: Rational,
}

impl ClipSound {
    /// Whether it leaves the Clip as its media is.
    pub fn is_default(&self) -> bool {
        *self == ClipSound::default()
    }

    /// Refuses a length below 0.
    pub(crate) fn check(&self) -> Result<(), Error> {
        let lengths = [self.fade_in, self.fade_out, self.crossfade];
        match lengths.into_iter().find(|&length| length < Rational::ZERO) {
            None => Ok(()),
            Some(length) => Err(Error::InvalidArgument {
                reason: format!("a fade can't be shorter than 0, got {length}"),
            }),
        }
    }
}

/// What to change of how a Clip sounds. What isn't given stays.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClipSoundChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<Gain>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossfade: Option<Rational>,
}

impl ClipSoundChange {
    pub(crate) fn is_empty(&self) -> bool {
        *self == ClipSoundChange::default()
    }

    /// `sound` with what is given.
    pub fn of(&self, sound: ClipSound) -> ClipSound {
        ClipSound {
            gain: self.gain.unwrap_or(sound.gain),
            fade_in: self.fade_in.unwrap_or(sound.fade_in),
            fade_out: self.fade_out.unwrap_or(sound.fade_out),
            crossfade: self.crossfade.unwrap_or(sound.crossfade),
        }
    }

    /// Whether it makes a fade or a crossfade, rather than taking one away.
    pub(crate) fn fades(&self) -> bool {
        is_long(self.fade_in) || is_long(self.fade_out) || self.crossfades()
    }

    pub(crate) fn crossfades(&self) -> bool {
        is_long(self.crossfade)
    }
}

fn is_long(length: Option<Rational>) -> bool {
    length.is_some_and(|length| length > Rational::ZERO)
}

/// How an audio Track sounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrackSound {
    /// A mono Track makes one channel of all its Clips, which is heard on both
    /// sides alike.
    #[serde(default)]
    pub layout: SoundLayout,
    /// Changes the level of its Clips together.
    #[serde(default)]
    pub gain: Gain,
    #[serde(default)]
    pub pan: Pan,
    /// Nothing on it is heard.
    #[serde(default)]
    pub muted: bool,
}

impl TrackSound {
    /// One that changes nothing of its Clips.
    pub const fn plain(layout: SoundLayout) -> TrackSound {
        TrackSound {
            layout,
            gain: Gain::NONE,
            pan: Pan::CENTRE,
            muted: false,
        }
    }

    /// What its samples are multiplied by on the left and on the right, or
    /// `None` if it is muted.
    pub fn factors(&self) -> Option<[f32; 2]> {
        let gain = self.gain.factor();
        (!self.muted).then(|| self.pan.factors().map(|side| gain * side))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gain_is_hundredths_of_a_decibel_within_its_limits() {
        let factor = |hundredths| Gain::new(hundredths).unwrap().factor();
        assert_eq!(factor(0), 1.0);
        // Ten times and a thousandth of the level, and 6.02 dB, which is
        // double to a part in ten thousand.
        assert_eq!(factor(2000), 10.0);
        assert!((factor(-6000) - 0.001).abs() < 1e-9);
        assert!((factor(602) - 2.0).abs() < 2e-4);

        for (hundredths, limit) in [(-6000, Gain::LOWEST), (2400, Gain::HIGHEST)] {
            assert_eq!(Gain::new(hundredths), Ok(limit));
        }
        for outside in [-6001, 2401] {
            assert!(Gain::new(outside).is_err());
            assert!(serde_json::from_value::<Gain>(outside.into()).is_err());
        }
    }

    #[test]
    fn a_pan_lowers_the_side_it_goes_away_from() {
        let factors = |percent| Pan::new(percent).unwrap().factors();
        assert_eq!(factors(0), [1.0, 1.0]);
        assert_eq!(factors(-100), [1.0, 0.0]);
        assert_eq!(factors(100), [0.0, 1.0]);
        assert_eq!(factors(25), [0.75, 1.0]);
        for outside in [-101, 101] {
            assert!(Pan::new(outside).is_err());
            assert!(serde_json::from_value::<Pan>(outside.into()).is_err());
        }
    }
}
