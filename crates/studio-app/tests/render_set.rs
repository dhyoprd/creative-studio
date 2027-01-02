//! Ticket #340: filming a Set as a depth video, feeding it into Image to video,
//! and checking its depths, keys, params, progress, cancellation, consent and
//! provenance through the Command/Event API.

mod common;

use std::path::{Path, PathBuf};

use common::TestRoot;
use common::fal::{
    CONTROLLED_ENDPOINT, PROMPT, RESTYLE_ENDPOINT, copies, fetched_from, picture, recordings,
    submit_to, upload_of_a_video, uploads,
};
use common::film::Film;
use common::harbour::{Harbour, metres, placed, placing};
use common::jobs::decode;
use common::secrecy::{KEY, set};
use common::studio::{InProcess, Studio};
use common::ui::UiHarness;
use egui_kittest::kittest::Queryable as _;
use studio_core::api::{Command, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    Camera, CameraKey, ClipSource, Color, CompileError, ControlKind, DepthRange, Environment,
    EnvironmentKind, Error, Format, MediaReader, MediaSpec, Millionths, NodeId, ParamValue,
    PixelFormat, PortRef, Rational, Resolution, ResolutionChoice, Reuse, RunAcceptance, RunNeed,
    SetHolder, SetPieceChange, SimpleShape, TrackKind, Transform,
};
use studio_media::{Decoding, Reader};
use studio_ml::loopback::{Body, Fault, Loopback, Recording};

fn chair_glb() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-3d/tests/fixtures/chair.glb")
}

/// Compiles `film`'s Shot, returning either the DAG or the compile errors.
fn compile_shot(film: &mut Film<'_>) -> Result<studio_core::ExecutionDag, Vec<CompileError>> {
    let (project, shot) = (film.project, film.shot);
    match film.studio.request(Request::new(Command::Compile {
        project,
        owner: shot.into(),
    })) {
        Ok(Reply::Compiled { dag, .. }) => Ok(dag),
        Err(Error::GraphInvalid { errors, .. }) => Err(errors),
        other => panic!("expected Compiled or GraphInvalid, got {other:?}"),
    }
}

/// Starts a Run and accepts any needs asked, returning what was asked.
fn run_accepting(film: &mut Film<'_>) -> (RunOutcome, Vec<RunNeed>) {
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
        Err(other) => panic!("unexpected start error: {other}"),
    };
    let (outcome, _) = film.finish();
    (outcome, needs)
}

/// Set source -> Render Set -> Image to video (on fal's control-map Endpoint)
/// against a loopback server: the uploaded depth video has the expected size,
/// rate and length, and its pixel greys match hand-worked-out inverse distances.
#[test]
fn rendered_depth_reaches_fal_with_worked_out_greys() {
    let pic = std::fs::read(picture()).unwrap();
    let vendor = Loopback::replay([uploads(&[pic]).0, upload_of_a_video().0]);
    let queue = format!("queue.fal.run/{RESTYLE_ENDPOINT}");
    vendor.script(&queue, [Fault::status(422, [])]);

    let root = TestRoot::with_config(|config| {
        config.providers.loopback_port = Some(vendor.port());
    });
    let mut studio = InProcess::new(&root.engine);
    let studio: &mut dyn Studio = &mut studio;
    studio.request(Request::new(set("fal", KEY))).unwrap();

    // Primary Format 320x180 (16:9).
    let film = &mut Film::new(studio, root.bundles(), 24, (320, 180));
    let project = film.project;
    let shot = film.shot;

    // Place a 1m SimpleShape::Box centred at (0, 0, -4) (its front face lies at
    // z = -3.5, and its bottom is at y = 0 so its centre in y is at +0.5).
    let Reply::AssetKept {
        asset: box_asset, ..
    } = film.send(Command::AddSimpleShape {
        project,
        shape: SimpleShape::Box,
    })
    else {
        panic!("expected AssetKept");
    };
    film.send(Command::PlaceSetPiece {
        project,
        holder: SetHolder::Shot(shot),
        asset: box_asset,
        name: Some("Block".to_owned()),
        transform: Transform {
            position: metres([0.0, -0.5, -4.0]),
            ..Transform::default()
        },
    });

    // Camera looks straight down -Z from (0, 0, 1.5) at t = 0 (front face 5.0 m
    // ahead) and moves linearly to (0, 0, -1.5) at t = 4 (front face 2.0 m ahead).
    let cam = |z: f64| Camera {
        position: metres([0.0, 0.0, z]),
        rotation: [
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ONE,
        ],
        ..Camera::default()
    };
    let keys = vec![
        CameraKey {
            time: Rational::ZERO,
            camera: cam(1.5),
        },
        CameraKey {
            time: Rational::whole(4),
            camera: cam(-1.5),
        },
    ];
    film.send(Command::SetCamera {
        project,
        shot,
        keys: Some(keys),
    });

    // Build Set source -> Render Set -> Image to video (4s, 24fps).
    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(4))),
            ("frame_rate", ParamValue::Rational(Rational::whole(24))),
        ],
    );
    let pic_asset = film.import(&picture());
    let first = film.add("asset_source", [("asset", ParamValue::Asset(pic_asset))]);
    let prompt = film.add("prompt", [("text", ParamValue::Text(PROMPT.to_owned()))]);
    let video = film.add(
        "image_to_video",
        [
            ("duration", ParamValue::Rational(Rational::whole(4))),
            (
                "resolution",
                ParamValue::Resolution(ResolutionChoice::Named(Resolution::new(720).unwrap())),
            ),
        ],
    );
    film.connect((set_src, "set"), (render, "set"));
    film.connect((first, "media"), (video, "first_image"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((render, "depth"), (video, "depth"));
    film.set_output(video);

    // Run fails at fal's scripted 422 after uploading the rendered depth video.
    let (outcome, _) = run_accepting(film);
    assert!(matches!(outcome, RunOutcome::Failed { .. }));

    let uploaded = copies(&vendor);
    assert_eq!(uploaded.len(), 1, "expected one uploaded depth video");
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("depth.webm");
    std::fs::write(&copy, &uploaded[0]).unwrap();
    let spec = Reader::new(Decoding::Software).probe(&copy).unwrap();
    let MediaSpec::Video(spec) = spec else {
        panic!("expected a video, got {spec:?}");
    };
    assert_eq!((spec.width, spec.height), (1280, 720));
    assert_eq!(spec.frame_rate, Rational::whole(24));

    let (_, frames) = decode(&copy, PixelFormat::Rgb8);
    // fal's RESTYLE_ENDPOINT conforms to 97 frames at 24 fps (holding the 96th).
    assert!(frames.len() >= 96);

    // Across the 96 rendered frames (t = 0..95/24):
    // - empty sky pixels have nearness 0.0 -> grey 0
    // - nearest front face is on frame 95 at t = 95/24:
    //   camera z = 1.5 - 3.0 * (95 / 96) = -1.46875 -> distance = 2.03125 m
    //   nearest = 1 / 2.03125
    // - at frame 0 (t = 0): distance = 5.0 m -> nearness = 0.2
    // - at frame 48 (t = 2): distance = 3.5 m -> nearness = 1 / 3.5
    // - at frame 95: distance = 2.03125 m -> expected grey = 255
    let nearest = 1.0_f32 / (1.5 - 3.0 * (95.0 / 96.0) + 3.5);
    let range = DepthRange::of(&[0.0, nearest]).unwrap();
    let expected = |distance: f32| range.greys(&[1.0 / distance])[0];

    let pixel = |frame: usize, x: usize, y: usize| {
        let data = &frames[frame].data;
        data[(y * 1280 + x) * 3]
    };
    // Background corner is black on every checked frame (allowing VP9 lossy tolerance).
    for f in [0, 48, 95] {
        assert!(pixel(f, 8, 8) <= 4, "frame {f} corner wasn't black");
    }
    for (f, dist) in [
        (0, 5.0_f32),
        (48, 3.5_f32),
        (95, 1.5 - 3.0 * (95.0 / 96.0) + 3.5),
    ] {
        let got = pixel(f, 640, 360);
        let want = expected(dist);
        assert!(
            got.abs_diff(want) <= 5,
            "frame {f} centre: got {got}, expected {want} (dist {dist})"
        );
    }

    // And the Node's own lossless depth output has the primary Format's 320x180
    // size and exact worked-out greys.
    let Reply::AssetKept {
        asset: depth_asset, ..
    } = film.send(Command::KeepAsAsset {
        project,
        owner: shot.into(),
        output: PortRef::new(render, "depth"),
        name: Some("Depth".to_owned()),
    })
    else {
        panic!("expected AssetKept");
    };
    let Reply::AssetLocated { file, .. } = film.send(Command::LocateAsset {
        project,
        asset: depth_asset,
    }) else {
        panic!("expected AssetLocated");
    };
    let MediaSpec::Video(own_spec) = Reader::new(Decoding::Software).probe(&file).unwrap() else {
        panic!("expected lossless depth video");
    };
    assert_eq!((own_spec.width, own_spec.height), (320, 180));
    assert_eq!(own_spec.frame_rate, Rational::whole(24));
    let (_, own_frames) = decode(&file, PixelFormat::Rgb8);
    assert_eq!(own_frames.len(), 96);
    for (f, dist) in [
        (0, 5.0_f32),
        (48, 3.5_f32),
        (95, 1.5 - 3.0 * (95.0 / 96.0) + 3.5),
    ] {
        let got = own_frames[f].data[(90 * 320 + 160) * 3];
        let want = expected(dist);
        assert!(
            got.abs_diff(want) <= 1,
            "lossless frame {f} centre: got {got}, expected {want}"
        );
    }
}

/// Moving a Set Piece misses Render Set and what its depth feeds, while a video
/// fed only `set_source.camera` keeps its key.
#[test]
fn moving_a_set_piece_misses_render_set_not_camera_only_video() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.steered = true;
    });
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);
    let item = placed(film.send(placing(
        film,
        SetHolder::Scene(harbour.scene),
        harbour.cube,
        "Crate",
        0.0,
    )));

    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [("duration", ParamValue::Rational(Rational::whole(4)))],
    );
    let prompt = film.add("prompt", [("text", ParamValue::Text("Quay".to_owned()))]);
    let pic_asset = film.import(&picture());
    let first = film.add("asset_source", [("asset", ParamValue::Asset(pic_asset))]);
    let steered = film.add(
        "image_to_video",
        [("duration", ParamValue::Rational(Rational::whole(4)))],
    );
    let cam_only = film.add(
        "text_to_video",
        [("duration", ParamValue::Rational(Rational::whole(4)))],
    );
    film.connect((set_src, "set"), (render, "set"));
    film.connect((first, "media"), (steered, "first_image"));
    film.connect((prompt, "text"), (steered, "prompt"));
    film.connect((render, "depth"), (steered, "depth"));
    film.connect((prompt, "text"), (cam_only, "prompt"));
    film.connect((set_src, "camera"), (cam_only, "camera"));

    let key = |film: &mut Film<'_>, id: NodeId| {
        compile_shot(film)
            .unwrap()
            .nodes
            .into_iter()
            .find(|n| n.id == id)
            .unwrap()
            .key
    };
    let before = (key(film, render), key(film, steered), key(film, cam_only));

    film.send(Command::UpdateSetPiece {
        project: film.project,
        item,
        change: SetPieceChange {
            position: Some(metres([2.0, 0.0, 0.0])),
            ..SetPieceChange::default()
        },
    });
    let after = (key(film, render), key(film, steered), key(film, cam_only));

    assert_ne!(before.0, after.0, "render_set key must change");
    assert_ne!(before.1, after.1, "steered video key must change");
    assert_eq!(before.2, after.2, "camera-only video key must stay a hit");
}

/// Empty Set and map-too-short are compile errors; resolution scales down but
/// never up past the primary Format.
#[test]
fn empty_set_and_short_map_fail_compile_and_resolution_caps_at_primary_format() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.steered = true;
    });
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (640, 360));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);

    let set_src = film.add("set_source", []);
    let render = film.add("render_set", []);
    film.connect((set_src, "set"), (render, "set"));

    assert_eq!(
        compile_shot(film).unwrap_err(),
        vec![CompileError::NothingInSet { node: render }]
    );

    let item = placed(film.send(placing(
        film,
        SetHolder::Scene(harbour.scene),
        harbour.cube,
        "Crate",
        0.0,
    )));
    let dag = compile_shot(film).unwrap();
    let ren = dag.nodes.iter().find(|n| n.id == render).unwrap();
    assert_eq!(
        ren.params.get("frame_size"),
        Some(&ParamValue::FrameSize(Format::new(640, 360).unwrap()))
    );
    assert_eq!(
        ren.params.get("duration"),
        Some(&ParamValue::Rational(Rational::whole(4)))
    );
    assert_eq!(
        ren.params.get("frame_rate"),
        Some(&ParamValue::Rational(Rational::whole(24)))
    );

    // Asking for 720p on a 360p primary Format keeps 640x360; 240p scales down.
    let res = |h| {
        Some(ParamValue::Resolution(ResolutionChoice::Named(
            Resolution::new(h).unwrap(),
        )))
    };
    film.set_param(render, "resolution", res(720));
    let dag = compile_shot(film).unwrap();
    let ren = dag.nodes.iter().find(|n| n.id == render).unwrap();
    assert_eq!(
        ren.params.get("frame_size"),
        Some(&ParamValue::FrameSize(Format::new(640, 360).unwrap()))
    );
    film.set_param(render, "resolution", res(240));
    let dag = compile_shot(film).unwrap();
    let ren = dag.nodes.iter().find(|n| n.id == render).unwrap();
    assert_eq!(
        ren.params.get("frame_size"),
        Some(&ParamValue::FrameSize(Format::new(427, 240).unwrap()))
    );

    // A rendered map shorter than the video it steers is the same ControlMapTooShort error.
    film.set_param(
        render,
        "duration",
        Some(ParamValue::Rational(Rational::whole(2))),
    );
    let prompt = film.add("prompt", [("text", ParamValue::Text("Quay".to_owned()))]);
    let pic_asset = film.import(&picture());
    let first = film.add("asset_source", [("asset", ParamValue::Asset(pic_asset))]);
    let video = film.add(
        "image_to_video",
        [("duration", ParamValue::Rational(Rational::whole(4)))],
    );
    film.connect((first, "media"), (video, "first_image"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((render, "depth"), (video, "depth"));
    let errs = compile_shot(film).unwrap_err();
    assert!(
        errs.iter().any(|e| matches!(
            e,
            CompileError::ControlTooShort {
                node,
                kind: ControlKind::Depth,
                ..
            } if *node == video
        )),
        "expected ControlTooShort, got {errs:?}"
    );

    // Hiding the only Set Piece in this Shot fails compile again.
    film.set_param(
        render,
        "duration",
        Some(ParamValue::Rational(Rational::whole(4))),
    );
    film.send(Command::HideSetItem {
        project: film.project,
        shot: film.shot,
        item,
    });
    assert_eq!(
        compile_shot(film).unwrap_err(),
        vec![CompileError::NothingInSet { node: render }]
    );
}

/// Render Set emits progress events and can be cancelled mid-Run.
#[test]
fn render_set_reports_progress_and_can_be_cancelled() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);
    film.send(placing(
        film,
        SetHolder::Scene(harbour.scene),
        harbour.cube,
        "Crate",
        0.0,
    ));

    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(8))),
        ],
    );
    film.connect((set_src, "set"), (render, "set"));
    film.set_output(render);

    let run = film.start(None).unwrap();
    let mut progresses = Vec::new();
    let outcome = loop {
        match film.studio.next_event() {
            Event::NodeProgress {
                run: r,
                node,
                progress,
                ..
            } if r == run && node == render => progresses.push(progress),
            Event::RunFinished {
                run: r, outcome, ..
            } if r == run => break outcome,
            _ => {}
        }
    };
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(
        progresses.len() >= 2 && progresses.windows(2).all(|w| w[1] > w[0]),
        "expected increasing progress events, got {progresses:?}"
    );
    assert!(*progresses.last().unwrap() >= 0.99);

    // Start a longer render and cancel it as soon as the first progress arrives.
    film.set_param(
        render,
        "duration",
        Some(ParamValue::Rational(Rational::whole(20))),
    );
    film.set_param(
        render,
        "frame_rate",
        Some(ParamValue::Rational(Rational::whole(60))),
    );
    let run = film.start(None).unwrap();
    let mut cancelled = false;
    let outcome = loop {
        match film.studio.next_event() {
            Event::NodeProgress { run: r, node, .. }
                if r == run && node == render && !cancelled =>
            {
                cancelled = true;
                film.send(Command::CancelRun {
                    project: film.project,
                    run,
                });
            }
            Event::RunFinished {
                run: r, outcome, ..
            } if r == run => break outcome,
            _ => {}
        }
    };
    assert_eq!(outcome, RunOutcome::Cancelled);
}

/// Consent is asked before sending a depth map of an imported mesh to a cloud
/// Provider, and not for a simple shape. Takes made from a Set render carry the
/// Endpoints of Assets visible in the Set.
#[test]
fn consent_and_made_with_follow_visible_set_assets() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.steered = true;
        config.providers.test_provider.cloud = true;
    });
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (256, 128));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);

    // First generate a 2:1 (256x128) still on Shot 2 and keep it as an Asset so
    // it carries `made_with` from text_to_image without being `user_media`.
    film.turn_to(harbour.shots[1]);
    let p_sky = film.add("prompt", [("text", ParamValue::Text("Sky".to_owned()))]);
    let sky_node = film.add("text_to_image", []);
    film.connect((p_sky, "text"), (sky_node, "prompt"));
    film.set_output(sky_node);
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    let Reply::AssetKept {
        asset: sky_asset, ..
    } = film.send(Command::KeepAsAsset {
        project: film.project,
        owner: harbour.shots[1].into(),
        output: PortRef::new(sky_node, "image"),
        name: Some("Sky".to_owned()),
    })
    else {
        panic!("expected AssetKept");
    };

    // Use only simple shapes + the generated sky environment in Shot 0.
    film.turn_to(harbour.shots[0]);
    let simple_piece = placed(film.send(placing(
        film,
        SetHolder::Scene(harbour.scene),
        harbour.cube,
        "Block",
        0.0,
    )));
    film.send(Command::SetEnvironment {
        project: film.project,
        scene: harbour.scene,
        environment: Some(Environment {
            kind: EnvironmentKind::Picture {
                asset: sky_asset,
                turn: Millionths::ZERO,
            },
            brightness: Millionths::ONE,
        }),
    });

    // Render Set alone as Output Node: its Take must carry text_to_image's
    // Endpoint purely from the Set's visible Asset, with no generation Node in
    // this Shot's graph.
    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(8))),
        ],
    );
    film.connect((set_src, "set"), (render, "set"));
    film.set_output(render);
    let (outcome, needs) = run_accepting(film);
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(needs.is_empty());
    let take = film.newest_take();
    let snapshot = film.snapshot();
    let sky_made_with = &snapshot.project.asset(sky_asset).unwrap().made_with;
    assert!(!sky_made_with.is_empty());
    let take_asset = snapshot.project.asset(take[0].asset).unwrap();
    assert_eq!(
        &take_asset.made_with, sky_made_with,
        "Take should inherit the Endpoints that made the Set's visible Assets"
    );

    // Feed Render Set into a cloud Image to video Node: simple shapes and
    // generated Assets must NOT ask MediaConsent.
    let prompt = film.add("prompt", [("text", ParamValue::Text("Room".to_owned()))]);
    let first = film.add("text_to_image", []);
    let video = film.add(
        "image_to_video",
        [("duration", ParamValue::Rational(Rational::whole(1)))],
    );
    film.connect((prompt, "text"), (first, "prompt"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((first, "image"), (video, "first_image"));
    film.connect((render, "depth"), (video, "depth"));
    film.set_output(video);

    let (outcome, needs) = run_accepting(film);
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(
        !needs
            .iter()
            .any(|n| matches!(n, RunNeed::MediaConsent { .. })),
        "simple shapes and generated sky must not ask user-media consent: {needs:?}"
    );

    // Now replace the simple shape with an imported mesh (user_media = true):
    // consent must be asked before sending the rendered map to the cloud Provider.
    film.send(Command::RemoveSetItem {
        project: film.project,
        item: simple_piece,
    });
    let chair = film.import(&chair_glb());
    film.send(placing(
        film,
        SetHolder::Scene(harbour.scene),
        chair,
        "Chair",
        0.0,
    ));
    let (outcome, needs) = run_accepting(film);
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(
        needs
            .iter()
            .any(|n| matches!(n, RunNeed::MediaConsent { .. })),
        "imported mesh in Set must ask user-media consent: {needs:?}"
    );
}

fn compile_with_reuse(film: &mut Film<'_>) -> (studio_core::ExecutionDag, Reuse) {
    let (project, shot) = (film.project, film.shot);
    match film.send(Command::Compile {
        project,
        owner: shot.into(),
    }) {
        Reply::Compiled { dag, reuse } => (dag, reuse),
        other => panic!("expected Compiled, got {other:?}"),
    }
}

/// Ticket #341: only used passes render; pass selection is not in the cache key;
/// wiring another pass later renders only that pass and keeps a paid video fed
/// by the first a cache hit; ending the Run at Render Set renders all four.
#[test]
fn only_used_passes_render_and_adding_a_pass_keeps_paid_video_a_hit() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.steered = true;
    });
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);
    film.send(placing(
        film,
        SetHolder::Scene(harbour.scene),
        harbour.cube,
        "Crate",
        0.0,
    ));

    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    );
    let prompt = film.add("prompt", [("text", ParamValue::Text("Quay".to_owned()))]);
    let first = film.add("text_to_image", []);
    let video = film.add(
        "image_to_video",
        [("duration", ParamValue::Rational(Rational::whole(1)))],
    );
    film.connect((set_src, "set"), (render, "set"));
    film.connect((prompt, "text"), (first, "prompt"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((first, "image"), (video, "first_image"));
    film.connect((render, "depth"), (video, "depth"));
    film.set_output(video);

    let (dag1, _) = compile_with_reuse(film);
    let key_of = |dag: &studio_core::ExecutionDag, id: NodeId| {
        dag.nodes.iter().find(|n| n.id == id).unwrap().key
    };
    let render_key_1 = key_of(&dag1, render);
    let video_key_1 = key_of(&dag1, video);

    // Run 1: only `depth` is wired, so only `depth` renders.
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    let (_, reuse1) = compile_with_reuse(film);
    assert_eq!(
        reuse1.cached_outputs.get(&render),
        Some(&vec!["depth".to_owned()]),
        "only the wired depth pass should be cached"
    );
    // KeepAsAsset succeeds on depth and fails on guide (not rendered yet).
    assert!(matches!(
        film.send(Command::KeepAsAsset {
            project: film.project,
            owner: film.shot.into(),
            output: PortRef::new(render, "depth"),
            name: Some("DepthPass".to_owned()),
        }),
        Reply::AssetKept { .. }
    ));
    assert!(matches!(
        film.refusal(Command::KeepAsAsset {
            project: film.project,
            owner: film.shot.into(),
            output: PortRef::new(render, "guide"),
            name: Some("GuidePass".to_owned()),
        }),
        Error::NoResultToKeep { .. }
    ));

    // Now also wire `guide` into Edges: neither render_set's nor video's key changes.
    let edges = film.add("edges", []);
    film.connect((render, "guide"), (edges, "media"));
    let (dag2, reuse2) = compile_with_reuse(film);
    assert_eq!(key_of(&dag2, render), render_key_1);
    assert_eq!(key_of(&dag2, video), video_key_1);
    assert!(reuse2.cached.contains(&video), "video must stay cached");
    assert!(
        !reuse2.cached.contains(&render),
        "render_set must run to produce the newly wired guide pass"
    );

    // Run 2: render_set produces guide (keeping depth), and video is a cache hit!
    let run2 = film.start(None).unwrap();
    let mut video_outcome = None;
    let mut render_outcome = None;
    let run_outcome = loop {
        match film.studio.next_event() {
            Event::NodeFinished {
                run, node, outcome, ..
            } if run == run2 => {
                if node == video {
                    video_outcome = Some(outcome);
                } else if node == render {
                    render_outcome = Some(outcome);
                }
            }
            Event::RunFinished { run, outcome, .. } if run == run2 => break outcome,
            _ => {}
        }
    };
    assert_eq!(run_outcome, RunOutcome::Succeeded);
    assert_eq!(render_outcome, Some(NodeOutcome::Executed));
    assert!(
        matches!(
            video_outcome,
            Some(NodeOutcome::MemoryHit | NodeOutcome::DiskHit)
        ),
        "paid video fed by depth must stay a cache hit, got {video_outcome:?}"
    );
    let (_, reuse_after_2) = compile_with_reuse(film);
    assert_eq!(
        reuse_after_2.cached_outputs.get(&render),
        Some(&vec!["guide".to_owned(), "depth".to_owned()])
    );

    // Run 3: mark render_set itself as Output Node so the Run ends at it -> all 4 passes render!
    film.set_output(render);
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    let (_, reuse_after_3) = compile_with_reuse(film);
    assert_eq!(
        reuse_after_3.cached_outputs.get(&render),
        Some(&vec![
            "guide".to_owned(),
            "depth".to_owned(),
            "normals".to_owned(),
            "ids".to_owned()
        ])
    );
}

/// Ticket #341: an empty Set is a compile error for depth, normals and IDs,
/// and valid for guide alone when the Location has an environment.
#[test]
fn empty_set_fails_for_maps_but_allows_guide_with_environment() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);

    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    );
    let edges = film.add("edges", []);
    film.connect((set_src, "set"), (render, "set"));
    film.connect((render, "guide"), (edges, "media"));
    film.set_output(edges);

    // Neither Set Pieces nor environment -> NothingInSet.
    assert_eq!(
        compile_shot(film).unwrap_err(),
        vec![CompileError::NothingInSet { node: render }]
    );

    // Add a flat colour environment (still zero Set Pieces): guide compiles & runs!
    film.send(Command::SetEnvironment {
        project: film.project,
        scene: harbour.scene,
        environment: Some(Environment {
            kind: EnvironmentKind::Color(Color([
                Millionths::new(0.1).unwrap(),
                Millionths::new(0.2).unwrap(),
                Millionths::new(0.7).unwrap(),
            ])),
            brightness: Millionths::ONE,
        }),
    });
    assert!(compile_shot(film).is_ok());
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);

    // Wiring normals or ids with zero Set Pieces is still NothingInSet.
    for map_port in ["normals", "ids", "depth"] {
        let extra = film.add("edges", []);
        film.connect((render, map_port), (extra, "media"));
        assert_eq!(
            compile_shot(film).unwrap_err(),
            vec![CompileError::NothingInSet { node: render }],
            "empty Set must fail compile when {map_port} is wired"
        );
        film.send(Command::RemoveNode {
            project: film.project,
            owner: film.shot.into(),
            node: extra,
        });
    }
}

/// Ticket #341: `guide` feeds Edges and delivers as a Shot's Take (primary
/// picture) so it can go directly onto the Timeline.
#[test]
fn guide_feeds_edges_and_delivers_a_take_for_the_timeline() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);
    film.send(placing(
        film,
        SetHolder::Scene(harbour.scene),
        harbour.cube,
        "Crate",
        0.0,
    ));
    film.send(Command::SetEnvironment {
        project: film.project,
        scene: harbour.scene,
        environment: Some(Environment {
            kind: EnvironmentKind::Color(Color([
                Millionths::new(0.05).unwrap(),
                Millionths::new(0.1).unwrap(),
                Millionths::new(0.8).unwrap(),
            ])),
            brightness: Millionths::ONE,
        }),
    });

    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    );
    let edges = film.add("edges", []);
    film.connect((set_src, "set"), (render, "set"));
    film.connect((render, "guide"), (edges, "media"));
    film.set_output(render);

    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    let outputs = film.newest_take();
    assert_eq!(outputs.len(), 4);
    // First output of the Take is `guide` (shaded with blue sky, not black depth).
    let Reply::AssetLocated { file, .. } = film.send(Command::LocateAsset {
        project: film.project,
        asset: outputs[0].asset,
    }) else {
        panic!("expected AssetLocated");
    };
    let (_, frames) = decode(&file, PixelFormat::Rgb8);
    let corner_b = frames[0].data[(2 * 160 + 2) * 3 + 2];
    assert!(
        corner_b > 80,
        "first Take output should be shaded guide with blue sky, got blue={corner_b}"
    );

    // Place the Shot's Take on a Video Track on the Timeline.
    let Reply::TrackAdded { track, .. } = film.send(Command::AddTrack {
        project: film.project,
        kind: TrackKind::Video,
    }) else {
        panic!("expected TrackAdded");
    };
    film.send(Command::PlaceClip {
        project: film.project,
        track,
        source: ClipSource::Shot {
            shot: film.shot,
            pinned_take: None,
            output: None,
        },
        start: Rational::ZERO,
        in_point: Rational::ZERO,
        out_point: Rational::whole(1),
        with_sound: false,
    });
}

/// Ticket #341: the Inspector shows a small picture for each pass of Render Set
/// that has run (and only those).
#[test]
fn inspector_shows_thumbnails_for_rendered_passes() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let shot = ui.root.create_shot(project, None, "Lighthouse").unwrap();
    let Reply::AssetKept {
        asset: box_asset, ..
    } = ui
        .root
        .send(Command::AddSimpleShape {
            project,
            shape: SimpleShape::Box,
        })
        .unwrap()
    else {
        panic!("expected AssetKept");
    };
    ui.root
        .send(Command::PlaceSetPiece {
            project,
            holder: SetHolder::Shot(shot),
            asset: box_asset,
            name: Some("Box".to_owned()),
            transform: Transform {
                position: metres([0.0, 0.0, -4.0]),
                ..Transform::default()
            },
        })
        .unwrap();
    let set_src = ui.root.add_node(project, shot, "set_source", []);
    let render = ui.root.add_node(
        project,
        shot,
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    );
    let edges = ui.root.add_node(project, shot, "edges", []);
    ui.root
        .connect(project, shot, (set_src, "set"), (render, "set"));
    ui.root
        .connect(project, shot, (render, "depth"), (edges, "media"));
    ui.root
        .send(Command::SetOutputNode {
            project,
            owner: shot.into(),
            node: edges,
            output: true,
        })
        .unwrap();
    // Open in the UI, run while the project is open (Cheap outputs stay in
    // memory for as long as the project is open), and select Render Set.
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    assert!(ui.has("Scenes"), "project did not open");
    let open_id = ui.engine_project().0;
    let mut studio = InProcess::new(&ui.root.engine);
    studio.watch(open_id);
    let film = &mut Film::of(&mut studio, open_id, shot);
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);

    ui.click("Shot");
    ui.click("Lighthouse");
    ui.harness.run_ok();
    ui.settle();
    let header = ui.painted_at(&format!("Render set #{render}"))[0].center();
    ui.click_at(header);
    ui.settle();

    assert!(
        ui.harness.query_by_label("Depth pass thumbnail").is_some(),
        "Inspector should show thumbnail for the depth pass that ran"
    );
    assert!(
        ui.harness.query_by_label("Guide pass thumbnail").is_none(),
        "Inspector should not show guide pass before it has run"
    );

    // Mark Render Set as Output Node and run again so all four passes render.
    film.set_output(render);
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    ui.settle();
    for label in [
        "Guide pass thumbnail",
        "Depth pass thumbnail",
        "Normals pass thumbnail",
        "IDs pass thumbnail",
    ] {
        assert!(
            ui.harness.query_by_label(label).is_some(),
            "Inspector should show {label} after all four passes ran"
        );
    }
}

/// Ticket #341: a targeted Run ending at Render Set renders all four passes even
/// when downstream Nodes exist, and fails cleanly with an empty-Set message on
/// an empty Set that only has an environment.
#[test]
fn targeted_run_ending_at_render_set_renders_all_four_passes() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);
    let Reply::AssetKept {
        asset: box_asset, ..
    } = film.send(Command::AddSimpleShape {
        project: film.project,
        shape: SimpleShape::Box,
    })
    else {
        panic!("expected AssetKept");
    };
    film.send(Command::PlaceSetPiece {
        project: film.project,
        holder: SetHolder::Shot(film.shot),
        asset: box_asset,
        name: Some("Box".to_owned()),
        transform: Transform {
            position: metres([0.0, 0.0, -4.0]),
            ..Transform::default()
        },
    });

    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    );
    let edges = film.add("edges", []);
    film.connect((set_src, "set"), (render, "set"));
    film.connect((render, "guide"), (edges, "media"));
    film.set_output(edges);

    // Targeted Run ending at `render` renders all 4 passes even though only
    // `guide` is wired downstream.
    let Reply::RunStarted { run } = film.send(Command::Run {
        project: film.project,
        owner: film.shot.into(),
        targets: Some(vec![render]),
        acceptance: Some(RunAcceptance::default()),
    }) else {
        panic!("expected RunStarted");
    };
    let outcome = loop {
        if let Event::RunFinished {
            run: finished,
            outcome,
            ..
        } = film.studio.next_event()
            && finished == run
        {
            break outcome;
        }
    };
    assert_eq!(outcome, RunOutcome::Succeeded);
    let (_, reuse) = compile_with_reuse(film);
    assert_eq!(
        reuse.cached_outputs.get(&render),
        Some(&vec![
            "guide".to_owned(),
            "depth".to_owned(),
            "normals".to_owned(),
            "ids".to_owned(),
        ])
    );

    // Now test an empty Set with only an environment: compile passes because
    // only `guide` is wired downstream, while targeting `render` directly asks
    // for all 4 passes and fails cleanly with the empty-Set message.
    film.turn_to(harbour.shots[1]);
    film.send(Command::SetEnvironment {
        project: film.project,
        scene: harbour.scene,
        environment: Some(Environment {
            kind: EnvironmentKind::Color(Color([
                Millionths::new(0.1).unwrap(),
                Millionths::new(0.2).unwrap(),
                Millionths::new(0.6).unwrap(),
            ])),
            brightness: Millionths::ONE,
        }),
    });
    let s2 = film.add("set_source", []);
    let r2 = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    );
    let e2 = film.add("edges", []);
    film.connect((s2, "set"), (r2, "set"));
    film.connect((r2, "guide"), (e2, "media"));
    film.set_output(e2);
    let Reply::RunStarted { run } = film.send(Command::Run {
        project: film.project,
        owner: film.shot.into(),
        targets: Some(vec![r2]),
        acceptance: Some(RunAcceptance::default()),
    }) else {
        panic!("expected RunStarted");
    };
    let outcome = loop {
        if let Event::RunFinished {
            run: finished,
            outcome,
            ..
        } = film.studio.next_event()
            && finished == run
        {
            break outcome;
        }
    };
    match outcome {
        RunOutcome::Failed { reason, .. } => {
            assert!(
                reason.contains("no Set Pieces"),
                "expected clear empty-Set error, got: {reason}"
            );
        }
        other => panic!("expected Failed on empty Set targeted Run, got {other:?}"),
    }
}

/// Ticket #342: Render Set still produces the exact same `guide`, `normals`, and
/// `ids` as Render Set at the given `time` (default 0 s), normalises `depth`
/// over the single image, scales resolution identically, and follows the same
/// empty-Set, partial-pass, key, user-media, and provenance rules.
#[test]
fn render_set_still_matches_render_set_at_time_and_follows_its_rules() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);

    // Import user-media 3D Asset (chair) and place it so user_media / made_with
    // rules can be checked alongside a dollying camera.
    let chair = film.import(&chair_glb());
    film.send(Command::PlaceSetPiece {
        project: film.project,
        holder: SetHolder::Shot(film.shot),
        asset: chair,
        name: Some("Chair".to_owned()),
        transform: Transform {
            position: metres([0.0, -0.5, -4.0]),
            ..Transform::default()
        },
    });
    let cam = |z: f64| Camera {
        position: metres([0.0, 0.0, z]),
        rotation: [
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ONE,
        ],
        ..Camera::default()
    };
    film.send(Command::SetCamera {
        project: film.project,
        shot: film.shot,
        keys: Some(vec![
            CameraKey {
                time: Rational::ZERO,
                camera: cam(2.5),
            },
            CameraKey {
                time: Rational::whole(2),
                camera: cam(0.5),
            },
        ]),
    });
    film.send(Command::SetEnvironment {
        project: film.project,
        scene: harbour.scene,
        environment: Some(Environment {
            kind: EnvironmentKind::Color(Color([
                Millionths::new(0.1).unwrap(),
                Millionths::new(0.2).unwrap(),
                Millionths::new(0.5).unwrap(),
            ])),
            brightness: Millionths::ONE,
        }),
    });

    let set_src = film.add("set_source", []);
    let video_render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(2))),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    );
    // Default `time` (0 s) and explicit `time = 1 s` (frame 4 at 4 fps).
    let still_0 = film.add("render_set_still", []);
    let still_1 = film.add(
        "render_set_still",
        [("time", ParamValue::Rational(Rational::whole(1)))],
    );
    film.connect((set_src, "set"), (video_render, "set"));
    film.connect((set_src, "set"), (still_0, "set"));
    film.connect((set_src, "set"), (still_1, "set"));
    film.set_output(video_render);
    film.set_output(still_0);
    film.set_output(still_1);

    // Provenance: user-imported Set Piece marks still as user media.
    let dag = compile_shot(film).unwrap();
    let still_dag = dag.nodes.iter().find(|n| n.id == still_0).unwrap();
    assert!(still_dag.makes_user_media);
    assert_eq!(
        still_dag.params.get("frame_size"),
        Some(&ParamValue::FrameSize(Format::new(160, 90).unwrap()))
    );

    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    let take_outputs = film.newest_take();
    // 4 outputs per node (guide, depth, normals, ids).
    let mut outputs_of = |node: NodeId| -> Vec<_> {
        take_outputs
            .iter()
            .filter(|o| o.node == node)
            .map(|o| {
                let Reply::AssetLocated { file, .. } = film.send(Command::LocateAsset {
                    project: film.project,
                    asset: o.asset,
                }) else {
                    panic!("expected AssetLocated");
                };
                file
            })
            .collect()
    };
    let vid_files = outputs_of(video_render);
    let s0_files = outputs_of(still_0);
    let s1_files = outputs_of(still_1);
    assert_eq!((vid_files.len(), s0_files.len(), s1_files.len()), (4, 4, 4));

    // Check `guide` (0), `normals` (2), and `ids` (3) match Render Set byte-for-byte
    // at t=0 (frame 0) and t=1s (frame 4 at 4 fps).
    for pass in [0usize, 2, 3] {
        let (_, vid_frames) = decode(&vid_files[pass], PixelFormat::Rgb8);
        let (s0_spec, s0_frames) = decode(&s0_files[pass], PixelFormat::Rgb8);
        let (s1_spec, s1_frames) = decode(&s1_files[pass], PixelFormat::Rgb8);
        assert!(matches!(s0_spec, MediaSpec::Image(_)));
        assert!(matches!(s1_spec, MediaSpec::Image(_)));
        assert_eq!(s0_frames[0].data, vid_frames[0].data, "pass {pass} at t=0");
        assert_eq!(s1_frames[0].data, vid_frames[4].data, "pass {pass} at t=1");
    }

    // Depth at t=0 is normalised over the single image (its brightest pixel is 255),
    // whereas Render Set's frame 0 is strictly dimmer because the camera moves closer
    // by t=2s.
    let (_, vid_depth) = decode(&vid_files[1], PixelFormat::Rgb8);
    let (_, s0_depth) = decode(&s0_files[1], PixelFormat::Rgb8);
    let max_still = *s0_depth[0].data.iter().max().unwrap();
    let max_video_0 = *vid_depth[0].data.iter().max().unwrap();
    assert_eq!(max_still, 255, "still depth must span up to 255");
    assert!(
        max_video_0 < 230,
        "video depth at t=0 should be dimmer than t=2s, got {max_video_0}"
    );

    // Partial passes + cache key invariance: wiring only `depth`, then also `guide`,
    // keeps the same cache key.
    film.turn_to(harbour.shots[1]);
    let box_asset = film.send(Command::AddSimpleShape {
        project: film.project,
        shape: SimpleShape::Box,
    });
    let Reply::AssetKept {
        asset: box_asset, ..
    } = box_asset
    else {
        panic!("expected AssetKept");
    };
    film.send(Command::PlaceSetPiece {
        project: film.project,
        holder: SetHolder::Shot(film.shot),
        asset: box_asset,
        name: Some("Cube".to_owned()),
        transform: Transform {
            position: metres([0.0, 0.0, -4.0]),
            ..Transform::default()
        },
    });
    let s = film.add("set_source", []);
    let st = film.add("render_set_still", []);
    let e1 = film.add("edges", []);
    film.connect((s, "set"), (st, "set"));
    film.connect((st, "depth"), (e1, "media"));
    film.set_output(e1);
    let (dag1, _) = compile_with_reuse(film);
    let key1 = dag1.nodes.iter().find(|n| n.id == st).unwrap().key;
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    let (_, reuse1) = compile_with_reuse(film);
    assert_eq!(
        reuse1.cached_outputs.get(&st),
        Some(&vec!["depth".to_owned()])
    );

    let e2 = film.add("edges", []);
    film.connect((st, "guide"), (e2, "media"));
    film.set_output(e2);
    let (dag2, _) = compile_with_reuse(film);
    let key2 = dag2.nodes.iter().find(|n| n.id == st).unwrap().key;
    assert_eq!(
        key1, key2,
        "wiring a second still pass must not change its key"
    );
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    let (_, reuse2) = compile_with_reuse(film);
    assert_eq!(
        reuse2.cached_outputs.get(&st),
        Some(&vec!["guide".to_owned(), "depth".to_owned()])
    );

    // Resolution scales down identically to Render Set: asking for 720p on 160x90
    // keeps 160x90; asking for 45p scales down to 80x45.
    let res = |h| {
        Some(ParamValue::Resolution(ResolutionChoice::Named(
            Resolution::new(h).unwrap(),
        )))
    };
    film.set_param(st, "resolution", res(720));
    let dag_same = compile_shot(film).unwrap();
    let same_node = dag_same.nodes.iter().find(|n| n.id == st).unwrap();
    assert_eq!(
        same_node.params.get("frame_size"),
        Some(&ParamValue::FrameSize(Format::new(160, 90).unwrap()))
    );
    film.set_param(st, "resolution", res(45));
    let dag_scaled = compile_shot(film).unwrap();
    let scaled_node = dag_scaled.nodes.iter().find(|n| n.id == st).unwrap();
    assert_eq!(
        scaled_node.params.get("frame_size"),
        Some(&ParamValue::FrameSize(Format::new(80, 45).unwrap()))
    );

    // Empty Set rules match Render Set: errors for depth/normals/ids, valid for guide
    // with an environment.
    let Reply::ShotCreated {
        shot: empty_shot, ..
    } = film.send(Command::CreateShot {
        project: film.project,
        scene: Some(harbour.scene),
        name: "EmptyStill".to_owned(),
        index: None,
    })
    else {
        panic!("expected ShotCreated");
    };
    film.turn_to(empty_shot);
    let es = film.add("set_source", []);
    let est = film.add("render_set_still", []);
    let ee = film.add("edges", []);
    film.connect((es, "set"), (est, "set"));
    film.connect((est, "guide"), (ee, "media"));
    film.set_output(ee);
    assert!(
        compile_shot(film).is_ok(),
        "empty Set with environment should compile for guide still"
    );
    let ee_depth = film.add("edges", []);
    film.connect((est, "depth"), (ee_depth, "media"));
    film.set_output(ee_depth);
    let errors = compile_shot(film).unwrap_err();
    assert!(
        errors.contains(&CompileError::NothingInSet { node: est }),
        "expected NothingInSet for empty Set depth still, got {errors:?}"
    );
}

fn rewire_fal_job(job: &mut Recording, endpoint: &str, made: Option<&Path>) {
    if job.exchanges[0].request.url.contains("/storage/upload") {
        job.exchanges.drain(..2);
    }
    let file = fetched_from(job);
    submit_to(std::slice::from_mut(job), endpoint, |_, _| {
        serde_json::Value::Null
    });
    for exchange in &mut job.exchanges {
        if exchange.request.body.is_some() {
            exchange.request.body = Some(Body::Encoded("whatever it asks for".to_owned()));
        }
        if exchange.request.url == file
            && let Some(made) = made
        {
            exchange.response.body = Body::of(&std::fs::read(made).unwrap());
        }
    }
}

fn png_upload_stub() -> (Recording, Vec<String>) {
    let (mut img_uploads, img_urls) = uploads(&[vec![1]]);
    for exchange in &mut img_uploads.exchanges {
        if exchange.request.method == "PUT" {
            exchange.request.body = Some(Body::Encoded("any png".to_owned()));
        }
    }
    (img_uploads, img_urls)
}

fn place_box(film: &mut Film<'_>, name: &str, position: [f64; 3]) {
    let Reply::AssetKept {
        asset: box_asset, ..
    } = film.send(Command::AddSimpleShape {
        project: film.project,
        shape: SimpleShape::Box,
    })
    else {
        panic!("expected AssetKept");
    };
    film.send(Command::PlaceSetPiece {
        project: film.project,
        holder: SetHolder::Shot(film.shot),
        asset: box_asset,
        name: Some(name.to_owned()),
        transform: Transform {
            position: metres(position),
            ..Transform::default()
        },
    });
}

/// Ticket #342: `render_set_still.guide` feeds `edges` -> `text_to_image.edges`
/// and `image_to_video.first_image`, and carries user-media consent and terms
/// (`made_from`) identically to Render Set.
#[test]
fn render_set_still_guide_feeds_edges_and_image_to_video_first_image() {
    let mut jobs = recordings(["fal/still_made"]);
    rewire_fal_job(&mut jobs[0], CONTROLLED_ENDPOINT, Some(&picture()));
    let (img_uploads, img_urls) = png_upload_stub();
    jobs.push(img_uploads);
    let loopback = Loopback::replay(jobs);

    let root = TestRoot::with_config(|config| {
        config.providers.loopback_port = Some(loopback.port());
    });
    let mut studio = InProcess::new(&root.engine);
    let studio: &mut dyn Studio = &mut studio;
    studio.request(Request::new(set("fal", KEY))).unwrap();
    let film = &mut Film::new(studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);
    // User-imported chair ensures `render_set_still` triggers `MediaConsent` when
    // feeding cloud `CONTROLLED_ENDPOINT`.
    let chair = film.import(&chair_glb());
    film.send(Command::PlaceSetPiece {
        project: film.project,
        holder: SetHolder::Shot(film.shot),
        asset: chair,
        name: Some("Chair".to_owned()),
        transform: Transform {
            position: metres([0.0, 0.0, -4.0]),
            ..Transform::default()
        },
    });

    let set_src = film.add("set_source", []);
    let still = film.add("render_set_still", []);
    let edges = film.add("edges", []);
    let prompt = film.add("prompt", [("text", ParamValue::Text(PROMPT.to_owned()))]);
    let t2i = film.add("text_to_image", []);
    let i2v = film.add(
        "image_to_video",
        [("duration", ParamValue::Rational(Rational::whole(1)))],
    );
    film.connect((set_src, "set"), (still, "set"));
    film.connect((still, "guide"), (edges, "media"));
    film.connect((prompt, "text"), (t2i, "prompt"));
    film.connect((edges, "edges"), (t2i, "edges"));
    film.connect((prompt, "text"), (i2v, "prompt"));
    film.connect((still, "guide"), (i2v, "first_image"));
    film.pin(t2i, CONTROLLED_ENDPOINT);
    film.pin(i2v, "test/image-to-video");
    film.set_output(t2i);
    film.set_output(i2v);

    let (outcome, needs) = run_accepting(film);
    assert_eq!(outcome, RunOutcome::Succeeded);
    assert!(
        needs
            .iter()
            .any(|n| matches!(n, RunNeed::MediaConsent { .. })),
        "user-media Set Piece through render_set_still must ask MediaConsent: {needs:?}"
    );
    let t2i_req = loopback
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.url.as_str().ends_with(CONTROLLED_ENDPOINT))
        .expect("expected edges-steered submission to CONTROLLED_ENDPOINT");
    let t2i_json: serde_json::Value = serde_json::from_slice(&t2i_req.body).unwrap();
    assert_eq!(t2i_json["image_url"], img_urls[0]);
    assert_eq!(t2i_json["preprocess"], "none");
}

/// Ticket #342: end-to-end test making a first image steered by Render Set still's
/// depth and a video from that first image steered by Render Set's depth, finding
/// both maps in the loopback fal requests.
#[test]
fn still_depth_steers_first_image_and_render_set_depth_steers_video_from_it() {
    let mut jobs = recordings(["fal/still_made", "fal/picture_animated"]);
    let first_image_url = fetched_from(&jobs[0]);
    rewire_fal_job(&mut jobs[0], CONTROLLED_ENDPOINT, Some(&picture()));
    rewire_fal_job(&mut jobs[1], RESTYLE_ENDPOINT, None);
    let (img_uploads, img_urls) = png_upload_stub();
    let (vid_upload, vid_url) = upload_of_a_video();
    jobs.extend([img_uploads, vid_upload]);
    let loopback = Loopback::replay(jobs);

    let root = TestRoot::with_config(|config| {
        config.providers.loopback_port = Some(loopback.port());
    });
    let mut studio = InProcess::new(&root.engine);
    let studio: &mut dyn Studio = &mut studio;
    studio.request(Request::new(set("fal", KEY))).unwrap();

    let film = &mut Film::new(studio, root.bundles(), 24, (320, 180));
    place_box(film, "Block", [0.0, -0.5, -4.0]);
    let cam = |z: f64| Camera {
        position: metres([0.0, 0.0, z]),
        rotation: [
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ZERO,
            Millionths::ONE,
        ],
        ..Camera::default()
    };
    film.send(Command::SetCamera {
        project: film.project,
        shot: film.shot,
        keys: Some(vec![
            CameraKey {
                time: Rational::ZERO,
                camera: cam(1.5),
            },
            CameraKey {
                time: Rational::whole(4),
                camera: cam(-1.5),
            },
        ]),
    });

    let set_src = film.add("set_source", []);
    let still = film.add("render_set_still", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(4))),
            ("frame_rate", ParamValue::Rational(Rational::whole(24))),
        ],
    );
    let prompt = film.add("prompt", [("text", ParamValue::Text(PROMPT.to_owned()))]);
    let first_image = film.add("text_to_image", []);
    let video = film.add(
        "image_to_video",
        [("duration", ParamValue::Rational(Rational::whole(4)))],
    );
    film.connect((set_src, "set"), (still, "set"));
    film.connect((set_src, "set"), (render, "set"));
    film.connect((prompt, "text"), (first_image, "prompt"));
    film.connect((still, "depth"), (first_image, "depth"));
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((first_image, "image"), (video, "first_image"));
    film.connect((render, "depth"), (video, "depth"));
    film.pin(first_image, CONTROLLED_ENDPOINT);
    film.pin(video, RESTYLE_ENDPOINT);
    film.set_output(video);

    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);

    let requests = loopback.requests();
    // 1. Find the Text to image request and verify it carries the uploaded still depth map.
    let t2i_req = requests
        .iter()
        .find(|r| r.method == "POST" && r.url.as_str().ends_with(CONTROLLED_ENDPOINT))
        .expect("expected submission to CONTROLLED_ENDPOINT");
    let t2i_json: serde_json::Value = serde_json::from_slice(&t2i_req.body).unwrap();
    assert_eq!(t2i_json["image_url"], img_urls[0]);
    assert_eq!(t2i_json["preprocess"], "none");

    // Verify the uploaded still PNG is a real non-empty depth map (box bright, corner black).
    let png_put = requests
        .iter()
        .find(|r| r.method == "PUT" && r.header("content-type") == Some("image/png"))
        .expect("expected PNG upload of still depth map");
    let dir = tempfile::tempdir().unwrap();
    let still_path = dir.path().join("still_depth.png");
    std::fs::write(&still_path, &png_put.body).unwrap();
    let (_, still_frames) = decode(&still_path, PixelFormat::Rgb8);
    let w = still_frames[0].width as usize;
    let h = still_frames[0].height as usize;
    let center_g = still_frames[0].data[((h / 2) * w + (w / 2)) * 3];
    let corner_g = still_frames[0].data[(2 * w + 2) * 3];
    assert_eq!(center_g, 255, "still depth center on box should be 255");
    assert_eq!(corner_g, 0, "still depth corner should be black");

    // 2. Find the Image to video request and verify it carries BOTH the first image
    //    from `text_to_image` AND the uploaded Render Set depth video.
    let i2v_req = requests
        .iter()
        .find(|r| r.method == "POST" && r.url.as_str().ends_with(RESTYLE_ENDPOINT))
        .expect("expected submission to RESTYLE_ENDPOINT");
    let i2v_json: serde_json::Value = serde_json::from_slice(&i2v_req.body).unwrap();
    assert_eq!(i2v_json["image_url"], first_image_url);
    assert_eq!(i2v_json["video_url"], vid_url);

    let uploaded_videos = copies(&loopback);
    assert_eq!(uploaded_videos.len(), 1);
    let vid_path = dir.path().join("video_depth.webm");
    std::fs::write(&vid_path, &uploaded_videos[0]).unwrap();
    let (vid_spec, vid_frames) = decode(&vid_path, PixelFormat::Rgb8);
    assert!(matches!(vid_spec, MediaSpec::Video(_)));
    let vw = vid_frames[0].width as usize;
    let vh = vid_frames[0].height as usize;
    let f0_center = vid_frames[0].data[((vh / 2) * vw + (vw / 2)) * 3];
    let flast_center = vid_frames.last().unwrap().data[((vh / 2) * vw + (vw / 2)) * 3];
    assert!(
        flast_center > f0_center + 50,
        "depth video should brighten as camera dollies in: first={f0_center}, last={flast_center}"
    );
}

/// Ticket #343: a Set that holds only splats isn't empty, and every pass of Render Set
/// and Render Set still shows them.
#[test]
fn splat_only_set_is_not_empty_and_renders_all_four_passes() {
    let splat_ply =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-3d/tests/fixtures/splat.ply");
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (160, 90));
    let harbour = Harbour::new(film);
    film.turn_to(harbour.shots[0]);

    let splat = film.import(&splat_ply);
    film.send(Command::PlaceSetPiece {
        project: film.project,
        holder: SetHolder::Shot(film.shot),
        asset: splat,
        name: Some("Cloud".to_owned()),
        transform: Transform {
            position: metres([0.0, 0.0, -3.0]),
            ..Transform::default()
        },
    });
    film.send(Command::SetCamera {
        project: film.project,
        shot: film.shot,
        keys: Some(vec![CameraKey {
            time: Rational::ZERO,
            camera: Camera {
                position: metres([0.0, 0.0, 0.0]),
                rotation: [
                    Millionths::ZERO,
                    Millionths::ZERO,
                    Millionths::ZERO,
                    Millionths::ONE,
                ],
                ..Camera::default()
            },
        }]),
    });

    let set_src = film.add("set_source", []);
    let render = film.add(
        "render_set",
        [
            ("duration", ParamValue::Rational(Rational::whole(1))),
            ("frame_rate", ParamValue::Rational(Rational::whole(4))),
        ],
    );
    let still = film.add("render_set_still", []);
    film.connect((set_src, "set"), (render, "set"));
    film.connect((set_src, "set"), (still, "set"));
    film.set_output(render);
    film.set_output(still);

    assert!(
        compile_shot(film).is_ok(),
        "a splat-only Set must not fail compile as empty"
    );
    assert_eq!(run_accepting(film).0, RunOutcome::Succeeded);
    let outputs = film.newest_take();
    assert_eq!(outputs.len(), 8, "4 video passes + 4 still passes");
    // Where there is nothing, every pass is of one colour.
    for out in &outputs {
        let Reply::AssetLocated { file, .. } = film.send(Command::LocateAsset {
            project: film.project,
            asset: out.asset,
        }) else {
            panic!("expected AssetLocated");
        };
        let (_, frames) = decode(&file, PixelFormat::Rgb8);
        assert!(
            frames[0]
                .data
                .chunks(3)
                .any(|pixel| pixel != &frames[0].data[..3]),
            "a pass of Node {} shows no splat",
            out.node
        );
    }
}
