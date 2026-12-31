//! The Inspector of the desktop workspace (#76): every gesture is driven
//! through the headless UI, and its result is read back from the engine
//! through the API snapshot, never from what the panel shows.

mod common;

use common::TestRoot;
use common::ui::UiHarness;
use egui::{Key, Pos2};
use egui_kittest::kittest::Queryable;
use studio_core::api::Command;
use studio_core::{
    AssetId, EndpointId, Millionths, Node, NodeId, NodePin, ParamValue, Place, ProjectId, Rational,
    Share, ShotId, Storyboard, Strength,
};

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

/// A Shot "Lighthouse" with a prompt feeding a Text-to-video Node.
fn wired(root: &TestRoot, project: ProjectId) -> (ShotId, NodeId, NodeId) {
    let shot = root.create_shot(project, None, "Lighthouse").unwrap();
    let prompt = root.add_node(project, shot, "prompt", []);
    let video = root.add_node(project, shot, "text_to_video", []);
    root.connect(project, shot, (prompt, "text"), (video, "prompt"));
    (shot, prompt, video)
}

/// Opens the Shot preset and selects the Shot "Lighthouse".
fn select_the_shot(ui: &mut UiHarness) {
    ui.click("Shot");
    ui.click("Lighthouse");
    // A Node is drawn once the canvas has measured it.
    ui.harness.run_ok();
}

/// Where the Node titled `title` is drawn, on its header.
fn header(ui: &UiHarness, title: &str) -> Pos2 {
    let found = ui.painted_at(title);
    assert_eq!(found.len(), 1, "{title:?} is drawn {} times", found.len());
    found[0].center()
}

/// Selects the Node titled `title` by clicking it on the canvas.
fn select_node(ui: &mut UiHarness, title: &str) {
    let at = header(ui, title);
    ui.click_at(at);
}

/// The Node `id` of the only Shot the engine holds.
fn node(ui: &UiHarness, id: NodeId) -> Node {
    let storyboard: Storyboard = ui.engine_project().1.project.storyboard;
    let shot = storyboard
        .unplaced
        .iter()
        .chain(storyboard.scenes.iter().flat_map(|scene| &scene.shots))
        .next()
        .expect("a Shot");
    shot.graph.node(id).expect("the Node").clone()
}

/// Types `text` into the param box labelled `label` and lets go of it.
fn set_param(ui: &mut UiHarness, label: &str, text: &str) {
    let field = ui.harness.get_by_label(label);
    field.focus();
    field.type_text(text);
    ui.settle();
    // Letting go of the box stores what was typed.
    ui.click("Lighthouse");
}

#[test]
fn it_has_nothing_to_edit_until_a_node_is_selected() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    ui.click("Shot");
    assert!(ui.has("Nothing selected"));

    ui.click("Lighthouse");
    assert!(!ui.has("Nothing selected"), "a Shot has Takes to show");
    assert!(ui.has("Takes"));
    assert!(!ui.has("Prompt (Node 1)"), "a Shot has no params");

    select_node(&mut ui, "Prompt #1");
    assert!(!ui.has("Nothing selected"));
    assert!(ui.has("Prompt (Node 1)"));
}

#[test]
fn a_text_param_is_edited_in_a_text_box_and_stored() {
    let mut ui = UiHarness::open();
    let mut prompt = NodeId(0);
    open_project(&mut ui, |root, project| {
        prompt = wired(root, project).1;
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Prompt #1");

    set_param(&mut ui, "Param text", "A lighthouse at dusk");

    assert_eq!(
        node(&ui, prompt).params.get("text"),
        Some(&ParamValue::Text("A lighthouse at dusk".to_owned()))
    );
}

#[test]
fn a_rational_param_takes_whole_fractional_and_decimal_seconds_and_refuses_the_rest() {
    let mut ui = UiHarness::open();
    let mut video = NodeId(0);
    open_project(&mut ui, |root, project| {
        video = wired(root, project).2;
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Text to video #2");
    let duration = |ui: &UiHarness| node(ui, video).params.get("duration").cloned();
    let seconds = |num, den| Some(ParamValue::Rational(Rational::new(num, den).unwrap()));

    set_param(&mut ui, "Param duration", "2.5");
    assert_eq!(duration(&ui), seconds(5, 2));

    select_node(&mut ui, "Text to video #2");
    set_param(&mut ui, "Param duration", "7/2");
    assert_eq!(duration(&ui), seconds(7, 2));

    select_node(&mut ui, "Text to video #2");
    set_param(&mut ui, "Param duration", "soon");
    assert_eq!(
        duration(&ui),
        seconds(7, 2),
        "an unreadable value is not sent"
    );
    assert!(ui.mentions("is not a number"));
}

#[test]
fn a_set_param_goes_back_to_its_default() {
    let mut ui = UiHarness::open();
    let mut prompt = NodeId(0);
    open_project(&mut ui, |root, project| {
        prompt = wired(root, project).1;
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Prompt #1");
    set_param(&mut ui, "Param text", "A lighthouse");
    select_node(&mut ui, "Prompt #1");

    ui.click("Reset text");

    assert_eq!(node(&ui, prompt).params.get("text"), None);
}

#[test]
fn the_output_node_is_toggled_on_and_off() {
    let mut ui = UiHarness::open();
    let mut video = NodeId(0);
    open_project(&mut ui, |root, project| {
        video = wired(root, project).2;
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Text to video #2");
    assert!(!node(&ui, video).output);

    ui.click("Output Node");
    assert!(node(&ui, video).output);

    ui.click("Output Node");
    assert!(!node(&ui, video).output);
}

#[test]
fn an_endpoint_is_pinned_from_the_ones_that_serve_the_capability_and_unpinned() {
    let mut ui = UiHarness::open();
    let mut video = NodeId(0);
    open_project(&mut ui, |root, project| {
        video = wired(root, project).2;
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Text to video #2");
    assert_eq!(node(&ui, video).pin, None);

    ui.click("Pinned Endpoint");
    ui.click("Pin test/text-to-video");
    assert_eq!(
        node(&ui, video).pin,
        Some(NodePin::Endpoint(EndpointId(
            "test/text-to-video".to_owned()
        )))
    );

    ui.click("Pinned Endpoint");
    ui.click("Routed automatically");
    assert_eq!(node(&ui, video).pin, None);
}

#[test]
fn a_node_that_asks_for_no_capability_cannot_be_pinned_or_re_rolled() {
    let mut ui = UiHarness::open();
    open_project(&mut ui, |root, project| {
        wired(root, project);
    });
    select_the_shot(&mut ui);

    select_node(&mut ui, "Prompt #1");

    assert!(!ui.has("Endpoint"));
    assert!(!ui.has("Re-roll"));
}

#[test]
fn re_rolling_a_generation_node_gives_it_a_new_seed() {
    let mut ui = UiHarness::open();
    let mut video = NodeId(0);
    open_project(&mut ui, |root, project| {
        video = wired(root, project).2;
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Text to video #2");
    let before = node(&ui, video).seed;

    ui.click("Re-roll");

    assert_ne!(node(&ui, video).seed, before);
}

#[test]
fn edits_are_undone_with_the_keyboard_like_any_other() {
    let mut ui = UiHarness::open();
    let mut video = NodeId(0);
    open_project(&mut ui, |root, project| {
        video = wired(root, project).2;
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Text to video #2");
    ui.click("Output Node");
    assert!(node(&ui, video).output);

    ui.command(Key::Z);

    assert!(!node(&ui, video).output);
}

#[test]
fn an_asset_param_is_picked_from_the_projects_assets() {
    let mut ui = UiHarness::open();
    let (mut source, mut asset) = (NodeId(0), AssetId(0));
    open_project(&mut ui, |root, project| {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        source = root.add_node(project, shot, "asset_source", []);
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../studio-media/tests/fixtures/counter-vp9.webm");
        asset = root.import(project, fixture);
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Asset source #1");
    assert_eq!(node(&ui, source).params.get("asset"), None);

    ui.click("Param asset");
    ui.click("Asset counter-vp9.webm");

    assert_eq!(
        node(&ui, source).params.get("asset"),
        Some(&ParamValue::Asset(asset))
    );
}

#[test]
fn a_connected_control_maps_strength_is_edited_and_shown_as_it_is_sent() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.steered = true);
    let mut ui = UiHarness::restored_in(root, None);
    let mut still = NodeId(0);
    open_project(&mut ui, |root, project| {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        let prompt = root.add_node(project, shot, "prompt", []);
        still = root.add_node(project, shot, "text_to_image", []);
        root.connect(project, shot, (prompt, "text"), (still, "prompt"));
        let picture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/lighthouse.png");
        let asset = ParamValue::Asset(root.import(project, picture));
        let map = root.add_node(project, shot, "asset_source", [("asset", asset)]);
        root.connect(project, shot, (map, "media"), (still, "depth"));
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Text to image #2");

    ui.wait_until("the recommended strength", |ui| ui.has("Sent as 0.8 now"));
    assert!(!ui.has("Param pose_strength"), "nothing is connected there");
    set_param(&mut ui, "Param depth_strength", "2");
    assert!(ui.has("depth_strength: “2” is not a strength: write auto, or 0 to 1."));
    assert!(node(&ui, still).params.is_empty());

    select_node(&mut ui, "Text to image #2");
    set_param(&mut ui, "Param depth_strength", "0.25");
    let quarter = Strength::Share(Share::new(0.25).unwrap());
    assert_eq!(
        node(&ui, still).params["depth_strength"],
        ParamValue::Strength(quarter)
    );
    select_node(&mut ui, "Text to image #2");
    ui.wait_until("the strength asked for", |ui| ui.has("Sent as 0.5 now"));
}

/// Each input that is connected has its three settings together, and says which
/// one it follows.
#[test]
fn a_mix_shows_the_settings_of_each_connected_input_together() {
    let mut ui = UiHarness::open();
    let mut mix = NodeId(0);
    open_project(&mut ui, |root, project| {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        mix = root.add_node(project, shot, "mix", []);
        let source = root.add_node(project, shot, "asset_source", []);
        for input in ["audio_1", "audio_3"] {
            root.connect(project, shot, (source, "media"), (mix, input));
        }
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Mix #1");
    for setting in ["gain", "place", "silenced"] {
        let shown = |input| {
            let label = format!("{input}_{setting}");
            ui.harness.query_all_by_label(&label).count() > 0
        };
        assert!(shown("audio_3"));
        assert!(!shown("audio_2"), "nothing is on it");
    }
    assert!(!ui.mentions("Follows"), "both are placed from the start");

    // A place counts from the start or from the end of the input before.
    ui.click("Param audio_3_place counts");
    ui.click("Place after the input before");
    assert!(ui.has("Follows audio_1"), "nothing is on audio_2");
    select_node(&mut ui, "Mix #1");
    set_param(&mut ui, "Param audio_3_place", "-0.5");
    let overlaps = ParamValue::Place(Place::After(Rational::new(-1, 2).unwrap()));
    assert_eq!(node(&ui, mix).params.get("audio_3_place"), Some(&overlaps));

    // Nothing is before the start.
    select_node(&mut ui, "Mix #1");
    set_param(&mut ui, "Param audio_1_place", "-0.5");
    assert!(ui.mentions("nothing can be before the start"));
    select_node(&mut ui, "Mix #1");
    ui.click("Param audio_3_place counts");
    ui.click("Place from the start");
    let start = ParamValue::Place(Place::START);
    assert_eq!(node(&ui, mix).params.get("audio_3_place"), Some(&start));
}

#[test]
fn a_param_with_a_range_says_its_unit_and_limits_and_refuses_what_is_outside() {
    let mut ui = UiHarness::open();
    let (mut gain, mut trim) = (NodeId(0), NodeId(0));
    open_project(&mut ui, |root, project| {
        let shot = root.create_shot(project, None, "Lighthouse").unwrap();
        gain = root.add_node(project, shot, "gain", []);
        trim = root.add_node(project, shot, "trim_pad_offset", []);
        root.add_node(project, shot, "loudness_normalize", []);
        root.add_node(project, shot, "silence_trim", []);
    });
    select_the_shot(&mut ui);
    select_node(&mut ui, "Gain #1");
    assert!(ui.has("-60 to 60 dB"));

    set_param(&mut ui, "Param gain", "-99");
    assert!(ui.has("gain is -60 to 60 dB."), "it says why not");
    assert!(node(&ui, gain).params.is_empty());

    select_node(&mut ui, "Gain #1");
    set_param(&mut ui, "Param gain", "-6.5");
    let louder = Millionths::new(-6.5).map(ParamValue::Number);
    assert_eq!(node(&ui, gain).params.get("gain"), louder.as_ref());

    select_node(&mut ui, "Trim pad offset #2");
    assert!(ui.has("0 s: the end of the sound"));
    select_node(&mut ui, "Trim pad offset #2");
    set_param(&mut ui, "Param out_point", "2.5");
    select_node(&mut ui, "Trim pad offset #2");
    assert!(!ui.has("0 s: the end of the sound"));
    let until = ParamValue::Rational(Rational::new(5, 2).unwrap());
    assert_eq!(node(&ui, trim).params.get("out_point"), Some(&until));

    select_node(&mut ui, "Loudness normalize #3");
    assert!(ui.has("-60 to 0 LUFS"));
    select_node(&mut ui, "Silence trim #4");
    assert!(ui.has("-100 to 0 dB"));
}
