//! Ticket #195: the Inspector shows a Shot's virtual camera in numbers, and on
//! each video Node what its Endpoint makes of it. Results are read back from
//! the engine through the API.

mod common;

use common::TestRoot;
use common::ui::UiHarness;
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::Command;
use studio_core::{
    CAMERA_FIT_PARAM, CameraFit, CameraKey, CameraMove, CameraPath, EndpointId, Millionths,
    MoveDirection, NodeId, ParamValue, ProjectId, Rational, Sensor, ShotId,
};
use studio_ml::test_provider::{CAMERA_MOVES_ENDPOINT, CAMERA_PATH_ENDPOINT};

struct Film {
    ui: UiHarness<'static>,
    project: ProjectId,
    shot: ShotId,
    video: NodeId,
}

/// A Shot "Lighthouse" whose camera feeds an Image to video Node of 2 seconds,
/// and tilts and dollies in over the first two. Its Node Graph is in front.
fn open() -> Film {
    let root = TestRoot::with_config(|config| config.providers.test_provider.steered = true);
    let mut ui = UiHarness::restored_in(root, None);
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let shot = ui.root.create_shot(project, None, "Lighthouse").unwrap();
    let text = ParamValue::Text("A lighthouse".to_owned());
    let prompt = ui.root.add_node(project, shot, "prompt", [("text", text)]);
    let length = ParamValue::Rational(Rational::whole(2));
    let still = ui.root.add_node(project, shot, "text_to_image", []);
    let video = (ui.root).add_node(project, shot, "image_to_video", [("duration", length)]);
    let set = ui.root.add_node(project, shot, "set_source", []);
    (ui.root).connect(project, shot, (prompt, "text"), (still, "prompt"));
    (ui.root).connect(project, shot, (prompt, "text"), (video, "prompt"));
    (ui.root).connect(project, shot, (still, "image"), (video, "first_image"));
    (ui.root).connect(project, shot, (set, "camera"), (video, "camera"));
    let change = |direction, amount| CameraMove {
        direction,
        amount: Millionths::new(amount).unwrap(),
        start: Rational::ZERO,
        end: Rational::whole(2),
    };
    let moves = vec![
        change(MoveDirection::DollyIn, 2.0),
        change(MoveDirection::TiltUp, 10.0),
    ];
    let directed = Command::ApplyCameraMoves {
        project,
        shot,
        moves,
    };
    ui.root.apply(directed).unwrap();
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    let project = ui.engine_project().0;
    ui.click("Shot");
    ui.click("Lighthouse");
    // A Node is drawn once the canvas has measured it.
    ui.harness.run_ok();
    Film {
        ui,
        project,
        shot,
        video,
    }
}

/// Whether `text` is somewhere, be it more than once.
fn says(ui: &UiHarness, text: &str) -> bool {
    ui.harness.query_all_by_label_contains(text).count() > 0
}

impl Film {
    fn camera(&self) -> CameraPath {
        let snapshot = self.ui.root.snapshot(self.project);
        let shot = snapshot.project.storyboard.shot(self.shot).unwrap();
        shot.set.camera.clone()
    }

    fn select(&mut self, node: &str) {
        let found = self.ui.painted_at(node);
        assert_eq!(found.len(), 1, "{node:?} is drawn {} times", found.len());
        self.ui.click_at(found[0].center());
    }

    /// Types `text` into the box labelled `label`, and lets go of it.
    fn fill(&mut self, label: &str, text: &str) {
        let field = self.ui.harness.get_by_label(label);
        field.scroll_to_me();
        field.focus();
        self.ui.settle();
        self.ui.harness.get_by_label(label).type_text(text);
        self.ui.settle();
        self.ui.harness.key_press(egui::Key::Enter);
        self.ui.settle();
    }

    fn shown(&self, label: &str) -> String {
        let field = self.ui.harness.get_by_label(label);
        field.accesskit_node().value().unwrap_or_default()
    }

    fn pin(&mut self, endpoint: &str) {
        let pin = Command::PinEndpoint {
            project: self.project,
            owner: self.shot.into(),
            node: self.video,
            endpoint: Some(EndpointId(endpoint.to_owned())),
        };
        self.ui.root.apply(pin).unwrap();
        self.ui.settle();
    }
}

/// The numbers are those at the Set Viewport's playhead, where a change makes
/// a key or changes the one there.
#[test]
fn the_cameras_numbers_are_changed_at_the_playhead() {
    let mut film = open();
    let before = film.camera();
    film.select("Set source #4");
    assert_eq!(film.shown("Camera focal length"), "35");
    assert_eq!(film.shown("Camera focus distance"), "4");
    assert_eq!(film.shown("Camera f-stop"), "none");
    assert_eq!(film.shown("Camera position y"), "1.6");
    assert!(film.ui.mentions("Also the distance to the subject"));

    film.fill("Camera focal length", "50");
    let lens = film.camera();
    let mut expected = before.keys()[0];
    expected.camera.focal_length = Millionths::new(50.0).unwrap();
    assert_eq!(lens.keys(), [expected, before.keys()[1]]);

    // Between two keys.
    film.ui.click("Set Viewport");
    let strip = film.ui.harness.get_by_label_contains("Camera time").rect();
    film.ui
        .click_at(egui::pos2(strip.center().x, strip.top() + 6.0));
    let time = Rational::whole(1);
    let there = lens.at(time);
    film.fill("Camera f-stop", "2.8");
    let mut camera = there;
    camera.f_stop = Millionths::new(2.8);
    let expected = lens.with(CameraKey { time, camera }).unwrap();
    assert_eq!(film.camera(), expected);
    assert_eq!(expected.keys().len(), 3);

    // Turned by one angle, it keeps the others.
    film.fill("Camera pan", "30");
    let turned = film.camera().at(time).angles();
    assert!((turned.pan - 30.0).abs() < 1e-3, "{turned:?}");
    assert!((turned.tilt - there.angles().tilt).abs() < 1e-3);
    assert!(turned.roll.abs() < 1e-3);

    // What no camera can have is refused, and said.
    let sound = film.camera();
    film.fill("Camera focal length", "0");
    assert!(film.ui.mentions("a focal length that isn't positive"));
    film.fill("Camera focus distance", "near");
    assert!(film.ui.mentions("“near” is not a number"));
    assert_eq!(film.camera(), sound);

    for undone in [&expected, &lens, &before] {
        film.ui.command(egui::Key::Z);
        assert_eq!(film.camera(), *undone);
    }
}

#[test]
fn the_sensor_is_one_for_the_whole_path() {
    let mut film = open();
    let before = film.camera();
    film.select("Set source #4");
    film.ui.harness.get_by_label("Camera sensor").scroll_to_me();
    film.ui.settle();
    film.ui.click("Camera sensor");
    film.ui.click("Super 35, 24.89×18.66 mm");

    let side = |value| Millionths::new(value).unwrap();
    let sensor = Sensor {
        width: side(24.89),
        height: side(18.66),
    };
    let path = film.camera();
    assert_eq!(path, before.with_sensor(sensor).unwrap());
    assert!(path.keys().iter().all(|key| key.camera.sensor == sensor));

    film.ui.command(egui::Key::Z);
    assert_eq!(film.camera(), before);
}

#[test]
fn a_video_node_says_what_its_endpoint_makes_of_the_camera() {
    let mut film = open();
    film.select("Image to video #3");
    let whole = "The Endpoint takes the camera's path and lens.";
    film.ui.wait_until("its form", |ui| ui.has(whole));
    assert!(film.ui.has("Nothing of it is lost."));
    assert!(film.ui.has(&format!("Goes to {CAMERA_PATH_ENDPOINT}")));

    film.pin(CAMERA_MOVES_ENDPOINT);
    let named = "The Endpoint takes Camera Moves by name.";
    film.ui.wait_until("the other form", |ui| ui.has(named));
    assert!(film.ui.has("Lost: exact amounts and timing"));
    let tilt = "Lost: the tilt up, which it has no name for";
    assert!(film.ui.has(tilt));

    film.ui.click("Param camera_fit");
    film.ui.click("Camera fit exact");
    let snapshot = film.ui.root.snapshot(film.project);
    let shot = snapshot.project.storyboard.shot(film.shot).unwrap();
    let node = shot.graph.node(film.video).unwrap();
    let exact = ParamValue::CameraFit(CameraFit::Exact);
    assert_eq!(node.params.get(CAMERA_FIT_PARAM), Some(&exact));
    let why = "ould lose this of the camera: the tilt up, which it has no name for";
    film.ui.wait_until("why not", |ui| says(ui, why));
    assert!(!film.ui.has(named));

    // With no pin, what follows it whole is left, and the rest are listed.
    let unpin = Command::PinEndpoint {
        project: film.project,
        owner: film.shot.into(),
        node: film.video,
        endpoint: None,
    };
    film.ui.root.apply(unpin).unwrap();
    film.ui.settle();
    film.ui.wait_until("its form", |ui| ui.has(whole));

    // Nothing follows it past the clip's end, so it says why of each.
    let late = CameraMove {
        direction: MoveDirection::PanLeft,
        amount: Millionths::new(20.0).unwrap(),
        start: Rational::whole(2),
        end: Rational::whole(3),
    };
    let directed = Command::ApplyCameraMoves {
        project: film.project,
        shot: film.shot,
        moves: vec![late],
    };
    film.ui.root.apply(directed).unwrap();
    film.ui.settle();
    let why = "what comes after the video ends, at 2 s";
    (film.ui).wait_until("why none is left", |ui| says(ui, why));
    assert!(says(&film.ui, CAMERA_PATH_ENDPOINT));
}

/// Without a camera there is nothing to choose.
#[test]
fn a_node_without_a_camera_has_no_camera_fit() {
    let mut film = open();
    film.select("Image to video #3");
    assert!(film.ui.has("Param camera_fit"));
    let graph = film.ui.root.snapshot(film.project);
    let shot = graph.project.storyboard.shot(film.shot).unwrap();
    let wire = (shot.graph.connections.iter())
        .find(|wire| wire.to.port == "camera")
        .unwrap();
    let cut = Command::Disconnect {
        project: film.project,
        owner: film.shot.into(),
        from: wire.from.clone(),
        to: wire.to.clone(),
    };
    film.ui.root.apply(cut).unwrap();
    film.ui.settle();
    assert!(!film.ui.has("Param camera_fit"));
}

/// The strip is as long as the clip, and marks what comes after it.
#[test]
fn the_strip_is_as_long_as_the_longest_clip() {
    let mut film = open();
    film.ui.click("Set Viewport");
    let end = |film: &mut Film| {
        let strip = film.ui.harness.get_by_label_contains("Camera time").rect();
        let at = egui::pos2(strip.right() - 9.0, strip.top() + 6.0);
        film.ui.click_at(at);
        let strip = film.ui.harness.get_by_label_contains("Camera time");
        strip.accesskit_node().label().unwrap()
    };
    let after = "After the video's end";
    assert_eq!(end(&mut film), "Camera time 00:00:02:00");
    assert!(!film.ui.mentions(after));

    let duration = |film: &mut Film, length| {
        let set = Command::SetParam {
            project: film.project,
            owner: film.shot.into(),
            node: film.video,
            name: "duration".to_owned(),
            value: Some(ParamValue::Rational(Rational::whole(length))),
        };
        film.ui.root.apply(set).unwrap();
        film.ui.settle();
    };
    duration(&mut film, 4);
    film.ui.wait_until("the longer clip", |ui| {
        ui.harness
            .query_by_label("Camera time 00:00:02:00")
            .is_some()
    });
    assert_eq!(end(&mut film), "Camera time 00:00:04:00");
    duration(&mut film, 1);
    film.ui.wait_until("the mark", |ui| ui.mentions(after));
    assert_eq!(end(&mut film), "Camera time 00:00:02:00", "the last key");
}
