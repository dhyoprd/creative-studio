//! Ticket #79: the Preview Viewport of the desktop workspace shows the
//! latest Preview of the selected Shot's Run, letterboxed to the primary
//! Format's aspect, on the textures of `studio-render`'s registry.
//!
//! A Test Tint graph is run through the API, and what the viewport shows is
//! read back from the registry's ring texture: the test Provider stamps
//! every frame it makes, so the stamp says which frame it is looking at.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::blob;
use common::shot::Shot;
use common::ui::UiHarness;
use egui::Shape;
use studio_core::api::{Command, Reply};
use studio_core::{
    FrameRequest, MediaReader, MediaSpec, PixelFormat, ProjectId, ShotId, Take, TakeId,
};
use studio_media::{Decoding, Reader};
use studio_ml::test_provider::{Stamp, read_stamp};

/// `frame` with the Test Tint undone: it halves green and blue, which leaves
/// the stamp's brighter cells too dim for `read_stamp` to tell from the dark
/// ones.
fn untinted(mut frame: studio_core::Frame) -> studio_core::Frame {
    for pixel in frame.data.chunks_exact_mut(4) {
        pixel[1] = pixel[1].saturating_mul(2);
        pixel[2] = pixel[2].saturating_mul(2);
    }
    frame
}

/// The primary Format of the projects `TestRoot` creates.
const FORMAT: (f32, f32) = (1080.0, 1920.0);

struct Scene {
    ui: UiHarness<'static>,
    project: ProjectId,
    shot: ShotId,
    other: ShotId,
    bundle: std::path::PathBuf,
}

/// A project of two Shots, opened in the workspace: "Lighthouse", whose Test
/// Tint is its Output Node, and an empty "Harbour". The Shot preset is open.
fn open_workspace() -> Scene {
    let mut ui = UiHarness::open();
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let (shot, video) = {
        let lighthouse = Shot::in_project(&ui.root, project);
        (lighthouse.shot, lighthouse.video)
    };
    let tint = ui.root.add_node(project, shot, "test_tint", []);
    ui.root
        .connect(project, shot, (video, "video"), (tint, "frames"));
    ui.root.set_output(project, shot, tint);
    let other = ui.root.create_shot(project, None, "Harbour").unwrap();

    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    let project = ui.engine_project().0;
    ui.click("Shot");
    Scene {
        ui,
        project,
        shot,
        other,
        bundle,
    }
}

impl Scene {
    fn run(&self) {
        self.ui.root.run(self.project, self.shot, None).unwrap();
    }

    /// Runs frames until the viewport shows a Preview.
    fn until_previewed(&mut self) -> studio_core::FrameStreamId {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.ui.settle();
            if let Some(stream) = self.ui.harness.state().previewed_stream() {
                return stream;
            }
            assert!(Instant::now() < deadline, "the viewport never showed one");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for the Run to finish and select a Take other than `previous`,
    /// returning the new selected Take's id.
    fn wait_new_take(&mut self, previous: Option<TakeId>) -> TakeId {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Reply::Takes { selected, .. } = self
                .ui
                .root
                .send(Command::ListTakes {
                    project: self.project,
                    owner: self.shot.into(),
                })
                .expect("list takes")
                && selected.is_some()
                && selected != previous
            {
                return selected.expect("a new Take is selected");
            }
            self.ui.settle();
            assert!(Instant::now() < deadline, "the Run never selected a Take");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Lets a Run's auto playback register its ring and stops it, then waits
    /// until no more stream registrations arrive for longer than a Take can
    /// play, so drawing more frames cannot race an asynchronous registration.
    fn settle_playback(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut last = self.ui.harness.state().texture_registrations();
        let mut quiet_since = Instant::now();
        loop {
            self.ui.settle();
            self.ui.harness.run_ok();
            if let Some(stream) = self.ui.harness.state().playback_stream() {
                // Already-ended playback returns PlaybackNotRunning; either
                // way no later stream should register after it is stopped.
                let _ = self.ui.root.send(Command::StopPlayback {
                    project: self.project,
                    stream,
                });
            }
            let registrations = self.ui.harness.state().texture_registrations();
            if registrations != last {
                last = registrations;
                quiet_since = Instant::now();
            } else if quiet_since.elapsed() >= Duration::from_millis(700) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the Run's streams never stopped registering"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The stamp of the first frame of the selected Take's first Asset, the
    /// Text-to-video Node's video: the Tint's input.
    fn take_stamp(&self) -> Option<Stamp> {
        // The Preview comes while the Run is still going.
        let deadline = Instant::now() + Duration::from_secs(60);
        let (takes, selected) = loop {
            let Reply::Takes { takes, selected } = self
                .ui
                .root
                .send(Command::ListTakes {
                    project: self.project,
                    owner: self.shot.into(),
                })
                .unwrap()
            else {
                panic!("expected Takes");
            };
            if selected.is_some() {
                break (takes, selected);
            }
            assert!(Instant::now() < deadline, "the Run never yielded a Take");
            std::thread::sleep(Duration::from_millis(5));
        };
        let take: &Take = takes.iter().find(|t| Some(t.id) == selected).unwrap();
        let assets = self.ui.root.snapshot(self.project).project.assets;
        let asset = assets
            .iter()
            .find(|a| a.id == take.outputs[0].asset)
            .unwrap();
        let reader = Reader::new(Decoding::Software);
        let file = blob(Path::new(&self.bundle), &asset.blob.to_hex());
        let mut stream = reader
            .open(&file, FrameRequest::new(PixelFormat::Rgb8))
            .unwrap();
        assert!(matches!(stream.spec(), MediaSpec::Video(_)));
        read_stamp(&stream.next_frame().unwrap().unwrap())
    }

    /// The rects of the pictures drawn from textures that studio-render made.
    fn pictures(&self) -> Vec<egui::Rect> {
        fn collect(shape: &Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
                Shape::Mesh(mesh) if matches!(mesh.texture_id, egui::TextureId::User(_)) => {
                    out.push(mesh.calc_bounds());
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in &self.ui.harness.output().shapes {
            collect(&clipped.shape, &mut found);
        }
        found
    }
}

#[test]
fn the_viewport_shows_the_frame_the_selected_shots_run_previewed() {
    let mut scene = open_workspace();
    scene.ui.click("Lighthouse");
    assert!(scene.ui.has("Nothing to play"));

    scene.run();
    let stream = scene.until_previewed();

    assert!(!scene.ui.has("Nothing to play"));
    let shown = scene.ui.root.previews.read_back(stream).expect("a Frame");
    let stamp = read_stamp(&untinted(shown)).expect("the test Provider's stamp, through the Tint");
    assert_eq!(stamp.frame, 0, "the first Frame is the one previewed");
    assert_eq!(Some(stamp), scene.take_stamp());
}

#[test]
fn the_picture_is_letterboxed_to_the_primary_formats_aspect() {
    let mut scene = open_workspace();
    scene.ui.click("Lighthouse");
    scene.run();
    scene.until_previewed();
    scene.ui.harness.run_ok();

    let [picture] = scene.pictures().try_into().expect("one picture");
    let aspect = picture.width() / picture.height();
    assert!(
        (aspect - FORMAT.0 / FORMAT.1).abs() < 0.01,
        "{picture:?} is not 9:16"
    );
}

#[test]
fn the_viewport_follows_the_selected_shot() {
    let mut scene = open_workspace();
    scene.ui.click("Lighthouse");
    scene.run();
    scene.until_previewed();

    scene.ui.click("Harbour");
    assert_eq!(
        scene.ui.harness.state().selection().shot(),
        Some(scene.other)
    );
    assert!(scene.ui.has("Nothing to play"), "Harbour was never run");
    assert_eq!(scene.ui.harness.state().previewed_stream(), None);

    scene.ui.click("Lighthouse");
    assert!(!scene.ui.has("Nothing to play"));
    assert!(scene.ui.harness.state().previewed_stream().is_some());
}

#[test]
fn each_ring_texture_is_registered_with_egui_once_however_often_it_runs() {
    let mut scene = open_workspace();
    scene.ui.click("Lighthouse");
    assert_eq!(scene.ui.harness.state().texture_registrations(), 0);

    scene.run();
    let first = scene.until_previewed();
    let first_take = scene.wait_new_take(None);
    // A Run may show its Preview and also auto-start playback on a stream
    // of its own; let both register their rings of three before checking
    // that drawing more frames does not register anything again.
    scene.settle_playback();
    for _ in 0..5 {
        scene.ui.harness.run_ok();
    }
    let registered = scene.ui.harness.state().texture_registrations();
    assert!(
        registered > 0 && registered % 3 == 0,
        "each shown stream registers a ring of three textures, got {registered}"
    );
    for _ in 0..5 {
        scene.ui.harness.run_ok();
    }
    assert_eq!(
        scene.ui.harness.state().texture_registrations(),
        registered,
        "drawing more frames re-registered textures"
    );

    // A new prompt makes new Frames, previewed on a stream of their own.
    let prompt = scene
        .ui
        .root
        .snapshot(scene.project)
        .project
        .storyboard
        .shot(scene.shot)
        .unwrap()
        .graph
        .nodes
        .iter()
        .find(|node| node.node_type.0 == "prompt")
        .unwrap()
        .id;
    scene
        .ui
        .root
        .apply(Command::SetParam {
            project: scene.project,
            owner: scene.shot.into(),
            node: prompt,
            name: "text".to_owned(),
            value: Some(studio_core::ParamValue::Text(
                "A harbour at dawn".to_owned(),
            )),
        })
        .unwrap();
    scene.run();
    let deadline = Instant::now() + Duration::from_secs(60);
    while scene.ui.harness.state().previewed_stream() == Some(first) {
        scene.ui.settle();
        assert!(Instant::now() < deadline, "no new Preview");
        std::thread::sleep(Duration::from_millis(5));
    }
    scene.wait_new_take(Some(first_take));
    // Let the new Preview and any playback stream the Run starts register
    // their rings, then check that no further frame registers anything.
    scene.settle_playback();
    for _ in 0..5 {
        scene.ui.harness.run_ok();
    }
    let reregistered = scene.ui.harness.state().texture_registrations();
    let added = reregistered - registered;
    assert!(
        added > 0 && added % 3 == 0 && added <= 6,
        "a new Preview and at most one playback stream add at most two rings of three, got {added} more"
    );
    for _ in 0..5 {
        scene.ui.harness.run_ok();
    }

    // Old streams are not registered again by every frame drawn.
    assert_eq!(
        scene.ui.harness.state().texture_registrations(),
        reregistered,
        "drawing more frames re-registered new streams"
    );
}
