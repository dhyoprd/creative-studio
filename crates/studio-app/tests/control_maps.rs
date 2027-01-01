//! Ticket #206 and #207: Control Maps steer a still or a video, whether a
//! Node made them or they were imported, in process and over JSON-RPC.

mod common;

use std::path::{Path, PathBuf};

use common::film::Film;
use common::headless::Headless;
use common::jobs::decode;
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_core::api::{Command, Reply, Request, RunOutcome};
use studio_core::{
    BlobHash, ColorMeta, ColorRange, CompileError, ControlKind, DagNode, Error, FailureKind, Frame,
    LimitUnmet, MediaKind, MediaSpec, MediaWriter, Millionths, NodeId, ParamValue, PixelFormat,
    PortRef, Rational, Reach, RejectionReason, RequestPart, RoutingPolicy, RunAcceptance, RunNeed,
    Share, Strength, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::Writer;
use studio_ml::loopback::Loopback;
use studio_ml::test_provider::{
    CONTROL_MAPS_ENDPOINT, CONTROL_STRENGTH, InputStamp, LAYOUT_ENDPOINT, TEXT_TO_IMAGE_ENDPOINT,
    only_on, read_input_stamp, refuse_marker,
};
use studio_ml::weights::fixtures;

const DEPTH: ControlKind = ControlKind::Depth;
const POSE: ControlKind = ControlKind::Pose;
const EDGES: ControlKind = ControlKind::Edges;

/// `check` on an engine whose test Provider passes for a cloud one, with a
/// depth Model to download.
fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let host = Loopback::replay([fixtures::host()]);
    let root = TestRoot::with_config(|config| {
        config.providers.loopback_port = Some(host.port());
        config.providers.test_provider.steered = true;
        config.providers.test_provider.cloud = true;
    });
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let host = Loopback::replay([fixtures::host()]);
    let port = host.port().to_string();
    let flags = [
        "--test-provider-steered",
        "--test-provider-cloud",
        "--test-loopback-port",
        &port,
        "--allow-model-downloads",
    ];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

fn lighthouse() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png")
}

fn quadrants() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures/quadrants.png")
}

/// A Node that gives what `file` holds, imported.
fn source(film: &mut Film, file: &Path) -> NodeId {
    let asset = film.import(file);
    film.add("asset_source", [("asset", ParamValue::Asset(asset))])
}

/// A still from `prompt`, the only output of its Shot.
fn still(film: &mut Film, prompt: &str) -> NodeId {
    let text = ParamValue::Text(prompt.to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let still = film.add("text_to_image", []);
    film.connect((prompt, "text"), (still, "prompt"));
    film.set_output(still);
    still
}

fn set_strength(film: &mut Film, node: NodeId, kind: ControlKind, strength: Option<f64>) {
    let (project, shot) = (film.project, film.shot);
    let share = |share| Strength::Share(Share::new(share).unwrap());
    film.send(Command::SetParam {
        project,
        owner: shot.into(),
        node,
        name: kind.strength_param().to_owned(),
        value: strength.map(|strength| ParamValue::Strength(share(strength))),
    });
}

fn compiled(film: &mut Film, node: NodeId) -> Result<DagNode, Vec<CompileError>> {
    let (project, shot) = (film.project, film.shot);
    let compile = Request::new(Command::Compile {
        project,
        owner: shot.into(),
    });
    match film.studio.request(compile) {
        Ok(Reply::Compiled { dag, .. }) => {
            Ok(dag.nodes.into_iter().find(|n| n.id == node).unwrap())
        }
        Err(Error::GraphInvalid { errors, .. }) => Err(errors),
        other => panic!("expected a DAG or its problems, got {other:?}"),
    }
}

/// Runs the Shot, agreeing to whatever it asks, which is returned.
fn run(film: &mut Film) -> Vec<RunNeed> {
    let needs = match film.start(None) {
        Ok(_) => Vec::new(),
        Err(Error::AcceptanceRequired { needs, .. }) => {
            let items = needs.clone();
            film.start(Some(RunAcceptance {
                items,
                ..RunAcceptance::default()
            }))
            .unwrap();
            needs
        }
        Err(other) => panic!("the Run was refused: {other}"),
    };
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    needs
}

fn blobs(bundles: &Path) -> Vec<(BlobHash, PathBuf)> {
    let files = files_under(&bundles.join("Lighthouse.studio/blobs")).into_iter();
    let hashed = files.map(|file| (BlobHash::of(&std::fs::read(&file).unwrap()), file));
    hashed.collect()
}

/// The maps that the newest `made` says it followed, one for each of `maps`,
/// beside `first_image`: what each file says of itself, and its Frames.
fn followed(
    film: &mut Film,
    bundles: &Path,
    made: MediaKind,
    first_image: Option<BlobHash>,
    maps: &[(ControlKind, Option<Millionths>)],
) -> Vec<(MediaSpec, Vec<Frame>)> {
    let media = film.media();
    let newest = media.iter().rfind(|(kind, _)| *kind == made).unwrap().1;
    let blobs = blobs(bundles);
    let read = |file: &Path| decode(file, PixelFormat::Rgb8);
    let (_, file) = blobs.iter().find(|(blob, _)| *blob == newest).unwrap();
    let stamps: Vec<_> = read(file).1.iter().map(read_input_stamp).collect();
    let stamp = stamps[0].expect("it was given images");
    assert!(stamps.iter().all(|each| *each == Some(stamp)));
    // One map at a time, it is tried with every file there is.
    let mut tried: Vec<Vec<usize>> = vec![vec![]];
    for _ in maps {
        let longer = |tried: &Vec<usize>| {
            let each = (0..blobs.len()).map(|next| [&tried[..], &[next]].concat());
            each.collect::<Vec<_>>()
        };
        tried = tried.iter().flat_map(longer).collect();
    }
    let given = |files: &&Vec<usize>| {
        let maps = maps.iter().zip(*files);
        let maps: Vec<_> = maps
            .map(|(&(kind, strength), &at)| (kind, strength, blobs[at].0))
            .collect();
        InputStamp::given(first_image.as_ref(), &[], &maps) == stamp
    };
    let files = tried.iter().find(given).expect("it followed these maps");
    files.iter().map(|&at| read(&blobs[at].1)).collect()
}

/// As [`followed`], for a still and the only Frame of each map.
fn laid_out(
    film: &mut Film,
    bundles: &Path,
    maps: &[(ControlKind, Option<Millionths>)],
) -> Vec<Frame> {
    let maps = followed(film, bundles, MediaKind::Image, None, maps).into_iter();
    maps.map(|(_, mut frames)| frames.remove(0)).collect()
}

fn number(value: f64) -> Millionths {
    Millionths::new(value).unwrap()
}

/// The depth of a photo lays out a new still: scaled to its size with nothing
/// cropped, and as strong as asked.
fn a_photos_depth_steers_a_still(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let photo = source(film, &lighthouse());
    let depth = film.add("depth_map", []);
    film.pin(depth, fixtures::DEPTH);
    film.connect((photo, "media"), (depth, "media"));
    let still = still(film, "A quay");
    let plain = compiled(film, still).unwrap();
    assert!(!plain.params.contains_key(DEPTH.strength_param()));
    film.connect((depth, "depth"), (still, DEPTH.input()));

    let auto = compiled(film, still).unwrap();
    assert_eq!(auto.endpoint.as_ref().unwrap().id.0, CONTROL_MAPS_ENDPOINT);
    let strength = |node: &DagNode| node.params.get(DEPTH.strength_param()).cloned();
    assert_eq!(strength(&auto), Some(ParamValue::Number(CONTROL_STRENGTH)));
    assert!(auto.takes_user_media, "what a photo's depth is");
    let refused = auto
        .rejected
        .iter()
        .find(|r| r.endpoint.0 == TEXT_TO_IMAGE_ENDPOINT);
    let unmet = LimitUnmet::Control {
        kind: DEPTH,
        media: MediaKind::Image,
    };
    assert_eq!(
        refused.unwrap().reason,
        RejectionReason::LimitUnmet { unmet }
    );

    set_strength(film, still, DEPTH, Some(0.25));
    let weaker = compiled(film, still).unwrap();
    // Of the 0 to 2 it offers.
    assert_eq!(strength(&weaker), Some(ParamValue::Number(number(0.5))));
    assert!(plain.key != auto.key && auto.key != weaker.key);

    let needs = run(film);
    let consents = needs
        .iter()
        .filter(|need| matches!(need, RunNeed::MediaConsent { .. }));
    assert_eq!(consents.count(), 1, "{needs:?}");
    let [map] = &laid_out(film, bundles, &[(DEPTH, Some(number(0.5)))])[..] else {
        panic!("expected one map");
    };
    assert_eq!((map.width, map.height), (128, 96));
    // The photo is wider: 128 by 72, in the middle.
    let lines: Vec<bool> = map
        .data
        .chunks_exact(128 * 3)
        .map(|line| line.iter().all(|&grey| grey == 0))
        .collect();
    assert!(lines[..12].iter().chain(&lines[84..]).all(|black| *black));
    assert!(lines[12..84].iter().filter(|black| !**black).count() > 60);

    let jobs = film.jobs().len();
    assert_eq!(run(film), []);
    assert_eq!(film.jobs().len(), jobs, "nothing changed");
}

#[test]
fn a_photos_depth_steers_a_still_in_process() {
    in_process(a_photos_depth_steers_a_still);
}

#[test]
fn a_photos_depth_steers_a_still_over_json_rpc() {
    over_json_rpc(a_photos_depth_steers_a_still);
}

/// The input says what a map is, so one that was made elsewhere will do. What
/// an Endpoint doesn't take rules it out, pinned or not.
fn an_imported_pose_steers_a_still(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let map = source(film, &quadrants());
    let still = still(film, "A dancer");
    film.connect((map, "media"), (still, POSE.input()));
    run(film);
    let auto = Some(CONTROL_STRENGTH);
    let [pose] = &laid_out(film, bundles, &[(POSE, auto)])[..] else {
        panic!("expected one map");
    };
    assert_eq!((pose.width, pose.height), (128, 96), "twice as large");

    let unmet = |film: &mut Film| {
        let errors = compiled(film, still).unwrap_err();
        let [CompileError::LimitUnmet { unmet, .. }] = &errors[..] else {
            panic!("expected one limit, got {errors:?}");
        };
        unmet.clone()
    };
    film.pin(still, LAYOUT_ENDPOINT);
    let media = MediaKind::Image;
    assert_eq!(unmet(film), LimitUnmet::Control { kind: POSE, media });
    film.connect((map, "media"), (still, EDGES.input()));
    film.pin(still, CONTROL_MAPS_ENDPOINT);
    assert!(compiled(film, still).is_ok(), "it takes two");
    film.connect((map, "media"), (still, DEPTH.input()));
    assert_eq!(unmet(film), LimitUnmet::Controls { asked: 3, most: 2 });
}

#[test]
fn an_imported_pose_steers_a_still_in_process() {
    in_process(an_imported_pose_steers_a_still);
}

#[test]
fn an_imported_pose_steers_a_still_over_json_rpc() {
    over_json_rpc(an_imported_pose_steers_a_still);
}

/// One that is brighter than any screen is a picture like the others.
fn a_bright_picture_steers_a_still(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let map = source(film, &quadrants().with_file_name("bright.exr"));
    let still = still(film, "A dancer");
    film.connect((map, "media"), (still, POSE.input()));

    run(film);

    let [pose] = &laid_out(film, bundles, &[(POSE, Some(CONTROL_STRENGTH))])[..] else {
        panic!("expected one map");
    };
    assert_eq!((pose.width, pose.height), (128, 96));
}

#[test]
fn a_bright_picture_steers_a_still_in_process() {
    in_process(a_bright_picture_steers_a_still);
}

#[test]
fn a_bright_picture_steers_a_still_over_json_rpc() {
    over_json_rpc(a_bright_picture_steers_a_still);
}

/// Another Endpoint gets the map too, or the Job goes nowhere. A strength that
/// it can't set rules it out.
fn a_fallback_keeps_the_map(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let away = only_on(
        CONTROL_MAPS_ENDPOINT,
        &refuse_marker(FailureKind::Unavailable),
    );
    let map = source(film, &quadrants());
    let still = still(film, &format!("A quay {away}"));
    film.connect((map, "media"), (still, EDGES.input()));
    let agree = |film: &mut Film| {
        let items = [CONTROL_MAPS_ENDPOINT, LAYOUT_ENDPOINT].map(|id| RunNeed::MediaConsent {
            endpoint: studio_core::EndpointId(id.to_owned()),
            terms: None,
        });
        let agreed = RunAcceptance {
            items: items.into(),
            ..RunAcceptance::default()
        };
        film.start(Some(agreed)).unwrap();
        film.finish().0
    };

    set_strength(film, still, EDGES, Some(0.5));
    let RunOutcome::Failed { reason, .. } = agree(film) else {
        panic!("it went to one that has no strength");
    };
    assert!(reason.contains("it has no strength to set"), "{reason}");

    set_strength(film, still, EDGES, None);
    assert_eq!(agree(film), RunOutcome::Succeeded);
    let ran = film.jobs().into_iter().find_map(|job| job.fallback);
    let ran = ran.expect("the Job fell back");
    assert_eq!(ran.ran_on.0, LAYOUT_ENDPOINT);
    let [changed] = &ran.changed[..] else {
        panic!("expected one change, got {:?}", ran.changed);
    };
    assert_eq!(changed.param, EDGES.strength_param());
    assert_eq!(changed.asked, None);
    assert_eq!(laid_out(film, bundles, &[(EDGES, None)]).len(), 1);
}

#[test]
fn a_fallback_keeps_the_map_in_process() {
    in_process(a_fallback_keeps_the_map);
}

#[test]
fn a_fallback_keeps_the_map_over_json_rpc() {
    over_json_rpc(a_fallback_keeps_the_map);
}

/// Writes footage of `millis` at a variable rate, and returns when each of its
/// Frames starts.
fn shoot(file: &Path, millis: i64) -> Vec<Rational> {
    let at = |millis| Rational::new(millis, 1000).unwrap();
    let color = ColorMeta {
        matrix: YuvMatrix::Bt709,
        range: ColorRange::Full,
    };
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width: 96,
        height: 54,
        frame_rate: Rational::whole(8),
        format: PixelFormat::Rgb8,
        color,
    };
    let mut sink = Writer::new()
        .create_timed(file, &encoding, at(millis))
        .unwrap();
    let starts = [0, 33, 233, 250, 700, 950, 1200, 1700].into_iter();
    let starts = starts.filter(|start| *start < millis).map(at);
    for (index, pts) in starts.clone().enumerate() {
        let column = |x: usize| [(x * 2) as u8, 255 - (x * 2) as u8, 30 * index as u8];
        sink.write_frame(&Frame {
            pts,
            width: 96,
            height: 54,
            format: PixelFormat::Rgb8,
            color,
            data: (0..96 * 54).flat_map(|at| column(at % 96)).collect(),
        })
        .unwrap();
    }
    sink.finish().unwrap();
    starts.collect()
}

/// A one-second video from an imported still, the only output of its Shot.
fn moving(film: &mut Film) -> NodeId {
    let text = ParamValue::Text("A quay".to_owned());
    let prompt = film.add("prompt", [("text", text)]);
    let first = source(film, &quadrants());
    let second = ParamValue::Rational(Rational::whole(1));
    let video = film.add("image_to_video", [("duration", second)]);
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((first, "media"), (video, "first_image"));
    film.set_output(video);
    video
}

/// The depth of footage steers a video from another first image: cut to the
/// clip, scaled to its size with nothing cropped, and in time.
fn the_depth_of_footage_steers_a_video(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("footage.mkv");
    let starts = shoot(&file, 2000);
    let footage = source(film, &file);
    let depth = film.add("depth_map", []);
    film.pin(depth, fixtures::DEPTH);
    film.connect((footage, "media"), (depth, "media"));
    let video = moving(film);
    film.connect((depth, "depth"), (video, DEPTH.input()));
    set_strength(film, video, DEPTH, Some(0.75));

    let steered = compiled(film, video).unwrap();
    assert_eq!(
        steered.endpoint.as_ref().unwrap().id.0,
        CONTROL_MAPS_ENDPOINT
    );
    assert_eq!(
        steered.params[DEPTH.strength_param()],
        ParamValue::Number(number(1.5))
    );
    let layout = |r: &&studio_core::Rejection| r.endpoint.0 == LAYOUT_ENDPOINT;
    let refused = steered.rejected.iter().find(layout).unwrap();
    let unmet = LimitUnmet::Together {
        parts: [RequestPart::FirstImage, RequestPart::ControlMaps],
    };
    assert_eq!(refused.reason, RejectionReason::LimitUnmet { unmet });

    run(film);
    let first = BlobHash::of(&std::fs::read(quadrants()).unwrap());
    let map = (DEPTH, Some(number(1.5)));
    let mut maps = followed(film, bundles, MediaKind::Video, Some(first), &[map]);
    let (MediaSpec::Video(spec), frames) = maps.remove(0) else {
        panic!("expected a video");
    };
    assert_eq!((spec.width, spec.height), (128, 96));
    assert_eq!(spec.duration, Rational::whole(1));
    let kept = starts.iter().filter(|start| **start < Rational::whole(1));
    let kept: Vec<_> = kept.copied().collect();
    assert_eq!(frames.iter().map(|f| f.pts).collect::<Vec<_>>(), kept);
    for frame in &frames {
        // The footage is wider: 128 by 72, in the middle.
        let is_black = |lines: std::ops::Range<usize>| {
            let line = 128 * 3;
            let lines = &frame.data[lines.start * line..lines.end * line];
            lines.iter().all(|&grey| grey == 0)
        };
        assert!(is_black(0..12) && !is_black(12..84) && is_black(84..96));
    }
}

#[test]
fn the_depth_of_footage_steers_a_video_in_process() {
    in_process(the_depth_of_footage_steers_a_video);
}

#[test]
fn the_depth_of_footage_steers_a_video_over_json_rpc() {
    over_json_rpc(the_depth_of_footage_steers_a_video);
}

/// A map that ends before the clip does is a mistake, told at compile if its
/// length is known by then, and before the Job is submitted if not.
fn a_map_may_not_end_before_its_clip(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (128, 96));
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("footage.mkv");
    shoot(&file, 500);
    let footage = source(film, &file);
    let video = moving(film);
    film.connect((footage, "media"), (video, POSE.input()));

    let errors = compiled(film, video).unwrap_err();
    let half = Rational::new(1, 2).unwrap();
    let short = CompileError::ControlTooShort {
        node: video,
        kind: POSE,
        given: half,
        asked: Rational::whole(1),
    };
    assert_eq!(errors, [short]);
    let said = errors[0].to_string();
    assert!(said.contains("0.5 s") && said.contains("1 s"), "{said}");

    // A Node that may change what it is given hides how long that is.
    let (project, shot) = (film.project, film.shot);
    let port = |node, port: &str| PortRef {
        node,
        port: port.to_owned(),
    };
    film.send(Command::Disconnect {
        project,
        owner: shot.into(),
        from: port(footage, "media"),
        to: port(video, POSE.input()),
    });
    let tint = film.add("test_tint", []);
    film.connect((footage, "media"), (tint, "frames"));
    film.connect((tint, "video"), (video, POSE.input()));
    compiled(film, video).unwrap();
    let agreed = RunAcceptance {
        items: vec![RunNeed::MediaConsent {
            endpoint: studio_core::EndpointId(CONTROL_MAPS_ENDPOINT.to_owned()),
            terms: None,
        }],
        ..RunAcceptance::default()
    };
    film.start(Some(agreed.clone())).unwrap();
    let RunOutcome::Failed { reason, .. } = film.finish().0 else {
        panic!("it followed half a map");
    };
    let why = "the pose map is 0.5 s, and the video it is to steer is 1 s";
    assert!(reason.contains(why), "{reason}");
    assert_eq!(film.jobs(), [], "nothing was submitted");

    film.send(Command::SetParam {
        project,
        owner: shot.into(),
        node: video,
        name: "duration".to_owned(),
        value: Some(ParamValue::Rational(half)),
    });
    film.start(Some(agreed)).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let first = BlobHash::of(&std::fs::read(quadrants()).unwrap());
    let map = (POSE, Some(CONTROL_STRENGTH));
    let maps = followed(film, bundles, MediaKind::Video, Some(first), &[map]);
    assert_eq!(maps[0].0.size(), Some((128, 96)));
    assert_eq!(maps[0].1.len(), 4);
}

#[test]
fn a_map_may_not_end_before_its_clip_in_process() {
    in_process(a_map_may_not_end_before_its_clip);
}

#[test]
fn a_map_may_not_end_before_its_clip_over_json_rpc() {
    over_json_rpc(a_map_may_not_end_before_its_clip);
}

/// The one image Model that runs here takes no Control Maps, and says so.
#[test]
fn offline_a_map_steers_nothing_and_compile_says_why() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_z_image = true;
        config.providers.test_provider.steered = true;
        config.providers.test_provider.cloud = true;
    });
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let map = source(film, &quadrants());
    let still = still(film, "A quay");
    film.connect((map, "media"), (still, DEPTH.input()));
    let policy = RoutingPolicy {
        reach: Reach::Offline,
        ..RoutingPolicy::default()
    };
    let project = film.project;
    film.send(Command::SetRoutingPolicy { project, policy });

    let errors = compiled(film, still).unwrap_err();

    let [CompileError::NoEligibleEndpoint { rejected, .. }] = &errors[..] else {
        panic!("expected NoEligibleEndpoint, got {errors:?}");
    };
    let local = rejected.iter().find(|r| r.endpoint.0 == fixtures::Z_IMAGE);
    let unmet = LimitUnmet::Control {
        kind: DEPTH,
        media: MediaKind::Image,
    };
    assert_eq!(local.unwrap().reason, RejectionReason::LimitUnmet { unmet });
    let theirs = rejected
        .iter()
        .find(|r| r.endpoint.0 == CONTROL_MAPS_ENDPOINT);
    assert!(matches!(
        theirs.unwrap().reason,
        RejectionReason::OutOfReach { .. }
    ));
}
