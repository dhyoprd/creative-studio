//! Ticket #340: filming a Set as a depth video, feeding it into Image to video,
//! and checking its depths, keys, params, progress, cancellation, consent and
//! provenance through the Command/Event API.

mod common;

use std::path::{Path, PathBuf};

use common::TestRoot;
use common::fal::{PROMPT, RESTYLE_ENDPOINT, copies, picture, upload_of_a_video, uploads};
use common::film::Film;
use common::harbour::{Harbour, metres, placed, placing};
use common::jobs::decode;
use common::secrecy::{KEY, set};
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, Reply, Request, RunOutcome};
use studio_core::{
    Camera, CameraKey, CompileError, ControlKind, DepthRange, Environment, EnvironmentKind, Error,
    Format, MediaReader, MediaSpec, Millionths, NodeId, ParamValue, PixelFormat, PortRef, Rational,
    Resolution, ResolutionChoice, RunAcceptance, RunNeed, SetHolder, SetPieceChange, SimpleShape,
    Transform,
};
use studio_media::{Decoding, Reader};
use studio_ml::loopback::{Fault, Loopback};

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
