//! The Assets panel of the desktop workspace (#78): importing media from a
//! dialog or by dropping files on the window, listing what the project
//! holds, and dragging an Asset into the Node Graph. Every gesture is driven
//! through the headless UI, and its result is read back from the engine
//! through the API snapshot, never from what the panel shows.

mod common;

use std::path::{Path, PathBuf};

use common::TestRoot;
use common::ui::UiHarness;
use egui::vec2;
use studio_core::api::{Command, Reply};
use studio_core::{Asset, AssetId, Node, ParamValue, ProjectId};

/// The MediaReader contract suite's fixtures, shared with `studio-media`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../studio-media/tests/fixtures")
        .join(name)
}

/// Opens a project in the workspace after `setup` has built it through the
/// engine, as a project the user made earlier.
fn open_project(ui: &mut UiHarness, setup: impl FnOnce(&TestRoot, ProjectId)) {
    let (project, bundle, _) = ui.root.create("Pilot", "");
    setup(&ui.root, project);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    assert!(ui.has("Scenes"), "the project did not show");
}

fn import(root: &TestRoot, project: ProjectId, name: &str) -> AssetId {
    match root.send(Command::ImportMedia {
        project,
        path: fixture(name),
    }) {
        Ok(Reply::AssetImported { asset, .. }) => asset,
        other => panic!("expected AssetImported, got {other:?}"),
    }
}

/// What the engine holds of the open project's Assets.
fn assets(ui: &UiHarness) -> Vec<Asset> {
    ui.engine_project().1.project.assets
}

/// A window with a project holding no Assets.
fn empty() -> UiHarness<'static> {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |_, _| {});
    ui
}

/// A file the window system says was let go over the window.
#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|error| error.to_string())
    }
}

/// Lets go of files over the window, as the desktop does.
fn drop_files(ui: &mut UiHarness, paths: &[PathBuf]) {
    for path in paths {
        let file = std::sync::Arc::new(Dropped(path.clone()));
        ui.harness.input_mut().dropped_files.push(file);
    }
    ui.harness.step();
    ui.settle();
}

#[test]
fn it_lists_a_video_with_its_kind_size_duration_and_frame_rate() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "counter-h264.mp4");
    });

    assert!(ui.has("counter-h264.mp4"));
    assert!(ui.has("Video"));
    assert!(ui.has("64 × 48"));
    assert!(ui.has("1.00 s"));
    assert!(ui.has("29.97 fps"));
    assert!(ui.has("No sound"));
}

#[test]
fn it_lists_a_video_with_the_length_sample_rate_and_channels_of_its_sound() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "counter-sound.webm");
    });

    assert!(ui.has("Video"));
    assert!(ui.has("1.00 s"));
    assert!(ui.has("Sound"));
    assert!(ui.has("1.50 s"), "it outlasts the picture");
    assert!(ui.has("48 kHz"));
    assert!(ui.has("Mono"));
    assert!(!ui.mentions("No sound"));
}

#[test]
fn it_lists_a_picture_brighter_than_a_screen_like_any_other() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "bright.hdr");
    });

    for text in ["bright.hdr", "Image", "64 × 48"] {
        assert!(ui.has(text), "{text}");
    }
}

#[test]
fn it_lists_a_splat_with_its_count_degree_and_size_and_warns_of_a_heavy_one() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "../../../studio-3d/tests/fixtures/splat.ply");
    });
    for text in ["Splat", "5 Gaussians", "degree 3", "1.50 × 2.00 × 4.50 m"] {
        assert!(ui.has(text), "{text}");
    }
    assert!(!ui.has("Heavy"));

    drop_files(
        &mut ui,
        &[fixture("../../../studio-3d/tests/fixtures/splat-heavy.spz")],
    );

    assert!(ui.has("1,000,001 Gaussians"));
    assert!(ui.has("Heavy"));
}

#[test]
fn it_lists_a_still_with_its_kind_and_size_but_no_duration_or_frame_rate() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "quadrants.png");
    });

    assert!(ui.has("quadrants.png"));
    assert!(ui.has("Image"));
    assert!(ui.has("64 × 48"));
    assert!(!ui.mentions(" fps"));
    assert!(!ui.mentions(".00 s"));
}

#[test]
fn it_lists_audio_with_its_kind_duration_sample_rate_and_channels() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "tone-cover.mp3");
    });

    assert!(ui.has("tone-cover.mp3"));
    assert!(ui.has("Audio"));
    assert!(ui.has("0.25 s"));
    assert!(ui.has("44.1 kHz"));
    assert!(ui.has("Stereo"));
    assert!(!ui.mentions(" × "), "sound has no size");
    assert!(!ui.mentions(" fps"));
}

#[test]
fn it_lists_every_asset() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "counter-h264.mp4");
        import(root, project, "quadrants.png");
        import(root, project, "quadrants.jpg");
    });

    for name in ["counter-h264.mp4", "quadrants.png", "quadrants.jpg"] {
        assert!(ui.has(name), "{name} is not listed");
    }
}

#[test]
fn files_picked_in_the_import_dialog_become_assets() {
    let mut ui = empty();
    ui.dialogs
        .answer_files(&[fixture("counter-h264.mp4"), fixture("quadrants.png")]);

    ui.click("Import…");

    let names: Vec<_> = assets(&ui).into_iter().map(|asset| asset.name).collect();
    assert_eq!(names, ["counter-h264.mp4", "quadrants.png"]);
    assert!(ui.has("counter-h264.mp4"), "the new Asset is listed");
    assert_eq!(ui.dialogs.asked().last().unwrap(), "Import media");
}

#[test]
fn a_cancelled_import_dialog_changes_nothing() {
    let mut ui = empty();
    let before = ui.engine_project().1.revision;

    ui.click("Import…");

    assert!(assets(&ui).is_empty());
    assert_eq!(ui.engine_project().1.revision, before);
}

#[test]
fn files_dropped_on_the_window_become_assets() {
    let mut ui = empty();

    drop_files(
        &mut ui,
        &[fixture("quadrants.jpg"), fixture("counter-vp9.webm")],
    );

    let names: Vec<_> = assets(&ui).into_iter().map(|asset| asset.name).collect();
    assert_eq!(names, ["quadrants.jpg", "counter-vp9.webm"]);
    assert!(ui.has("counter-vp9.webm"));
}

#[test]
fn an_unsupported_file_shows_its_typed_error_and_creates_no_asset() {
    let mut ui = empty();
    let notes = ui.root.bundles().join("notes.txt");
    std::fs::write(&notes, "not media").unwrap();
    let before = ui.engine_project().1.revision;

    drop_files(&mut ui, &[notes]);

    assert!(assets(&ui).is_empty());
    assert_eq!(ui.engine_project().1.revision, before);
    ui.wait_until("the unsupported media notice", |ui| {
        ui.mentions("not a supported image, video, audio or 3D file")
    });
}

#[test]
fn an_unreadable_file_shows_its_typed_error_and_creates_no_asset() {
    let mut ui = empty();
    let missing = ui.root.bundles().join("gone.mp4");

    drop_files(&mut ui, &[missing]);

    assert!(assets(&ui).is_empty());
    assert!(ui.mentions("Importing the media failed"));
    assert!(ui.mentions("gone.mp4"));
}

#[test]
fn one_bad_file_among_good_ones_does_not_stop_the_rest() {
    let mut ui = empty();
    let missing = ui.root.bundles().join("gone.mp4");

    drop_files(
        &mut ui,
        &[fixture("quadrants.png"), missing, fixture("quadrants.jpg")],
    );

    let names: Vec<_> = assets(&ui).into_iter().map(|asset| asset.name).collect();
    assert_eq!(names, ["quadrants.png", "quadrants.jpg"]);
}

#[test]
fn files_dropped_with_no_project_open_say_why_nothing_happened() {
    let mut ui = UiHarness::open();

    drop_files(&mut ui, &[fixture("quadrants.png")]);

    assert!(ui.mentions("to import media into"));
}

/// Where the Node Graph's canvas is, below its header.
fn canvas(ui: &UiHarness) -> egui::Pos2 {
    ui.rect("Node Graph").center() + vec2(0.0, 120.0)
}

fn nodes(ui: &UiHarness) -> Vec<Node> {
    let storyboard = ui.engine_project().1.project.storyboard;
    storyboard
        .unplaced
        .iter()
        .chain(storyboard.scenes.iter().flat_map(|scene| &scene.shots))
        .flat_map(|shot| shot.graph.nodes.clone())
        .collect()
}

#[test]
fn dragging_an_asset_into_the_node_graph_adds_an_asset_source_node_set_to_it() {
    let mut ui = UiHarness::open();
    let mut asset = None;
    open_project(&mut ui, |root, project| {
        asset = Some(import(root, project, "counter-h264.mp4"));
        root.create_shot(project, None, "Lighthouse").unwrap();
    });
    ui.click("Lighthouse");

    let at = canvas(&ui);
    ui.drag_to("counter-h264.mp4", at);

    let [node] = nodes(&ui).try_into().expect("one Node");
    assert_eq!(node.node_type.0, "asset_source");
    assert_eq!(
        node.params.get("asset"),
        Some(&ParamValue::Asset(asset.unwrap()))
    );
}

#[test]
fn an_asset_let_go_outside_the_node_graph_adds_nothing() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "counter-h264.mp4");
        root.create_shot(project, None, "Lighthouse").unwrap();
    });
    ui.click("Lighthouse");

    let elsewhere = ui.rect("Storyboard").center() + vec2(0.0, 200.0);
    ui.drag_to("counter-h264.mp4", elsewhere);

    assert!(nodes(&ui).is_empty());
}

#[test]
fn an_asset_dragged_with_no_shot_selected_adds_nothing() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        import(root, project, "counter-h264.mp4");
    });

    let at = canvas(&ui);
    ui.drag_to("counter-h264.mp4", at);

    assert!(nodes(&ui).is_empty());
}
