//! Ticket #346: a still is lifted into a mesh by its depth, and shows itself again
//! through the lens that it was taken with.

mod common;

use std::path::{Path, PathBuf};

use common::TestRoot;
use common::film::Film;
use common::harbour::metres;
use common::jobs::decode;
use common::studio::InProcess;
use common::ui::UiHarness;
use studio_core::api::{Command, Reply, RunOutcome};
use studio_core::{
    AssetId, CacheKey, Camera, CameraKey, Color, ColorMeta, ColorRange, Environment,
    EnvironmentKind, Frame, MediaSpec, MediaWriter as _, Millionths, NodeId, ParamValue,
    PixelFormat, PortRef, Rational, Sensor, SetHolder, SimpleShape, Transform, YuvMatrix,
};
use studio_media::Writer;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;

/// Keeps a picture of `width` by `height` pixels, each as `color` says of where it is.
fn paint(file: &Path, (width, height): (u32, u32), color: impl Fn(u32, u32) -> [u8; 3]) -> PathBuf {
    let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
    let picture = Frame {
        pts: Rational::ZERO,
        width,
        height,
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: pixels.flat_map(|(x, y)| color(x, y)).collect(),
    };
    Writer::new().write_still(file, &picture).unwrap();
    file.to_owned()
}

/// Whether the crate in the picture is there.
fn is_crate(x: u32, y: u32) -> bool {
    (120..200).contains(&x) && (60..150).contains(&y)
}

/// A crate on a beach that goes far away. No two parts of it look the same.
fn beach(dir: &Path) -> PathBuf {
    paint(&dir.join("beach.png"), (WIDTH, HEIGHT), |x, y| {
        if is_crate(x, y) {
            [(40 + x / 2) as u8, 60, (30 + y / 2) as u8]
        } else {
            [(x / 3) as u8, (40 + y / 2) as u8, 150]
        }
    })
}

/// How near everything on the beach is.
fn nearness(dir: &Path) -> PathBuf {
    paint(&dir.join("depth.png"), (WIDTH, HEIGHT), |x, y| {
        [if is_crate(x, y) { 230 } else { y as u8 }; 3]
    })
}

fn number(value: f64) -> ParamValue {
    ParamValue::Number(Millionths::new(value).unwrap())
}

/// A Depth to mesh Node, given those Assets.
fn lifting(film: &mut Film, image: AssetId, depth: AssetId) -> NodeId {
    let node = film.add("depth_to_mesh", []);
    for (asset, port) in [(image, "image"), (depth, "depth")] {
        let source = film.add("asset_source", [("asset", ParamValue::Asset(asset))]);
        film.connect((source, "media"), (node, port));
    }
    node
}

/// What compile makes of the focal length and the subject distance of `node`, and its key.
fn compiled(film: &mut Film, node: NodeId) -> ([ParamValue; 2], CacheKey) {
    let (project, owner) = (film.project, film.owner);
    let Reply::Compiled { dag, .. } = film.send(Command::Compile { project, owner }) else {
        panic!("expected Compiled");
    };
    let node = dag.nodes.into_iter().find(|n| n.id == node).unwrap();
    let params = ["focal_length", "subject_distance"].map(|name| node.params[name].clone());
    (params, node.key)
}

/// A camera beside where the world begins, turned to its left and a little down.
fn camera() -> Camera {
    Camera {
        position: metres([3.0, 1.5, 2.0]),
        rotation: [-0.08, 0.38, 0.03, 0.92].map(|part| Millionths::new(part).unwrap()),
        focal_length: Millionths::whole(50),
        focus_distance: Millionths::whole(6),
        ..Camera::default()
    }
}

fn film_with(film: &mut Film, cameras: &[Camera]) {
    let keys = (0..).zip(cameras).map(|(second, camera)| CameraKey {
        time: Rational::whole(second),
        camera: *camera,
    });
    film.send(Command::SetCamera {
        project: film.project,
        shot: film.shot,
        keys: Some(keys.collect()),
    });
}

#[test]
fn the_lens_and_the_distance_are_those_of_the_camera_at_its_first_key() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (WIDTH, HEIGHT));
    let image = film.import(&beach(root.bundles()));
    let depth = film.import(&nearness(root.bundles()));
    let node = lifting(film, image, depth);

    // A Shot's camera is there before anybody sets it.
    let (untouched, first) = compiled(film, node);
    assert_eq!(untouched, [35.0, 4.0].map(number));

    film_with(film, &[camera()]);
    let (set, second) = compiled(film, node);
    assert_eq!(set, [50.0, 6.0].map(number));
    assert_ne!(first, second);

    // Where it is and what it does later aren't of this, and neither is what it films.
    let moved = Camera {
        position: metres([0.0, 9.0, 0.0]),
        ..camera()
    };
    let later = Camera {
        focal_length: Millionths::whole(85),
        ..camera()
    };
    film_with(film, &[moved, later]);
    let (project, shape) = (film.project, SimpleShape::Box);
    let added = film.send(Command::AddSimpleShape { project, shape });
    let Reply::AssetKept { asset, .. } = added else {
        panic!("expected AssetKept, got {added:?}");
    };
    film.send(Command::PlaceSetPiece {
        project,
        holder: SetHolder::Shot(film.shot),
        asset,
        name: None,
        transform: Transform::default(),
    });
    assert_eq!(compiled(film, node), (set, second));

    // Half as large a sensor sees half as much through the same lens, and so as much
    // as a lens twice as long.
    let small = Camera {
        sensor: Sensor {
            width: Millionths::whole(18),
            height: Millionths::whole(12),
        },
        ..camera()
    };
    film_with(film, &[small]);
    assert_eq!(compiled(film, node).0, [100.0, 6.0].map(number));

    // What somebody says themselves stays, whatever the camera is.
    film.set_param(node, "focal_length", Some(number(24.0)));
    film.set_param(node, "subject_distance", Some(number(2.5)));
    assert_eq!(compiled(film, node).0, [24.0, 2.5].map(number));
}

#[test]
fn a_cue_takes_those_of_a_new_camera() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (WIDTH, HEIGHT));
    film_with(film, &[camera()]);
    film.owner = film.create_cue("Theme", None).into();
    let image = film.import(&beach(root.bundles()));
    let depth = film.import(&nearness(root.bundles()));
    let node = lifting(film, image, depth);
    assert_eq!(compiled(film, node).0, [35.0, 4.0].map(number));
    assert_eq!(film.run(), RunOutcome::Succeeded);
}

#[test]
fn a_map_of_another_shape_is_refused() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (WIDTH, HEIGHT));
    let image = film.import(&beach(root.bundles()));
    let square = paint(&root.bundles().join("square.png"), (200, 200), |x, _| {
        [x as u8; 3]
    });
    let depth = film.import(&square);
    lifting(film, image, depth);
    let why = film.run_in_vain();
    assert!(
        why.contains("200×200") && why.contains("320×180") && why.contains("another shape"),
        "{why}"
    );
}

/// The mesh is kept and placed at the camera, which then films the picture.
#[test]
fn placed_at_the_camera_it_shows_the_picture_again() {
    let root = TestRoot::new();
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (WIDTH, HEIGHT));
    let beach = beach(root.bundles());
    let image = film.import(&beach);
    let depth = film.import(&nearness(root.bundles()));
    film_with(film, &[camera()]);
    let node = lifting(film, image, depth);
    assert_eq!(film.run(), RunOutcome::Succeeded);

    let kept = film.send(Command::KeepAsAsset {
        project: film.project,
        owner: film.owner,
        output: PortRef::new(node, "media"),
        name: Some("Beach".to_owned()),
    });
    let Reply::AssetKept { asset, .. } = kept else {
        panic!("expected AssetKept, got {kept:?}");
    };
    let spec = film.snapshot().project.asset(asset).unwrap().spec.clone();
    assert!(matches!(spec, MediaSpec::Mesh(_)), "{spec:?}");
    film.send(Command::PlaceSetPiece {
        project: film.project,
        holder: SetHolder::Shot(film.shot),
        asset,
        name: None,
        transform: Transform {
            position: camera().position,
            rotation: camera().rotation,
            ..Transform::default()
        },
    });
    let scene = film.send(Command::CreateScene {
        project: film.project,
        name: "Beach".to_owned(),
        index: None,
    });
    let Reply::SceneCreated { scene, .. } = scene else {
        panic!("expected SceneCreated, got {scene:?}");
    };
    common::harbour::move_to(film, film.shot, Some(scene));
    // So that what is left open is seen.
    film.send(Command::SetEnvironment {
        project: film.project,
        scene,
        environment: Some(Environment {
            kind: EnvironmentKind::Color(Color([Millionths::ONE; 3])),
            brightness: Millionths::ONE,
        }),
    });

    let source = film.add("set_source", []);
    let still = film.add("render_set_still", []);
    film.connect((source, "set"), (still, "set"));
    film.set_only_output(still);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let guide = film.newest_take()[0].asset;
    let project = film.project;
    let located = film.send(Command::LocateAsset {
        project,
        asset: guide,
    });
    let Reply::AssetLocated { file, .. } = located else {
        panic!("expected AssetLocated, got {located:?}");
    };

    let pixels = |file: &Path| decode(file, PixelFormat::Rgb8).1.remove(0).data;
    let (seen, picture) = (pixels(&file), pixels(&beach));
    assert_eq!(seen.len(), picture.len());
    let is_off = |(a, b): (&[u8], &[u8])| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 6);
    let pairs = seen.chunks_exact(3).zip(picture.chunks_exact(3));
    let off = Vec::from_iter((0..).zip(pairs).filter(|(_, pair)| is_off(*pair)));
    // Nothing but the outline of the crate, where the mesh is open, is another.
    let outline = 2 * (80 + 90) * 2;
    assert!(off.len() <= outline, "{} pixels are off", off.len());
    for (at, pair) in &off {
        let (x, y) = (at % WIDTH, at / WIDTH);
        let near = |x: u32| x.saturating_sub(2)..=x + 2;
        let around = near(x).flat_map(|x| near(y).map(move |y| is_crate(x, y)));
        let around = Vec::from_iter(around);
        assert!(
            around.contains(&true) && around.contains(&false),
            "{pair:?} at {x}, {y}"
        );
    }
    assert!(!off.is_empty(), "the mesh is open around the crate");
}

#[test]
fn the_inspector_says_what_the_camera_makes_of_them() {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let shot = ui.root.create_shot(project, None, "Lighthouse").unwrap();
    let node = ui.root.add_node(project, shot, "depth_to_mesh", []);
    for (file, port) in [
        (beach(ui.root.bundles()), "image"),
        (nearness(ui.root.bundles()), "depth"),
    ] {
        let asset = ParamValue::Asset(ui.root.import(project, file));
        let source = ui
            .root
            .add_node(project, shot, "asset_source", [("asset", asset)]);
        ui.root
            .connect(project, shot, (source, "media"), (node, port));
    }
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Shot");
    ui.click("Lighthouse");
    ui.settle();
    let header = ui.painted_at(&format!("Depth to mesh #{node}"))[0].center();
    ui.click_at(header);
    ui.settle();
    assert!(ui.mentions("0 mm: as much as the camera sees"));
    assert!(ui.mentions("35 mm now"));
    assert!(ui.mentions("4 m now"));
}
