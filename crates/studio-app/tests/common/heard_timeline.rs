//! A project whose Timeline is heard on a manual device.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use studio_core::api::{Command, Event, Reply};
use studio_core::{
    AssetId, ClipId, ClipSound, ClipSoundChange, ClipSource, Error, FrameStreamId, NodeId, Owner,
    ParamValue, PlaybackSource, PlaybackStopReason, ProjectId, Rational, ShotId, SoundLayout,
    TakeId, Timeline, TrackId, TrackKind, TrackSound,
};
use studio_media::ManualDevice;

use super::TestRoot;
use super::shot::{until_finished, yielded};
use super::sounds::{RATE, fixture, write};

pub const PATIENCE: Duration = Duration::from_secs(30);

pub const fn audio(layout: SoundLayout) -> TrackKind {
    TrackKind::Audio(TrackSound::plain(layout))
}

pub const STEREO: TrackKind = audio(SoundLayout::Stereo);

/// The time `count` samples from the start.
pub fn at(count: i64) -> Rational {
    Rational::new(count, RATE).unwrap()
}

pub struct Bench {
    pub root: TestRoot,
    pub device: ManualDevice,
    pub project: ProjectId,
}

impl Bench {
    pub fn new() -> Bench {
        let device = ManualDevice::new();
        let root = TestRoot::heard_on(&device);
        let (project, ..) = root.create("Pilot", "");
        Bench {
            root,
            device,
            project,
        }
    }

    /// Imports a sound of `count` samples that are all `level`.
    pub fn steady(&self, name: &str, level: f32, count: usize) -> AssetId {
        let file = self.root.bundles().join(name);
        write(&file, SoundLayout::Mono, &vec![level; count]);
        self.root.import(self.project, file)
    }

    pub fn import(&self, name: &str) -> AssetId {
        self.root.import(self.project, fixture(name))
    }

    /// A new Take of `shot`, or of a new Shot, with an Output Node for each of
    /// `media`, and those Nodes.
    pub fn take_of(&self, media: &[AssetId]) -> (ShotId, TakeId, Vec<NodeId>) {
        let project = self.project;
        let shot = self.root.create_shot(project, None, "Narrated").unwrap();
        let (take, nodes) = self.take_for(shot.into(), media);
        (shot, take, nodes)
    }

    /// A new Take of `owner` with an Output Node for each of `media`, and those
    /// Nodes.
    pub fn take_for(&self, owner: Owner, media: &[AssetId]) -> (TakeId, Vec<NodeId>) {
        let project = self.project;
        let nodes = Vec::from_iter(media.iter().map(|&asset| {
            let params = [("asset", ParamValue::Asset(asset))];
            let source = self.root.add_node(project, owner, "asset_source", params);
            self.root.set_output(project, owner, source);
            source
        }));
        (self.run(owner), nodes)
    }

    pub fn run(&self, owner: impl Into<Owner>) -> TakeId {
        let events = self.root.engine.subscribe();
        let run = self.root.run(self.project, owner, None).unwrap();
        yielded(&until_finished(&events, run))
    }

    pub fn add_track(&self, kind: TrackKind) -> TrackId {
        let project = self.project;
        match self.root.send(Command::AddTrack { project, kind }) {
            Ok(Reply::TrackAdded { track, .. }) => track,
            other => panic!("expected TrackAdded, got {other:?}"),
        }
    }

    /// Places `source` at `start`, from one time of its media to another.
    pub fn place(
        &self,
        track: TrackId,
        source: ClipSource,
        start: Rational,
        stretch: (Rational, Rational),
    ) -> Result<ClipId, Error> {
        let placed = self.place_asking(track, source, start, stretch, false);
        placed.map(|(clip, _)| clip)
    }

    /// [`Bench::place`], maybe asking for the sound too, whose Clip is the
    /// other.
    pub fn place_asking(
        &self,
        track: TrackId,
        source: ClipSource,
        start: Rational,
        (in_point, out_point): (Rational, Rational),
        with_sound: bool,
    ) -> Result<(ClipId, Option<ClipId>), Error> {
        let placed = self.root.send(Command::PlaceClip {
            project: self.project,
            track,
            source,
            start,
            in_point,
            out_point,
            with_sound,
        })?;
        match placed {
            Reply::ClipPlaced { clip, sound, .. } => Ok((clip, sound)),
            other => panic!("expected ClipPlaced, got {other:?}"),
        }
    }

    pub fn timeline(&self) -> Timeline {
        self.root.snapshot(self.project).project.timeline
    }

    pub fn play(&self) -> (FrameStreamId, Receiver<Event>) {
        let events = self.root.engine.subscribe();
        let play = Command::StartPlayback {
            project: self.project,
            source: PlaybackSource::Timeline,
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: false,
        };
        match self.root.send(play) {
            Ok(Reply::PlaybackStarted { stream }) => (stream, events),
            other => panic!("expected PlaybackStarted, got {other:?}"),
        }
    }

    /// The next `count` samples of the left channel, which is what the right
    /// one plays too.
    pub fn hear(&self, count: usize) -> Vec<f32> {
        self.device.play(count);
        let heard = self.device.take_played();
        let sides = heard.chunks_exact(2).inspect(|pair| {
            assert_eq!(pair[0], pair[1]);
        });
        sides.map(|pair| pair[0]).collect()
    }
}

/// `heard` as its levels, and how many samples each lasts.
pub fn runs(heard: &[f32]) -> Vec<(f32, usize)> {
    let alike = heard.chunk_by(|a, b| a == b);
    alike.map(|run| (run[0], run.len())).collect()
}

pub fn asset(asset: AssetId) -> ClipSource {
    ClipSource::Asset { asset }
}

pub fn ended(events: &Receiver<Event>) {
    loop {
        let event = events.recv_timeout(PATIENCE).expect("an event");
        if let Event::PlaybackStopped { reason, .. } = event {
            assert_eq!(reason, PlaybackStopReason::Ended);
            return;
        }
    }
}

impl Bench {
    /// What is given of a gain, a fade in, a fade out and a crossfade, in
    /// samples.
    pub fn fade(&self, clip: ClipId, lengths: [Option<i64>; 3]) -> Result<(), Error> {
        let [fade_in, fade_out, crossfade] = lengths.map(|length| length.map(at));
        self.root.apply(Command::SetClipSound {
            project: self.project,
            clip,
            change: ClipSoundChange {
                gain: None,
                fade_in,
                fade_out,
                crossfade,
            },
        })?;
        Ok(())
    }

    pub fn move_to(&self, clip: ClipId, start: i64) {
        let moved = Command::MoveClip {
            project: self.project,
            clip,
            track: None,
            start: at(start),
        };
        self.root.apply(moved).unwrap();
    }

    /// All `count` samples of the Timeline, played to its end.
    pub fn hear_all(&self, count: usize) -> Vec<f32> {
        let (_, events) = self.play();
        let heard = self.hear(count);
        ended(&events);
        heard
    }

    /// The samples of the Timeline from the `from`th on, up to `count`.
    pub fn hear_from(&self, from: usize, count: usize) -> Vec<f32> {
        let (stream, events) = self.play();
        let seek = Command::SeekPlayback {
            project: self.project,
            stream,
            time: at(from as i64),
        };
        self.root.send(seek).unwrap();
        let heard = self.hear(count - from);
        ended(&events);
        heard
    }

    pub fn sound_of(&self, clip: ClipId) -> ClipSound {
        self.timeline().clip(clip).unwrap().1.sound
    }
}
