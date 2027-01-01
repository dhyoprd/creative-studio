//! Running a Shot from the workspace (#77): the Node Graph panel runs the
//! selected Shot or only the selected Nodes, shows each Node's progress and
//! outcome, and cancels; the Inspector lists the Shot's Takes. Every gesture
//! is driven through the headless UI with the test Provider, and what a Run
//! did is read back from the engine through the API, never from the panel.

mod common;

use std::time::Duration;

use common::TestRoot;
use common::graph_ui::header;
use common::shot::{Shot, VIDEO_NAME, outcomes, root_with_video_name, submitted};
use common::ui::UiHarness;
use egui::Key;
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, NodeOutcome};
use studio_core::{NodeId, RoutingPolicy, Take, TakeId, Usd};
use studio_ml::test_provider::FAIL_MARKER;

/// What a project of one Shot "Lighthouse" holds.
struct Fixture {
    prompt: NodeId,
}

/// Opens a project of the Shot "Lighthouse" (a prompt feeding a Text-to-video
/// Output Node) in the workspace, after `setup` has changed it through the
/// engine, and selects the Shot.
fn open_shot(ui: &mut UiHarness, setup: impl FnOnce(&Shot)) -> Fixture {
    let (project, bundle, _) = ui.root.create("Pilot", "");
    let shot = Shot::in_project(&ui.root, project);
    setup(&shot);
    let fixture = Fixture {
        prompt: shot.prompt,
    };
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    assert!(ui.has("Scenes"), "the project did not show");
    ui.click("Shot");
    ui.click("Lighthouse");
    // A Node is drawn once the canvas has measured it.
    ui.harness.run_ok();
    fixture
}

/// The Shot's Takes, oldest first, and which one the engine says is selected.
fn takes(ui: &UiHarness) -> (Vec<Take>, Option<TakeId>) {
    let storyboard = ui.engine_project().1.project.storyboard;
    let shot = storyboard
        .unplaced
        .into_iter()
        .next()
        .expect("the Shot is unplaced");
    (shot.takes, shot.selected_take)
}

#[test]
fn running_the_shot_yields_a_take_that_becomes_selected() {
    let mut ui = UiHarness::open();
    open_shot(&mut ui, |_| {});

    ui.click("Run");
    ui.wait_until("the Run's Take", |ui| !takes(ui).0.is_empty());

    let (takes, selected) = takes(&ui);
    assert_eq!(takes.len(), 1);
    assert_eq!(selected, Some(takes[0].id));
}

/// How many times `text` is painted on the canvas.
fn painted(ui: &UiHarness, text: &str) -> usize {
    ui.painted_at(text).len()
}

#[test]
fn each_node_shows_that_it_executed_and_a_re_run_shows_every_node_as_a_cache_hit() {
    let mut ui = UiHarness::open();
    open_shot(&mut ui, |_| {});

    ui.click("Run");
    ui.wait_until("the Run to succeed", |ui| ui.has("Run succeeded"));
    assert_eq!(painted(&ui, "Executed"), 2, "the prompt and the video");

    let events = ui.root.engine.subscribe();
    ui.click("Run");
    ui.wait_until("the re-run to succeed", |ui| ui.has("Run succeeded"));

    let seen: Vec<_> = events.try_iter().collect();
    assert!(submitted(&seen).is_empty(), "nothing is paid for again");
    let outcomes = outcomes(&seen);
    assert_eq!(outcomes.len(), 2);
    assert!(
        outcomes
            .values()
            .all(|outcome| matches!(outcome, NodeOutcome::MemoryHit | NodeOutcome::DiskHit))
    );
    assert_eq!(painted(&ui, "Executed"), 0);
    let hits = painted(&ui, "Cache hit (memory)") + painted(&ui, "Cache hit (disk)");
    assert_eq!(hits, 2, "every Node says it was a cache hit");
}

#[test]
fn a_failed_node_and_the_node_it_starves_are_marked_as_such() {
    let mut ui = UiHarness::restored_in(root_with_video_name(), None);
    open_shot(&mut ui, |shot| {
        shot.feed_video_into(VIDEO_NAME);
        shot.set_text(shot.prompt, &format!("A lighthouse {FAIL_MARKER}"));
    });

    ui.click("Run");
    ui.wait_until("the Run to fail", |ui| ui.has("Run failed"));

    assert_eq!(painted(&ui, "Executed"), 1, "the prompt");
    assert_eq!(painted(&ui, "Failed"), 1, "the Text-to-video Node");
    assert_eq!(painted(&ui, "Skipped"), 1, "the Node fed by its video");
    assert!(ui.mentions(FAIL_MARKER), "the reason is shown");
    assert!(takes(&ui).0.is_empty(), "a failed Run yields no Take");
}

/// It says what stands in the way, and where that is changed.
#[test]
fn a_run_over_the_budget_says_why_and_can_be_started_again() {
    let mut ui = UiHarness::open();
    let set_budget = |ui: &UiHarness, budget| {
        let project = ui.engine_project().0;
        let policy = RoutingPolicy {
            budget: Some(budget),
            ..RoutingPolicy::default()
        };
        let set = Command::SetRoutingPolicy { project, policy };
        ui.root.apply(set).unwrap();
    };
    open_shot(&mut ui, |_| {});
    set_budget(&ui, Usd::ZERO);
    ui.harness.run_ok();

    ui.click("Run");
    ui.wait_until("the reason", |ui| ui.mentions("budget of $0.00"));

    assert!(ui.mentions("was not started and nothing was spent"));
    assert!(ui.mentions("Only a higher budget allows it: set it in File > Project Settings…"));
    assert!(takes(&ui).0.is_empty());
    set_budget(&ui, Usd::from_cents(1));
    ui.harness.run_ok();
    ui.click("Run");
    ui.wait_until("the Run to succeed", |ui| ui.has("Run succeeded"));
}

/// A root whose Jobs take `latency` between each of `steps` progress reports.
fn slow_root(latency: Duration, steps: u32) -> TestRoot {
    TestRoot::with_config(|config| {
        config.providers.test_provider.latency = latency;
        config.providers.test_provider.progress_steps = steps;
    })
}

#[test]
fn a_node_shows_its_progress_while_the_run_is_under_way() {
    let mut ui = UiHarness::restored_in(slow_root(Duration::from_secs(3), 59), None);
    open_shot(&mut ui, |_| {});

    ui.click("Run");
    ui.wait_until("a Node's progress", |ui| ui.mentions("%"));

    assert!(ui.has("Running"));
    assert!(takes(&ui).0.is_empty(), "the Run is not over");
    ui.wait_until("the Run to succeed", |ui| ui.has("Run succeeded"));
    assert!(!ui.mentions("%"), "progress is gone once the Node is done");
}

#[test]
fn the_ui_stays_responsive_during_a_run_and_a_cancel_stops_it_without_a_take() {
    let mut ui = UiHarness::restored_in(slow_root(Duration::from_secs(30), 0), None);
    open_shot(&mut ui, |_| {});

    ui.click("Run");
    assert!(ui.has("Running"));
    assert!(!ui.is_enabled("Run"), "one Run at a time");
    assert!(ui.is_enabled("Cancel"));

    // An edit made while the Job is under way lands at once.
    ui.click("Add Node");
    ui.click("Prompt");
    let nodes = || {
        ui.engine_project().1.project.storyboard.unplaced[0]
            .graph
            .nodes
            .len()
    };
    assert_eq!(
        nodes(),
        3,
        "the edit was applied while the Run was under way"
    );

    let started = std::time::Instant::now();
    ui.click("Cancel");
    ui.wait_until("the Run to be cancelled", |ui| ui.has("Run cancelled"));

    assert!(
        started.elapsed() < Duration::from_secs(20),
        "a cancel does not wait for the Job"
    );
    assert!(takes(&ui).0.is_empty(), "a cancelled Run yields no Take");
    assert!(ui.is_enabled("Run"), "the Shot can be run again");
    assert!(!ui.is_enabled("Cancel"), "there is nothing to cancel");
}

#[test]
fn running_only_the_selected_node_runs_it_and_what_feeds_it() {
    let mut ui = UiHarness::open();
    let fixture = open_shot(&mut ui, |_| {});
    assert!(!ui.is_enabled("Run selected"), "no Node is selected");

    let events = ui.root.engine.subscribe();
    let prompt = ui.painted_at("Prompt #1")[0].center();
    ui.click_at(prompt);
    assert!(ui.is_enabled("Run selected"));
    ui.click("Run selected");
    ui.wait_until("the partial Run", |ui| ui.has("Run succeeded"));

    let seen: Vec<_> = events.try_iter().collect();
    let ran: Vec<NodeId> = outcomes(&seen).into_keys().collect();
    assert_eq!(ran, [fixture.prompt], "the video was not a target");
    assert!(takes(&ui).0.is_empty(), "the Output Node did not run");
    assert_eq!(painted(&ui, "Executed"), 1);
}

/// The y of the widget labelled `label`, to say which is above which.
fn top(ui: &UiHarness, label: &str) -> f32 {
    ui.rect(label).min.y
}

#[test]
fn the_inspector_lists_the_takes_newest_first_and_selects_another() {
    let mut ui = UiHarness::open();
    open_shot(&mut ui, |shot| {
        // Another prompt makes another result, so each Run yields a Take.
        for text in ["at dusk", "at dawn", "at noon"] {
            shot.set_text(shot.prompt, &format!("A lighthouse {text}"));
            shot.run_to_end();
        }
    });
    let (all, selected) = takes(&ui);
    let ids: Vec<_> = all.iter().map(|take| take.id).collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(selected, ids.last().copied());

    let name = |id: TakeId| format!("Take {id}");
    assert!(
        top(&ui, &name(ids[2])) < top(&ui, &name(ids[1]))
            && top(&ui, &name(ids[1])) < top(&ui, &name(ids[0])),
        "newest first"
    );
    assert_eq!(ui.harness.get_all_by_label("Selected").count(), 1);
    assert!(
        (ui.rect("Selected").center().y - ui.rect(&name(ids[2])).center().y).abs() < 8.0,
        "the newest Take is the one marked"
    );

    ui.click(&format!("Select {}", name(ids[0])));

    assert_eq!(takes(&ui).1, Some(ids[0]));
    assert!(
        (ui.rect("Selected").center().y - ui.rect(&name(ids[0])).center().y).abs() < 8.0,
        "the mark moved with the selection"
    );
}

#[test]
fn what_a_node_made_is_kept_as_an_asset_from_its_menu() {
    const KEEP: &str = "Keep as Asset";
    let mut ui = UiHarness::open();
    open_shot(&mut ui, |shot| {
        let keeps_no_take = Command::SetOutputNode {
            project: shot.project,
            owner: shot.shot.into(),
            node: shot.video,
            output: false,
        };
        shot.root.apply(keeps_no_take).unwrap();
    });
    let menu_of = |ui: &mut UiHarness, title: &str| {
        let at = header(ui, title);
        ui.secondary_click_at(at);
    };

    menu_of(&mut ui, "Text to video #2");
    assert!(!ui.is_enabled(KEEP));
    ui.hover(KEEP);
    assert!(ui.mentions("Run the Node first"));
    ui.harness.key_press(Key::Escape);
    ui.settle();
    ui.click("Run");
    ui.wait_until("the Run's end", |ui| ui.has("Run succeeded"));
    menu_of(&mut ui, "Prompt #1");
    assert!(!ui.is_enabled(KEEP));
    ui.hover(KEEP);
    assert!(ui.mentions("Only pictures, video, audio and 3D"));
    ui.harness.key_press(Key::Escape);
    ui.settle();

    menu_of(&mut ui, "Text to video #2");
    ui.click(KEEP);

    let assets = |ui: &UiHarness| ui.engine_project().1.project.assets;
    let [video] = &assets(&ui)[..] else {
        panic!("expected one Asset, got {:?}", assets(&ui));
    };
    assert_eq!(video.name, "Shot 1 Node 2 video");
    assert!(!ui.mentions("It is an Asset already"));
    menu_of(&mut ui, "Text to video #2");
    ui.click(KEEP);
    assert!(ui.mentions("It is an Asset already: “Shot 1 Node 2 video”"));
    assert_eq!(assets(&ui).len(), 1);
}
