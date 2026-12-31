//! Ticket #252: Assets and Takes are heard. Each plays through the
//! Command/Event API on a manual device, which takes the samples when a test
//! says so and keeps them, and they are compared with those of the file they
//! should be of. A headless engine plays them too, and says that it is silent.

mod common;

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use common::TestRoot;
use common::headless::Headless;
use common::shot::{until_finished, yielded};
use common::sounds::{RATE, fixture, read, write};
use common::studio::Studio;
use studio_core::api::{Command, Event, Reply, Request};
use studio_core::{
    AssetId, Error, FrameStreamId, ListeningVolume, MediaSpec, ParamValue, PlaybackSound,
    PlaybackSource, PlaybackStopReason, ProjectId, Rational, ShotId, SilentReason, SoundLayout,
    SoundLevels, TakeId,
};
use studio_media::ManualDevice;

const PATIENCE: Duration = Duration::from_secs(30);

fn next(events: &Receiver<Event>) -> Event {
    events.recv_timeout(PATIENCE).expect("an event")
}

struct Bench {
    root: TestRoot,
    device: ManualDevice,
    project: ProjectId,
}

impl Bench {
    fn new() -> Bench {
        let device = ManualDevice::new();
        let root = TestRoot::heard_on(&device);
        let (project, ..) = root.create("Pilot", "");
        Bench {
            root,
            device,
            project,
        }
    }

    fn import(&self, file: impl Into<PathBuf>) -> AssetId {
        self.root.import(self.project, file.into())
    }

    /// A new Shot with a Take that has an Output Node for each of `media`.
    fn take_of(&self, media: &[AssetId]) -> (ShotId, TakeId) {
        let project = self.project;
        let shot = self.root.create_shot(project, None, "Narrated").unwrap();
        for &asset in media {
            let params = [("asset", ParamValue::Asset(asset))];
            let source = self.root.add_node(project, shot, "asset_source", params);
            self.root.set_output(project, shot, source);
        }
        let events = self.root.engine.subscribe();
        let run = self.root.run(project, shot, None).unwrap();
        (shot, yielded(&until_finished(&events, run)))
    }

    fn play(&self, source: PlaybackSource) -> FrameStreamId {
        started(self.root.send(play(self.project, source)))
    }

    /// How long the picture and the sound of `asset` last.
    fn lengths(&self, asset: AssetId) -> [Rational; 2] {
        let project = self.root.snapshot(self.project).project;
        let spec = &project.asset(asset).unwrap().spec;
        let picture = match spec {
            MediaSpec::Video(video) => video.duration,
            _ => Rational::ZERO,
        };
        [picture, spec.sound().map_or(Rational::ZERO, |s| s.duration)]
    }

    /// Plays `source` to its end, which is `seconds` long, and returns what was
    /// heard.
    fn hear(&self, source: PlaybackSource, seconds: Rational) -> Vec<f32> {
        let events = self.root.engine.subscribe();
        let stream = self.play(source);
        let den = i64::from(seconds.den());
        let samples = (i64::from(RATE) * seconds.num() + den - 1) / den;
        self.device.play(samples as usize);
        let mut is_heard = false;
        loop {
            match next(&events) {
                Event::PlaybackSound {
                    stream: of, sound, ..
                } if of == stream => {
                    assert_eq!(sound, PlaybackSound::Heard);
                    is_heard = true;
                }
                Event::PlaybackStopped {
                    stream: of, reason, ..
                } if of == stream => {
                    assert_eq!(reason, PlaybackStopReason::Ended);
                    break;
                }
                _ => {}
            }
        }
        assert!(is_heard, "a client is told that it is heard");
        self.device.take_played()
    }
}

fn play(project: ProjectId, source: PlaybackSource) -> Command {
    Command::StartPlayback {
        project,
        source,
        start: Rational::ZERO,
        range: None,
        looping: false,
        paused: false,
    }
}

fn started(reply: Result<Reply, Error>) -> FrameStreamId {
    match reply {
        Ok(Reply::PlaybackStarted { stream }) => stream,
        other => panic!("expected PlaybackStarted, got {other:?}"),
    }
}

/// The sound of `file`, with silence after it up to `count` samples.
fn sound_of(file: &Path, count: usize) -> Vec<f32> {
    let mut samples = read(file, SoundLayout::Stereo);
    assert!(samples.iter().any(|&sample| sample != 0.0));
    samples.resize(2 * count, 0.0);
    samples
}

fn assert_heard(heard: &[f32], expected: &[f32]) {
    assert_eq!(heard.len(), expected.len());
    let wrong = heard.iter().zip(expected).position(|(a, b)| a != b);
    let wrong = wrong.map(|index| (index / 2, heard[index], expected[index]));
    assert_eq!(wrong, None, "sample, heard, expected");
}

#[test]
fn audio_and_a_video_with_sound_are_heard_as_their_files_sound() {
    let bench = Bench::new();
    for name in ["tone.wav", "counter-sound.webm"] {
        let asset = bench.import(fixture(name));
        let [picture, sound] = bench.lengths(asset);

        let heard = bench.hear(PlaybackSource::Asset { asset }, picture.max(sound));

        assert_heard(&heard, &sound_of(&fixture(name), heard.len() / 2));
    }
}

#[test]
fn a_take_sounds_like_its_first_audio_output_or_else_its_video() {
    let bench = Bench::new();
    let (video, tone) = (fixture("counter-sound.webm"), fixture("tone.wav"));
    let speech = bench.root.bundles().join("speech.wav");
    // Longer than the video.
    write(&speech, SoundLayout::Mono, &[0.25; 60_000]);
    let [video_asset, tone_asset, speech_asset] =
        [&video, &tone, &speech].map(|file| bench.import(file));
    let [picture, own_sound] = bench.lengths(video_asset);
    let [_, long] = bench.lengths(speech_asset);
    let [_, short] = bench.lengths(tone_asset);
    assert!(short < picture && picture < long);

    for (media, seconds, expected) in [
        (vec![tone_asset], short, &tone),
        (vec![video_asset], picture.max(own_sound), &video),
        // It plays for as long as either lasts.
        (vec![video_asset, speech_asset, tone_asset], long, &speech),
        (vec![video_asset, tone_asset, speech_asset], picture, &tone),
    ] {
        let (shot, take) = bench.take_of(&media);
        let source = PlaybackSource::Shot {
            shot,
            take: Some(take),
        };

        let heard = bench.hear(source, seconds);

        assert_heard(&heard, &sound_of(expected, heard.len() / 2));
    }
}

#[test]
fn a_still_shows_for_as_long_as_there_is_sound() {
    let bench = Bench::new();
    let still = bench.import(fixture("quadrants.png"));
    let tone = bench.import(fixture("tone.wav"));
    let (shot, _) = bench.take_of(&[still, tone]);

    let source = PlaybackSource::Shot { shot, take: None };
    let heard = bench.hear(source, Rational::new(1, 4).unwrap());

    assert_heard(&heard, &sound_of(&fixture("tone.wav"), 12_000));
}

/// Its last frame stays, as the sound isn't over.
#[test]
fn a_video_holds_its_last_frame_while_its_sound_goes_on() {
    let bench = Bench::new();
    let speech = bench.root.bundles().join("speech.wav");
    write(&speech, SoundLayout::Mono, &[0.25; 96_000]);
    let media = [&fixture("counter-sound.webm"), &speech].map(|file| bench.import(file));
    let [picture, _] = bench.lengths(media[0]);
    let (shot, _) = bench.take_of(&media);
    let stream = started(bench.root.send(Command::StartPlayback {
        project: bench.project,
        source: PlaybackSource::Shot { shot, take: None },
        start: Rational::ZERO,
        range: None,
        looping: false,
        paused: true,
    }));

    let shown_at = |time| {
        let project = bench.project;
        let seek = Command::SeekPlayback {
            project,
            stream,
            time,
        };
        bench.root.send(seek).unwrap();
        bench.root.previews.read_back(stream).unwrap().data
    };
    let last = shown_at(picture.checked_sub(Rational::new(1, 24).unwrap()).unwrap());

    assert!(last.iter().any(|&value| value != 0 && value != 255));
    assert!(shown_at(Rational::new(3, 2).unwrap()) == last);
}

#[test]
fn what_has_no_sound_opens_no_device() {
    let bench = Bench::new();
    let events = bench.root.engine.subscribe();
    let asset = bench.import(fixture("counter-vp9.webm"));

    let stream = bench.play(PlaybackSource::Asset { asset });

    loop {
        match next(&events) {
            Event::PlaybackSound { sound, .. } => panic!("told of {sound:?}"),
            Event::PlaybackPosition { levels, .. } => assert_eq!(levels, None),
            Event::PlaybackStopped {
                stream: of, reason, ..
            } => {
                assert_eq!((of, reason), (stream, PlaybackStopReason::Ended));
                break;
            }
            _ => {}
        }
    }
    assert_eq!(bench.device.opened(), 0);
}

/// It is asked for while it plays, and nothing is lost or heard twice for it.
#[test]
fn playback_is_told_to_loop_and_to_stop_looping() {
    let bench = Bench::new();
    let file = bench.root.bundles().join("rising.wav");
    let rising = Vec::from_iter((1..=24_000).map(|index| index as f32 / 32_768.0));
    write(&file, SoundLayout::Mono, &rising);
    let asset = bench.import(&file);
    let stream = bench.play(PlaybackSource::Asset { asset });
    let set = |project, looping| {
        bench.root.send(Command::SetPlaybackLoop {
            project,
            stream,
            looping,
        })
    };

    bench.device.play(10_000);
    let looping = true;
    let done = Ok(Reply::PlaybackLoopSet { stream, looping });
    assert_eq!(set(bench.project, looping), done);
    bench.device.play(24_000);
    assert!(set(bench.project, false).is_ok());
    bench.device.play(14_000);

    let heard = bench.device.take_played();
    assert_heard(&heard, &sound_of(&file, 24_000).repeat(2));
    let ended = Error::PlaybackNotRunning { stream };
    let refused = || set(bench.project, true).err() == Some(ended.clone());
    let deadline = std::time::Instant::now() + PATIENCE;
    while !refused() {
        assert!(std::time::Instant::now() < deadline, "it never ended");
    }
}

#[test]
fn the_listening_volume_changes_what_is_heard_and_neither_levels_nor_the_project() {
    let bench = Bench::new();
    let loud = bench.root.bundles().join("loud.wav");
    write(&loud, SoundLayout::Stereo, &[1.5, 0.5].repeat(48_000));
    let asset = bench.import(&loud);
    let before = bench.root.snapshot(bench.project);
    let volume = ListeningVolume::new(50).unwrap();

    let set = bench.root.send(Command::SetListeningVolume { volume });

    assert_eq!(set, Ok(Reply::ListeningVolumeSet { volume }));
    let events = bench.root.engine.subscribe();
    let heard = bench.hear(PlaybackSource::Asset { asset }, Rational::whole(1));
    // The cube of a half, of what is left of the sound at full scale.
    assert_heard(&heard, &[0.125, 0.0625].repeat(48_000));
    let levels = events.try_iter().filter_map(|event| match event {
        Event::PlaybackPosition { levels, .. } => levels,
        _ => None,
    });
    let SoundLevels { left, right } = levels
        .max_by(|a, b| a.left.peak.total_cmp(&b.left.peak))
        .expect("the levels of what is heard");
    assert_eq!((left.peak, left.is_over), (1.5, true));
    assert_eq!((right.peak, right.is_over), (0.5, false));
    assert_eq!(bench.root.snapshot(bench.project), before);
}

#[test]
fn a_headless_engine_plays_sound_and_says_that_it_is_silent() {
    let engine = Headless::start();
    let mut client = engine.client();
    let opened = client.request(Request::new(Command::CreateProject {
        path: engine.bundles(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: studio_core::EditRate::new(24, 1).unwrap(),
        primary_format: studio_core::Format::new(128, 96).unwrap(),
    }));
    let Ok(Reply::Opened { project, .. }) = opened else {
        panic!("expected Opened, got {opened:?}");
    };
    let imported = client.request(Request::new(Command::ImportMedia {
        project,
        path: fixture("tone.wav"),
    }));
    let Ok(Reply::AssetImported { asset, .. }) = imported else {
        panic!("expected AssetImported, got {imported:?}");
    };
    client.watch(project);

    let stream =
        started(client.request(Request::new(play(project, PlaybackSource::Asset { asset }))));

    let mut told = Vec::new();
    loop {
        match client.next_event() {
            Event::PlaybackSound { sound, .. } => told.push(sound),
            Event::PlaybackPosition { levels, .. } => assert_eq!(levels, None),
            Event::PlaybackStopped {
                stream: of, reason, ..
            } => {
                assert_eq!((of, reason), (stream, PlaybackStopReason::Ended));
                break;
            }
            _ => {}
        }
    }
    let reason = SilentReason::Headless;
    assert_eq!(told, [PlaybackSound::Silent { reason }]);
}
