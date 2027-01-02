//! Ticket #374: a Node goes through several media together, matched by time, and the
//! sound of the one that leads goes along.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use common::film::Film;
use common::jobs::decode;
use common::sounds::{RATE, read};
use common::studio::InProcess;
use common::{TestRoot, blob};
use studio_core::api::{Command, RunOutcome};
use studio_core::{
    ColorMeta, ColorRange, CostClass, ExecCtx, ExecError, Executor, Frame, FrameRequest, FramesOf,
    MediaSpec, MediaWriter, NodeTypeDescriptor, NodeTypeId, NodeVersion, ParamValue, PixelFormat,
    PortDecl, PortType, Rational, SoundFormat, SoundLayout, Together, Value, Values, VideoCodec,
    VideoEncoding, YuvMatrix,
};
use studio_media::Writer;

/// What is drawn where nothing shows beside the lead any more.
const OVER: u8 = 200;

/// Draws three pixels for each Frame on `lead`: how bright that is, and then how bright
/// what shows on `first` and on `second` at the time is.
struct SideBySide;

impl Executor for SideBySide {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let [lead, first, second] = ["lead", "first", "second"].map(|port| FramesOf {
            media: inputs[port].as_media().unwrap(),
            request: FrameRequest::new(PixelFormat::Gray8),
        });
        let read = Together {
            lead,
            beside: &[first, second],
            keeps_sound: true,
        };
        let drawn = ctx.map_together(&read, |frame, beside| {
            let light = |beside: &Option<&Frame>| beside.map_or(OVER, |frame| frame.data[0]);
            let mut data = vec![frame.data[0]];
            data.extend(beside.iter().map(light));
            Ok(Frame {
                width: 3,
                height: 1,
                data,
                ..frame
            })
        })?;
        Ok(Values::from([("media".to_owned(), Value::Media(drawn))]))
    }
}

fn root() -> TestRoot {
    TestRoot::with_services(|services| {
        let mut node_types = studio_app::nodes::node_types();
        let inputs = ["lead", "first", "second"];
        let descriptor = NodeTypeDescriptor {
            id: NodeTypeId::new("side_by_side"),
            version: NodeVersion::Native(1),
            inputs: (inputs.map(|name| PortDecl::new(name, PortType::Frames))).into(),
            outputs: vec![PortDecl::new("media", PortType::Frames)],
            params: BTreeMap::new(),
            added_params: BTreeSet::new(),
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            reads_set: false,
            cost: CostClass::Cheap,
            capability: None,
        };
        (node_types.register(descriptor, Arc::new(SideBySide))).unwrap();
        services.node_types = Arc::new(node_types);
    })
}

fn at(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// A Frame that is as bright as `light` all over.
fn flat(light: u8, pts: Rational) -> Frame {
    Frame {
        pts,
        width: 8,
        height: 8,
        format: PixelFormat::Gray8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: vec![light; 64],
    }
}

/// A video with a Frame at each of `times` until `end`, the first as bright as
/// `brightest` says, and each darker by one.
fn video(
    dir: &Path,
    name: &str,
    brightest: u8,
    times: &[Rational],
    end: Rational,
    sound: &[f32],
) -> PathBuf {
    let file = dir.join(name);
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: 8,
        height: 8,
        frame_rate: Rational::whole(24),
        format: PixelFormat::Gray8,
        color: flat(0, Rational::ZERO).color,
    };
    let writer = Writer::new();
    let mono = SoundFormat {
        sample_rate: RATE,
        layout: SoundLayout::Mono,
    };
    let sink = match sound.is_empty() {
        true => writer.create_timed(&file, &encoding, end),
        false => writer.create_timed_with_sound(&file, &encoding, end, mono),
    };
    let mut sink = sink.unwrap();
    for (light, &pts) in (0..=brightest).rev().zip(times) {
        sink.write_frame(&flat(light, pts)).unwrap();
    }
    if !sound.is_empty() {
        sink.write_sound(sound).unwrap();
    }
    sink.finish().unwrap();
    file
}

fn still(dir: &Path, light: u8) -> PathBuf {
    let file = dir.join(format!("still-{light}.png"));
    let frame = flat(light, Rational::ZERO);
    Writer::new().write_still(&file, &frame).unwrap();
    file
}

/// What comes of the three files, and the file it is in.
fn drawn(root: &TestRoot, files: [PathBuf; 3]) -> (MediaSpec, Vec<Frame>, PathBuf) {
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let node = film.add("side_by_side", []);
    for (file, port) in files.iter().zip(["lead", "first", "second"]) {
        let asset = ParamValue::Asset(film.import(file));
        let source = film.add("asset_source", [("asset", asset)]);
        film.connect((source, "media"), (node, port));
    }
    film.set_output(node);
    film.start(None).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let (_, newest) = film.assets().pop().unwrap();
    let file = blob(&root.bundles().join("Lighthouse.studio"), &newest.to_hex());
    let (spec, frames) = decode(&file, PixelFormat::Gray8);
    (spec, frames, file)
}

/// A third of a second apart is no whole number of milliseconds, in which the files
/// keep their times, so neither says exactly when a Frame starts.
#[test]
fn each_frame_goes_with_what_shows_beside_it_at_the_time() {
    let root = root();
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    // Longer than the picture, and no whole number of blocks.
    let sound: Vec<f32> = (0..3 * RATE + 4321)
        .map(|n| (n as f32 * 0.05).sin())
        .collect();
    let thirds: Vec<_> = (0..9).map(|n| at(n, 3)).collect();
    let lead = video(dir, "lead.mkv", 100, &thirds, at(9, 3), &sound);
    // Every second of them, and it is over after two seconds.
    let slower: Vec<_> = (0..3).map(|n| at(2 * n, 3)).collect();
    let first = video(dir, "first.mkv", 50, &slower, at(6, 3), &[]);

    let (spec, frames, file) = drawn(&root, [lead, first, still(dir, 77)]);

    let MediaSpec::Video(video) = spec else {
        panic!("expected a video, got {spec:?}");
    };
    assert_eq!((video.frames, video.duration), (9, at(3, 1)));
    let lights: Vec<_> = frames.iter().map(|frame| frame.data.clone()).collect();
    let beside = [50, 50, 49, 49, 48, 48, OVER, OVER, OVER];
    let expected = beside.into_iter().enumerate();
    let expected = expected.map(|(n, beside)| vec![100 - n as u8, beside, 77]);
    assert_eq!(lights, Vec::from_iter(expected));
    assert!(read(&file, SoundLayout::Mono) == sound, "the sound differs");
}

#[test]
fn a_still_that_leads_goes_with_what_others_begin_with() {
    let root = root();
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let beside = video(dir, "beside.mkv", 50, &[at(0, 1), at(1, 1)], at(2, 1), &[]);

    let (spec, frames, _) = drawn(&root, [still(dir, 10), beside, still(dir, 20)]);

    assert!(matches!(spec, MediaSpec::Image(_)), "{spec:?}");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].data, [10, 50, 20]);
}

/// A Node that reads several inputs together and pauses on its first Frame so a test
/// can cancel it in flight.
struct PausingTogether {
    mapped: Arc<AtomicUsize>,
    entered: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
    exited: Mutex<Option<mpsc::Sender<Result<(), ExecError>>>>,
}

impl Executor for PausingTogether {
    fn execute(&self, ctx: &ExecCtx<'_>, inputs: &Values) -> Result<Values, ExecError> {
        let [lead, beside] = ["lead", "beside"].map(|port| FramesOf {
            media: inputs[port].as_media().unwrap(),
            request: FrameRequest::new(PixelFormat::Gray8),
        });
        let read = Together {
            lead,
            beside: &[beside],
            keeps_sound: true,
        };
        let drawn = ctx.map_together(&read, |frame, _| {
            if self.mapped.fetch_add(1, Ordering::SeqCst) == 0 {
                if let Some(tx) = self.entered.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.release.lock().unwrap().take() {
                    let _ = rx.recv();
                }
            }
            Ok(frame)
        });
        if let Some(tx) = self.exited.lock().unwrap().take() {
            let _ = tx.send(drawn.as_ref().map(|_| ()).map_err(|err| err.clone()));
        }
        let drawn = drawn?;
        Ok(Values::from([("media".to_owned(), Value::Media(drawn))]))
    }
}

#[test]
fn cancelling_a_node_with_several_inputs_stops_at_once_and_leaves_nothing() {
    let mapped = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (exited_tx, exited_rx) = mpsc::channel();
    let executor = Arc::new(PausingTogether {
        mapped: mapped.clone(),
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(Some(release_rx)),
        exited: Mutex::new(Some(exited_tx)),
    });
    let root = TestRoot::with_services(|services| {
        let mut node_types = studio_app::nodes::node_types();
        let descriptor = NodeTypeDescriptor {
            id: NodeTypeId::new("pausing_together"),
            version: NodeVersion::Native(1),
            inputs: vec![
                PortDecl::new("lead", PortType::Frames),
                PortDecl::new("beside", PortType::Frames),
            ],
            outputs: vec![PortDecl::new("media", PortType::Frames)],
            params: BTreeMap::new(),
            added_params: BTreeSet::new(),
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            reads_set: false,
            cost: CostClass::Cheap,
            capability: None,
        };
        (node_types.register(descriptor, executor.clone())).unwrap();
        services.node_types = Arc::new(node_types);
    });

    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let times: Vec<_> = (0..12).map(|n| at(n, 12)).collect();
    let sound = vec![0.25_f32; RATE as usize];
    let lead = video(dir, "lead.mkv", 100, &times, at(1, 1), &sound);
    let beside = video(dir, "beside.mkv", 50, &times, at(1, 1), &[]);

    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let node = film.add("pausing_together", []);
    for (file, port) in [(lead, "lead"), (beside, "beside")] {
        let asset = ParamValue::Asset(film.import(&file));
        let source = film.add("asset_source", [("asset", asset)]);
        film.connect((source, "media"), (node, port));
    }
    film.set_output(node);
    let before = film.assets().len();
    let run = film.start(None).unwrap();
    entered_rx.recv().unwrap();
    film.send(Command::CancelRun {
        project: film.project,
        run,
    });
    let _ = release_tx.send(());

    assert_eq!(film.finish().0, RunOutcome::Cancelled);
    assert_eq!(exited_rx.recv().unwrap(), Err(ExecError::Cancelled));
    assert_eq!(mapped.load(Ordering::SeqCst), 1);
    assert_eq!(film.assets().len(), before);
    let staging = root.bundles().join("Lighthouse.studio/blobs/.staging");
    assert_eq!(std::fs::read_dir(staging).unwrap().count(), 0);
}
