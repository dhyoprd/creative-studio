//! Tickets #190 and #191: a Shot's camera steers its video Nodes, through the
//! Command/Event API in process and over JSON-RPC. The test Provider stamps
//! the camera it follows into every Frame.

mod common;

use std::path::Path;
use std::time::Duration;

use common::film::Film;
use common::headless::Headless;
use common::jobs::decode;
use common::shot::{outcomes, submitted};
use common::studio::{InProcess, Studio};
use common::{TestRoot, blob};
use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    CameraMove, CameraPath, CompileError, Error, MediaKind, Millionths, MoveDirection, NodeId,
    ParamValue, PixelFormat, PortType, Rational,
};
use studio_ml::test_provider::{
    CAMERA_PATH_ENDPOINT, CameraStamp, InputStamp, read_camera_stamp, read_input_stamp,
};

fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.steered = true;
        config.providers.test_provider.latency = Duration::from_millis(200);
    });
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = [
        "--test-provider-steered",
        "--test-provider-latency-ms",
        "200",
    ];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

/// Its camera goes `metres` ahead over the first half second.
fn dolly(metres: f64) -> Vec<CameraMove> {
    vec![CameraMove {
        direction: MoveDirection::DollyIn,
        amount: Millionths::new(metres).unwrap(),
        start: Rational::ZERO,
        end: Rational::new(1, 2).unwrap(),
    }]
}

fn direct(film: &mut Film, moves: Vec<CameraMove>) {
    let (project, shot) = (film.project, film.shot);
    film.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves,
    });
}

/// A one-second video of a still, both made from one prompt, with the Shot's
/// Set wired into the video: the still, the Set source and the video.
fn still_then_video(film: &mut Film) -> [NodeId; 3] {
    let text = ParamValue::Text("A lighthouse at dusk".to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let still = film.add("text_to_image", []);
    let second = ParamValue::Rational(Rational::whole(1));
    let video = film.add("image_to_video", [("duration", second)]);
    let set = film.add("set_source", []);
    film.connect((prompt, "text"), (still, "prompt"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.connect((set, "camera"), (video, "camera"));
    film.set_output(still);
    film.set_output(video);
    [still, set, video]
}

/// Every event up to the end of the Run, which must succeed.
fn finished(film: &mut Film) -> Vec<Event> {
    let mut events = Vec::new();
    while !matches!(events.last(), Some(Event::RunFinished { .. })) {
        events.push(film.studio.next_event());
    }
    let Some(Event::RunFinished { outcome, .. }) = events.last() else {
        unreachable!("it was waited for");
    };
    assert!(matches!(outcome, RunOutcome::Succeeded), "{outcome:?}");
    events
}

/// Whether each Frame of the newest video shows the project's only still as
/// `path` sees it.
fn follows(film: &mut Film, bundles: &Path, path: &CameraPath) -> bool {
    let media = film.media();
    let newest = |kind| media.iter().rfind(|(k, _)| *k == kind).unwrap().1;
    let (still, video) = (newest(MediaKind::Image), newest(MediaKind::Video));
    let file = blob(&bundles.join("Lighthouse.studio"), &video.to_hex());
    let (_, frames) = decode(&file, PixelFormat::Nv12);
    assert_eq!(frames.len(), 24);
    frames.iter().zip(0..).all(|(frame, index)| {
        // A container may round the time it keeps.
        let camera = CameraStamp::of(&path.at(Rational::new(index, 24).unwrap()));
        assert_eq!(read_input_stamp(frame), Some(InputStamp::of(&still)));
        read_camera_stamp(frame) == Some(camera)
    })
}

/// The Endpoint gets the very path the Shot has when the Run starts. Another
/// path makes another video, of the same still.
fn a_path_reaches_the_endpoint(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, 24, (128, 96));
    let [still, set, video] = still_then_video(&mut film);
    film.pin(video, CAMERA_PATH_ENDPOINT);
    direct(&mut film, dolly(3.0));
    let path = CameraPath::default().with_moves(&dolly(3.0)).unwrap();

    film.start(None).unwrap();
    // The Run has begun, so this is for the next one.
    direct(&mut film, dolly(1.0));
    let first = finished(&mut film);
    assert_eq!(submitted(&first), [still, video]);
    assert!(follows(&mut film, bundles, &path));

    let further = path.with_moves(&dolly(1.0)).unwrap();
    film.start(None).unwrap();
    let second = finished(&mut film);
    assert_eq!(submitted(&second), [video]);
    let outcomes = outcomes(&second);
    assert!(matches!(
        outcomes[&still],
        NodeOutcome::MemoryHit | NodeOutcome::DiskHit
    ));
    assert_eq!(outcomes[&set], NodeOutcome::Executed);
    assert!(follows(&mut film, bundles, &further));
    assert!(!follows(&mut film, bundles, &path));

    film.start(None).unwrap();
    assert_eq!(submitted(&finished(&mut film)), []);
}

#[test]
fn a_path_reaches_the_endpoint_in_process() {
    in_process(a_path_reaches_the_endpoint);
}

#[test]
fn a_path_reaches_the_endpoint_over_json_rpc() {
    over_json_rpc(a_path_reaches_the_endpoint);
}

/// A camera is no media, and a still takes none.
fn a_camera_has_its_place(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, 24, (128, 96));
    let [_, set, _] = still_then_video(&mut film);
    film.set_output(set);
    let (project, shot) = (film.project, film.shot);
    let compile = Request::new(Command::Compile { project, shot });
    let refused = film.studio.request(compile);
    let errors = vec![CompileError::OutputNodeNotMedia { node: set }];
    assert_eq!(refused, Err(Error::GraphInvalid { shot, errors }));

    let Reply::NodeTypes { node_types } = film.send(Command::ListNodeTypes) else {
        panic!("expected NodeTypes");
    };
    let taking: Vec<_> = node_types
        .iter()
        .filter(|t| t.inputs.iter().any(|i| i.ty == PortType::Camera))
        .map(|t| {
            (
                t.id.0.as_str(),
                t.inputs.iter().all(|i| i.optional == (i.name == "camera")),
            )
        })
        .collect();
    assert_eq!(taking, [("image_to_video", true), ("text_to_video", true)]);
}

#[test]
fn a_camera_has_its_place_in_process() {
    in_process(a_camera_has_its_place);
}

#[test]
fn a_camera_has_its_place_over_json_rpc() {
    over_json_rpc(a_camera_has_its_place);
}
