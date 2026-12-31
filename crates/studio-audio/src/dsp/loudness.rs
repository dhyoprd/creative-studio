//! The Loudness Normalize Node.

use std::collections::BTreeMap;

use ebur128::{Channel, EbuR128, Mode};
use studio_core::{
    ExecCtx, ExecError, Executor, Millionths, NodeTypeDescriptor, ParamRange, ParamUnit,
    ParamValue, Rational, SoundFormat, SoundLayout, SoundLengths, Values,
};

use super::{AUDIO, Input, change_level, listen, one_to_one, same_length};

/// Changes the level of the whole sound on its `audio` input by one gain, so
/// that its integrated loudness by EBU R128 is `target` LUFS. If that would
/// put its true peak over -1 dBTP, it is only as loud as that allows. A sound
/// too short or too quiet to measure is not changed.
pub const LOUDNESS_NORMALIZE: &str = "loudness_normalize";

const TARGET: &str = "target";
/// What online video is played at, in LUFS.
const DEFAULT: i32 = -14;
/// The quietest target, in LUFS.
const QUIETEST: i32 = -60;
/// The highest true peak it leaves, in dBTP.
const CEILING: f64 = -1.0;
/// How long the meter goes on looking for a peak after a sound ends, in
/// samples. It finds one late, by less than this.
const AFTER: usize = 64;

pub(super) fn descriptor() -> NodeTypeDescriptor {
    let default = ParamValue::Number(Millionths::whole(DEFAULT));
    let range = ParamRange::whole(ParamUnit::Lufs, QUIETEST, 0);
    one_to_one(LOUDNESS_NORMALIZE, [(TARGET, default, range)])
}

pub(super) struct Normalize;

impl Executor for Normalize {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let input = Input::of(inputs, AUDIO)?;
        let Some(ParamValue::Number(target)) = ctx.param(TARGET) else {
            return Err(ExecError::failed("Loudness Normalize has no target"));
        };
        let mut meter = Meter::new(input.format)?;
        listen(ctx, &input, |block| meter.hear(block))?;
        let factor = meter.reading()?.factor_to(target.value());
        change_level(ctx, &input, |_| factor)
    }

    fn sound_length(
        &self,
        _: &BTreeMap<String, ParamValue>,
        sounds: &SoundLengths,
    ) -> Result<Option<Rational>, String> {
        Ok(same_length(sounds))
    }
}

/// Measures a sound by EBU R128 as it is heard.
struct Meter {
    state: EbuR128,
    channels: usize,
}

impl Meter {
    fn new(format: SoundFormat) -> Result<Meter, ExecError> {
        let channels = format.layout.channels();
        let mode = Mode::I | Mode::TRUE_PEAK;
        let state = EbuR128::new(channels as u32, format.sample_rate, mode);
        let mut state = state.map_err(unmeasured)?;
        if format.layout == SoundLayout::Mono {
            // It plays on both sides, which is twice as loud as on one.
            state
                .set_channel(0, Channel::DualMono)
                .map_err(unmeasured)?;
        }
        Ok(Meter { state, channels })
    }

    fn hear(&mut self, block: &[f32]) -> Result<(), ExecError> {
        self.state.add_frames_f32(block).map_err(unmeasured)
    }

    /// How loud all it has heard is, which ends there.
    fn reading(mut self) -> Result<Reading, ExecError> {
        let lufs = self.state.loudness_global().map_err(unmeasured)?;
        self.hear(&vec![0.0; AFTER * self.channels])?;
        let mut peak = 0.0_f64;
        for channel in 0..self.channels {
            peak = peak.max(self.state.true_peak(channel as u32).map_err(unmeasured)?);
        }
        Ok(Reading {
            lufs: Some(lufs).filter(|lufs| lufs.is_finite()),
            dbtp: 20.0 * peak.log10(),
        })
    }
}

fn unmeasured(error: ebur128::Error) -> ExecError {
    ExecError::failed(format!("cannot measure the sound: {error}"))
}

/// How loud a sound is.
struct Reading {
    /// Its integrated loudness. `None` if it is too short or too quiet to have
    /// one.
    lufs: Option<f64>,
    /// Its true peak.
    dbtp: f64,
}

impl Reading {
    /// What its samples are multiplied by to be as loud as `target`, or as
    /// near to that as its peak allows.
    fn factor_to(&self, target: f64) -> f32 {
        let Some(lufs) = self.lufs else {
            return 1.0;
        };
        super::gain::factor((target - lufs).min(CEILING - self.dbtp))
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::super::{BLOCK, RATE};
    use super::*;

    /// A stereo sine with the same on both sides, which peaks at `dbfs`.
    fn sine(hertz: f64, dbfs: f64, phase: f64, seconds: f64) -> Vec<f32> {
        let level = 10_f64.powf(dbfs / 20.0);
        let samples = (seconds * f64::from(RATE)).round() as u32;
        (0..samples)
            .flat_map(|at| {
                let turns = hertz * f64::from(at) / f64::from(RATE);
                let sample = (level * (TAU * turns + phase.to_radians()).sin()) as f32;
                [sample, sample]
            })
            .collect()
    }

    fn read(layout: SoundLayout, samples: &[f32]) -> Reading {
        let format = SoundFormat {
            layout,
            ..SoundFormat::PROJECT
        };
        let mut meter = Meter::new(format).unwrap();
        for block in samples.chunks(BLOCK) {
            meter.hear(block).unwrap();
        }
        meter.reading().unwrap()
    }

    /// The cases of EBU Tech 3341 that are plain tones in stereo, 1 to 5, each
    /// within 0.1 LU. The others are of five channels, which are mixed down
    /// before they get here, or of recorded programmes.
    #[test]
    fn it_measures_the_ebus_test_cases_as_loud_as_they_are() {
        type Case<'a> = (&'a [(f64, f64)], f64);
        let cases: [Case<'_>; 5] = [
            (&[(-23.0, 20.0)], -23.0),
            (&[(-33.0, 20.0)], -33.0),
            (&[(-36.0, 10.0), (-23.0, 60.0), (-36.0, 10.0)], -23.0),
            (
                &[
                    (-72.0, 10.0),
                    (-36.0, 10.0),
                    (-23.0, 60.0),
                    (-36.0, 10.0),
                    (-72.0, 10.0),
                ],
                -23.0,
            ),
            (&[(-26.0, 20.0), (-20.0, 20.1), (-26.0, 20.0)], -23.0),
        ];
        for (number, (tones, expected)) in (1..).zip(cases) {
            let tone = |&(dbfs, seconds): &(f64, f64)| sine(1000.0, dbfs, 0.0, seconds);
            let samples: Vec<f32> = tones.iter().flat_map(tone).collect();
            let lufs = read(SoundLayout::Stereo, &samples).lufs.unwrap();
            assert!((lufs - expected).abs() <= 0.1, "case {number}: {lufs}");
        }
    }

    /// Its true peak cases that are steady tones, 15 to 19, each within +0.2
    /// and -0.4 dB. Their samples miss their peaks.
    #[test]
    fn it_finds_the_ebus_true_peaks_between_samples() {
        let rate = f64::from(RATE);
        let quiet = 20.0 * 0.5_f64.log10();
        let loud = 20.0 * 1.41_f64.log10();
        let cases = [
            (rate / 4.0, quiet, 0.0, -6.0),
            (rate / 4.0, quiet, 45.0, -6.0),
            (rate / 6.0, quiet, 60.0, -6.0),
            (rate / 8.0, quiet, 67.5, -6.0),
            (rate / 4.0, loud, 45.0, 3.0),
        ];
        for (number, (hertz, dbfs, phase, expected)) in (15..).zip(cases) {
            // It fades in and out, since a tone that is cut off rings.
            let mut samples = sine(hertz, dbfs, phase, 1.0);
            let ends = samples.len() / 2;
            for (at, pair) in samples.chunks_exact_mut(2).enumerate() {
                let level = (at.min(ends - at) as f32 / 4800.0).min(1.0);
                pair.iter_mut().for_each(|sample| *sample *= level);
            }
            let off = read(SoundLayout::Stereo, &samples).dbtp - expected;
            assert!((-0.4..=0.2).contains(&off), "case {number} is {off} dB off");
        }
    }

    /// What is cut off while it is loud overshoots, a little after its last
    /// sample as much as a little before its first.
    #[test]
    fn a_peak_at_the_very_end_counts() {
        let ramp = |at: usize| [(at as f32 / 48_000.0).min(1.0) * 0.5; 2];
        let mut samples: Vec<f32> = (0..96_000).flat_map(ramp).collect();
        let cut_off = read(SoundLayout::Stereo, &samples).dbtp;
        samples.reverse();
        let starts_loud = read(SoundLayout::Stereo, &samples).dbtp;

        assert!(cut_off > 20.0 * 0.5_f64.log10() + 0.5, "{cut_off} dBTP");
        assert!((cut_off - starts_loud).abs() < 0.05, "{starts_loud} dBTP");
    }

    #[test]
    fn a_mono_sound_is_as_loud_as_it_is_on_both_sides() {
        let stereo = sine(1000.0, -23.0, 0.0, 5.0);
        let mono: Vec<f32> = stereo.iter().copied().step_by(2).collect();

        let stereo = read(SoundLayout::Stereo, &stereo).lufs.unwrap();
        let mono = read(SoundLayout::Mono, &mono).lufs.unwrap();

        assert!((stereo - mono).abs() < 0.01, "{stereo} and {mono}");
    }

    #[test]
    fn what_is_too_short_or_too_quiet_to_measure_is_not_changed() {
        let short = sine(1000.0, -23.0, 0.0, 0.3);
        let quiet = sine(1000.0, -75.0, 0.0, 5.0);

        for samples in [short, quiet, vec![0.0; 96_000]] {
            let reading = read(SoundLayout::Stereo, &samples);
            assert_eq!(reading.lufs, None);
            assert_eq!(reading.factor_to(-14.0), 1.0);
        }
    }

    #[test]
    fn a_peak_may_hold_the_gain_back() {
        let factor = |lufs, dbtp| {
            let reading = Reading {
                lufs: Some(lufs),
                dbtp,
            };
            20.0 * f64::from(reading.factor_to(-14.0)).log10()
        };
        let close = |a: f64, b: f64| (a - b).abs() < 1e-4;

        assert!(close(factor(-23.0, -12.0), 9.0), "it still has 11 dB");
        assert!(close(factor(-23.0, -6.0), 5.0), "it has no more than that");
        assert!(close(factor(-15.0, 2.0), -3.0), "it was over already");
        assert!(close(factor(-10.0, -3.0), -4.0));
    }
}
