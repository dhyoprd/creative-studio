//! Ticket #211: Control Maps steer fal's stills and videos. A video is
//! steered by a copy of its map that has the clip's own Frames.

mod common;

use std::path::Path;

use common::TestRoot;
use common::fal::{
    CONTROLLED_ENDPOINT, PROMPT, RESTYLE_ENDPOINT, animation, fal, footage, picture, steered,
    upload_of_a_video, uploads,
};
use common::film::Film;
use common::jobs::{Workspace, decode};
use common::secrecy::{KEY, set};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Reply, Request};
use studio_core::{
    CameraForm, CameraLoss, CameraMove, ColorMeta, ColorRange, CompileWarning, ControlKind,
    DagNode, EditRate, Estimate, Frame, JobRequest, MediaKind, MediaReader, MediaSpec, MediaWriter,
    Millionths, MoveDirection, NodeId, ParamValue, PixelFormat, Provider, Rational, Resolution,
    ResolutionChoice, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::{Decoding, Reader, Writer};
use studio_ml::loopback::{Fault, Loopback};

/// Writes a map of Frames that start when `starts` says, in thousandths of a
/// second, and end at `end`. Each is brighter than the one before it.
fn write_map(file: &Path, starts: &[i64], end: i64) {
    let at = |millis| Rational::new(millis, 1000).unwrap();
    let color = ColorMeta {
        matrix: YuvMatrix::Bt709,
        range: ColorRange::Full,
    };
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: 64,
        height: 48,
        frame_rate: Rational::whole(10),
        format: PixelFormat::Rgb8,
        color,
    };
    let sink = Writer::new().create_timed(file, &encoding, at(end));
    let mut sink = sink.unwrap();
    for (index, start) in starts.iter().enumerate() {
        sink.write_frame(&Frame {
            pts: at(*start),
            width: 64,
            height: 48,
            format: PixelFormat::Rgb8,
            color,
            data: vec![grey(index); PixelFormat::Rgb8.frame_len(64, 48)],
        })
        .unwrap();
    }
    sink.finish().unwrap();
}

/// How bright the Frame at `index` of [`write_map`]'s maps is.
fn grey(index: usize) -> u8 {
    40 + 50 * index as u8
}

/// `frames` Frames of video, `rate` a second, from [`picture`] by `map`.
fn restyled(map: &Path, frames: i64, rate: u32) -> JobRequest {
    let mut request = animation(&picture(), PROMPT, 0);
    let clips_rate = EditRate::new(rate, 1).unwrap();
    if let JobRequest::ImageToVideo { duration, rate, .. } = &mut request {
        *duration = Rational::new(frames, clips_rate.num()).unwrap();
        *rate = clips_rate;
    }
    steered(request, ControlKind::Depth, map, 1.0)
}

/// Submits `request`, which nobody recorded an answer to.
async fn submit(provider: &dyn Provider, vendor: &Loopback, request: &JobRequest, map: &Path) {
    let workspace = Workspace::with_inputs(&[&picture(), map]);
    let endpoint = common::local::endpoint(provider, RESTYLE_ENDPOINT);
    let queue = format!("queue.fal.run/{RESTYLE_ENDPOINT}");
    vendor.script(&queue, [Fault::status(422, [])]);
    let refused = provider.submit(&endpoint, request, &workspace.workspace);
    assert!(refused.await.is_err());
}

/// The videos that were uploaded, in order.
fn copies(vendor: &Loopback) -> Vec<Vec<u8>> {
    let requests = vendor.requests().into_iter();
    let videos =
        requests.filter(|r| r.method == "PUT" && r.header("content-type") == Some("video/webm"));
    videos.map(|upload| upload.body).collect()
}

/// A server that takes [`picture`] and any number of videos.
fn vendor() -> Loopback {
    let picture = std::fs::read(picture()).unwrap();
    Loopback::replay([uploads(&[picture]).0, upload_of_a_video().0])
}

/// The map's Frames come at odd times and stop early. The copy has one for
/// each of the clip's, with what the map shows then, and holds the last.
#[tokio::test]
async fn a_copy_of_a_map_has_the_frames_of_its_clip() {
    let dir = tempfile::tempdir().unwrap();
    let map = dir.path().join("map.mkv");
    write_map(&map, &[0, 100, 350], 500);
    let vendor = vendor();
    let provider = fal(vendor.port());

    submit(&*provider, &vendor, &restyled(&map, 17, 25), &map).await;

    let copy = dir.path().join("copy.webm");
    std::fs::write(&copy, copies(&vendor).remove(0)).unwrap();
    let spec = Reader::new(Decoding::Software).probe(&copy).unwrap();
    let MediaSpec::Video(spec) = spec else {
        panic!("expected a video, got {spec:?}");
    };
    assert_eq!(spec.frame_rate, Rational::whole(25));
    let (_, frames) = decode(&copy, PixelFormat::Rgb8);
    assert_eq!(frames.len(), 17);
    for (index, frame) in frames.iter().enumerate() {
        // A Frame starts every 40 thousandths.
        let shown = match index * 40 {
            0..100 => 0,
            100..350 => 1,
            _ => 2,
        };
        let middle = frame.data[(24 * 64 + 32) * 3];
        let off = middle.abs_diff(grey(shown));
        assert!(off <= 4, "Frame {index} is {middle}, not {}", grey(shown));
    }
}

/// One map, for clips of two lengths and of two rates: each has a copy of its
/// own, and a clip like another one's uses that one's.
#[tokio::test]
async fn a_map_is_copied_once_for_each_kind_of_clip() {
    let vendor = vendor();
    let provider = fal(vendor.port());
    let map = footage();

    for (frames, rate, uploaded) in [(17, 24, 1), (17, 24, 1), (25, 24, 2), (25, 25, 3)] {
        submit(&*provider, &vendor, &restyled(&map, frames, rate), &map).await;

        assert_eq!(copies(&vendor).len(), uploaded, "{frames} at {rate}");
    }
}

/// A Node that gives what `file` holds, imported.
fn source(film: &mut Film<'_>, file: &Path) -> NodeId {
    let asset = film.import(file);
    film.add("asset_source", [("asset", ParamValue::Asset(asset))])
}

/// The depth of what `file` holds, as fal or this machine works it out.
fn depth_of(film: &mut Film<'_>, file: &Path) -> NodeId {
    let source = source(film, file);
    let depth = film.add("depth_map", []);
    film.connect((source, "media"), (depth, "media"));
    depth
}

/// The Nodes as they compile.
fn compiled(film: &mut Film<'_>) -> impl Fn(NodeId) -> DagNode + use<> {
    let (project, shot) = (film.project, film.shot);
    let Reply::Compiled { dag, .. } = film.send(Command::Compile {
        project,
        owner: shot.into(),
    }) else {
        panic!("expected a DAG");
    };
    move |id| dag.nodes.iter().find(|node| node.id == id).unwrap().clone()
}

fn runs_on(node: &DagNode) -> &str {
    &node.endpoint.as_ref().unwrap().id.0
}

/// Another look for footage, with a fal key and nothing else: a still by the
/// depth of one of its pictures, and a video from that still by its own depth.
#[test]
fn footage_is_restyled_by_its_depth() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let studio: &mut dyn Studio = &mut studio;
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let film = &mut Film::new(studio, root.bundles(), 24, (1280, 720));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("footage.mkv");
    write_map(&file, &[0, 1000, 2000, 3000], 5000);

    let text = ParamValue::Text(PROMPT.to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let of_the_still = depth_of(film, &picture());
    let of_the_footage = depth_of(film, &file);
    let still = film.add("text_to_image", []);
    let four = ParamValue::Rational(Rational::whole(4));
    let at_720 = ResolutionChoice::Named(Resolution::new(720).unwrap());
    let at_720 = ParamValue::Resolution(at_720);
    let video = film.add(
        "image_to_video",
        [("duration", four), ("resolution", at_720)],
    );
    let camera = film.add("set_source", []);
    film.connect((prompt, "text"), (still, "prompt"));
    film.connect((of_the_still, "depth"), (still, "depth"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.connect((of_the_footage, "depth"), (video, "depth"));
    film.set_output(video);

    let node = compiled(film);

    let mapped_by = node(of_the_still);
    assert_eq!(runs_on(&mapped_by), "local/depth-anything-v2-small");
    let made = node(still);
    assert_eq!(runs_on(&made), CONTROLLED_ENDPOINT);
    let strength = |of: f64| ParamValue::Number(Millionths::new(of).unwrap());
    let param = ControlKind::Depth.strength_param();
    assert_eq!(made.params[param], strength(0.75), "what fal recommends");
    // 1280 by 720 pixels at $0.0065 a million.
    let cost = Estimate::exactly("0.0059904".parse().unwrap());
    assert_eq!(made.cost, Some(cost));

    let made = node(video);
    assert_eq!(runs_on(&made), RESTYLE_ENDPOINT);
    assert_eq!(made.params[param], strength(1.0));
    let length = Rational::new(97, 24).unwrap();
    assert_eq!(made.params["duration"], ParamValue::Rational(length));
    // 97 Frames of 1280 by 720 pixels at $0.001205 a million.
    let cost = Estimate::exactly("0.107721216".parse().unwrap());
    assert_eq!(made.cost, Some(cost));

    // It takes a camera's Moves by name, and one of them.
    film.connect((camera, "camera"), (video, "camera"));
    let go = |direction, amount| CameraMove {
        direction,
        amount: Millionths::new(amount).unwrap(),
        start: Rational::ZERO,
        end: Rational::whole(2),
    };
    let (project, shot) = (film.project, film.shot);
    film.send(Command::ApplyCameraMoves {
        project,
        shot,
        moves: vec![
            go(MoveDirection::PanLeft, 20.0),
            go(MoveDirection::DollyIn, 1.0),
        ],
    });
    let made = compiled(film)(video);
    assert_eq!(runs_on(&made), RESTYLE_ENDPOINT);
    assert!(matches!(
        made.camera,
        Some(CameraForm::Moves { several: false, .. })
    ));
    let lost: Vec<_> = made
        .warnings
        .iter()
        .filter_map(|warning| match warning {
            CompileWarning::CameraLoss { loss } => Some(*loss),
            _ => None,
        })
        .collect();
    let direction = MoveDirection::PanLeft;
    let expected = [
        CameraLoss::UnnamedMove { direction },
        CameraLoss::AmountsAndTiming,
    ];
    assert_eq!(lost, expected);
}

/// What the catalog says of them, as a client reads it.
#[test]
fn the_catalog_says_what_control_maps_each_takes() {
    let vendor = Loopback::replay([]);
    let provider = fal(vendor.port());
    let all = ControlKind::ALL.to_vec();

    for (id, media) in [
        (CONTROLLED_ENDPOINT, MediaKind::Image),
        (RESTYLE_ENDPOINT, MediaKind::Video),
    ] {
        let takes = common::local::endpoint(&*provider, id).limits.controls;
        let (of_this, of_the_other) = match media {
            MediaKind::Image => (takes.images, takes.videos),
            _ => (takes.videos, takes.images),
        };
        assert_eq!((of_this, of_the_other), (all.clone(), Vec::new()));
        assert_eq!((takes.most, takes.needed), (1, true));
        assert!(takes.strength.is_some());
    }
}
