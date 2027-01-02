//! Ticket #376: Draw Skeleton draws a Pose Track as a DWPose skeleton on black,
//! fails when poses don't fit the media in time, steers a video with the test
//! Provider, and appears in the Node Graph.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::film::Film;
use common::jobs::decode;
use common::studio::InProcess;
use common::ui::UiHarness;
use common::{TestRoot, blob};
use studio_core::api::{Command, Reply, RunOutcome};
use studio_core::{
    ColorMeta, ColorRange, Confidence, ControlKind, CostClass, ExecCtx, ExecError, Executor, Frame,
    Keypoint, MediaSpec, MediaWriter, Millionths, NodeTypeDescriptor, NodeTypeId, NodeVersion,
    ParamValue, PixelFormat, Point, PortDecl, PortType, Pose, PoseTrack, PosesInFrame, Rational,
    Value, Values, VideoCodec, VideoEncoding, YuvMatrix,
};
use studio_media::Writer;
use studio_ml::test_provider::{CONTROL_STRENGTH, InputStamp, read_input_stamp};

/// A test-only source Node that outputs a fixed Pose Track.
struct FixedPoses(PoseTrack);

impl Executor for FixedPoses {
    fn execute(&self, _: &ExecCtx<'_>, _: &Values) -> Result<Values, ExecError> {
        Ok(Values::from([(
            "poses".to_owned(),
            Value::PoseTrack(self.0.clone()),
        )]))
    }
}

fn root_with_poses(track: PoseTrack) -> TestRoot {
    TestRoot::with_services(|services| {
        let mut node_types = studio_app::nodes::node_types();
        let descriptor = NodeTypeDescriptor {
            id: NodeTypeId::new("fixed_poses"),
            version: NodeVersion::Native(1),
            inputs: Vec::new(),
            outputs: vec![PortDecl::new("poses", PortType::PoseTrack)],
            params: BTreeMap::new(),
            added_params: BTreeSet::new(),
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            reads_set: false,
            cost: CostClass::Cheap,
            capability: None,
        };
        node_types
            .register(descriptor, Arc::new(FixedPoses(track.clone())))
            .unwrap();
        services.node_types = Arc::new(node_types);
    })
}

fn kp(x: f32, y: f32, confidence: f32) -> Keypoint {
    Keypoint {
        at: Point::new(x, y).unwrap(),
        confidence: Confidence::new(confidence).unwrap(),
    }
}

fn pose_with(edits: &[(usize, Keypoint)]) -> Pose {
    let mut all = [kp(0.0, 0.0, 0.0); Pose::KEYPOINTS];
    for &(index, point) in edits {
        all[index] = point;
    }
    Pose::new(all)
}

fn at(millis: i64) -> Rational {
    Rational::new(millis, 1000).unwrap()
}

fn still_file(dir: &Path, width: u32, height: u32) -> PathBuf {
    let file = dir.join("still.png");
    let frame = Frame {
        pts: Rational::ZERO,
        width,
        height,
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: vec![40; (width * height * 3) as usize],
    };
    Writer::new().write_still(&file, &frame).unwrap();
    file
}

fn video_file(dir: &Path, width: u32, height: u32, times: &[i64], end_ms: i64) -> PathBuf {
    let file = dir.join("clip.mkv");
    let encoding = VideoEncoding {
        codec: VideoCodec::Ffv1,
        width,
        height,
        frame_rate: Rational::whole(24),
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
    };
    let mut sink = Writer::new()
        .create_timed(&file, &encoding, at(end_ms))
        .unwrap();
    for &ms in times {
        sink.write_frame(&Frame {
            pts: at(ms),
            width,
            height,
            format: PixelFormat::Rgb8,
            color: encoding.color,
            data: vec![30; (width * height * 3) as usize],
        })
        .unwrap();
    }
    sink.finish().unwrap();
    file
}

fn pixel(frame: &Frame, x: u32, y: u32) -> [u8; 3] {
    let offset = (y as usize * frame.width as usize + x as usize) * 3;
    [
        frame.data[offset],
        frame.data[offset + 1],
        frame.data[offset + 2],
    ]
}

#[test]
fn still_produces_lossless_still_matching_dwpose_and_is_deterministic() {
    let person = pose_with(&[
        (5, kp(0.60, 0.30, 0.9)),
        (6, kp(0.40, 0.30, 0.9)),
        (23, kp(0.50, 0.15, 0.9)),
        (91, kp(0.20, 0.70, 0.9)),
        (92, kp(0.30, 0.70, 0.9)),
    ]);
    let track = PoseTrack::new(vec![PosesInFrame {
        pts: Rational::ZERO,
        people: vec![person],
    }])
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let still = still_file(dir.path(), 200, 200);

    let run_once = || {
        let root = root_with_poses(track.clone());
        let mut studio = InProcess::new(&root.engine);
        let film = &mut Film::new(&mut studio, root.bundles(), 24, (200, 200));
        let asset = ParamValue::Asset(film.import(&still));
        let source = film.add("asset_source", [("asset", asset)]);
        let poses = film.add("fixed_poses", []);
        let draw = film.add("draw_skeleton", []);
        film.connect((poses, "poses"), (draw, "poses"));
        film.connect((source, "media"), (draw, "media"));
        film.set_output(draw);
        film.start(None).unwrap();
        assert_eq!(film.finish().0, RunOutcome::Succeeded);
        let (_, hash) = film.assets().pop().unwrap();
        let file = blob(&root.bundles().join("Lighthouse.studio"), &hash.to_hex());
        let bytes = std::fs::read(&file).unwrap();
        let (spec, frames) = decode(&file, PixelFormat::Rgb8);
        (spec, frames, bytes)
    };

    let (spec, frames, bytes_one) = run_once();
    let (_, _, bytes_two) = run_once();
    assert_eq!(bytes_one, bytes_two, "two runs give the exact same bytes");
    let MediaSpec::Image(image) = spec else {
        panic!("expected still, got {spec:?}");
    };
    assert_eq!(
        (image.width, image.height, image.codec.as_str()),
        (200, 200, "png")
    );
    assert_eq!(pixel(&frames[0], 0, 0), [0, 0, 0]);
    assert_eq!(pixel(&frames[0], 90, 60), [153, 0, 0]);
    assert_eq!(pixel(&frames[0], 80, 60), [255, 170, 0]);
    assert_eq!(pixel(&frames[0], 40, 140), [0, 0, 255]);
    assert_eq!(pixel(&frames[0], 100, 30), [255, 255, 255]);
}

#[test]
fn video_matches_size_frames_and_times_with_empty_frame_black_and_part_toggles() {
    let p1 = pose_with(&[(23, kp(0.25, 0.50, 0.9))]);
    let p2 = pose_with(&[(23, kp(0.75, 0.50, 0.9))]);
    let track = PoseTrack::new(vec![
        PosesInFrame {
            pts: at(0),
            people: vec![p1, p2],
        },
        PosesInFrame {
            pts: at(100),
            people: vec![],
        },
        PosesInFrame {
            pts: at(650),
            people: vec![pose_with(&[(5, kp(0.50, 0.50, 0.8))])],
        },
    ])
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let clip = video_file(dir.path(), 120, 80, &[0, 100, 650], 1000);
    let root = root_with_poses(track);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (120, 80));
    let asset = ParamValue::Asset(film.import(&clip));
    let source = film.add("asset_source", [("asset", asset)]);
    let poses = film.add("fixed_poses", []);
    let draw = film.add("draw_skeleton", []);
    film.connect((poses, "poses"), (draw, "poses"));
    film.connect((source, "media"), (draw, "media"));
    film.set_output(draw);
    film.start(None).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);

    let (_, hash) = film.assets().pop().unwrap();
    let file = blob(&root.bundles().join("Lighthouse.studio"), &hash.to_hex());
    let (spec, frames) = decode(&file, PixelFormat::Rgb8);
    let MediaSpec::Video(video) = spec else {
        panic!("expected video, got {spec:?}");
    };
    assert_eq!(
        (video.width, video.height, video.frames, video.duration),
        (120, 80, 3, at(1000))
    );
    assert_eq!(video.codec, "ffv1");
    let times: Vec<_> = frames.iter().map(|f| f.pts).collect();
    assert_eq!(times, [at(0), at(100), at(650)]);
    // Frame 0: both people's face dots drawn.
    assert_eq!(pixel(&frames[0], 30, 40), [255, 255, 255]);
    assert_eq!(pixel(&frames[0], 90, 40), [255, 255, 255]);
    // Frame 1: nobody -> pure black.
    assert!(frames[1].data.iter().all(|&b| b == 0));
    // Frame 2: left shoulder joint drawn.
    assert_ne!(pixel(&frames[2], 60, 40), [0, 0, 0]);

    // Raising confidence above 0.85 drops frame 2's shoulder while keeping frame 0's faces.
    film.send(Command::SetParam {
        project: film.project,
        owner: film.shot.into(),
        node: draw,
        name: "confidence".to_owned(),
        value: Some(ParamValue::Number(Millionths::new(0.85).unwrap())),
    });
    film.start(None).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let (_, hash2) = film.assets().pop().unwrap();
    let file2 = blob(&root.bundles().join("Lighthouse.studio"), &hash2.to_hex());
    let (_, frames2) = decode(&file2, PixelFormat::Rgb8);
    assert_eq!(pixel(&frames2[0], 30, 40), [255, 255, 255]);
    assert!(frames2[2].data.iter().all(|&b| b == 0));

    // Leaving out face, body, and hands via Node params omits each part end to end.
    for (param, on) in [("face", false), ("body", false), ("hands", false)] {
        film.send(Command::SetParam {
            project: film.project,
            owner: film.shot.into(),
            node: draw,
            name: param.to_owned(),
            value: Some(ParamValue::Bool(on)),
        });
    }
    film.start(None).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let (_, hash3) = film.assets().pop().unwrap();
    let file3 = blob(&root.bundles().join("Lighthouse.studio"), &hash3.to_hex());
    let (_, frames3) = decode(&file3, PixelFormat::Rgb8);
    assert!(
        frames3.iter().all(|f| f.data.iter().all(|&b| b == 0)),
        "all parts toggled off draws black"
    );
}

#[test]
fn poses_that_do_not_fit_the_media_in_time_fail_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let clip = video_file(dir.path(), 64, 48, &[0, 500], 1000);

    // 1. Wrong frame count.
    let short = PoseTrack::new(vec![PosesInFrame {
        pts: at(0),
        people: vec![],
    }])
    .unwrap();
    let root = root_with_poses(short);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (64, 48));
    let asset = ParamValue::Asset(film.import(&clip));
    let source = film.add("asset_source", [("asset", asset)]);
    let poses = film.add("fixed_poses", []);
    let draw = film.add("draw_skeleton", []);
    film.connect((poses, "poses"), (draw, "poses"));
    film.connect((source, "media"), (draw, "media"));
    film.set_output(draw);
    film.start(None).unwrap();
    let RunOutcome::Failed { reason, .. } = film.finish().0 else {
        panic!("expected failure for wrong frame count");
    };
    assert!(
        reason.contains("1 Frames") && reason.contains("2"),
        "{reason}"
    );

    // 2. Same frame count, mismatched timestamp.
    let shifted = PoseTrack::new(vec![
        PosesInFrame {
            pts: at(0),
            people: vec![],
        },
        PosesInFrame {
            pts: at(800),
            people: vec![],
        },
    ])
    .unwrap();
    let root2 = root_with_poses(shifted);
    let mut studio2 = InProcess::new(&root2.engine);
    let film2 = &mut Film::new(&mut studio2, root2.bundles(), 24, (64, 48));
    let asset2 = ParamValue::Asset(film2.import(&clip));
    let source2 = film2.add("asset_source", [("asset", asset2)]);
    let poses2 = film2.add("fixed_poses", []);
    let draw2 = film2.add("draw_skeleton", []);
    film2.connect((poses2, "poses"), (draw2, "poses"));
    film2.connect((source2, "media"), (draw2, "media"));
    film2.set_output(draw2);
    film2.start(None).unwrap();
    let RunOutcome::Failed { reason, .. } = film2.finish().0 else {
        panic!("expected failure for mismatched pts");
    };
    assert!(
        reason.contains("in time") && reason.contains("Frame 1"),
        "{reason}"
    );
}

#[test]
fn drawn_skeleton_steers_a_video_with_the_test_provider() {
    let person = pose_with(&[
        (5, kp(0.60, 0.30, 0.9)),
        (6, kp(0.40, 0.30, 0.9)),
        (23, kp(0.50, 0.15, 0.9)),
    ]);
    let track = PoseTrack::new(
        [0, 500, 1000, 1500]
            .into_iter()
            .map(|ms| PosesInFrame {
                pts: at(ms),
                people: vec![person.clone()],
            })
            .collect(),
    )
    .unwrap();
    let root = TestRoot::with(
        |config| {
            config.providers.test_provider.steered = true;
        },
        |services| {
            let mut node_types = studio_app::nodes::node_types();
            let descriptor = NodeTypeDescriptor {
                id: NodeTypeId::new("fixed_poses"),
                version: NodeVersion::Native(1),
                inputs: Vec::new(),
                outputs: vec![PortDecl::new("poses", PortType::PoseTrack)],
                params: BTreeMap::new(),
                added_params: BTreeSet::new(),
                ordered_params: Vec::new(),
                ranges: BTreeMap::new(),
                reads_set: false,
                cost: CostClass::Cheap,
                capability: None,
            };
            node_types
                .register(descriptor, Arc::new(FixedPoses(track.clone())))
                .unwrap();
            services.node_types = Arc::new(node_types);
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let clip = video_file(dir.path(), 128, 96, &[0, 500, 1000, 1500], 2000);
    let first = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");

    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (128, 96));
    let video_asset = ParamValue::Asset(film.import(&clip));
    let still_asset = ParamValue::Asset(film.import(&first));
    let video_src = film.add("asset_source", [("asset", video_asset)]);
    let still_src = film.add("asset_source", [("asset", still_asset)]);
    let poses = film.add("fixed_poses", []);
    let draw = film.add("draw_skeleton", []);
    let prompt = film.add(
        "prompt",
        [("text", ParamValue::Text("A dancer".to_owned()))],
    );
    let i2v = film.add(
        "image_to_video",
        [("duration", ParamValue::Rational(Rational::whole(2)))],
    );
    film.connect((poses, "poses"), (draw, "poses"));
    film.connect((video_src, "media"), (draw, "media"));
    film.connect((still_src, "media"), (i2v, "first_image"));
    film.connect((prompt, "text"), (i2v, "prompt"));
    film.connect((draw, "pose"), (i2v, "pose"));
    film.set_output(i2v);

    film.start(None).unwrap();
    assert_eq!(film.finish().0, RunOutcome::Succeeded);
    let (_, hash) = film.assets().pop().unwrap();
    let bundle = root.bundles().join("Lighthouse.studio");
    let file = blob(&bundle, &hash.to_hex());
    let (_, frames) = decode(&file, PixelFormat::Rgb8);
    let stamp = read_input_stamp(&frames[0]).expect("test provider stamps controlled video");
    let first_blob = studio_core::BlobHash::of(&std::fs::read(&first).unwrap());
    let all_blobs: Vec<(studio_core::BlobHash, PathBuf)> =
        common::files_under(&bundle.join("blobs"))
            .into_iter()
            .filter_map(|rel| {
                let hex = rel.file_name()?.to_str()?;
                let parsed = studio_core::BlobHash::from_hex(hex)?;
                Some((parsed, bundle.join("blobs").join(rel)))
            })
            .collect();
    let (_, sent_pose) = all_blobs
        .iter()
        .find(|(pose_blob, _)| {
            InputStamp::given(
                Some(&first_blob),
                &[],
                &[(ControlKind::Pose, Some(CONTROL_STRENGTH), *pose_blob)],
            ) == stamp
        })
        .expect("image_to_video was steered by a pose map blob in the bundle");
    let (_, pose_frames) = decode(sent_pose, PixelFormat::Rgb8);
    assert_eq!(pose_frames.len(), 4);
    // The conformed pose map carries our DWPose skeleton pixels (face dot at 0.50, 0.15).
    assert_eq!(
        pixel(
            &pose_frames[0],
            pose_frames[0].width / 2,
            (pose_frames[0].height as f32 * 0.15) as u32
        ),
        [255, 255, 255]
    );
}

#[test]
fn draw_skeleton_is_visible_and_addable_in_the_node_graph() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let shot = ui.root.create_shot(project, None, "Lighthouse").unwrap();
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Shot");
    ui.click("Lighthouse");
    ui.click("Add Node");
    ui.click("Draw skeleton");
    let opened = match ui.root.send(Command::ListOpenProjects).unwrap() {
        Reply::OpenProjects { projects } => projects[0].project,
        other => panic!("expected OpenProjects, got {other:?}"),
    };
    let Reply::Snapshot { snapshot } = ui.root.send(Command::Snapshot { project: opened }).unwrap()
    else {
        panic!("expected Snapshot");
    };
    let nodes = &snapshot.project.storyboard.shot(shot).unwrap().graph.nodes;
    assert!(
        nodes.iter().any(|n| n.node_type.0 == "draw_skeleton"),
        "Draw skeleton should be added to the Shot's Node Graph: {nodes:?}"
    );
    assert!(
        ui.mentions("Draw skeleton"),
        "Draw skeleton should be drawn in the Node Graph"
    );
}
