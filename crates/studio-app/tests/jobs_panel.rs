//! The Jobs panel (#136): every Job of the project, newest first, with what
//! was spent against the budget, and what a user can do about one. Every
//! gesture is driven through the headless UI with the test Provider, and what
//! it did is read back from the engine through the API, never from the panel.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TestRoot;
use common::faces::{portrait, still};
use common::shot::Shot;
use common::ui::UiHarness;
use egui_kittest::kittest::Queryable;
use studio_core::api::{Command, Event, Reply};
use studio_core::{
    AnalysisOutcome, CharacterReference, EditRate, Estimate, FailureKind, Format, JobRecord,
    JobState, NodeId, RoutingPolicy, RoutingPreset, ShotId, Spend, Usd,
};
use studio_ml::test_provider::{
    ENDPOINT, LOSE_ANSWER_MARKER, METERED_TEXT_TO_VIDEO_ENDPOINT, charge_marker, fail_marker,
    only_on,
};
use studio_ui::Selection;

/// Longer than any test waits, so a Job is still queued when it ends.
const FOREVER: Duration = Duration::from_secs(600);

/// A project of the Shot "Lighthouse", closed.
struct Film {
    bundle: PathBuf,
    shot: ShotId,
    video: NodeId,
}

/// Makes a [`Film`] in `root`, after `setup` has worked on its Shot.
fn film(root: &TestRoot, setup: impl FnOnce(&Shot)) -> Film {
    film_of((1080, 1920), root, setup)
}

/// [`film`] whose primary Format is `size`.
fn film_of(size: (u32, u32), root: &TestRoot, setup: impl FnOnce(&Shot)) -> Film {
    let created = root.send(Command::CreateProject {
        path: root.bundles().to_owned(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(size.0, size.1).unwrap(),
    });
    let Ok(Reply::Opened {
        project, bundle, ..
    }) = created
    else {
        panic!("expected Opened, got {created:?}");
    };
    let shot = Shot::in_project(root, project);
    setup(&shot);
    let film = Film {
        bundle,
        shot: shot.shot,
        video: shot.video,
    };
    root.apply_session(Command::CloseProject { project });
    film
}

/// Opens the project at `bundle` in a workspace on `root`, with its Jobs
/// panel in front.
fn open_jobs<'a>(root: TestRoot, bundle: &Path) -> UiHarness<'a> {
    let mut ui = UiHarness::restored_in(root, None);
    ui.dialogs.answer(bundle);
    ui.menu("File", "Open Project…");
    ui.click("Jobs");
    ui
}

/// The engine's own list of the project's Jobs, oldest first.
fn jobs(ui: &UiHarness) -> (Vec<JobRecord>, Spend) {
    let project = ui.engine_project().0;
    match ui.root.send(Command::ListJobs { project }).unwrap() {
        Reply::Jobs { jobs, spend, .. } => (jobs, spend),
        other => panic!("expected Jobs, got {other:?}"),
    }
}

/// The only Job.
fn job(ui: &UiHarness) -> JobRecord {
    let (mut jobs, _) = jobs(ui);
    assert_eq!(jobs.len(), 1, "{jobs:#?}");
    jobs.remove(0)
}

/// Starts a Run and stops once its Job is with the Provider.
fn submit(shot: &Shot) {
    let events = shot.root.engine.subscribe();
    shot.run().unwrap();
    let submitted = |event: &Event| matches!(event, Event::JobSubmitted { .. });
    let waiting = Duration::from_secs(30);
    while !submitted(&events.recv_timeout(waiting).unwrap()) {}
}

fn waits_forever() -> TestRoot {
    TestRoot::with_config(|config| config.providers.test_provider.latency = FOREVER)
}

/// A root whose engine was restarted with the Job of the film in flight.
fn restarted(latency: Duration) -> (TestRoot, Film) {
    let root = waits_forever();
    let film = film(&root, submit);
    let restart = |config: &mut studio_app::AppConfig| {
        config.providers.test_provider.latency = latency;
    };
    (root.restart_with(restart), film)
}

#[test]
fn a_job_in_flight_is_in_the_panel_after_a_restart() {
    let (root, film) = restarted(FOREVER);

    let ui = open_jobs(root, &film.bundle);

    let job = job(&ui);
    assert_eq!(job.state, JobState::Submitted);
    assert_eq!(job.owner, Some(film.shot.into()));
    assert!(ui.has("In progress"));
    assert!(ui.has("Shot “Lighthouse”"));
    assert!(ui.has(ENDPOINT));
    assert!(ui.has("$0.01 estimated"));
    assert!(ui.has("Spent $0.01, with no budget set"));
    let row = format!("Job {}: In progress, Shot “Lighthouse”, {ENDPOINT}", job.id);
    assert!(ui.mentions(&row), "a screen reader hears it as one");
}

#[test]
fn a_job_picked_up_again_shows_how_it_ended_without_a_new_list() {
    let (root, film) = restarted(Duration::from_millis(300));

    let mut ui = open_jobs(root, &film.bundle);
    ui.wait_until("the Job to end", |ui| ui.has("Succeeded"));

    assert_eq!(job(&ui).state, JobState::Succeeded);
    assert!(!ui.has("In progress"));
    let id = job(&ui).id;
    assert!(
        ui.harness
            .query_by_label(&format!("Cancel Job {id}"))
            .is_none()
    );
}

#[test]
fn cancelling_a_job_shows_that_it_was_asked_for_and_then_what_came_of_it() {
    let (root, film) = restarted(FOREVER);
    let mut ui = open_jobs(root, &film.bundle);
    let id = job(&ui).id;
    let events = ui.root.engine.subscribe();

    ui.click(&format!("Cancel Job {id}"));
    ui.wait_until("the Provider's answer", |ui| ui.has("Cancelled"));

    let job = job(&ui);
    assert_eq!(job.state, JobState::Cancelled);
    assert!(job.cancel_requested_at.is_some());
    assert!(ui.mentions("the estimate counts as spent"));
    assert_eq!(jobs(&ui).1.total(), Estimate::exactly(Usd::from_cents(1)));
    let states: Vec<_> = (events.try_iter())
        .filter_map(|event| match event {
            Event::JobUpdated { job, .. } => Some(job.state),
            _ => None,
        })
        .collect();
    assert_eq!(states, [JobState::Submitted, JobState::Cancelled]);
}

#[test]
fn a_job_that_a_run_needs_is_not_cancelled_and_the_user_hears_why() {
    let root = waits_forever();
    let film = film(&root, |_| {});
    let mut ui = open_jobs(root, &film.bundle);
    let project = ui.engine_project().0;
    ui.root.run(project, film.shot, None).unwrap();
    ui.wait_until("the Job", |ui| ui.has("In progress"));
    let id = job(&ui).id;

    ui.click(&format!("Cancel Job {id}"));

    assert!(ui.mentions("Cancel that Run instead"));
    assert_eq!(job(&ui).cancel_requested_at, None);
    assert!(ui.has("In progress"), "nothing was cancelled");
    assert!(ui.is_enabled(&format!("Cancel Job {id}")), "to try again");
}

/// A film whose only Job is `unknown`: the Provider's answer was lost.
fn with_a_lost_job(root: &TestRoot) -> Film {
    film(root, |shot| {
        shot.set_text(shot.prompt, &format!("A lighthouse {LOSE_ANSWER_MARKER}"));
        shot.run_to_end();
    })
}

#[test]
fn an_unknown_job_is_dismissed_only_once_the_user_confirms_and_still_counts() {
    let root = TestRoot::new();
    let film = with_a_lost_job(&root);
    let mut ui = open_jobs(root, &film.bundle);
    let (id, spent) = (job(&ui).id, jobs(&ui).1);
    assert!(ui.has("Unknown"));
    assert!(ui.mentions("nobody can tell whether it ran"));

    ui.click(&format!("Dismiss Job {id}"));
    assert!(ui.mentions("still counts as spent"));
    ui.click(&format!("Keep Job {id}"));
    assert!(!job(&ui).dismissed);

    ui.click(&format!("Dismiss Job {id}"));
    assert!(!job(&ui).dismissed, "it only asked");
    ui.click(&format!("Dismiss Job {id} for good"));

    let dismissed = job(&ui);
    assert!(dismissed.dismissed);
    assert_eq!(dismissed.state, JobState::Unknown);
    assert_eq!(jobs(&ui).1, spent, "its money still counts");
    assert!(ui.has("Unknown, dismissed"));
    assert!(ui.has("Spent $0.01, with no budget set"));
    assert!(!ui.has(&format!("Dismiss Job {id}")));
}

#[test]
fn an_unknown_job_can_be_dismissed_by_keyboard_alone() {
    let root = TestRoot::new();
    let film = with_a_lost_job(&root);
    let mut ui = open_jobs(root, &film.bundle);
    let id = job(&ui).id;
    let press = |ui: &mut UiHarness, modifiers, key| {
        ui.harness.key_press_modifiers(modifiers, key);
        ui.settle();
    };
    let (none, shift) = (egui::Modifiers::NONE, egui::Modifiers::SHIFT);

    let dismiss = format!("Dismiss Job {id}");
    ui.harness.get_by_label(&dismiss).focus();
    ui.settle();
    press(&mut ui, none, egui::Key::Enter);
    let keep = format!("Keep Job {id}");
    assert!(ui.harness.get_by_label(&keep).is_focused(), "the safe one");
    press(&mut ui, shift, egui::Key::Tab);
    press(&mut ui, none, egui::Key::Enter);

    assert!(job(&ui).dismissed);
    let row = format!("Job {id}: Unknown, dismissed");
    let row = ui.harness.get_by_label_contains(&row);
    assert!(row.is_focused(), "the keyboard is still in the list");
}

#[test]
fn a_job_leads_to_its_node_or_its_shot_or_says_that_the_shot_is_gone() {
    let root = TestRoot::new();
    let film = film(&root, |shot| {
        shot.run_to_end();
    });
    let mut ui = open_jobs(root, &film.bundle);
    let project = ui.engine_project().0;
    let (shot, node) = (film.shot, film.video);
    let go = format!("Go to Shot “Lighthouse” of Job {}", job(&ui).id);

    ui.click(&go);
    let selected = ui.harness.state().selection();
    let owner = shot.into();
    assert_eq!(selected, Selection::Node { owner, node });

    let remove = Command::RemoveNode {
        project,
        owner: shot.into(),
        node,
    };
    ui.root.apply(remove).unwrap();
    ui.wait_until("the Node to go", |ui| {
        ui.harness.state().selection() == Selection::Shot(shot)
    });
    ui.click(&go);
    assert_eq!(ui.harness.state().selection(), Selection::Shot(shot));

    ui.root
        .apply(Command::DeleteShot { project, shot })
        .unwrap();
    ui.wait_until("the Shot to go", |ui| ui.has("A Shot that was deleted"));
    assert!(!ui.has(&go), "there is nowhere to go");
    assert_eq!(job(&ui).owner, Some(shot.into()), "the ledger keeps its id");
}

#[test]
fn a_fallback_names_the_endpoint_that_ran_and_the_one_that_failed_says_why() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.metered = true);
    // As small as the metered Endpoint makes.
    let film = film_of((96, 128), &root, |shot| {
        let policy = RoutingPolicy {
            preset: RoutingPreset::Economy,
            budget: Some(Usd::from_cents(5_000)),
            ..RoutingPolicy::default()
        };
        let project = shot.project;
        let set = Command::SetRoutingPolicy { project, policy };
        shot.root.apply(set).unwrap();
        let down = only_on(ENDPOINT, &fail_marker(FailureKind::Unavailable));
        let text = format!("A lighthouse {down}{}", charge_marker(0.25));
        shot.set_text(shot.prompt, &text);
    });
    let mut ui = open_jobs(root, &film.bundle);
    let project = ui.engine_project().0;
    ui.root.run(project, film.shot, None).unwrap();
    ui.wait_until("the second Job", |ui| ui.has("Succeeded"));

    let (jobs, spend) = jobs(&ui);
    let [failed, ran] = &jobs[..] else {
        panic!("expected two Jobs, got {jobs:#?}");
    };
    assert_eq!(failed.ran_on.to_string(), ENDPOINT);
    assert_eq!(ran.ran_on.to_string(), METERED_TEXT_TO_VIDEO_ENDPOINT);
    assert!(ui.has(ENDPOINT) && ui.has(METERED_TEXT_TO_VIDEO_ENDPOINT));
    let top = |label: &str| ui.rect(label).min.y;
    assert!(top("Succeeded") < top("Failed"), "newest first");
    assert!(ui.has("It failed: the Endpoint is unavailable."));
    assert!(ui.mentions("The Provider said: “the prompt holds"));
    assert!(
        top("It failed: the Endpoint is unavailable.") < {
            let said = ui.harness.get_by_label_contains("The Provider said:");
            said.rect().min.y
        }
    );
    assert!(ui.has(&format!("Fell back from {ENDPOINT}.")));
    // The Provider of the Job that failed charged for it too. That is neither
    // the estimate of one Job nor that of the other.
    let charged = Some(Usd::from_cents(25));
    assert_eq!(failed.actual_cost_usd, charged);
    assert_eq!(ran.actual_cost_usd, charged);
    assert_ne!(Some(failed.est_cost.usd), charged);
    assert_ne!(Some(ran.est_cost.usd), charged);
    assert_eq!(spend.actual_usd, Usd::from_cents(50));
    assert_eq!(ui.harness.get_all_by_label("$0.25 reported").count(), 2);
    assert!(ui.has("Spent $0.50 of a budget of $50.00"));
    assert!(ui.has("$0.50 reported by Providers, $0.00 estimated"));

    ui.click("Go to Shot “Lighthouse” of Job 2");
    ui.click("Shot");
    ui.harness.run_ok();
    let fell_back = format!("Fell back to {METERED_TEXT_TO_VIDEO_ENDPOINT}");
    assert!(ui.mentions(&fell_back), "the Node says so too");
}

/// Opens the film in `root` at its Node Graph, and starts a Run of it.
fn run_in_view<'a>(root: TestRoot) -> UiHarness<'a> {
    let film = film(&root, |_| {});
    let mut ui = open_jobs(root, &film.bundle);
    ui.click("Shot");
    ui.click("Lighthouse");
    ui.click("Run");
    ui
}

#[test]
fn a_node_whose_provider_says_nothing_shows_only_that_it_was_submitted() {
    let mut ui = run_in_view(waits_forever());

    ui.wait_until("the Job", |ui| ui.has("Submitted"));

    assert!(!ui.mentions("%"), "nobody has reported progress");
}

#[test]
fn a_node_shows_its_phase_and_the_progress_its_provider_reports() {
    // It reports a thousandth more ten times a second, so it is far from done
    // however long this takes to look.
    let mut ui = run_in_view(TestRoot::with_config(|config| {
        config.providers.test_provider.latency = Duration::from_secs(100);
        config.providers.test_provider.progress_steps = 999;
    }));

    ui.wait_until("progress", |ui| ui.mentions("%"));
    assert!(ui.mentions("Running "), "with what it is doing");

    ui.click("Cancel");
    ui.wait_until("the Run to end", |ui| ui.has("Run cancelled"));
    assert!(!ui.mentions("%"));
}

#[test]
fn a_project_without_jobs_says_so_and_what_its_budget_is() {
    let root = TestRoot::new();
    let film = film(&root, |shot| {
        let policy = RoutingPolicy {
            budget: Some(Usd::ZERO),
            ..RoutingPolicy::default()
        };
        let project = shot.project;
        let set = Command::SetRoutingPolicy { project, policy };
        shot.root.apply(set).unwrap();
    });

    let ui = open_jobs(root, &film.bundle);

    assert!(ui.has("No Jobs yet"));
    assert!(ui.has("Spent $0.00 of a budget of $0.00"));
    assert!(ui.mentions("nothing that costs money will start"));
}

/// Otherwise one look at a video of faces would bury every other Job.
#[test]
fn an_analysis_is_one_line_however_many_jobs_it_takes_and_is_cancelled_there() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.faces = true;
        // Long enough that a slow machine sees the second Job before the last
        // has ended.
        config.providers.test_provider.latency = Duration::from_secs(4);
    });
    let film = film(&root, |_| {});
    let files = [0, 1, 2].map(|person| {
        let faces = [portrait(person)];
        still(root.bundles(), &format!("face-{person}"), &faces)
    });
    let ui = &mut open_jobs(root, &film.bundle);
    let project = ui.engine_project().0;
    let references = files.map(|file| CharacterReference {
        asset: ui.root.import(project, file),
        crop: None,
    });
    let created = ui.root.send(Command::CreateCharacter {
        project,
        name: "Mara".to_owned(),
    });
    let Ok(Reply::CharacterCreated { character, .. }) = created else {
        panic!("expected CharacterCreated, got {created:?}");
    };
    let set = ui.root.send(Command::SetCharacterReferences {
        project,
        character,
        references: references.to_vec(),
    });
    set.unwrap();
    let events = ui.root.engine.subscribe();
    let started = ui.root.send(Command::AnalyzeReferences {
        project,
        character,
        acceptance: None,
    });
    assert!(matches!(started, Ok(Reply::AnalysisStarted { .. })));
    let line = "analysis 1: In progress, The references of “Mara”";
    ui.wait_until("its line", |ui| ui.mentions(line));
    ui.wait_until("its second Job", |ui| jobs(ui).0.len() > 1);
    // That one waits for its turn first.
    ui.wait_until("its line again", |ui| ui.mentions(line));
    assert!(!ui.mentions("Job 1:") && !ui.mentions("Job 2:"));

    ui.click("Cancel analysis 1");

    let waiting = Duration::from_secs(30);
    let outcome = loop {
        if let Event::AnalysisFinished { outcome, .. } = events.recv_timeout(waiting).unwrap() {
            break outcome;
        }
    };
    assert_eq!(outcome, AnalysisOutcome::Cancelled);
    ui.wait_until("its end", |ui| ui.mentions("analysis 1: Cancelled"));
    assert!(jobs(ui).0.len() < 3, "it asked for nothing more");
}
