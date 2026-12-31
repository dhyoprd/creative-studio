//! Ticket #258: an Export holds the sound that the Timeline is heard with.
//! Everything is asked for through the Command/Event API.

mod common;

use std::path::{Path, PathBuf};

use common::heard_timeline::{Bench, PATIENCE, STEREO, asset, at};
use common::sounds;
use studio_core::api::{Command, Event, ExportOutcome, Reply};
use studio_core::{
    ClipSource, Error, ExportCodec, ExportId, MediaReader, Rational, SoundLayout, TimeRange,
    TrackKind, VideoSound,
};
use studio_media::{Decoding, Reader};

/// Of 48,000 samples a second.
const SECOND: i64 = 48_000;

impl Bench {
    fn output(&self) -> PathBuf {
        self.root.bundles().join("out.webm")
    }

    fn export(&self, range: Option<TimeRange>) -> Result<ExportId, Error> {
        let export = Command::Export {
            project: self.project,
            codec: ExportCodec::Vp9,
            path: self.output(),
            range,
        };
        match self.root.send(export)? {
            Reply::ExportStarted { export } => Ok(export),
            other => panic!("expected ExportStarted, got {other:?}"),
        }
    }

    fn export_to_end(&self, range: Option<TimeRange>) -> ExportOutcome {
        let events = self.root.engine.subscribe();
        self.export(range).unwrap();
        loop {
            let event = events.recv_timeout(PATIENCE).expect("the Export's end");
            if let Event::ExportFinished { outcome, .. } = event {
                return outcome;
            }
        }
    }

    /// Imports `count` samples of a tone.
    fn tone(&self, name: &str, level: f32, count: usize) -> ClipSource {
        let file = self.root.bundles().join(name);
        let wave = std::f32::consts::TAU * 440.0 / SECOND as f32;
        let tone = (0..count).map(|index| level * (index as f32 * wave).sin());
        sounds::write(&file, SoundLayout::Mono, &Vec::from_iter(tone));
        asset(self.root.import(self.project, file))
    }
}

const FINE: ExportOutcome = ExportOutcome::Succeeded { is_over: false };

fn seconds(start: i64, end: i64) -> TimeRange {
    let [start, end] = [start, end].map(Rational::whole);
    TimeRange { start, end }
}

fn sound_of(file: &Path) -> Option<VideoSound> {
    let reader = Reader::new(Decoding::Software);
    reader.measure_sound(file, &|| false).unwrap()
}

/// Two Tracks, a gain, fades and a crossfade: what is in the file is what is
/// played, as near as the codec keeps it.
#[test]
fn an_export_of_a_range_sounds_as_the_timeline_does() {
    let bench = Bench::new();
    let (first, second) = (bench.add_track(STEREO), bench.add_track(STEREO));
    let stretch = |from: i64, to: i64| (at(from), at(to));
    let tone = bench.tone("tone.wav", 0.25, 3 * SECOND as usize);
    let place = |track, start, stretch| bench.place(track, tone.clone(), start, stretch).unwrap();
    let faded = place(first, at(0), stretch(0, SECOND * 3 / 2));
    let crossed = place(first, at(SECOND * 3 / 2), stretch(SECOND, SECOND * 5 / 2));
    bench.fade(faded, [Some(60_000), None, None]).unwrap();
    bench.fade(crossed, [None, Some(9000), Some(9000)]).unwrap();
    let apart = (at(SECOND * 5 / 4), at(SECOND * 9 / 4));
    place(second, at(SECOND * 5 / 4), apart);

    assert_eq!(bench.export_to_end(Some(seconds(1, 3))), FINE);

    assert_eq!(bench.device.opened(), 0, "nothing is played for it");
    let written = sounds::read(&bench.output(), SoundLayout::Stereo);
    let written = Vec::from_iter(written.iter().step_by(2).copied());
    let played = bench.hear_from(SECOND as usize, 3 * SECOND as usize);
    assert_eq!(written.len(), played.len());
    let power = |samples: &mut dyn Iterator<Item = f32>| samples.map(|s| s * s).sum::<f32>();
    let noise = power(&mut written.iter().zip(&played).map(|(a, b)| a - b));
    let signal = power(&mut played.iter().copied());
    assert!(noise < signal / 1000.0, "{noise} of {signal}");
}

#[test]
fn only_a_timeline_with_audio_clips_gives_a_file_with_sound() {
    let bench = Bench::new();
    let (pictures, sounds) = (bench.add_track(TrackKind::Video), bench.add_track(STEREO));
    let talking = asset(bench.import("counter-sound.webm"));
    let half = (Rational::ZERO, at(SECOND / 2));
    bench.place(pictures, talking.clone(), at(0), half).unwrap();
    assert_eq!(bench.export_to_end(None), FINE);
    let without = Some(VideoSound::Silent { note: None });
    assert_eq!(sound_of(&bench.output()), without);

    // It is heard after the picture ends, over black.
    bench.place(sounds, talking, at(SECOND / 4), half).unwrap();
    assert_eq!(bench.export_to_end(None), FINE);
    let Some(VideoSound::Heard(spec)) = sound_of(&bench.output()) else {
        panic!("expected sound");
    };
    assert_eq!(spec.codec, "opus");
    assert_eq!(spec.duration, at(SECOND * 3 / 4));
}

#[test]
fn an_audio_clip_without_a_take_refuses_the_export_that_it_is_in() {
    let bench = Bench::new();
    let sounds = bench.add_track(STEREO);
    let whole = (Rational::ZERO, Rational::whole(1));
    let tone = bench.tone("tone.wav", 0.25, SECOND as usize);
    bench.place(sounds, tone, at(0), whole).unwrap();
    let unmade = bench.root.create_shot(bench.project, None, "Unmade");
    let unmade = ClipSource::following(unmade.unwrap());
    let unmade = bench.place(sounds, unmade, at(SECOND), whole).unwrap();

    let refused = Err(Error::ClipHasNoMedia { clip: unmade });
    assert_eq!(bench.export(None), refused);
    assert!(!bench.output().exists());
    assert_eq!(bench.export_to_end(Some(seconds(0, 1))), FINE);
}

#[test]
fn an_export_that_goes_over_full_scale_says_so() {
    let bench = Bench::new();
    let tone = bench.tone("tone.wav", 0.75, SECOND as usize);
    let whole = (Rational::ZERO, Rational::whole(1));
    // Together they do, from half a second on.
    for start in [0, SECOND / 2] {
        let track = bench.add_track(STEREO);
        bench.place(track, tone.clone(), at(start), whole).unwrap();
    }

    let over = ExportOutcome::Succeeded { is_over: true };
    assert_eq!(bench.export_to_end(None), over);
    let start = Some(TimeRange {
        start: Rational::ZERO,
        end: at(SECOND / 2),
    });
    assert_eq!(bench.export_to_end(start), FINE);
}
