//! The Run confirmation (#135), headless: what a Run needs its user to agree
//! to is asked in one dialog, however the Run was started. Every test drives
//! the real workspace and reads back from the engine, through the API, that
//! nothing was submitted before the user agreed, and what was after.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use common::TestRoot;
use common::fal;
use common::local::depth_fixture;
use common::secrecy::{KEY, set};
use common::ui::UiHarness;
use common::weights::{host, id};
use eframe::egui::{self, Key};
use egui_kittest::kittest::Queryable;
use studio_app::AppConfig;
use studio_core::api::{Command, Reply};
use studio_core::{
    AssetId, Capability, CostClass, EditRate, ExecCtx, ExecError, FailureKind, Format, JobNode,
    JobRecord, JobRequest, JobState, ModelState, NodeId, NodeTypeDescriptor, NodeTypeId,
    NodeVersion, OutputRights, ParamValue, PortDecl, PortType, ProjectId, Rational, Resolution,
    ResolutionChoice, RoutingPolicy, RoutingPreset, ShotId, Usd, Values, WeightManifest,
};
use studio_ml::loopback::Loopback;
use studio_ml::test_provider::{
    ENDPOINT, IMAGE_TO_VIDEO_ENDPOINT, LOSE_ANSWER_MARKER, METERED_IMAGE_TO_VIDEO_ENDPOINT,
    METERED_TEXT_TO_VIDEO_ENDPOINT, fail_marker, only_on,
};
use studio_ml::weights::fixtures::{DEPTH, RESTRICTED};
use studio_ml::weights::{Store, catalog};

const FILM: &str = "“Text to video #2”";

/// The button that starts nothing.
const NO: &str = "Don't run";

fn cents(cents: u64) -> Usd {
    Usd::from_cents(cents)
}

/// Asks above `threshold`, and prefers the cheapest Endpoint.
fn asks_above(threshold: Usd) -> RoutingPolicy {
    RoutingPolicy {
        preset: RoutingPreset::Economy,
        confirm_threshold: threshold,
        ..RoutingPolicy::default()
    }
}

/// The Shot "Lighthouse" of the open project, and the engine that has it.
struct Bench<'a> {
    root: &'a TestRoot,
    project: ProjectId,
    shot: ShotId,
}

impl Bench<'_> {
    fn apply(&self, command: Command) {
        self.root.apply(command).unwrap();
    }

    fn set_policy(&self, policy: RoutingPolicy) {
        let project = self.project;
        self.apply(Command::SetRoutingPolicy { project, policy });
    }

    fn pin(&self, node: NodeId, endpoint: &str) {
        self.apply(Command::PinEndpoint {
            project: self.project,
            owner: self.shot.into(),
            node,
            endpoint: Some(id(endpoint)),
        });
    }

    fn set(&self, node: NodeId, name: &str, value: ParamValue) {
        self.apply(Command::SetParam {
            project: self.project,
            owner: self.shot.into(),
            node,
            name: name.to_owned(),
            value: Some(value),
        });
    }

    /// A Node of `node_type` fed by `inputs`.
    fn add<const N: usize>(
        &self,
        node_type: &str,
        params: [(&str, ParamValue); N],
        inputs: &[(NodeId, &str, &str)],
    ) -> NodeId {
        let (project, shot) = (self.project, self.shot);
        let node = self.root.add_node(project, shot, node_type, params);
        for &(from, output, input) in inputs {
            (self.root).connect(project, shot, (from, output), (node, input));
        }
        node
    }

    fn output(&self, node: NodeId) {
        self.root.set_output(self.project, self.shot, node);
    }

    fn prompt(&self, text: &str) -> NodeId {
        self.add("prompt", [("text", ParamValue::Text(text.to_owned()))], &[])
    }

    /// A second of video from `text`, as an Output Node. In an empty graph
    /// the prompt is Node 1 and this is Node 2.
    fn film(&self, text: &str) -> NodeId {
        let prompt = self.prompt(text);
        let second = ParamValue::Rational(Rational::whole(1));
        let film = self.add(
            "text_to_video",
            [("duration", second)],
            &[(prompt, "text", "prompt")],
        );
        self.output(film);
        film
    }

    fn picture(&self) -> NodeId {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../studio-media/tests/fixtures");
        self.source(
            self.root
                .import(self.project, fixtures.join("quadrants.png")),
        )
    }

    fn source(&self, asset: AssetId) -> NodeId {
        self.add("asset_source", [("asset", ParamValue::Asset(asset))], &[])
    }

    /// A second of video that starts on the image of `from`, as an Output
    /// Node.
    fn animate(&self, from: (NodeId, &str), text: &str) -> NodeId {
        let prompt = self.prompt(text);
        let second = ParamValue::Rational(Rational::whole(1));
        let video = self.add(
            "image_to_video",
            [("duration", second)],
            &[(from.0, from.1, "first_image"), (prompt, "text", "prompt")],
        );
        self.output(video);
        video
    }

    /// A depth map of an imported picture, made by [`DEPTH`], as an Output
    /// Node.
    fn depth(&self) -> NodeId {
        let picture = self.root.import(self.project, depth_fixture("image.png"));
        let depth = self.add("depth_map", [], &[(self.source(picture), "media", "media")]);
        self.output(depth);
        self.pin(depth, DEPTH);
        depth
    }
}

/// The workspace over `root` with the Shot "Lighthouse" selected, as `build`
/// made it.
fn open<'a>(root: TestRoot, build: impl FnOnce(&Bench)) -> UiHarness<'a> {
    let mut ui = UiHarness::restored_in(root, None);
    let created = ui.root.send(Command::CreateProject {
        path: ui.root.bundles().to_owned(),
        name: "Pilot".to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(96, 96).unwrap(),
    });
    let Ok(Reply::Opened {
        project, bundle, ..
    }) = created
    else {
        panic!("expected Opened, got {created:?}");
    };
    let shot = ui.root.create_shot(project, None, "Lighthouse").unwrap();
    build(&Bench {
        root: &ui.root,
        project,
        shot,
    });
    ui.root.apply_session(Command::CloseProject { project });
    ui.dialogs.answer(&bundle);
    ui.menu("File", "Open Project…");
    ui.click("Shot");
    ui.click("Lighthouse");
    ui.harness.run_ok();
    ui
}

/// Changes the open project behind the workspace, as another client does.
fn change(ui: &mut UiHarness, change: impl FnOnce(&Bench)) {
    let (project, snapshot) = ui.engine_project();
    change(&Bench {
        root: &ui.root,
        project,
        shot: snapshot.project.storyboard.unplaced[0].id,
    });
    ui.harness.run_ok();
    ui.settle();
}

fn jobs(ui: &UiHarness) -> Vec<JobRecord> {
    let project = ui.engine_project().0;
    match ui.root.send(Command::ListJobs { project }) {
        Ok(Reply::Jobs { jobs, .. }) => jobs,
        other => panic!("expected Jobs, got {other:?}"),
    }
}

/// The Endpoints Jobs were submitted to, in order.
fn went_to(ui: &UiHarness) -> Vec<String> {
    jobs(ui).into_iter().map(|job| job.ran_on.0).collect()
}

fn takes(ui: &UiHarness) -> usize {
    let project = ui.engine_project().1.project;
    project.storyboard.unplaced[0].takes.len()
}

fn is_asked(ui: &UiHarness) -> bool {
    ui.mentions("It needs your agreement.")
}

/// Lets as much time go by as the user has to read before they can answer.
fn read(ui: &mut UiHarness) {
    ui.harness.run_steps(4);
}

/// Stops egui's clock, so that however many frames it takes nobody has had
/// time to read, or lets it go on.
fn stop_the_clock(ui: &mut UiHarness, stop: bool) {
    let now = ui.harness.ctx.input(|input| input.time);
    ui.harness.input_mut().time = stop.then_some(now);
}

/// Clicks `run`, and reads what is asked then.
fn ask(ui: &mut UiHarness, run: &str) {
    ui.click(run);
    assert!(is_asked(ui), "it runs without asking");
    read(ui);
}

/// Ticks the box that says `what`, scrolling to it first.
fn tick(ui: &mut UiHarness, what: &str) {
    ui.harness.get_by_label(what).scroll_to_me();
    ui.settle();
    ui.click(what);
}

fn is_ticked(ui: &UiHarness, what: &str) -> bool {
    let node = ui.harness.get_by_label(what);
    let toggled = egui_kittest::kittest::NodeT::accesskit_node(&node).toggled();
    toggled == Some(egui::accesskit::Toggled::True)
}

fn press(ui: &mut UiHarness, key: Key) {
    ui.harness.key_press(key);
    ui.settle();
}

fn focused(ui: &UiHarness, label: &str) -> bool {
    ui.harness.get_by_label(label).is_focused()
}

/// Waits for the Run under way, which has to succeed.
fn succeeds(ui: &mut UiHarness) {
    ui.wait_until("the Run to succeed", |ui| ui.has("Run succeeded"));
}

fn metered() -> TestRoot {
    TestRoot::with_config(|config| config.providers.test_provider.metered = true)
}

/// The weights of [`DEPTH`], under the licence of [`RESTRICTED`], which has
/// to be accepted. Its Endpoint knows them under their own, so what is agreed
/// to for these lets none of its Jobs download anything.
fn restricted_depth() -> Vec<WeightManifest> {
    let mut all = catalog();
    let restricted = all
        .iter()
        .find(|manifest| manifest.endpoint == id(RESTRICTED));
    let licence = restricted.unwrap().files[0].licence.clone();
    let depth = all
        .iter_mut()
        .find(|manifest| manifest.endpoint == id(DEPTH));
    for file in &mut depth.unwrap().files {
        file.licence = licence.clone();
        file.output_rights = OutputRights::NonCommercial;
    }
    all
}

/// A root with everything there is to ask about: a Provider in the cloud, with
/// prices, and a Model whose weights `host` has, under a licence to accept.
/// Its Node type `open_ended` makes video of a length only its Endpoint will
/// know.
fn demanding(host: &Loopback) -> TestRoot {
    TestRoot::with_services(|services| {
        let mut config = AppConfig::new(services.cache_dir.clone());
        config.providers.loopback_port = Some(host.port());
        config.providers.test_provider.cloud = true;
        config.providers.test_provider.metered = true;
        services.providers = studio_app::build_services(&config).unwrap().providers;
        let store = Store::new(config.models, restricted_depth(), &config.providers);
        services.weights = Arc::new(store);
        let mut node_types = studio_app::nodes::node_types();
        let never_run = |_: &ExecCtx<'_>, _: &Values| -> Result<JobRequest, ExecError> {
            unreachable!("nothing Runs it")
        };
        let open_ended = NodeTypeDescriptor {
            ordered_params: Vec::new(),
            ranges: BTreeMap::new(),
            id: NodeTypeId::new("open_ended"),
            version: NodeVersion::Native(1),
            inputs: vec![PortDecl::new("prompt", PortType::Text)],
            outputs: vec![PortDecl::new("video", PortType::Video)],
            params: BTreeMap::new(),
            added_params: BTreeSet::new(),
            reads_set: false,
            cost: CostClass::Expensive,
            capability: Some(Capability::TextToVideo),
        };
        node_types
            .register(open_ended, Arc::new(JobNode::new(never_run, &["video"])))
            .unwrap();
        services.node_types = Arc::new(node_types);
    })
}

#[test]
fn a_run_that_needs_nothing_asks_nothing() {
    let mut ui = open(TestRoot::new(), |bench| {
        bench.film("A lighthouse at dusk");
    });

    ui.click("Run");

    assert!(!is_asked(&ui));
    succeeds(&mut ui);
}

#[test]
fn the_button_names_the_cost_and_only_it_starts_the_run() {
    let mut ui = open(TestRoot::new(), |bench| {
        bench.film("A lighthouse at dusk");
        bench.set_policy(RoutingPolicy {
            budget: Some(cents(5)),
            ..asks_above(Usd::ZERO)
        });
    });

    ask(&mut ui, "Run");

    for shown in [
        "Run Shot “Lighthouse”?",
        "New cost: $0.01",
        "That is above $0.00, from where this project asks first.",
        "Left of the project's budget: $0.05 of $0.05.",
    ] {
        assert!(ui.has(shown), "{shown}");
    }
    assert!(!ui.is_enabled("Run"), "it asks about one Run at a time");
    assert!(jobs(&ui).is_empty(), "nothing is submitted before");

    ui.click("Run for $0.01");
    assert!(!is_asked(&ui));
    succeeds(&mut ui);
    assert_eq!(went_to(&ui), [ENDPOINT]);
    assert_eq!(takes(&ui), 1);
}

#[test]
fn declining_starts_nothing_and_gives_the_keyboard_back() {
    let mut ui = open(TestRoot::new(), |bench| {
        bench.film("A lighthouse at dusk");
        bench.set_policy(asks_above(Usd::ZERO));
    });

    ask(&mut ui, "Run");
    ui.click(NO);
    assert!(!is_asked(&ui) && ui.is_enabled("Run"));

    ui.harness.get_by_label("Run").focus();
    ui.settle();
    for decline in [Key::Escape, Key::Enter, Key::Space] {
        press(&mut ui, Key::Enter);
        assert!(is_asked(&ui), "{decline:?}");
        read(&mut ui);
        press(&mut ui, decline);
        assert!(!is_asked(&ui), "{decline:?}");
        ui.harness.run_ok();
        assert!(focused(&ui, "Run"), "{decline:?}");
    }

    assert!(jobs(&ui).is_empty());
    assert_eq!(takes(&ui), 0);
}

#[test]
fn neither_a_double_click_nor_a_key_held_down_answers_it() {
    let mut ui = open(TestRoot::new(), |bench| {
        bench.film("A lighthouse at dusk");
        bench.set_policy(asks_above(Usd::ZERO));
    });

    // Where the second click will land on the button that agrees.
    let run = "Run for $0.01";
    ask(&mut ui, "Run");
    assert!(ui.is_enabled(run));
    let at = ui.rect(run).center();
    press(&mut ui, Key::Escape);
    ui.harness.get_by_label("Run").focus();
    ui.harness.hover_at(at);
    ui.settle();
    stop_the_clock(&mut ui, true);
    press(&mut ui, Key::Enter);
    assert!(ui.mentions("Spent so far"), "all there is to know is there");
    assert!(!ui.is_enabled(run), "nobody has read it yet");
    ui.click_in_one_frame();
    assert!(is_asked(&ui) && jobs(&ui).is_empty());
    stop_the_clock(&mut ui, false);
    press(&mut ui, Key::Escape);

    // egui takes a second press without a release for a repeat.
    let hold = |ui: &mut UiHarness| {
        for _ in 0..8 {
            ui.harness.event(egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            ui.settle();
        }
    };
    ui.harness.get_by_label("Run").focus();
    ui.settle();
    hold(&mut ui);
    assert!(is_asked(&ui), "it is there to be read");
    assert!(focused(&ui, NO));
    // Also on the button that agrees.
    ui.harness.get_by_label(run).focus();
    hold(&mut ui);
    assert!(is_asked(&ui) && jobs(&ui).is_empty());

    ui.harness.key_up(Key::Enter);
    ui.settle();
    press(&mut ui, Key::Enter);
    assert!(!is_asked(&ui), "a new press is an answer");
    succeeds(&mut ui);
    assert_eq!(jobs(&ui).len(), 1);
}

/// What is behind the dialog can't be changed from the keyboard, nor can the
/// keyboard leave it.
#[test]
fn the_keyboard_stays_in_the_dialog() {
    let mut ui = open(TestRoot::new(), |bench| {
        bench.film("A lighthouse at dusk");
        bench.set_policy(asks_above(Usd::ZERO));
    });
    let node = ui.painted_at("Text to video #2")[0].center();
    ui.click_at(node);
    ui.harness.hover_at(node);
    ask(&mut ui, "Run");
    let before = ui.engine_project().1;

    ui.harness.hover_at(node);
    press(&mut ui, Key::Delete);
    ui.command(Key::Z);
    for _ in 0..6 {
        press(&mut ui, Key::Tab);
        assert!(
            focused(&ui, NO) || focused(&ui, "Run for $0.01"),
            "the keyboard is behind the dialog"
        );
    }

    assert_eq!(ui.engine_project().1, before);
    assert!(is_asked(&ui));
}

/// Nobody should tick what they can't see.
#[test]
fn the_keyboard_brings_what_it_reaches_into_sight() {
    let host = host();
    let mut ui = open(demanding(&host), |bench| {
        let picture = bench.picture();
        let video = bench.animate((picture, "media"), "The lamp turns");
        bench.pin(video, IMAGE_TO_VIDEO_ENDPOINT);
        bench.depth();
    });
    ui.harness.set_size(egui::vec2(1280.0, 560.0));
    ui.settle();
    ask(&mut ui, "Run");
    let last = format!("Accept the licence Test Research-Only Licence of {DEPTH}");
    assert!(!ui.shows_whole(&last), "the list is longer than the dialog");

    let list = |ui: &UiHarness| {
        let top = ui
            .rect("This project has no budget. Spent so far: $0.00.")
            .bottom();
        top..=ui.rect(NO).top()
    };
    for modifiers in [egui::Modifiers::NONE, egui::Modifiers::SHIFT] {
        let mut reached = Vec::new();
        for _ in 0..12 {
            ui.harness.key_press_modifiers(modifiers, Key::Tab);
            ui.settle();
            // It moves there.
            ui.harness.run_steps(8);
            let (name, at) = ui.focused().expect("the dialog has the keyboard");
            if name != NO {
                let list = list(&ui);
                let seen = list.contains(&at.top()) && list.contains(&at.bottom());
                assert!(seen, "{modifiers:?}: {name} at {at:?}, not in {list:?}");
            }
            reached.push(name);
        }
        for name in [
            &format!("Send my media to {IMAGE_TO_VIDEO_ENDPOINT}"),
            &format!("Files of {DEPTH}"),
            &last,
            "https://weights.example/licence",
        ] {
            assert!(reached.iter().any(|other| other == name), "{name}");
        }
    }
}

#[test]
fn every_need_is_agreed_to_by_itself_and_exactly_that_is_sent() {
    let host = host();
    let mut ui = open(demanding(&host), |bench| {
        bench.film("A lighthouse at dusk");
        let picture = bench.picture();
        let video = bench.animate((picture, "media"), "The lamp turns");
        bench.pin(video, IMAGE_TO_VIDEO_ENDPOINT);
        bench.depth();
        bench.set_policy(asks_above(cents(1)));
    });

    ask(&mut ui, "Run");

    let ticks = [
        format!("Send my media to {IMAGE_TO_VIDEO_ENDPOINT}"),
        format!("Download 131 kB for {DEPTH}"),
        format!("Accept the licence Test Research-Only Licence of {DEPTH}"),
    ];
    for shown in [
        "New cost: $0.02",
        "This project has no budget. Spent so far: $0.00.",
        "What its Provider keeps of them is not known here. Its own terms say.",
        "https://weights.example/licence",
    ] {
        assert!(ui.has(shown), "{shown}");
    }
    let rights = "What it makes may not be used for anything that earns money.";
    let said = ui.harness.query_all_by_label(rights).count();
    assert_eq!(said, 2, "with the download and with the licence");
    let run = "Run for $0.02";
    for what in &ticks {
        assert!(!is_ticked(&ui, what), "{what}");
        assert!(!ui.is_enabled(run), "{what} is not agreed to");
        tick(&mut ui, what);
    }
    assert!(ui.is_enabled(run));
    // Taken back, it isn't agreed to.
    tick(&mut ui, &ticks[2]);
    assert!(!ui.is_enabled(run));
    tick(&mut ui, &ticks[2]);
    assert!(jobs(&ui).is_empty(), "nothing is submitted before");
    assert!(host.requests().is_empty(), "nor is anything fetched");

    ui.click(run);
    // The Job on this machine fails: see `restricted_depth`.
    ui.wait_until("the end of the Run", |ui| ui.has("Run failed"));

    assert_eq!(jobs(&ui).len(), 3);
    // All but the cost is remembered, which was for that Run alone.
    change(&mut ui, |bench| {
        let video = NodeId(5);
        bench.apply(Command::Reroll {
            project: bench.project,
            owner: bench.shot.into(),
            node: video,
        });
        bench.set_policy(asks_above(Usd::ZERO));
    });
    ask(&mut ui, "Run");
    assert!(ui.is_enabled("Run for $0.01"), "there is nothing to tick");
}

/// The Provider's own words for what becomes of a picture, before it gets one.
#[test]
fn a_provider_says_what_becomes_of_the_media_it_is_sent() {
    let vendor = Loopback::replay(fal::animations());
    let port = vendor.port();
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(port));
    root.apply_session(set("fal", KEY));
    let mut ui = open(root, |bench| {
        let prompt = bench.prompt("A lighthouse at dusk");
        let picture = bench.source(bench.root.import(bench.project, fal::picture()));
        let video = bench.add(
            "image_to_video",
            [
                ("duration", ParamValue::Rational(Rational::whole(4))),
                (
                    "resolution",
                    ParamValue::Resolution(ResolutionChoice::Named(Resolution::new(720).unwrap())),
                ),
            ],
            &[
                (picture, "media", "first_image"),
                (prompt, "text", "prompt"),
            ],
        );
        bench.output(video);
        bench.pin(video, fal::ANIMATION_ENDPOINT);
    });

    ask(&mut ui, "Run");

    assert!(ui.has("New cost: $0.12"));
    let said =
        "What becomes of them there: fal is asked to delete the uploaded file after 24 hours";
    assert!(ui.mentions(said));
    assert!(ui.mentions("for 90 days") && ui.mentions("open to anyone with the link to it."));
    assert!(!ui.mentions("is not known here"));
    tick(
        &mut ui,
        &format!("Send my media to {}", fal::ANIMATION_ENDPOINT),
    );
    ui.click(NO);
    assert!(!is_asked(&ui) && jobs(&ui).is_empty());
    assert!(vendor.requests().is_empty(), "fal heard nothing");
}

#[test]
fn a_model_is_downloaded_once_the_user_says_so() {
    let host = host();
    let port = host.port();
    let root = TestRoot::with_config(|config| config.providers.loopback_port = Some(port));
    let mut ui = open(root, |bench| {
        bench.depth();
    });
    let state = |ui: &UiHarness| match ui.root.send(Command::ListModels) {
        Ok(Reply::Models { models }) => {
            let mut models = models.into_iter();
            let depth = models.find(|status| status.manifest.endpoint == id(DEPTH));
            depth.expect("the Model is listed").state
        }
        other => panic!("expected Models, got {other:?}"),
    };

    ask(&mut ui, "Run");
    for shown in [
        "New cost: $0.00",
        "Apache License 2.0",
        "What it makes may be used for anything, paid work included.",
    ] {
        assert!(ui.has(shown), "{shown}");
    }
    assert!(!ui.mentions("Accept the licence"), "it has no conditions");
    tick(&mut ui, &format!("Download 131 kB for {DEPTH}"));
    assert!(host.requests().is_empty(), "nothing is fetched before");
    assert_eq!(state(&ui), ModelState::NotDownloaded);

    ui.click("Run for $0.00");
    succeeds(&mut ui);
    assert_eq!(state(&ui), ModelState::Downloaded);
}

#[test]
fn a_run_refused_again_shows_what_changed() {
    let mut ui = open(metered(), |bench| {
        let film = bench.film("A lighthouse at dusk");
        bench.pin(film, METERED_TEXT_TO_VIDEO_ENDPOINT);
        bench.set_policy(asks_above(cents(1)));
    });
    ask(&mut ui, "Run");
    assert!(ui.has("New cost: $0.10"));

    // It costs more by the time the user agrees.
    let seconds = |seconds| ParamValue::Rational(Rational::whole(seconds));
    change(&mut ui, |bench| {
        bench.set(NodeId(2), "duration", seconds(2));
    });
    stop_the_clock(&mut ui, true);
    ui.click("Run for $0.10");
    let run = "Run for $0.20";
    assert!(!ui.is_enabled(run), "it is a new question to read");
    stop_the_clock(&mut ui, false);

    assert!(is_asked(&ui) && jobs(&ui).is_empty());
    assert!(ui.mentions(
        "Not started, as this changed since you agreed: the new cost is $0.20, and was $0.10."
    ),);
    assert!(ui.has("That is more than the $0.10 you agreed to."));
    read(&mut ui);
    ui.click(run);
    succeeds(&mut ui);
    assert_eq!(jobs(&ui).len(), 1);
}

#[test]
fn what_a_refused_run_needs_besides_is_marked_and_the_rest_stays_agreed() {
    let host = host();
    let mut ui = open(demanding(&host), |bench| {
        let picture = bench.picture();
        let video = bench.animate((picture, "media"), "The lamp turns");
        bench.pin(video, IMAGE_TO_VIDEO_ENDPOINT);
    });
    ask(&mut ui, "Run");
    let own = format!("Send my media to {IMAGE_TO_VIDEO_ENDPOINT}");
    tick(&mut ui, &own);

    change(&mut ui, |bench| {
        let picture = NodeId(1);
        let other = bench.animate((picture, "media"), "Fog rolls in");
        bench.pin(other, METERED_IMAGE_TO_VIDEO_ENDPOINT);
    });
    ui.click("Run for $0.01");

    assert!(is_asked(&ui) && jobs(&ui).is_empty());
    assert!(ui.mentions("it needs one thing more, marked New"));
    read(&mut ui);
    let other = format!("Send my media to {METERED_IMAGE_TO_VIDEO_ENDPOINT}");
    assert!(ui.has("New"));
    assert!(is_ticked(&ui, &own) && !is_ticked(&ui, &other));
    tick(&mut ui, &other);
    // To the last decimal, as this is the most that is agreed to.
    ui.click("Run for $0.023824");
    succeeds(&mut ui);
    assert_eq!(jobs(&ui).len(), 2);
}

/// It could be raised only in the project's settings, so there is nothing to
/// agree to.
#[test]
fn a_run_past_the_budget_is_refused_and_not_asked_about() {
    let mut ui = open(TestRoot::new(), |bench| {
        bench.film("A lighthouse at dusk");
        bench.set_policy(asks_above(Usd::ZERO));
    });
    let refused = |ui: &UiHarness| {
        assert!(!is_asked(ui) && jobs(ui).is_empty());
        for shown in [
            "it would cost $0.01, and $0.00 of the project's budget of $0.00 is already spent",
            "set it in File > Project Settings…",
        ] {
            assert!(ui.mentions(shown), "{shown}");
        }
        assert!(ui.is_enabled("Run"));
    };
    ask(&mut ui, "Run");

    // The budget is lowered while the user reads.
    change(&mut ui, |bench| {
        bench.set_policy(RoutingPolicy {
            budget: Some(Usd::ZERO),
            ..asks_above(Usd::ZERO)
        });
    });
    ui.click("Run for $0.01");
    refused(&ui);

    ui.click("Dismiss");
    ui.click("Run");
    refused(&ui);
}

#[test]
fn a_cost_nobody_knows_is_never_shown_as_nothing() {
    let host = host();
    let mut ui = open(demanding(&host), |bench| {
        let prompt = bench.prompt("A lighthouse at dusk");
        let video = bench.add("open_ended", [], &[(prompt, "text", "prompt")]);
        bench.output(video);
        bench.pin(video, METERED_TEXT_TO_VIDEO_ENDPOINT);
    });

    ask(&mut ui, "Run");

    assert!(ui.has("New cost: not known"));
    let run = "Run at an unknown cost";
    assert!(!ui.is_enabled(run));
    let pay = "Pay whatever “Open ended #2” comes to";
    tick(&mut ui, pay);
    assert!(ui.is_enabled(run));
    press(&mut ui, Key::Escape);

    // Beside a Job whose cost is known, it is a minimum.
    change(&mut ui, |bench| {
        let film = bench.film("A lighthouse at dusk");
        bench.pin(film, ENDPOINT);
    });
    ask(&mut ui, "Run");
    assert!(ui.has("New cost: at least $0.01"));
    assert!(ui.has("Run for at least $0.01"));
    assert!(!is_ticked(&ui, pay), "it is asked for each Run anew");
    assert!(jobs(&ui).is_empty());
}

#[test]
fn a_job_of_unknown_fate_is_repeated_only_if_the_user_says_so() {
    let mut ui = open(TestRoot::new(), |bench| {
        bench.film(&format!("A lighthouse {LOSE_ANSWER_MARKER}"));
    });
    ui.click("Run");
    ui.wait_until("the Run to fail", |ui| ui.has("Run failed"));
    assert_eq!(jobs(&ui)[0].state, JobState::Unknown);

    ask(&mut ui, "Run");
    assert!(ui.mentions("It is not known what became of its Job 1."));
    assert_eq!(jobs(&ui).len(), 1);
    tick(&mut ui, &format!("Run {FILM} again, which may cost twice"));
    ui.click("Run for $0.01");

    ui.wait_until("another Job", |ui| jobs(ui).len() == 2);
}

/// The engine asked for nothing when the Run started, as it was to go to an
/// Endpoint that needs nothing.
#[test]
fn after_a_failure_another_run_asks_for_what_would_let_it_go_elsewhere() {
    let mut ui = open(metered(), |bench| {
        let down = only_on(ENDPOINT, &fail_marker(FailureKind::Unavailable));
        bench.film(&format!("A lighthouse at dusk {down}"));
        bench.set_policy(asks_above(cents(5)));
    });
    let fails = |ui: &mut UiHarness, jobs: usize| {
        ui.wait_until("the Run to fail", |ui| {
            ui.has("Run failed") && went_to(ui).len() == jobs
        });
    };
    ui.click("Run");
    fails(&mut ui, 1);

    ask(&mut ui, "Run");
    for shown in [
        &format!(
            "{FILM} failed in the last Run. If that happens again, \
             {METERED_TEXT_TO_VIDEO_ENDPOINT} can take over, but only with your agreement."
        ),
        "New cost: up to $0.11",
        "That is above $0.05, from where this project asks first.",
    ] {
        assert!(ui.has(shown), "{shown}");
    }
    assert_eq!(went_to(&ui), [ENDPOINT], "nothing is submitted before");
    // The user may leave it at the Endpoint that failed.
    ui.click("Run without that");
    fails(&mut ui, 2);
    assert_eq!(went_to(&ui), [ENDPOINT, ENDPOINT]);

    ask(&mut ui, "Run");
    ui.click("Run for up to $0.11");
    succeeds(&mut ui);
    assert_eq!(
        went_to(&ui)[2..],
        [ENDPOINT, METERED_TEXT_TO_VIDEO_ENDPOINT]
    );
}

/// What another branch would need is no part of it.
#[test]
fn run_selected_asks_for_that_node_alone_and_runs_it_alone() {
    let mut ui = open(TestRoot::new(), |bench| {
        bench.film("A lighthouse at dusk");
        bench.film("A lighthouse at dawn");
        bench.set_policy(asks_above(Usd::ZERO));
    });
    let film = ui.painted_at("Text to video #2")[0].center();
    ui.click_at(film);

    ask(&mut ui, "Run selected");

    assert!(ui.has(&format!("Run {FILM} of Shot “Lighthouse”?")));
    ui.click("Run for $0.01");
    succeeds(&mut ui);
    let ran: Vec<_> = jobs(&ui).into_iter().map(|job| job.node).collect();
    assert_eq!(ran, [Some(NodeId(2))]);
}
