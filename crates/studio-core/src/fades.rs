//! The fades of Clips on an audio Track, and their crossfades with each other:
//! which ones fit when they are set, and what is left of them where the Clips
//! stand now. All of it is counted in the project's samples, so no time is too
//! fine to be held.

use crate::error::Error;
use crate::media::SoundFormat;
use crate::mixing::ClipSoundChange;
use crate::model::Project;
use crate::playback::HeardClip;
use crate::time::Rational;
use crate::timeline::{Clip, ClipId, Track};

/// A rise from silence or a fall to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fade {
    /// The sample it begins with, counted from the start of all.
    pub start: u64,
    /// How many samples it takes, which is more than none.
    pub samples: u64,
    pub shape: FadeShape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadeShape {
    /// The level changes evenly.
    Even,
    /// One that rises and one that falls at the same time have the power of a
    /// single sound throughout.
    EvenPower,
}

impl FadeShape {
    /// How loud a rise is once `part` of it is over, from 0 to 1. A fall is as
    /// loud as this with the same part left.
    pub fn level(self, part: f64) -> f64 {
        match self {
            FadeShape::Even => part,
            FadeShape::EvenPower => (part * std::f64::consts::FRAC_PI_2).sin(),
        }
    }
}

impl Fade {
    /// One of `samples` samples, if that is any.
    pub(crate) fn new(start: u64, samples: u64, shape: FadeShape) -> Option<Fade> {
        (samples > 0).then_some(Fade {
            start,
            samples,
            shape,
        })
    }

    /// What the `sample`th sample is multiplied by where it rises.
    fn rise(&self, sample: u64) -> f64 {
        let over = sample.saturating_sub(self.start).min(self.samples);
        self.shape.level(over as f64 / self.samples as f64)
    }

    /// The same where it falls.
    fn fall(&self, sample: u64) -> f64 {
        let left = (self.start + self.samples).saturating_sub(sample);
        let left = left.min(self.samples);
        self.shape.level(left as f64 / self.samples as f64)
    }
}

impl HeardClip {
    /// What its fades multiply the `sample`th sample by, counted from the start
    /// of all.
    pub fn fade_factor(&self, sample: u64) -> f32 {
        let rise = self.rises.map_or(1.0, |fade| fade.rise(sample));
        let fall = self.falls.map_or(1.0, |fade| fade.fall(sample));
        (rise * fall) as f32
    }
}

/// What counts of a Clip's fades where it stands, in samples. A crossfade counts
/// while the Clip before touches it, and then the fades that it would overlap
/// don't. What is longer than there is room for is shortened, each by the same
/// share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FadesInEffect {
    /// How far the crossfade with the Clip before reaches to either side of the
    /// cut.
    pub reach_before: u64,
    /// The same with the Clip after.
    pub reach_after: u64,
    pub fade_in: u64,
    pub fade_out: u64,
}

impl FadesInEffect {
    /// Of the `index`th of a Track's `clips`, whose media is over at `end` if
    /// that is before its own end.
    pub(crate) fn of(clips: &[Clip], index: usize, end: Rational) -> FadesInEffect {
        let clip = &clips[index];
        let reach_before = reach_in_effect(clips, index);
        let reach_after = reach_in_effect(clips, index + 1);
        let unless = |reach: u64, fade| if reach == 0 { samples(fade) } else { 0 };
        let wanted = [
            unless(reach_before, clip.sound.fade_in),
            unless(reach_after, clip.sound.fade_out),
        ];
        let from = samples(clip.start) + reach_before;
        let to = samples(end).min(end_of(clip).saturating_sub(reach_after));
        let [fade_in, fade_out] = fitted(wanted, to.saturating_sub(from));
        FadesInEffect {
            reach_before,
            reach_after,
            fade_in,
            fade_out,
        }
    }
}

impl Project {
    /// What counts of the fades of the `index`th Clip of `track`. `None` if
    /// there is no such Clip, or its times can't be held exactly.
    pub fn fades_in_effect(&self, track: &Track, index: usize) -> Option<FadesInEffect> {
        let end = self.media_end(track.kind, track.clips.get(index)?)?;
        Some(FadesInEffect::of(&track.clips, index, end))
    }
}

impl Track {
    /// It with `change` made to how `clip` sounds, whether or not there is room
    /// for that.
    pub fn with_clip_sound(&self, clip: ClipId, change: ClipSoundChange) -> Track {
        Track {
            clips: with_sound(&self.clips, clip, change),
            ..self.clone()
        }
    }
}

/// A Track's `clips` with `change` made to how `clip` sounds. A crossfade takes
/// the place of the fades at its cut, but for a fade in that is asked for along
/// with it.
pub(crate) fn with_sound(clips: &[Clip], clip: ClipId, change: ClipSoundChange) -> Vec<Clip> {
    let mut clips = clips.to_vec();
    let Some(index) = clips.iter().position(|placed| placed.id == clip) else {
        return clips;
    };
    clips[index].sound = change.of(clips[index].sound);
    if change.crossfades() && is_touched(&clips, index) {
        clips[index - 1].sound.fade_out = Rational::ZERO;
        clips[index].sound.fade_in = change.fade_in.unwrap_or_default();
    }
    clips
}

/// Refuses the fades of `clip`, one of a Track's `clips`, if together they are
/// longer than it, or if one of them overlaps a crossfade. `crossfades` says that
/// its crossfade was set, for which the Clip before has to be there and have room
/// too.
pub(crate) fn ensure_fit(clips: &[Clip], clip: ClipId, crossfades: bool) -> Result<(), Error> {
    let index = clips.iter().position(|placed| placed.id == clip);
    let index = index.ok_or(Error::ClipNotFound { clip })?;
    if crossfades && !is_touched(clips, index) {
        return Err(Error::NothingToCrossfade { clip });
    }
    let first = if crossfades { index - 1 } else { index };
    match (first..=index).find(|&index| !fits(clips, index)) {
        None => Ok(()),
        Some(index) => Err(Error::FadesTooLong {
            clip: clips[index].id,
        }),
    }
}

/// Whether what is set for the `index`th of `clips` has room in it as placed.
fn fits(clips: &[Clip], index: usize) -> bool {
    let sound = &clips[index].sound;
    let (before, after) = (reach(clips, index), reach(clips, index + 1));
    let (fade_in, fade_out) = (samples(sound.fade_in), samples(sound.fade_out));
    let lengths = [before, fade_in, fade_out, after];
    let sum = lengths.into_iter().fold(0, u64::saturating_add);
    let overlaps = (before > 0 && fade_in > 0) || (after > 0 && fade_out > 0);
    sum <= length(&clips[index]) && !overlaps
}

/// Whether a Clip ends where the `index`th of `clips` starts.
fn is_touched(clips: &[Clip], index: usize) -> bool {
    let before = index.checked_sub(1).and_then(|before| clips.get(before));
    let both = before.zip(clips.get(index));
    both.is_some_and(|(before, clip)| before.end() == Some(clip.start))
}

/// How far the crossfade into the `index`th of `clips` is to reach to either
/// side of the cut: nowhere if the two are apart.
fn reach(clips: &[Clip], index: usize) -> u64 {
    match is_touched(clips, index) {
        true => samples(clips[index].sound.crossfade) / 2,
        false => 0,
    }
}

/// How far it reaches with the room there is in both Clips.
fn reach_in_effect(clips: &[Clip], index: usize) -> u64 {
    let wanted = reach(clips, index);
    if wanted == 0 {
        return 0;
    }
    let [_, in_before] = fitted([reach(clips, index - 1), wanted], length(&clips[index - 1]));
    let [in_after, _] = fitted([wanted, reach(clips, index + 1)], length(&clips[index]));
    in_before.min(in_after)
}

/// Both lengths as they are if they fit in `room` together, or else the same
/// share of each, so that they do.
fn fitted(lengths: [u64; 2], room: u64) -> [u64; 2] {
    let sum = lengths.map(u128::from).iter().sum::<u128>();
    if sum <= u128::from(room) {
        return lengths;
    }
    // Less than `length`, as the room is less than the sum.
    lengths.map(|length| (u128::from(length) * u128::from(room) / sum) as u64)
}

/// How many samples `clip` is long as it is placed.
fn length(clip: &Clip) -> u64 {
    end_of(clip).saturating_sub(samples(clip.start))
}

fn end_of(clip: &Clip) -> u64 {
    clip.end().map_or(0, samples)
}

/// The project's samples from the start up to `time`.
fn samples(time: Rational) -> u64 {
    SoundFormat::PROJECT.first_sample(time)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixing::ClipSound;
    use crate::storyboard::ShotId;
    use crate::timeline::ClipSource;

    /// A tenth of a second, `count` times.
    fn tenths(count: i64) -> Rational {
        Rational::new(count, 10).unwrap()
    }

    /// The samples of `count` tenths of a second.
    const fn long(count: u64) -> u64 {
        count * 4800
    }

    /// From one tenth to another, with a fade in, a fade out and a crossfade.
    fn clip(start: i64, end: i64, [fade_in, fade_out, crossfade]: [i64; 3]) -> Clip {
        Clip {
            id: ClipId(start as u64 + 1),
            source: ClipSource::following(ShotId(1)),
            start: tenths(start),
            in_point: Rational::whole(7),
            out_point: Rational::whole(7).checked_add(tenths(end - start)).unwrap(),
            sound: ClipSound {
                fade_in: tenths(fade_in),
                fade_out: tenths(fade_out),
                crossfade: tenths(crossfade),
                ..ClipSound::default()
            },
            linked: None,
        }
    }

    /// The crossfade before, the fades in and out, and the crossfade after, of
    /// the `index`th of `clips`, which is heard to its end.
    fn in_effect(clips: &[Clip], index: usize) -> [u64; 4] {
        until(clips, index, clips[index].end().unwrap())
    }

    fn until(clips: &[Clip], index: usize, end: Rational) -> [u64; 4] {
        let fades = FadesInEffect::of(clips, index, end);
        [
            fades.reach_before,
            fades.fade_in,
            fades.fade_out,
            fades.reach_after,
        ]
    }

    #[test]
    fn fades_that_fit_count_as_they_are_set() {
        let alone = [clip(5, 15, [4, 6, 0])];
        assert_eq!(ensure_fit(&alone, alone[0].id, false), Ok(()));
        assert_eq!(in_effect(&alone, 0), [0, 4, 6, 0].map(long));

        // The crossfade goes a second to either side of the cut.
        let two = [clip(0, 30, [10, 0, 0]), clip(30, 60, [0, 20, 20])];
        for index in [0, 1] {
            assert_eq!(ensure_fit(&two, two[index].id, index == 1), Ok(()));
        }
        assert_eq!(in_effect(&two, 0), [0, 10, 0, 10].map(long));
        assert_eq!(in_effect(&two, 1), [10, 0, 20, 0].map(long));
    }

    #[test]
    fn fades_with_no_room_are_refused() {
        let too_long = |clips: &[Clip], index: usize, crossfades, refused: u64| {
            let clip = ClipId(refused);
            let refusal = Err(Error::FadesTooLong { clip });
            assert_eq!(ensure_fit(clips, clips[index].id, crossfades), refusal);
        };
        too_long(&[clip(0, 10, [11, 0, 0])], 0, false, 1);
        too_long(&[clip(0, 10, [5, 6, 0])], 0, false, 1);
        // With the crossfade, on either side of the cut.
        too_long(
            &[clip(0, 30, [0; 3]), clip(30, 60, [1, 0, 4])],
            1,
            false,
            31,
        );
        too_long(
            &[clip(0, 30, [0, 1, 0]), clip(30, 60, [0, 0, 4])],
            1,
            true,
            1,
        );
        too_long(
            &[clip(0, 30, [0, 1, 0]), clip(30, 60, [0, 0, 4])],
            0,
            false,
            1,
        );
        too_long(
            &[clip(0, 30, [29, 0, 0]), clip(30, 60, [0, 0, 4])],
            1,
            true,
            1,
        );
        too_long(
            &[clip(0, 30, [0; 3]), clip(30, 60, [0, 29, 4])],
            1,
            true,
            31,
        );
    }

    #[test]
    fn a_crossfade_needs_the_clip_before_to_touch() {
        for clips in [
            vec![clip(30, 60, [0, 0, 4])],
            vec![clip(0, 29, [0; 3]), clip(30, 60, [0, 0, 4])],
        ] {
            let last = clips.len() - 1;
            let refusal = Err(Error::NothingToCrossfade { clip: ClipId(31) });
            assert_eq!(ensure_fit(&clips, clips[last].id, true), refusal);
        }
        // Set while they touched. Apart, the other fades count again.
        let apart = [clip(0, 29, [0, 3, 0]), clip(30, 60, [5, 0, 4])];
        assert_eq!(in_effect(&apart, 0), [0, 0, 3, 0].map(long));
        assert_eq!(in_effect(&apart, 1), [0, 5, 0, 0].map(long));
        let together = [clip(1, 30, [0, 3, 0]), clip(30, 60, [5, 0, 4])];
        assert_eq!(in_effect(&together, 0), [0, 0, 0, 2].map(long));
        assert_eq!(in_effect(&together, 1), [2, 0, 0, 0].map(long));
    }

    #[test]
    fn what_has_no_room_any_more_is_shortened_by_the_same_share() {
        // Trimmed to a second, of which each gets as much as it is of both.
        let trimmed = [clip(0, 10, [15, 5, 0])];
        assert_eq!(in_effect(&trimmed, 0), [0, 36_000, 12_000, 0]);
        // Its Take is over after 0.8 s, so it fades out by then.
        let short = [clip(0, 20, [4, 12, 0])];
        assert_eq!(until(&short, 0, tenths(8)), [0, 2, 6, 0].map(long));
        assert_eq!(until(&short, 0, Rational::ZERO), [0; 4]);

        // The one in the middle has a second for 0.5 s and 1.5 s, and what is
        // cut there is cut on the other side of the cut too.
        let three = [
            clip(0, 40, [0; 3]),
            clip(40, 50, [0, 0, 10]),
            clip(50, 90, [0, 10, 30]),
        ];
        let quarter = |count: u64| count * 12_000;
        assert_eq!(in_effect(&three, 0)[3], quarter(1));
        assert_eq!(in_effect(&three, 1), [1, 0, 0, 3].map(quarter));
        assert_eq!(in_effect(&three, 2), [3, 0, 4, 0].map(quarter));
    }

    #[test]
    fn what_is_shortened_never_overlaps_by_a_sample() {
        assert_eq!(fitted([4, 4], 5), [2, 2]);
        assert_eq!(fitted([3, 2], 5), [3, 2]);
        assert_eq!(fitted([u64::MAX; 2], 7), [3, 3]);
    }

    /// Times that no fraction holds together with those of the cut.
    #[test]
    fn a_length_can_be_as_fine_as_any() {
        let mut clips = [clip(0, 30, [0; 3]), clip(30, 60, [0; 3])];
        clips[1].start = Rational::new(3_000_000_001, 1_000_000_000).unwrap();
        clips[0].out_point = clips[1].start.checked_add(Rational::whole(7)).unwrap();
        clips[1].sound.crossfade = Rational::new(1, u32::MAX).unwrap();
        assert_eq!(ensure_fit(&clips, clips[1].id, true), Ok(()));
        assert_eq!(in_effect(&clips, 1), [0; 4], "less than a sample");
        clips[1].sound.crossfade = Rational::new(i64::from(u32::MAX) - 1, u32::MAX).unwrap();
        assert_eq!(ensure_fit(&clips, clips[1].id, true), Ok(()));
        assert_eq!(in_effect(&clips, 1), [24_000, 0, 0, 0]);
    }

    #[test]
    fn a_fade_is_even_and_a_crossfade_keeps_the_power() {
        let fade = |shape| Fade::new(10, 4, shape).unwrap();
        let samples = 9..16;
        let even = fade(FadeShape::Even);
        let rise = Vec::from_iter(samples.clone().map(|at| even.rise(at)));
        assert_eq!(rise, [0.0, 0.0, 0.25, 0.5, 0.75, 1.0, 1.0]);
        let fall = Vec::from_iter(samples.clone().map(|at| even.fall(at)));
        assert_eq!(fall, [1.0, 1.0, 0.75, 0.5, 0.25, 0.0, 0.0]);

        let power = fade(FadeShape::EvenPower);
        for at in samples {
            let sum = power.rise(at).powi(2) + power.fall(at).powi(2);
            assert!((sum - 1.0).abs() < 1e-12, "{sum} at {at}");
        }
        // Halfway each has half of the power.
        assert!((power.rise(12) - 0.5_f64.sqrt()).abs() < 1e-12);
        assert_eq!((power.rise(10), power.fall(14)), (0.0, 0.0));
        assert_eq!((power.rise(14), power.fall(10)), (1.0, 1.0));
    }
}
