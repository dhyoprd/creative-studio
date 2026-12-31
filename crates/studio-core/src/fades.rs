//! The fades of Clips on an audio Track, and their crossfades with each other:
//! which ones fit when they are set, and what is left of them where the Clips
//! stand now.

use crate::error::Error;
use crate::media::SoundFormat;
use crate::playback::HeardClip;
use crate::time::Rational;
use crate::timeline::Clip;

/// A rise from silence or a fall to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fade {
    /// When it begins, in seconds.
    pub start: Rational,
    /// When it is over.
    pub end: Rational,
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

impl Fade {
    /// What the `sample`th sample of all is multiplied by where it rises.
    fn rise(&self, sample: u64) -> f64 {
        let part = self.part(sample);
        match self.shape {
            FadeShape::Even => part,
            FadeShape::EvenPower => (part * std::f64::consts::FRAC_PI_2).sin(),
        }
    }

    /// The same where it falls, which is the rise backwards.
    fn fall(&self, sample: u64) -> f64 {
        let part = 1.0 - self.part(sample);
        match self.shape {
            FadeShape::Even => part,
            FadeShape::EvenPower => (part * std::f64::consts::FRAC_PI_2).sin(),
        }
    }

    /// How much of it is over at the `sample`th sample, from 0 to 1.
    fn part(&self, sample: u64) -> f64 {
        let samples = |time: Rational| {
            let rate = f64::from(SoundFormat::PROJECT.sample_rate);
            time.num() as f64 * rate / f64::from(time.den())
        };
        let (start, end) = (samples(self.start), samples(self.end));
        ((sample as f64 - start) / (end - start)).clamp(0.0, 1.0)
    }
}

impl HeardClip {
    /// What its fades multiply the `sample`th sample by, counted from the start
    /// of all.
    pub fn fade(&self, sample: u64) -> f32 {
        let rise = self.rises.map_or(1.0, |fade| fade.rise(sample));
        let fall = self.falls.map_or(1.0, |fade| fade.fall(sample));
        (rise * fall) as f32
    }
}

/// What counts of a Clip's fades where it stands. A crossfade counts while the
/// Clip before touches it, and then the fades that it would overlap don't.
/// What is longer than there is room for is shortened, each by the same share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FadesInEffect {
    /// How far the crossfade with the Clip before goes to either side of the
    /// cut.
    pub crossfade_before: Rational,
    /// The same with the Clip after.
    pub crossfade_after: Rational,
    pub fade_in: Rational,
    pub fade_out: Rational,
}

impl FadesInEffect {
    /// Of the `index`th of a Track's `clips`, which is heard until `end`.
    pub fn of(clips: &[Clip], index: usize, end: Rational) -> FadesInEffect {
        let clip = &clips[index];
        let before = crossfade_in_effect(clips, index);
        let after = crossfade_in_effect(clips, index + 1);
        let or_none = |fade, crossfade| match crossfade == Rational::ZERO {
            true => fade,
            false => Rational::ZERO,
        };
        let fade_in = or_none(clip.sound.fade_in, before);
        let fade_out = or_none(clip.sound.fade_out, after);
        let from = clip.start.checked_add(before);
        let to = (clip.end().and_then(|end| end.checked_sub(after))).map(|to| to.min(end));
        let room = from.zip(to).and_then(|(from, to)| to.checked_sub(from));
        let [fade_in, fade_out] = fitted([fade_in, fade_out], room.unwrap_or(Rational::ZERO));
        FadesInEffect {
            crossfade_before: before,
            crossfade_after: after,
            fade_in,
            fade_out,
        }
    }
}

/// Refuses fades of the `index`th of `clips` that together are longer than it,
/// or of which one overlaps a crossfade. `crossfades` says that its crossfade
/// was set, for which the Clip before has to be there and have room too.
pub(crate) fn ensure_fit(clips: &[Clip], index: usize, crossfades: bool) -> Result<(), Error> {
    let clip = clips[index].id;
    if crossfades {
        if touching_before(clips, index).is_none() {
            return Err(Error::NothingToCrossfade { clip });
        }
        if !fits(clips, index - 1) {
            let clip = clips[index - 1].id;
            return Err(Error::FadesTooLong { clip });
        }
    }
    match fits(clips, index) {
        true => Ok(()),
        false => Err(Error::FadesTooLong { clip }),
    }
}

/// Whether what is set for the `index`th of `clips` has room in it as placed.
fn fits(clips: &[Clip], index: usize) -> bool {
    let clip = &clips[index];
    let (before, after) = (crossfade(clips, index), crossfade(clips, index + 1));
    let (fade_in, fade_out) = (clip.sound.fade_in, clip.sound.fade_out);
    let both = |a, b| a > Rational::ZERO && b > Rational::ZERO;
    let lengths = [before, fade_in, fade_out, after];
    let sum = (lengths.into_iter()).try_fold(Rational::ZERO, Rational::checked_add);
    let is_within = sum
        .zip(length(clip))
        .is_some_and(|(sum, length)| sum <= length);
    is_within && !both(before, fade_in) && !both(after, fade_out)
}

/// The Clip that ends where the `index`th of `clips` starts.
fn touching_before(clips: &[Clip], index: usize) -> Option<&Clip> {
    let before = clips.get(index.checked_sub(1)?)?;
    (before.end() == Some(clips.get(index)?.start)).then_some(before)
}

/// How far the crossfade into the `index`th of `clips` is to go to either side
/// of the cut: nowhere if the two are apart.
fn crossfade(clips: &[Clip], index: usize) -> Rational {
    if touching_before(clips, index).is_none() {
        return Rational::ZERO;
    }
    half(clips[index].sound.crossfade).unwrap_or(Rational::ZERO)
}

/// How far it goes with the room there is in both Clips.
fn crossfade_in_effect(clips: &[Clip], index: usize) -> Rational {
    let wanted = crossfade(clips, index);
    if wanted == Rational::ZERO {
        return wanted;
    }
    let room = |index: usize| length(&clips[index]).unwrap_or(Rational::ZERO);
    let [_, in_before] = fitted([crossfade(clips, index - 1), wanted], room(index - 1));
    let [in_after, _] = fitted([wanted, crossfade(clips, index + 1)], room(index));
    in_before.min(in_after)
}

/// Both lengths as they are if they fit in `room` together, or else so much of
/// each that they do, to the sample.
fn fitted(lengths: [Rational; 2], room: Rational) -> [Rational; 2] {
    let sum = lengths[0].checked_add(lengths[1]);
    if sum.is_some_and(|sum| sum <= room) {
        return lengths;
    }
    let share = seconds(room).max(0.0) / lengths.map(seconds).iter().sum::<f64>();
    lengths.map(|length| {
        let rate = SoundFormat::PROJECT.sample_rate;
        let samples = (seconds(length) * share * f64::from(rate)).round();
        Rational::new(samples as i64, rate).unwrap_or(Rational::ZERO)
    })
}

/// Half of `length`, or `None` if that can't be held exactly.
pub(crate) fn half(length: Rational) -> Option<Rational> {
    length.checked_mul(Rational::whole(2).recip()?)
}

fn length(clip: &Clip) -> Option<Rational> {
    clip.out_point.checked_sub(clip.in_point)
}

fn seconds(time: Rational) -> f64 {
    time.num() as f64 / f64::from(time.den())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixing::ClipSound;
    use crate::storyboard::ShotId;
    use crate::timeline::{ClipId, ClipSource};

    /// A tenth of a second, `count` times.
    fn tenths(count: i64) -> Rational {
        Rational::new(count, 10).unwrap()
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
        }
    }

    /// The crossfade before, the fades in and out, and the crossfade after, of
    /// the `index`th of `clips`, which is heard to its end.
    fn in_effect(clips: &[Clip], index: usize) -> [Rational; 4] {
        until(clips, index, clips[index].end().unwrap())
    }

    fn until(clips: &[Clip], index: usize, end: Rational) -> [Rational; 4] {
        let fades = FadesInEffect::of(clips, index, end);
        [
            fades.crossfade_before,
            fades.fade_in,
            fades.fade_out,
            fades.crossfade_after,
        ]
    }

    #[test]
    fn fades_that_fit_count_as_they_are_set() {
        let alone = [clip(5, 15, [4, 6, 0])];
        assert_eq!(ensure_fit(&alone, 0, false), Ok(()));
        assert_eq!(in_effect(&alone, 0), [0, 4, 6, 0].map(tenths));

        // The crossfade goes a second to either side of the cut.
        let two = [clip(0, 30, [10, 0, 0]), clip(30, 60, [0, 20, 20])];
        for index in [0, 1] {
            assert_eq!(ensure_fit(&two, index, index == 1), Ok(()));
        }
        assert_eq!(in_effect(&two, 0), [0, 10, 0, 10].map(tenths));
        assert_eq!(in_effect(&two, 1), [10, 0, 20, 0].map(tenths));
    }

    #[test]
    fn fades_with_no_room_are_refused() {
        let too_long = |clips: &[Clip], index: usize, crossfades, refused: u64| {
            let clip = ClipId(refused);
            let refusal = Err(Error::FadesTooLong { clip });
            assert_eq!(ensure_fit(clips, index, crossfades), refusal);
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
            assert_eq!(ensure_fit(&clips, last, true), refusal);
        }
        // Set while they touched. Apart, the other fades count again.
        let apart = [clip(0, 29, [0, 3, 0]), clip(30, 60, [5, 0, 4])];
        assert_eq!(in_effect(&apart, 0), [0, 0, 3, 0].map(tenths));
        assert_eq!(in_effect(&apart, 1), [0, 5, 0, 0].map(tenths));
        let together = [clip(1, 30, [0, 3, 0]), clip(30, 60, [5, 0, 4])];
        assert_eq!(in_effect(&together, 0), [0, 0, 0, 2].map(tenths));
        assert_eq!(in_effect(&together, 1), [2, 0, 0, 0].map(tenths));
    }

    #[test]
    fn what_has_no_room_any_more_is_shortened_by_the_same_share() {
        // Trimmed to a second, of which each gets as much as it is of both.
        let trimmed = [clip(0, 10, [15, 5, 0])];
        let expected = [
            Rational::ZERO,
            Rational::new(3, 4).unwrap(),
            Rational::new(1, 4).unwrap(),
            Rational::ZERO,
        ];
        assert_eq!(in_effect(&trimmed, 0), expected);
        // Its Take is over after 0.8 s, so it fades out by then.
        let short = [clip(0, 20, [4, 12, 0])];
        assert_eq!(until(&short, 0, tenths(8)), [0, 2, 6, 0].map(tenths));
        assert_eq!(until(&short, 0, Rational::ZERO), [Rational::ZERO; 4]);

        // The one in the middle has a second for 0.5 s and 1.5 s, and what is
        // cut there is cut on the other side of the cut too.
        let three = [
            clip(0, 40, [0; 3]),
            clip(40, 50, [0, 0, 10]),
            clip(50, 90, [0, 10, 30]),
        ];
        let quarter = |count| Rational::new(count, 4).unwrap();
        assert_eq!(in_effect(&three, 0)[3], quarter(1));
        assert_eq!(in_effect(&three, 1), [1, 0, 0, 3].map(quarter));
        assert_eq!(in_effect(&three, 2), [3, 0, 4, 0].map(quarter));
    }

    #[test]
    fn a_fade_is_even_and_a_crossfade_keeps_the_power() {
        let time = |sample| Rational::new(sample, 48_000).unwrap();
        let fade = |shape| Fade {
            start: time(10),
            end: time(14),
            shape,
        };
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
