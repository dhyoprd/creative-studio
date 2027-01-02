//! Routing in the desktop workspace (#134): the project's Routing Policy is
//! edited in its settings, a Node is pinned in the Inspector, and both say
//! why an Endpoint is chosen or ruled out. Every gesture is driven through
//! the headless UI, and what came of it is read back from the engine through
//! the API.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::TestRoot;
use common::edited::edited;
use common::elevenlabs::PROMPT;
use common::faces::still_of;
use common::secrecy::{KEY, clear, set};
use common::ui::UiHarness;
use common::weights::{depth_shot, host, id, manifest};
use egui::Key;
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use studio_core::api::{Command, Reply};
use studio_core::{
    CancelOutcome, Capability, Date, EndpointChoice, EndpointDescriptor, EndpointId, JobHandle,
    JobRequest, JobStatus, JobWorkspace, Limits, ModelId, Node, NodeId, NodePin, OutputRights,
    ParamValue, Price, PriceUnit, ProjectId, Provider, ProviderError, ProviderFuture, ProviderId,
    ProviderRegistry, Rational, Reach, RejectionReason, Resolution, ResolutionChoice, Retirement,
    RoutingPolicy, RoutingPreset, ShotId, ThreeDKind, UsageTerms, Usd, size_in_words,
};
use studio_ml::loopback::{Loopback, Recording};
use studio_ml::test_provider;
use studio_ml::weights::fixtures::DEPTH;

const SHOT: &str = "Lighthouse";
const VIDEO: &str = "Text to video #2";
const PLAIN: &str = test_provider::ENDPOINT;
const METERED: &str = test_provider::METERED_TEXT_TO_VIDEO_ENDPOINT;
const OTHER: &str = test_provider::OTHER_MODEL_ENDPOINT;

fn usd(written: &str) -> Usd {
    written.parse().unwrap()
}

/// A project whose Shot "Lighthouse" has a prompt feeding a Text-to-video
/// Node, over `root`, with that Shot and that Node selected.
fn video_selected<'a>(root: TestRoot) -> UiHarness<'a> {
    let mut ui = selected(root, "text_to_video");
    let title = ui.painted_at(VIDEO)[0].center();
    ui.click_at(title);
    assert!(ui.has("Text to video (Node 2)"));
    ui
}

/// The same with a Node of another type, and only the Shot selected.
fn selected<'a>(root: TestRoot, node_type: &str) -> UiHarness<'a> {
    let (project, bundle) = built(&root, node_type);
    shown(root, project, &bundle)
}

/// The project of `bundle`, which `root` made, with its Shot selected.
fn shown<'a>(root: TestRoot, project: ProjectId, bundle: &Path) -> UiHarness<'a> {
    let mut ui = UiHarness::restored_in(root, None);
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(bundle);
    ui.menu("File", "Open Project…");
    ui.click("Shot");
    ui.click(SHOT);
    // A Node is drawn once the canvas has measured it.
    ui.harness.run_ok();
    ui
}

fn built(root: &TestRoot, node_type: &str) -> (ProjectId, PathBuf) {
    let (project, bundle, _) = root.create("Pilot", "");
    let shot = root.create_shot(project, None, SHOT).unwrap();
    let prompt = root.add_node(project, shot, "prompt", []);
    let made = root.add_node(project, shot, node_type, []);
    root.connect(project, shot, (prompt, "text"), (made, "prompt"));
    root.set_output(project, shot, made);
    (project, bundle)
}

fn policy(ui: &UiHarness) -> RoutingPolicy {
    ui.engine_project().1.project.routing_policy
}

fn set_policy(ui: &mut UiHarness, change: impl FnOnce(&mut RoutingPolicy)) {
    let project = ui.engine_project().0;
    let mut policy = policy(ui);
    change(&mut policy);
    let set = Command::SetRoutingPolicy { project, policy };
    ui.root.apply(set).unwrap();
    ui.settle();
}

/// The generation Node of the only Shot, as the engine has it.
fn node(ui: &UiHarness) -> Node {
    let storyboard = ui.engine_project().1.project.storyboard;
    let graph = &storyboard.unplaced[0].graph;
    graph.node(NodeId(2)).unwrap().clone()
}

fn shot_id(ui: &UiHarness) -> ShotId {
    ui.engine_project().1.project.storyboard.unplaced[0].id
}

/// What the engine says that Node may be pinned to.
fn choices(ui: &UiHarness) -> Vec<EndpointChoice> {
    let list = Command::ListNodeEndpoints {
        project: ui.engine_project().0,
        owner: shot_id(ui).into(),
        node: NodeId(2),
    };
    match ui.root.send(list) {
        Ok(Reply::NodeEndpoints { endpoints, .. }) => endpoints,
        other => panic!("expected NodeEndpoints, got {other:?}"),
    }
}

/// Clicks what is labelled `label` in a panel or a window that scrolls.
fn click(ui: &mut UiHarness, label: &str) {
    ui.harness.get_by_label(label).scroll_to_me();
    ui.settle();
    ui.click(label);
}

/// Writes `text` in the box labelled `label` and lets go of it with Enter.
fn write(ui: &mut UiHarness, label: &str, text: &str) {
    let field = ui.harness.get_by_label(label);
    field.focus();
    field.type_text(text);
    ui.settle();
    ui.harness.key_press(Key::Enter);
    ui.settle();
}

fn open_policy(ui: &mut UiHarness) {
    ui.menu("File", "Project Settings…");
    assert!(ui.has("Project Settings: Pilot"));
}

/// Makes one edit of the policy, which has to come to `changed`, and checks
/// that one undo takes it back whole and one redo makes it again.
fn one_step(
    ui: &mut UiHarness,
    edit: impl FnOnce(&mut UiHarness),
    changed: impl FnOnce(&mut RoutingPolicy),
) {
    let before = policy(ui);
    let mut after = before.clone();
    changed(&mut after);
    assert_ne!(before, after);

    edit(ui);
    assert_eq!(policy(ui), after);
    ui.command(Key::Z);
    assert_eq!(policy(ui), before, "one undo takes back one edit");
    ui.command_shift(Key::Z);
    assert_eq!(policy(ui), after);
}

#[test]
fn every_rule_of_the_policy_is_edited_in_one_undo_step() {
    let mut ui = video_selected(TestRoot::new());
    open_policy(&mut ui);
    assert_eq!(policy(&ui), RoutingPolicy::default());

    let ui = &mut ui;
    one_step(
        ui,
        |ui| click(ui, "Economy"),
        |policy| policy.preset = RoutingPreset::Economy,
    );
    one_step(
        ui,
        |ui| click(ui, "Local only"),
        |policy| policy.reach = Reach::LocalOnly,
    );
    one_step(
        ui,
        |ui| click(ui, "Only for commercial use"),
        |policy| policy.commercial_only = true,
    );
    click(ui, "Per-Job cap: at most");
    one_step(
        ui,
        |ui| write(ui, "Per-Job cap, in dollars", "$0.125"),
        |policy| policy.per_job_cap = Some(usd("0.125")),
    );
    click(ui, "Budget: at most");
    one_step(
        ui,
        |ui| write(ui, "Budget, in dollars", "20"),
        |policy| policy.budget = Some(usd("20")),
    );
    one_step(
        ui,
        |ui| write(ui, "Ask above, in dollars", "2.5"),
        |policy| policy.confirm_threshold = usd("2.5"),
    );
    one_step(
        ui,
        |ui| click(ui, "Per-Job cap: no limit"),
        |policy| policy.per_job_cap = None,
    );
}

#[test]
fn the_providers_are_all_allowed_or_only_those_that_are_ticked() {
    let mut ui = video_selected(TestRoot::new());
    open_policy(&mut ui);
    let test = || ProviderId("test".to_owned());
    let known: BTreeSet<ProviderId> = [Capability::TextToVideo, Capability::TextToImage]
        .into_iter()
        .chain([Capability::ImageToVideo, Capability::DepthEstimation])
        .chain([Capability::TextToSoundEffect])
        .flat_map(|capability| {
            let project = None;
            let list = Command::ListEndpoints {
                capability,
                project,
            };
            match ui.root.send(list) {
                Ok(Reply::Endpoints { endpoints, .. }) => endpoints,
                other => panic!("expected Endpoints, got {other:?}"),
            }
        })
        .map(|endpoint| endpoint.provider)
        .collect();
    assert!(known.contains(&test()));

    one_step(
        &mut ui,
        |ui| click(ui, "Only these Providers"),
        |policy| policy.allowed_providers = Some(known),
    );
    one_step(
        &mut ui,
        |ui| click(ui, "Allow test"),
        |policy| {
            policy.allowed_providers.as_mut().unwrap().remove(&test());
        },
    );
    one_step(
        &mut ui,
        |ui| click(ui, "Every Provider"),
        |policy| policy.allowed_providers = None,
    );
}

#[test]
fn a_limit_of_nothing_is_not_the_same_as_no_limit() {
    let mut ui = video_selected(TestRoot::new());
    open_policy(&mut ui);
    let (_, before) = ui.engine_project();

    click(&mut ui, "Per-Job cap: at most");
    let (_, after) = ui.engine_project();
    assert_eq!(after.revision, before.revision, "no amount, so no change");
    assert!(ui.has("There is no limit until you write an amount."));
    write(&mut ui, "Per-Job cap, in dollars", "a little");
    assert!(ui.mentions("an amount of dollars is written like 0.05"));
    assert_eq!(policy(&ui).per_job_cap, None);

    write(&mut ui, "Per-Job cap, in dollars", "0");
    assert_eq!(policy(&ui).per_job_cap, Some(Usd::ZERO));
    assert!(ui.has("$0 allows only what costs nothing."));
}

#[test]
fn escape_drops_an_amount_half_written_and_then_closes_the_window() {
    let mut ui = video_selected(TestRoot::new());
    open_policy(&mut ui);
    let field = ui.harness.get_by_label("Ask above, in dollars");
    field.focus();
    field.type_text("99");
    ui.settle();

    ui.harness.key_press(Key::Escape);
    ui.settle();
    assert!(ui.has("Project Settings: Pilot"));
    assert_eq!(policy(&ui), RoutingPolicy::default());

    ui.harness.key_press(Key::Escape);
    ui.settle();
    assert!(!ui.has("Project Settings: Pilot"));
    assert_eq!(policy(&ui), RoutingPolicy::default());
}

#[test]
fn the_keyboard_brings_what_it_reaches_into_sight() {
    let mut ui = video_selected(TestRoot::new());
    ui.harness.set_size(egui::vec2(1280.0, 260.0));
    open_policy(&mut ui);
    let last = "Ask above, in dollars";
    assert!(ui.rect(last).bottom() > 260.0, "it all fits");
    ui.assert_keyboard_stays_in_sight(60, last);
}

#[test]
fn the_budget_is_shown_with_what_was_billed_and_what_is_left_after_a_run() {
    let mut ui = video_selected(TestRoot::new());
    set_policy(&mut ui, |policy| policy.budget = Some(usd("1")));
    open_policy(&mut ui);
    assert!(ui.has("Billed so far: $0.00"));
    assert!(ui.has("Left of the budget: $1.00"));

    ui.click("Run");
    ui.wait_until("the Run to end", |ui| ui.has("Run succeeded"));

    let Ok(Reply::Jobs { spend, .. }) = ui.root.send(Command::ListJobs {
        project: ui.engine_project().0,
    }) else {
        panic!("expected Jobs");
    };
    assert_eq!(spend.total().usd, usd("0.01"));
    let billed = format!("Billed so far: ${}", spend.actual_usd);
    ui.wait_until("what was billed", |ui| ui.has(&billed));
    let estimated = format!("Estimated on top of that: ${}", spend.estimated.usd);
    assert!(ui.has(&estimated));
    assert!(ui.has("Left of the budget: $0.99"));
}

#[test]
fn what_is_cached_costs_nothing_new_on_the_node_and_in_the_inspector() {
    let mut ui = video_selected(TestRoot::new());
    assert!(ui.has("New cost $0.01"));
    assert!(!ui.has("cached"));

    ui.click("Run");
    ui.wait_until("the Run to end", |ui| ui.has("Run succeeded"));

    assert!(ui.has("cached"), "on the Node, with no change of the graph");
    assert!(ui.has("New cost $0.00"));
    assert!(ui.has("Estimated cost $0.01"), "what it would cost anew");
    assert!(ui.mentions("Cached: a Run costs nothing new."));
}

/// Two Endpoints of the test Model and one of another, for video. The
/// metered one can't make a video as long or as large as some ask.
fn three() -> TestRoot {
    TestRoot::with_config(|config| {
        config.providers.test_provider.metered = true;
        config.providers.test_provider.other_model = true;
    })
}

#[test]
fn a_node_is_pinned_to_a_model_or_an_endpoint_and_let_go() {
    let mut ui = video_selected(three());
    let best = choices(&ui)
        .into_iter()
        .find(|choice| choice.endpoint.id.0 == OTHER)
        .unwrap();
    let model = best.endpoint.model.clone();

    click(&mut ui, "Pinned Endpoint");
    ui.click(&format!("Pin the Model {}", model.0));
    let pin = |model: &ModelId| {
        Some(NodePin::Model {
            model: model.clone(),
        })
    };
    assert_eq!(node(&ui).pin, pin(&model));
    assert!(!node(&ui).allow_other_models);
    let now = format!("Best of {} is now {OTHER}.", model.0);
    assert!(ui.has(&now), "a Model pin says which Endpoint it means");

    click(&mut ui, "Allow other Models");
    assert!(node(&ui).allow_other_models);
    assert_eq!(node(&ui).pin, pin(&model), "the pin stays");
    ui.command(Key::Z);
    assert!(!node(&ui).allow_other_models);

    click(&mut ui, "Pinned Endpoint");
    click(&mut ui, &format!("Pin {PLAIN}"));
    let exact = Some(NodePin::Endpoint(EndpointId(PLAIN.to_owned())));
    assert_eq!(node(&ui).pin, exact);
    assert!(!ui.is_enabled("Allow other Models"), "it says so");
    assert!(ui.mentions("Only for a Model pin"));

    click(&mut ui, "Pinned Endpoint");
    click(&mut ui, "Routed automatically");
    assert_eq!(node(&ui).pin, None);
}

#[test]
fn a_pin_that_cannot_work_is_not_offered_and_says_why() {
    let mut ui = video_selected(three());
    let shot = shot_id(&ui);
    let long = Command::SetParam {
        project: ui.engine_project().0,
        owner: shot.into(),
        node: NodeId(2),
        name: "duration".to_owned(),
        value: Some(ParamValue::Rational(studio_core::Rational::whole(30))),
    };
    ui.root.apply(long).unwrap();
    ui.settle();
    let choices = choices(&ui);
    let metered = choices.iter().find(|c| c.endpoint.id.0 == METERED).unwrap();
    let [reason] = metered.ruled_out.as_slice() else {
        panic!("expected one reason, got {metered:?}");
    };

    click(&mut ui, "Pinned Endpoint");

    assert!(!ui.is_enabled(&format!("Pin {METERED}")));
    assert!(ui.is_enabled(&format!("Pin {PLAIN}")));
    assert!(ui.has(&format!("Can't be pinned: {reason}")));
}

#[test]
fn the_inspector_says_why_an_endpoint_is_chosen_and_why_others_are_not() {
    let mut ui = video_selected(three());
    set_policy(&mut ui, |policy| {
        policy.per_job_cap = Some(usd("0.05"));
        policy.preset = RoutingPreset::Economy;
    });
    let project = ui.engine_project().0;
    let compile = Command::Compile {
        project,
        owner: shot_id(&ui).into(),
    };
    let Ok(Reply::Compiled { dag, .. }) = ui.root.send(compile) else {
        panic!("it compiles");
    };
    let routed = dag.nodes.iter().find(|node| node.id == NodeId(2)).unwrap();
    let chosen = &routed.endpoint.as_ref().unwrap().id;
    let rejected = &routed.rejected;
    let metered = rejected.iter().find(|r| r.endpoint.0 == METERED);
    let reason = &metered.expect("the cap rules it out").reason;
    assert!(matches!(reason, RejectionReason::OverJobCap { .. }));
    let (ruled_out, all) = (rejected.len(), choices(&ui).len());
    assert_eq!(all - ruled_out, 2, "the cloud's have no key: {rejected:?}");

    assert!(ui.has(&format!("Goes to {chosen}")));
    assert!(ui.has("Why: it is best of 2 eligible Endpoints by the preset Economy."));
    let header = format!("Ruled out: {ruled_out} of {all} Endpoints");
    assert!(!ui.has(METERED), "they are many, so they are folded away");
    click(&mut ui, &header);
    assert!(ui.has(METERED));
    let mut words = reason.to_string();
    words[..1].make_ascii_uppercase();
    assert!(ui.has(&format!("{words}.")), "the engine's own words");
    assert!(ui.has("A pin wins over this."));

    // And so it does, which the Node then warns of.
    click(&mut ui, "Pinned Endpoint");
    click(&mut ui, &format!("Pin {METERED}"));
    let warning = format!("Warning: the pin goes against the Routing Policy: {reason}");
    let shown = ui.harness.query_all_by_label(&warning).count();
    assert_eq!(shown, 2, "on the Node and in the Inspector");
}

#[test]
fn a_pin_against_the_score_is_told_in_the_inspector_and_not_on_the_node() {
    let mut ui = video_selected(three());

    click(&mut ui, "Pinned Endpoint");
    let routed = choices(&ui);
    let unpinned = routed
        .iter()
        .find(|c| ui.has(&format!("Goes to {}", c.endpoint.id)));
    let best = unpinned.unwrap().endpoint.id.clone();
    let other = if best.0 == PLAIN { OTHER } else { PLAIN };
    click(&mut ui, &format!("Pin {other}"));

    let told = format!("Without the pin, {best} would be chosen");
    assert_eq!(ui.harness.query_all_by_label_contains(&told).count(), 1);
    assert!(!ui.mentions("Warning:"));
}

#[test]
fn an_endpoint_other_than_the_last_is_warned_of_with_the_one_before_and_the_new_cost() {
    let mut ui = video_selected(three());
    click(&mut ui, "Pinned Endpoint");
    click(&mut ui, &format!("Pin {PLAIN}"));
    ui.click("Run");
    ui.wait_until("the Run to end", |ui| ui.has("Run succeeded"));

    click(&mut ui, "Pinned Endpoint");
    click(&mut ui, &format!("Pin {OTHER}"));

    let warning = format!(
        "Warning: its last result came from {PLAIN}, not from the Endpoint chosen now, \
         whose Job costs $0.02"
    );
    assert_eq!(ui.harness.query_all_by_label(&warning).count(), 2);
}

#[test]
fn a_node_with_no_endpoint_left_lists_what_ruled_out_every_one() {
    let mut ui = video_selected(three());

    set_policy(&mut ui, |policy| {
        policy.allowed_providers = Some(BTreeSet::new());
    });

    let choices = choices(&ui);
    let all = choices.len();
    assert!(all >= 3);
    assert!(ui.has(&format!("Ruled out: {all} of {all} Endpoints")));
    for choice in &choices {
        assert!(ui.has(&choice.endpoint.id.0), "{}", choice.endpoint.id);
    }
    assert!(ui.has("The project doesn't allow the Provider test."));
    let short = "every Endpoint that offers text_to_video is ruled out for Node 2";
    let sentence = "Every Endpoint that offers text_to_video is ruled out for Node 2.";
    assert!(ui.has(sentence), "in the Inspector");
    assert!(ui.has(&format!("{short}. The Inspector says why.")));
}

#[test]
fn the_resolution_is_picked_from_what_the_endpoints_offer_and_reset() {
    let mut ui = video_selected(three());
    let resolution = |ui: &UiHarness| node(ui).params.get("resolution").cloned();
    assert_eq!(resolution(&ui), None);

    ui.click("Param resolution");
    click(&mut ui, "Resolution 192p");

    let named = ResolutionChoice::Named(Resolution::new(192).unwrap());
    assert_eq!(resolution(&ui), Some(ParamValue::Resolution(named)));
    ui.command(Key::Z);
    assert_eq!(resolution(&ui), None, "one undo step");
    ui.command_shift(Key::Z);
    ui.click("Reset resolution");
    assert_eq!(resolution(&ui), None);
}

#[test]
fn a_key_that_is_set_or_cleared_changes_the_routing_shown() {
    let root = with_catalogue(vec![keyed("fal/video")]);
    let mut ui = video_selected(root);
    let missing = "The Provider fal has no key.";
    assert!(ui.has(missing));
    let (_, before) = ui.engine_project();

    ui.root.send(set("fal", KEY)).unwrap();
    ui.wait_until("the key to count", |ui| ui.has("Goes to fal/video"));
    assert!(!ui.has(missing));
    ui.root.send(clear("fal")).unwrap();
    ui.wait_until("the key to be missed", |ui| ui.has(missing));

    let (_, after) = ui.engine_project();
    assert_eq!(after.revision, before.revision, "no project changed");
}

#[test]
fn a_pin_that_retires_soon_shows_the_date_and_what_replaces_it() {
    let on = Date::of(SystemTime::now() + Duration::from_secs(30 * 24 * 60 * 60));
    let retiring = EndpointDescriptor {
        retirement: Some(Retirement {
            on,
            replacement: Some(EndpointId("cloud/next".to_owned())),
        }),
        ..cloud("cloud/last", "last", 40)
    };
    let mut ui = video_selected(with_catalogue(vec![
        retiring,
        cloud("cloud/next", "next", 50),
    ]));

    click(&mut ui, "Pinned Endpoint");
    ui.click("Pin cloud/last");

    let warning = format!("Warning: the pinned Endpoint retires on {on}, replaced by cloud/next");
    assert_eq!(ui.harness.query_all_by_label(&warning).count(), 2);
}

/// Whether `text` is there, once or more often.
fn shows(ui: &UiHarness, text: &str) -> bool {
    ui.harness.query_all_by_label(text).next().is_some()
}

/// As long as the Model likes, which no price for each second can say.
#[test]
fn a_sound_effect_shows_its_price_and_that_a_duration_of_0_is_the_models_choice() {
    let vendor = Loopback::replay([Recording::load("elevenlabs/sound_made")]);
    let port = Some(vendor.port());
    let root = TestRoot::with_config(|config| config.providers.loopback_port = port);
    root.send(set(studio_ml::ELEVENLABS, KEY)).unwrap();
    let mut ui = selected(root, "sound_effect");
    let title = ui.painted_at("Sound effect #2")[0].center();
    ui.click_at(title);

    assert!(ui.has("Sound effect (Node 2)"));
    assert!(ui.has("Goes to elevenlabs/text-to-sound-v3"));
    assert!(ui.has("Its Job costs $0.06"));
    assert!(ui.has("0 s: the Model decides how long it is"));
    assert!(ui.has("New cost $0.06"));
    assert!(ui.has("The Endpoint takes no seed: the Node's has no effect."));

    write(&mut ui, "Param duration", "5");
    ui.wait_until("the price of 5 s", |ui| ui.has("Its Job costs $0.04"));
    assert!(!ui.has("0 s: the Model decides how long it is"));
    write(&mut ui, "Param duration", "31");
    let limit = "It makes at most 30 s, not 31 s.";
    // On the Node, in the Inspector and as a problem of the graph.
    ui.wait_until("the limit", |ui| shows(ui, limit));

    let params = [
        (1, "text", ParamValue::Text(PROMPT.to_owned())),
        (
            2,
            "duration",
            ParamValue::Rational(Rational::new(1, 2).unwrap()),
        ),
    ];
    for (node, name, value) in params {
        let set = Command::SetParam {
            project: ui.engine_project().0,
            owner: shot_id(&ui).into(),
            node: NodeId(node),
            name: name.to_owned(),
            value: Some(value),
        };
        ui.root.apply(set).unwrap();
    }
    ui.wait_until("the price of half a second", |ui| ui.has("New cost <$0.01"));
    ui.click("Run");
    ui.wait_until("the Run to end", |ui| ui.has("Run succeeded"));
    ui.click("Jobs");
    for text in [
        "Succeeded",
        "elevenlabs/text-to-sound-v3",
        "<$0.01 estimated",
    ] {
        assert!(shows(&ui, text), "{text}");
    }
}

fn with_sounds() -> TestRoot {
    TestRoot::with_config(|config| config.providers.test_provider.sounds = true)
}

#[test]
fn music_is_priced_by_its_length_and_kept_instrumental() {
    let mut ui = selected(with_sounds(), "text_to_music");
    let prompt = Command::SetParam {
        project: ui.engine_project().0,
        owner: shot_id(&ui).into(),
        node: NodeId(1),
        name: "text".to_owned(),
        value: Some(ParamValue::Text("Slow strings".to_owned())),
    };
    ui.root.apply(prompt).unwrap();
    let title = ui.painted_at("Text to music #2")[0].center();
    ui.click_at(title);

    assert!(ui.has("Goes to test/text-to-music"));
    assert!(ui.has("0 s: the Model decides how long it is"));
    assert!(ui.has("Its Job costs $0.50"));
    assert!(!ui.mentions("takes no seed"));
    write(&mut ui, "Param duration", "90");
    ui.wait_until("the price of two started minutes", |ui| {
        ui.has("Its Job costs $0.20")
    });
    let is_checkbox =
        |node: &egui_kittest::Node<'_>| node.accesskit_node().role() == Role::CheckBox;
    let named = ui.harness.query_all_by_label("instrumental");
    let checkboxes: Vec<_> = named.filter(is_checkbox).collect();
    checkboxes[0].click();
    drop(checkboxes);
    ui.settle();
    let instrumental = ParamValue::Bool(true);
    assert_eq!(node(&ui).params.get("instrumental"), Some(&instrumental));
}

/// The last in a menu that is higher than the window.
#[test]
fn foley_is_added_from_the_end_of_the_menu() {
    let mut ui = selected(with_sounds(), "text_to_music");

    ui.click("Add Node");
    click(&mut ui, "Video to audio");
    ui.harness.run_steps(5);
    ui.settle();

    let project = ui.engine_project().1.project;
    let shot = project.storyboard.shot(shot_id(&ui)).unwrap();
    let added = shot.graph.node(NodeId(3)).expect("a third Node");
    assert_eq!(added.node_type.0, "video_to_audio");
}

#[test]
fn a_foley_node_without_a_video_says_so() {
    let mut ui = selected(with_sounds(), "video_to_audio");
    let title = ui.painted_at("Video to audio #2")[0].center();
    ui.click_at(title);
    assert!(ui.has("Video to audio (Node 2)"));
    // On the Node, in the Inspector and as a problem of the graph.
    assert!(shows(&ui, "Node 2's input \"video\" is not connected"));
}

/// The kind is chosen from a menu, and who makes it, for how much, and why the
/// others don't is there as for any generation Node.
#[test]
fn image_to_3d_shows_who_makes_the_kind_chosen_and_why_the_others_do_not() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.three_d = true);
    let (project, bundle, _) = root.create("Pilot", "");
    let shot = root.create_shot(project, None, SHOT).unwrap();
    let picture = still_of(root.bundles(), "chair", (64, 64), &[]);
    let asset = ParamValue::Asset(root.import(project, picture));
    let seen = root.add_node(project, shot, "asset_source", [("asset", asset)]);
    let makes = root.add_node(project, shot, "image_to_3d", []);
    root.connect(project, shot, (seen, "media"), (makes, "front"));
    let mut ui = shown(root, project, &bundle);
    let title = ui.painted_at("Image to 3D #2")[0].center();
    ui.click_at(title);

    assert!(ui.has("Image to 3D (Node 2)"));
    assert!(ui.has("Goes to test/views-to-mesh"));
    assert!(ui.has("Its Job costs $0.20"));
    let others = ruled_out(&ui);
    click(&mut ui, &others);
    assert!(shows(&ui, "It makes no mesh, only a splat."));

    click(&mut ui, "Param kind");
    ui.click("Make a splat");
    ui.wait_until("the one that makes splats", |ui| {
        ui.has("Goes to test/image-to-splat")
    });
    assert!(ui.has("Its Job costs $0.10"));
    assert!(shows(&ui, "It makes no splat, only a mesh."));
    let splat = ParamValue::ThreeDKind(ThreeDKind::Splat);
    assert_eq!(node(&ui).params.get("kind"), Some(&splat));

    let is_checkbox =
        |node: &egui_kittest::Node<'_>| node.accesskit_node().role() == Role::CheckBox;
    let named = ui.harness.query_all_by_label("pbr_materials");
    let checkboxes: Vec<_> = named.filter(is_checkbox).collect();
    checkboxes[0].click();
    drop(checkboxes);
    ui.wait_until("nobody who makes such a splat", |ui| {
        shows(ui, "It makes no physically based materials.")
    });
}

#[test]
fn a_talking_video_node_says_what_it_lacks() {
    let mut ui = selected(with_sounds(), "talking_video");
    let title = ui.painted_at("Talking video #2")[0].center();
    ui.click_at(title);
    assert!(ui.has("Talking video (Node 2)"));
    for input in ["image", "audio"] {
        let said = format!("Node 2's input \"{input}\" is not connected");
        assert!(shows(&ui, &said), "{input}");
    }
}

/// What the Inspector says of an Endpoint without limits.
const ALLOWED: &str = "Usage terms: commercial use is allowed.";

/// The engine over the test Provider, whose terms of use are `terms`.
fn under(terms: Option<UsageTerms>) -> TestRoot {
    TestRoot::with_services(|services| {
        let provider = services.providers.providers()[0].clone();
        let under = edited(provider, move |endpoints| {
            for endpoint in endpoints {
                endpoint.usage_terms = terms.clone();
            }
        });
        services.providers = Arc::new(ProviderRegistry::new(vec![under]));
    })
}

#[test]
fn what_an_endpoint_allows_is_told_before_a_run_and_kept_with_the_take() {
    let note = "Never in film\n or <b>TV</b>".to_owned();
    let mut ui = video_selected(under(Some(UsageTerms::Restricted { note })));

    assert_eq!(node(&ui).pin, None, "Routing chose the Endpoint");
    assert!(ui.has(&format!("Goes to {PLAIN}")));
    let limit = "Restricted use: Never in film or <b>TV</b>.";
    assert!(ui.has(limit), "before anything is paid");
    assert!(!ui.has(ALLOWED));

    ui.click("Run");
    ui.wait_until("the Take", |ui| ui.has("Take 1"));
    let heading = format!("Restricted use: {PLAIN}");
    assert!(ui.has(&heading), "the Take says so without being opened");
    let told = "Never in film or <b>TV</b>.";
    assert!(!ui.has(told));
    click(&mut ui, &heading);
    assert!(ui.has(told));
}

#[test]
fn what_is_allowed_without_limits_is_told_too() {
    let mut ui = video_selected(under(Some(UsageTerms::Commercial)));
    let said = |ui: &UiHarness| ui.harness.query_all_by_label(ALLOWED).count();
    assert_eq!(said(&ui), 1);

    ui.click("Run");
    ui.wait_until("the Take", |ui| ui.has("Take 1"));

    assert_eq!(said(&ui), 2, "of the Endpoint and of the Take");
}

#[test]
fn terms_that_nobody_has_checked_are_not_told_as_allowed() {
    let ui = video_selected(under(None));

    assert!(ui.has("Usage terms: nobody has checked what its Provider's terms allow."));
    assert!(!ui.has(ALLOWED));
}

/// The Endpoints of a real catalogue, whose Jobs nobody runs here.
struct Catalogue(Vec<EndpointDescriptor>);

/// The engine over a catalogue of `endpoints` alone.
fn with_catalogue(endpoints: Vec<EndpointDescriptor>) -> TestRoot {
    TestRoot::with_services(|services| {
        let keyed = services.providers.keyed().to_vec();
        let mut by_provider: std::collections::BTreeMap<ProviderId, Vec<_>> = Default::default();
        for endpoint in endpoints {
            let of = by_provider.entry(endpoint.provider.clone()).or_default();
            of.push(endpoint);
        }
        let providers = by_provider
            .into_values()
            .map(|endpoints| Arc::new(Catalogue(endpoints)) as Arc<dyn Provider>);
        let registry = ProviderRegistry::new(providers.collect());
        services.providers = Arc::new(registry.with_keyed(keyed));
    })
}

/// A cloud Endpoint for video of `model` at `cents` a second.
fn cloud(id: &str, model: &str, cents: u64) -> EndpointDescriptor {
    let provider = id.split('/').next().unwrap();
    let checked = Date::new(2026, 12, 1).unwrap();
    EndpointDescriptor {
        quality: 0.5,
        price: Some(Price::new(
            Usd::from_cents(cents),
            PriceUnit::OutputSecond,
            checked,
        )),
        output_rights: Some(OutputRights::Commercial),
        usage_terms: Some(UsageTerms::Commercial),
        ..EndpointDescriptor::new(id, provider, model, "1", &[Capability::TextToVideo])
    }
}

/// One of fal's, which takes a Provider Key.
fn keyed(id: &str) -> EndpointDescriptor {
    cloud(id, "video", 10)
}

impl Provider for Catalogue {
    fn id(&self) -> ProviderId {
        self.0[0].provider.clone()
    }

    fn endpoints(&self) -> Vec<EndpointDescriptor> {
        self.0.clone()
    }

    fn can_resume(&self) -> bool {
        false
    }

    fn submit<'a>(
        &'a self,
        _: &'a EndpointDescriptor,
        _: &'a JobRequest,
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobHandle, ProviderError>> {
        unreachable!("no test runs a Job here")
    }

    fn poll<'a>(
        &'a self,
        _: &'a JobHandle,
        _: &'a JobWorkspace,
    ) -> ProviderFuture<'a, Result<JobStatus, ProviderError>> {
        unreachable!("no test runs a Job here")
    }

    fn cancel<'a>(
        &'a self,
        _: &'a JobHandle,
    ) -> ProviderFuture<'a, Result<CancelOutcome, ProviderError>> {
        unreachable!("no test runs a Job here")
    }
}

/// Twenty Endpoints, most of them ruled out in one way or another.
fn twenty() -> Vec<EndpointDescriptor> {
    let small = Limits {
        resolutions: vec![Resolution::new(480).unwrap()],
        ..Limits::default()
    };
    (0..20_u64)
        .map(|n| {
            let provider = ["cloud", "studio", "fal"][n as usize % 3];
            let id = format!("{provider}/film-{n:02}");
            let mut endpoint = cloud(&id, &format!("film-{}", n / 2), 5 + 7 * n);
            if n % 5 == 0 {
                endpoint.limits = small.clone();
            }
            endpoint
        })
        .collect()
}

/// What the Inspector writes over those that can't be chosen for the Node.
fn ruled_out(ui: &UiHarness) -> String {
    let choices = choices(ui);
    let ruled_out = choices
        .iter()
        .filter(|choice| !(choice.against.is_empty() && choice.ruled_out.is_empty()));
    let (ruled_out, all) = (ruled_out.count(), choices.len());
    format!("Ruled out: {ruled_out} of {all} Endpoints")
}

#[test]
fn twenty_endpoints_are_ruled_out_reason_by_reason() {
    let mut ui = video_selected(with_catalogue(twenty()));
    set_policy(&mut ui, |policy| {
        policy.allowed_providers = Some([ProviderId("studio".to_owned())].into());
    });
    let heading = ruled_out(&ui);
    assert!(heading.ends_with(" of 20 Endpoints"));
    assert!(ui.has(&heading));
    assert!(!ui.has("cloud/film-00"), "so many are folded away");

    click(&mut ui, &heading);

    assert!(ui.has("cloud/film-00"));
    let reason = "The project doesn't allow the Provider cloud.";
    let said = ui.harness.query_all_by_label(reason).count();
    assert_eq!(said, 1, "one reason is said once for all it is true of");
}

#[test]
fn a_node_says_so_as_its_model_is_downloaded_and_deleted() {
    let host = host();
    let port = host.port();
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(port));
    let ((project, _), bundle) = depth_shot(&root);
    let mut ui = shown(root, project, &bundle);
    let size = size_in_words(manifest(DEPTH).size());
    let needs = format!("needs the Model first, a download of {size}");
    ui.wait_until("what it needs", |ui| ui.mentions(&needs));

    let download = Command::DownloadModel {
        endpoint: id(DEPTH),
        accept_licences: true,
    };
    ui.root.send(download).unwrap();
    ui.wait_until("the Model to be there", |ui| !ui.mentions(&needs));

    let delete = Command::DeleteModel {
        endpoint: id(DEPTH),
    };
    ui.root.send(delete).unwrap();
    ui.wait_until("what it needs again", |ui| ui.mentions(&needs));
}
