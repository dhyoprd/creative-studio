//! The M3 acceptance scenario (ticket #137): real generation, from a project
//! without a Provider Key to a Model on this machine. It comes after M1's and
//! M2's steps (`scenario`), on the same engine and folders, and like them is
//! written once, for an engine in this process and for the real `studio-app
//! --headless`: a [`Stage`] says which. fal, ElevenLabs and the host of the
//! weights are a server on this machine, which the real adapters talk to.
//!
//! Each step waits for an event, or for a request to arrive, and never for a
//! time. What an answer must wait for is behind a [`Gate`].

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use studio_core::api::{Command, EngineEvent, Event, NodeOutcome, Reply, Request, RunOutcome};
use studio_core::{
    Capability, ClipSource, CompileError, DagNode, EncodedFrame, EndpointId, Error, Estimate,
    ExecutionDag, FailureKind, FrameOptions, FrameStreamId, JobRecord, JobState, MediaKind,
    ModelId, ModelState, NodeId, OutputRights, ParamValue, ProjectId, ProviderId, Rational, Reach,
    Rejection, RejectionReason, Resolution, ResolutionChoice, Reuse, RoutingPolicy, RoutingPreset,
    RunAcceptance, RunNeed, ShotId, Take, TrackKind, UsageTerms, Usd, WeightManifest,
};
use studio_ml::loopback::{Fault, Gate, Loopback, Received, Recording};
use studio_ml::test_provider::{
    IMAGE_TO_VIDEO_ENDPOINT as ANIMATIONS, METERED_IMAGE_TO_VIDEO_ENDPOINT as OTHER_ANIMATIONS,
    METERED_TEXT_TO_IMAGE_ENDPOINT as OTHER_STILLS, MODEL, TEXT_TO_IMAGE_ENDPOINT as STILLS,
    fail_marker, only_on,
};
use studio_ml::weights::fixtures;

use super::elevenlabs::{ENDPOINT as SOUNDS, PROMPT as SOUND_PROMPT};
use super::fal::{
    ANIMATION_ENDPOINT as FAL_ANIMATIONS, BETTER_ANIMATION_ENDPOINT as FAL_BETTER_ANIMATIONS,
    BETTER_ENDPOINT as FAL_BETTER_STILLS, ENDPOINT as FAL_STILLS, PROMPT, fetched_from, picture,
    recordings, say, size, start_from,
};
use super::film::Film;
use super::local::{depth_manifest, picture_manifest};
use super::secrecy::{KEY, NEW_KEY, set};
use super::shot::{outcomes, submitted, yielded};
use super::studio::Studio;

/// The project's Format. Every Endpoint of fal's makes its shape. It is small,
/// so that nothing here takes long.
const FORMAT: (u32, u32) = (256, 144);

/// What the other stills are of, one for each step that has fal make one.
const DAWN: &str = "A lighthouse at dawn";
const NOON: &str = "A lighthouse at noon";
const UNWANTED: &str = "A lighthouse nobody waits for";
const STORM: &str = "A lighthouse in a storm";

/// In the URL of a submission of a still, and of no other request.
const SUBMISSION: &str = "/z-image/turbo";
/// In the URL of a question how a request stands.
const STATUS: &str = "/status";

/// How long a request may take to arrive before the scenario fails.
const PATIENCE: Duration = Duration::from_secs(60);

/// The engine the scenario drives, over what carries its commands and events.
pub trait Stage {
    /// A new client of the engine.
    fn client(&self) -> Box<dyn Studio>;

    /// Where projects go.
    fn bundles(&self) -> PathBuf;

    /// Stops the engine, wherever its Jobs are, and starts another on the same
    /// folders. That one also has the test Provider's metered Endpoints, and
    /// may download weights for a Job.
    fn restart(&mut self, setup: Setup);
}

/// What an engine has besides.
#[derive(Debug, Clone, Copy)]
pub struct Setup {
    /// The port of the server that it takes for every host.
    pub vendor: u16,
    /// Whether it makes stills by itself, on fixture weights.
    pub z_image: bool,
    /// Whether the test Provider finds made-up faces and compares them.
    pub faces: bool,
}

/// Stands in for fal, for ElevenLabs and for the host of the weights.
pub fn vendor() -> Loopback {
    let still = "fal/still_made";
    let animated = "fal/picture_animated";
    let mut recordings = recordings([still, animated, animated, still, still, still, still]);
    let [opening, _, from_still, dawn, noon, unwanted, storm] = &mut recordings[..] else {
        unreachable!("as many as were named");
    };
    start_from(from_still, &fetched_from(opening));
    size(opening, FORMAT);
    for (still, prompt) in [
        (dawn, DAWN),
        (noon, NOON),
        (&mut *unwanted, UNWANTED),
        (storm, STORM),
    ] {
        say(still, prompt);
        size(still, FORMAT);
    }
    // fal only takes note of a cancel, as it does for a request that runs.
    let noted = Recording::load("fal/still_cancelled_running").exchanges;
    let noted = noted.into_iter().find(|e| e.request.method == "PUT");
    let mut answers = unwanted.exchanges.iter_mut();
    let answer = answers.find(|e| e.request.method == "PUT").unwrap();
    answer.response = noted.unwrap().response;
    recordings.push(Recording::load("elevenlabs/sound_made"));
    recordings.push(fixtures::host());
    Loopback::replay(recordings)
}

/// Runs the scenario on the engine of `stage`, which must have run M1's and
/// M2's and which takes `vendor` for every host. Returns every reply, error
/// and event, for the search for keys. Panics at the first expectation that
/// fails.
pub fn run(stage: &mut dyn Stage, vendor: &Loopback) -> String {
    let heard = Heard::default();
    assert_eq!(vendor.requests().len(), 0, "M1 and M2 need nobody");
    let setup = Setup {
        vendor: vendor.port(),
        z_image: false,
        faces: false,
    };
    stage.restart(setup);
    // M1's project is in the folder above, by the same name.
    let bundle = bundle(stage);
    let bundles = bundle.parent().unwrap().to_owned();
    std::fs::create_dir_all(&bundles).unwrap();

    let mut studio = heard.by(stage.client());
    let mut film = Film::new(&mut studio, &bundles, 24, FORMAT);
    let project = film.project;
    let graph = no_key_then_a_key(&mut film, vendor);
    one_list_and_a_free_re_run(&mut film, vendor, &graph);
    pins_and_policies(&mut film, &graph);
    fallback(&mut film, vendor);
    a_cancelled_job_is_kept(&mut film, vendor);
    let queued = budget(&mut film, vendor);
    let sent = stop_with_two_jobs_out(&mut film, vendor, queued);
    drop(studio);
    stage.restart(Setup {
        z_image: true,
        ..setup
    });

    let mut studio = heard.by(stage.client());
    let mut film = reopen(&mut studio, &bundle, project);
    resumed_and_unknown(&mut film, vendor, queued, sent);
    a_sound(&mut film, vendor);
    offline(&mut film, vendor);

    // The adapters' HTTP client sends every request here, whatever its host, so
    // these are all the hosts it was to reach. That nothing goes around that
    // client is not shown by this. `acceptance.rs` has the log of every
    // connection for the engine in its own process, but a headless one logs
    // none, so there it rests on the above.
    let known = [
        "api.elevenlabs.io",
        "queue.fal.run",
        "rest.fal.ai",
        "v3b.fal.media",
        "weights.example",
    ];
    assert_reached(vendor, known);
    heard.take()
}

/// Checks that these are the hosts that `server` was asked in the name of.
pub fn assert_reached<const N: usize>(server: &Loopback, known: [&str; N]) {
    let hosts: BTreeSet<_> = (server.requests().iter())
        .map(|request| request.url.host_str().unwrap().to_owned())
        .collect();
    assert_eq!(hosts, known.map(str::to_owned).into());
}

/// Downloads the Model of `endpoint`. The film's engine must be watched.
pub fn download(film: &mut Film<'_>, endpoint: &EndpointId) {
    film.send(Command::DownloadModel {
        endpoint: endpoint.clone(),
        accept_licences: false,
    });
    loop {
        if let EngineEvent::ModelUpdated { status } = film.studio.next_engine_event()
            && status.manifest.endpoint == *endpoint
            && status.state == ModelState::Downloaded
        {
            break;
        }
    }
}

/// Where the project is that this leaves behind.
pub fn bundle(stage: &dyn Stage) -> PathBuf {
    stage.bundles().join("m3").join("Lighthouse.studio")
}

fn step(name: &str) {
    println!("m3 scenario: {name}");
}

/// Everything clients were told, as text.
#[derive(Clone, Default)]
pub struct Heard(Rc<RefCell<String>>);

/// A client that writes down what it is told.
pub struct Listening {
    studio: Box<dyn Studio>,
    heard: Heard,
}

impl Heard {
    pub fn by(&self, studio: Box<dyn Studio>) -> Listening {
        let heard = self.clone();
        Listening { studio, heard }
    }

    pub fn take(&self) -> String {
        self.0.take()
    }

    fn note(&self, what: &impl std::fmt::Debug) {
        self.0.borrow_mut().push_str(&format!("{what:?}\n"));
    }
}

impl Studio for Listening {
    fn request(&mut self, request: Request) -> Result<Reply, Error> {
        let reply = self.studio.request(request);
        self.heard.note(&reply);
        if let Err(error) = &reply {
            self.heard.note(&error.to_string());
        }
        reply
    }

    fn watch(&mut self, project: ProjectId) {
        self.studio.watch(project);
    }

    fn next_event(&mut self) -> Event {
        let event = self.studio.next_event();
        self.heard.note(&event);
        event
    }

    fn watch_engine(&mut self) {
        self.studio.watch_engine();
    }

    fn next_engine_event(&mut self) -> EngineEvent {
        let event = self.studio.next_engine_event();
        self.heard.note(&event);
        event
    }

    fn subscribe_frames(&mut self, stream: FrameStreamId, options: FrameOptions) {
        self.studio.subscribe_frames(stream, options);
    }

    fn next_frame(&mut self, stream: FrameStreamId) -> EncodedFrame {
        self.studio.next_frame(stream)
    }

    fn unsubscribe_frames(&mut self, stream: FrameStreamId) {
        self.studio.unsubscribe_frames(stream);
    }
}

/// The first Shot: a prompt that becomes a still, and the still a video.
struct Graph {
    shot: ShotId,
    prompt: NodeId,
    still: NodeId,
    video: NodeId,
}

pub fn usd(amount: &str) -> Usd {
    amount.parse().unwrap()
}

fn exactly(amount: &str) -> Estimate {
    Estimate::exactly(usd(amount))
}

pub fn id(endpoint: &str) -> EndpointId {
    EndpointId(endpoint.to_owned())
}

/// Prefers what costs the least. fal's still is the cheapest, and the test
/// Provider's video.
pub fn economy() -> RoutingPolicy {
    RoutingPolicy {
        preset: RoutingPreset::Economy,
        ..RoutingPolicy::default()
    }
}

/// [`economy`] on fal alone. The test Provider would do without a key.
pub fn on_fal() -> RoutingPolicy {
    RoutingPolicy {
        allowed_providers: Some(BTreeSet::from([ProviderId(studio_ml::FAL.to_owned())])),
        ..economy()
    }
}

pub fn text(prompt: &str) -> (&'static str, ParamValue) {
    ("text", ParamValue::Text(prompt.to_owned()))
}

pub fn seconds(seconds: i64) -> (&'static str, ParamValue) {
    ("duration", ParamValue::Rational(Rational::whole(seconds)))
}

pub fn at_720p() -> (&'static str, ParamValue) {
    at_resolution(720)
}

fn at_resolution(short_side: u32) -> (&'static str, ParamValue) {
    let resolution = Resolution::new(short_side).unwrap();
    let named = ResolutionChoice::Named(resolution);
    ("resolution", ParamValue::Resolution(named))
}

pub fn set_policy(film: &mut Film<'_>, policy: RoutingPolicy) {
    let project = film.project;
    film.send(Command::SetRoutingPolicy { project, policy });
}

/// Goes on with a new Shot of the project.
pub fn new_shot(film: &mut Film<'_>, name: &str) {
    let created = film.send(Command::CreateShot {
        project: film.project,
        name: name.to_owned(),
        scene: None,
        index: None,
    });
    let Reply::ShotCreated { shot, .. } = created else {
        panic!("expected ShotCreated, got {created:?}");
    };
    film.turn_to(shot);
}

/// A Text to image Node, fed by a new Prompt Node that says `prompt`.
fn add_still(film: &mut Film<'_>, prompt: &str) -> (NodeId, NodeId) {
    let prompt = film.add("prompt", [text(prompt)]);
    let still = film.add("text_to_image", []);
    film.connect((prompt, "text"), (still, "prompt"));
    (prompt, still)
}

/// A new Shot whose Output Node is a still of `prompt`.
fn shot_of_a_still(film: &mut Film<'_>, prompt: &str) -> (ShotId, NodeId) {
    new_shot(film, prompt);
    let (_, still) = add_still(film, prompt);
    film.set_output(still);
    (film.shot, still)
}

pub fn compile(film: &mut Film<'_>) -> Result<(ExecutionDag, Reuse), Vec<CompileError>> {
    let (project, shot) = (film.project, film.shot);
    let compile = Request::new(Command::Compile {
        project,
        owner: shot.into(),
    });
    match film.studio.request(compile) {
        Ok(Reply::Compiled { dag, reuse }) => Ok((dag, reuse)),
        Err(Error::GraphInvalid { errors, .. }) => Err(errors),
        other => panic!("expected Compiled, got {other:?}"),
    }
}

/// `node` as it compiles now.
pub fn compiled(film: &mut Film<'_>, node: NodeId) -> DagNode {
    let (dag, _) = compile(film).unwrap_or_else(|errors| panic!("{errors:?}"));
    dag.nodes.into_iter().find(|n| n.id == node).unwrap()
}

pub fn endpoint_of(node: &DagNode) -> &str {
    &node.endpoint.as_ref().expect("it is routed").id.0
}

/// Every event up to the first that is `last`.
fn until(film: &mut Film<'_>, last: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    while !seen.last().is_some_and(&last) {
        seen.push(film.studio.next_event());
    }
    seen
}

/// Every event until a Run is over.
pub fn finish(film: &mut Film<'_>) -> Vec<Event> {
    until(film, |event| matches!(event, Event::RunFinished { .. }))
}

pub fn takes(film: &mut Film<'_>) -> Vec<Take> {
    let (project, shot) = (film.project, film.shot);
    match film.send(Command::ListTakes {
        project,
        owner: shot.into(),
    }) {
        Reply::Takes { takes, .. } => takes,
        other => panic!("expected Takes, got {other:?}"),
    }
}

/// The kind of media in each output of `take`.
fn kinds(film: &mut Film<'_>, take: &Take) -> Vec<MediaKind> {
    let project = film.project;
    let Reply::Snapshot { snapshot } = film.send(Command::Snapshot { project }) else {
        panic!("expected Snapshot");
    };
    let kind_of = |asset| {
        let mut assets = snapshot.project.assets.iter();
        assets.find(|a| a.id == asset).expect("the Asset").kind()
    };
    take.outputs.iter().map(|out| kind_of(out.asset)).collect()
}

/// The Jobs of the Shot.
fn jobs(film: &mut Film<'_>) -> Vec<JobRecord> {
    let shot = film.shot;
    let of_shot = |job: &JobRecord| job.owner == Some(shot.into());
    film.jobs().into_iter().filter(of_shot).collect()
}

/// Runs the Shot once more: the same Take comes, everything is a hit, and
/// the vendor hears nothing.
pub fn run_again_for_free(film: &mut Film<'_>, vendor: &Loopback) {
    let (before, asked) = (takes(film), vendor.requests().len());
    let (_, reuse) = compile(film).unwrap();
    assert_eq!(reuse.new_cost, Estimate::default());

    film.start(None).expect("there is nothing to agree to");
    let events = finish(film);

    assert_eq!(submitted(&events), []);
    let hits = [NodeOutcome::MemoryHit, NodeOutcome::DiskHit];
    let outcomes = outcomes(&events);
    assert!(outcomes.values().all(|o| hits.contains(o)), "{outcomes:?}");
    assert_eq!(yielded(&events), before.last().unwrap().id);
    assert_eq!(takes(film), before);
    assert_eq!(vendor.requests().len(), asked, "the vendor heard nothing");
}

/// The requests with `method` to a URL with `part` in it.
pub fn received(vendor: &Loopback, method: &str, part: &str) -> Vec<Received> {
    let wanted = |r: &Received| r.method == method && r.url.as_str().contains(part);
    vendor.requests().into_iter().filter(wanted).collect()
}

/// How many stills of `prompt` were submitted.
fn submissions(vendor: &Loopback, prompt: &str) -> usize {
    let stills = received(vendor, "POST", SUBMISSION).into_iter();
    let inputs = stills.map(|r| serde_json::from_slice::<serde_json::Value>(&r.body).unwrap());
    inputs.filter(|input| input["prompt"] == prompt).count()
}

/// Waits until the vendor has `count` requests with `method` to a URL with
/// `part` in it.
fn wait_for(vendor: &Loopback, method: &str, part: &str, count: usize) {
    let deadline = Instant::now() + PATIENCE;
    while received(vendor, method, part).len() < count {
        assert!(Instant::now() < deadline, "no {method} of {part} came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Every Endpoint that could make a Node's result needs a key. Once there is
/// one, the Shot compiles, with the Endpoints and what they cost.
fn no_key_then_a_key(film: &mut Film<'_>, vendor: &Loopback) -> Graph {
    step("no key: compile names the one each Endpoint is missing");
    set_policy(film, on_fal());
    let (prompt, still) = add_still(film, PROMPT);
    let video = film.add("image_to_video", [seconds(4), at_720p()]);
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.set_output(video);

    let errors = compile(film).expect_err("there is no key");

    let on = |errors: &[CompileError], wanted: NodeId| {
        let of_node = errors.iter().find_map(|error| match error {
            CompileError::NoEligibleEndpoint {
                node,
                capability,
                rejected,
            } if *node == wanted => Some((*capability, rejected.clone())),
            _ => None,
        });
        of_node.unwrap_or_else(|| panic!("nothing about {wanted} in {errors:?}"))
    };
    for (node, capability, endpoint) in [
        (still, Capability::TextToImage, FAL_STILLS),
        (video, Capability::ImageToVideo, FAL_ANIMATIONS),
    ] {
        let (asked, rejected) = on(&errors, node);
        assert_eq!(asked, capability);
        let not_allowed = |r: &Rejection| {
            matches!(&r.reason, RejectionReason::ProviderNotAllowed { provider }
                if provider.0 != studio_ml::FAL)
        };
        let candidates: Vec<_> = rejected.into_iter().filter(|r| !not_allowed(r)).collect();
        assert!(candidates.iter().any(|r| r.endpoint == id(endpoint)));
        for candidate in candidates {
            let provider = ProviderId(studio_ml::FAL.to_owned());
            assert_eq!(candidate.reason, RejectionReason::KeyMissing { provider });
        }
    }

    step("a key: the chosen Endpoints and what they cost");
    film.send(set(studio_ml::FAL, KEY));
    let (dag, reuse) = compile(film).expect("there is a key");

    let node = |id| dag.nodes.iter().find(|node| node.id == id).unwrap();
    assert_eq!(endpoint_of(node(still)), FAL_STILLS);
    // 256 by 144 pixels, at $0.005 for a million.
    assert_eq!(node(still).cost, Some(exactly("0.00018432")));
    assert_eq!(endpoint_of(node(video)), FAL_ANIMATIONS);
    // Four seconds at $0.03.
    assert_eq!(node(video).cost, Some(exactly("0.12")));
    assert_eq!(reuse.new_cost, exactly("0.12018432"));

    step("Quality chooses other Endpoints than Economy, until it is undone");
    set_policy(
        film,
        RoutingPolicy {
            preset: RoutingPreset::Quality,
            ..on_fal()
        },
    );
    let better = [
        (still, FAL_BETTER_STILLS, "0.04"),
        // Four seconds at $0.10.
        (video, FAL_BETTER_ANIMATIONS, "0.40"),
    ];
    for (node, endpoint, cost) in better {
        let node = compiled(film, node);
        assert_eq!(
            (endpoint_of(&node), node.cost),
            (endpoint, Some(exactly(cost)))
        );
    }
    let project = film.project;
    film.send(Command::Undo { project });
    let (dag_before, reuse_before) = (dag, reuse);
    let (dag, reuse) = compile(film).expect("it did before");
    assert_eq!(dag.nodes, dag_before.nodes);
    assert_eq!(reuse.new_cost, reuse_before.new_cost);
    assert_eq!(vendor.requests().len(), 0, "compile asks nobody");
    Graph {
        shot: film.shot,
        prompt,
        still,
        video,
    }
}

/// The Shot also animates a drawing of the user's. One refusal says all that
/// the Run needs, and once that is agreed it yields a Take, which is free
/// from then on.
fn one_list_and_a_free_re_run(film: &mut Film<'_>, vendor: &Loopback, graph: &Graph) {
    step("above the threshold: one list, a Take, and a free re-run");
    let threshold = usd("0.20");
    set_policy(
        film,
        RoutingPolicy {
            confirm_threshold: threshold,
            ..on_fal()
        },
    );
    let drawing = film.import(&picture());
    let drawing = film.add("asset_source", [("asset", ParamValue::Asset(drawing))]);
    let animated = film.add("image_to_video", [seconds(4), at_720p()]);
    film.connect((graph.prompt, "text"), (animated, "prompt"));
    film.connect((drawing, "media"), (animated, "first_image"));
    film.set_output(animated);

    let Err(Error::AcceptanceRequired { new_cost, needs }) = film.start(None) else {
        panic!("it started without asking");
    };

    assert_eq!(new_cost, exactly("0.24018432"));
    let [cost, consent] = &needs[..] else {
        panic!("expected two needs, got {needs:?}");
    };
    assert_eq!(*cost, RunNeed::Cost { above: threshold });
    assert!(
        matches!(consent, RunNeed::MediaConsent { endpoint, terms: Some(_) }
            if *endpoint == id(FAL_ANIMATIONS)),
        "{consent:?}"
    );
    assert_eq!(vendor.requests().len(), 0, "nothing was sent");

    let agreed = RunAcceptance {
        max_cost_usd: Some(new_cost.usd),
        items: needs,
    };
    film.start(Some(agreed)).expect("all of it was agreed");
    let events = finish(film);

    let take = yielded(&events);
    let kept = takes(film);
    assert_eq!(kept.iter().map(|t| t.id).collect::<Vec<_>>(), [take]);
    assert_eq!(kinds(film, &kept[0]), [MediaKind::Video; 2]);
    let made = jobs(film);
    assert_eq!(made.len(), 3);
    assert!(made.iter().all(|job| job.state == JobState::Succeeded));
    assert_eq!(received(vendor, "POST", "queue.fal.run").len(), 3);
    assert_eq!(
        received(vendor, "POST", "rest.fal.ai").len(),
        1,
        "one upload"
    );

    run_again_for_free(film, vendor);
}

/// What the first Shot's still and video would go to, and why nowhere else.
fn pins_and_policies(film: &mut Film<'_>, graph: &Graph) {
    step("pins and policies: the choice, or the reasons");
    film.turn_to(graph.shot);
    let (project, shot, node) = (film.project, film.shot, graph.still);
    let to_model = |model: Option<&str>| Command::SetNodeRouting {
        project,
        owner: shot.into(),
        node,
        model: model.map(|model| ModelId(model.to_owned())),
        allow_other_models: false,
    };
    let rejection = |endpoint, reason| Rejection {
        endpoint: id(endpoint),
        reason,
    };
    set_policy(film, economy());
    assert_eq!(endpoint_of(&compiled(film, node)), FAL_STILLS);

    film.send(to_model(Some(MODEL)));
    assert_eq!(endpoint_of(&compiled(film, node)), STILLS);
    film.pin(node, OTHER_STILLS);
    assert_eq!(endpoint_of(&compiled(film, node)), OTHER_STILLS);
    film.send(to_model(None));

    for reach in [Reach::LocalOnly, Reach::Offline] {
        let policy = RoutingPolicy { reach, ..economy() };
        set_policy(film, policy);
        let still = compiled(film, node);
        assert_eq!(endpoint_of(&still), STILLS);
        let cloud = rejection(FAL_STILLS, RejectionReason::OutOfReach { reach });
        assert!(still.rejected.contains(&cloud), "{:?}", still.rejected);
    }

    // All that these Nodes can go to is for commercial use, so it changes
    // nothing. It does for `a_sound`.
    set_policy(
        film,
        RoutingPolicy {
            commercial_only: true,
            ..economy()
        },
    );
    let still = compiled(film, node);
    assert_eq!(endpoint_of(&still), FAL_STILLS);
    let of_rights = |r: &Rejection| matches!(r.reason, RejectionReason::NotCommercial { .. });
    assert!(!still.rejected.iter().any(of_rights), "{still:?}");

    let cap = usd("0.10");
    set_policy(
        film,
        RoutingPolicy {
            per_job_cap: Some(cap),
            ..economy()
        },
    );
    let video = compiled(film, graph.video);
    assert_eq!(endpoint_of(&video), ANIMATIONS);
    let estimate = exactly("0.12");
    let dearer = rejection(
        FAL_ANIMATIONS,
        RejectionReason::OverJobCap { estimate, cap },
    );
    assert!(video.rejected.contains(&dearer), "{:?}", video.rejected);
    set_policy(film, economy());
}

/// fal says it doesn't have its Model for stills, and the test Provider that
/// its first Endpoint for videos is down. Of all Endpoints here only that one
/// has another of the same Model, so the still's Node must allow other
/// Models, and the video's goes to the same.
fn fallback(film: &mut Film<'_>, vendor: &Loopback) {
    step("Endpoints that are down: others stand in, and the Take says so");
    new_shot(film, "Storm");
    let (_, still) = add_still(film, STORM);
    let allow = Command::SetNodeRouting {
        project: film.project,
        owner: film.shot.into(),
        node: still,
        model: None,
        allow_other_models: true,
    };
    film.send(allow);
    let down = only_on(ANIMATIONS, &fail_marker(FailureKind::Unavailable));
    let prompt = film.add("prompt", [text(&format!("The waves rise {down}"))]);
    let video = film.add("image_to_video", [seconds(1)]);
    film.connect((prompt, "text"), (video, "prompt"));
    film.connect((still, "image"), (video, "first_image"));
    film.set_output(video);
    assert_eq!(endpoint_of(&compiled(film, still)), FAL_STILLS);
    assert_eq!(endpoint_of(&compiled(film, video)), ANIMATIONS);
    let away = || Fault::status(404, []);
    // The first time, and each time the engine tries again.
    vendor.script(SUBMISSION, std::iter::repeat_with(away).take(4));

    film.start(None).unwrap();
    let events = finish(film);

    let take = yielded(&events);
    assert_eq!(submissions(vendor, STORM), 4);
    let kept = takes(film);
    assert_eq!(kept.iter().map(|t| t.id).collect::<Vec<_>>(), [take]);
    let of = |node| {
        let mut behind = kept[0].fallbacks.iter();
        let found = behind.find(|behind| behind.node == node);
        let fallback = &found.expect("its Job went elsewhere").fallback;
        let [tried] = &fallback.tried[..] else {
            panic!("expected one failure, got {fallback:?}");
        };
        assert_eq!(tried.endpoint, fallback.chosen);
        assert_eq!(tried.error.kind, Some(FailureKind::Unavailable));
        let (chosen, ran_on) = (&*fallback.chosen.0, &*fallback.ran_on.0);
        let other_model = fallback.other_model.as_ref().map(|model| &*model.0);
        (chosen, ran_on, other_model)
    };
    assert_eq!(of(still), (FAL_STILLS, STILLS, Some(MODEL)));
    assert_eq!(of(video), (ANIMATIONS, OTHER_ANIMATIONS, None));

    run_again_for_free(film, vendor);
}

/// fal hears that nobody wants the still any more, and makes it anyway. It is
/// paid for, so it is kept.
fn a_cancelled_job_is_kept(film: &mut Film<'_>, vendor: &Loopback) {
    step("a cancelled Run: fal is told, and what it makes anyway is cached");
    let (_, still) = shot_of_a_still(film, UNWANTED);
    let queued = Gate::default();
    let asked = received(vendor, "GET", STATUS).len();
    vendor.script(STATUS, [Fault::Hold(queued.clone())]);
    let run = film.start(None).unwrap();
    wait_for(vendor, "GET", STATUS, asked + 1);

    let project = film.project;
    film.send(Command::CancelRun { project, run });

    let events = finish(film);
    let Some(Event::RunFinished { outcome, .. }) = events.last() else {
        unreachable!("it ends with that");
    };
    assert_eq!(*outcome, RunOutcome::Cancelled);
    wait_for(vendor, "PUT", "/cancel", 1);
    queued.open();
    until(
        film,
        |event| matches!(event, Event::JobUpdated { job, .. } if job.state == JobState::Succeeded),
    );
    assert_eq!(takes(film), []);

    film.start(None).unwrap();
    let events = finish(film);

    yielded(&events);
    assert_eq!(outcomes(&events)[&still], NodeOutcome::DiskHit);
    assert_eq!(submissions(vendor, UNWANTED), 1);
}

/// Nothing passes the budget, whatever is agreed. Returns the Shot that was
/// refused, with its still.
fn budget(film: &mut Film<'_>, vendor: &Loopback) -> (ShotId, NodeId) {
    step("a budget below the next Run refuses it, whatever is agreed");
    let next = shot_of_a_still(film, DAWN);
    let project = film.project;
    let Reply::Jobs { spend: spent, .. } = film.send(Command::ListJobs { project }) else {
        panic!("expected Jobs");
    };
    let budget = spent.total().usd;
    set_policy(
        film,
        RoutingPolicy {
            budget: Some(budget),
            ..economy()
        },
    );
    let anything = RunAcceptance {
        max_cost_usd: Some(Usd::from_cents(100_000)),
        ..RunAcceptance::default()
    };

    let refused = film.start(Some(anything));

    let over = Error::OverBudget {
        budget,
        spent,
        new_cost: exactly("0.00018432"),
    };
    assert_eq!(refused, Err(over));
    assert_eq!(submissions(vendor, DAWN), 0);
    set_policy(film, economy());
    next
}

/// Leaves the still of `queued` in fal's queue, and that of another Shot sent
/// without an answer. Returns that Shot.
fn stop_with_two_jobs_out(
    film: &mut Film<'_>,
    vendor: &Loopback,
    queued: (ShotId, NodeId),
) -> (ShotId, NodeId) {
    step("the engine stops: one Job is queued, and the other sent");
    // Nobody opens these: the engine that hears nothing is gone by then.
    let never = || Fault::Hold(Gate::default());
    film.turn_to(queued.0);
    let asked = received(vendor, "GET", STATUS).len();
    vendor.script(STATUS, [never()]);
    film.start(None).unwrap();
    wait_for(vendor, "GET", STATUS, asked + 1);
    assert_eq!(jobs(film)[0].state, JobState::Submitted);

    let sent = shot_of_a_still(film, NOON);
    let before = received(vendor, "POST", SUBMISSION).len();
    vendor.script(SUBMISSION, [never()]);
    film.start(None).unwrap();
    wait_for(vendor, "POST", SUBMISSION, before + 1);
    assert_eq!(jobs(film)[0].state, JobState::Submitting);
    sent
}

/// The project as an engine that has just started opens it.
pub fn reopen<'a>(studio: &'a mut dyn Studio, bundle: &Path, project: ProjectId) -> Film<'a> {
    // A headless engine still has it. One in this process keeps keys in its
    // memory only, where the desktop has the system's credential store.
    studio
        .request(Request::new(set(studio_ml::FAL, KEY)))
        .unwrap();
    let path = bundle.to_owned();
    let opened = studio.request(Request::new(Command::OpenProject { path }));
    let Ok(Reply::Opened {
        project: opened, ..
    }) = opened
    else {
        panic!("expected Opened, got {opened:?}");
    };
    assert_eq!(opened, project);
    studio.watch(project);
    Film::of(studio, project, ShotId(0))
}

fn resumed_and_unknown(
    film: &mut Film<'_>,
    vendor: &Loopback,
    (queued, still): (ShotId, NodeId),
    (sent, lost): (ShotId, NodeId),
) {
    step("the next engine: the queued Job goes on, and the other is unknown");
    // Its own stills cost nothing, so they would be preferred.
    set_policy(film, on_fal());
    film.turn_to(queued);
    let deadline = Instant::now() + PATIENCE;
    while jobs(film)[0].state != JobState::Succeeded {
        // Its last event may have come before anybody watched.
        assert!(Instant::now() < deadline, "{:?}", jobs(film));
        std::thread::sleep(Duration::from_millis(20));
    }
    film.start(None).unwrap();
    let events = finish(film);
    yielded(&events);
    assert_eq!(outcomes(&events)[&still], NodeOutcome::DiskHit);
    assert_eq!(submissions(vendor, DAWN), 1, "one in total");

    film.turn_to(sent);
    let [job] = &jobs(film)[..] else {
        panic!("expected one Job");
    };
    assert_eq!(job.state, JobState::Unknown);
    let Err(Error::AcceptanceRequired { needs, .. }) = film.start(None) else {
        panic!("it may pay twice, and didn't ask");
    };
    let (node, job) = (lost, job.id);
    assert_eq!(needs, [RunNeed::RepeatUnknownJob { node, job }]);
    assert_eq!(submissions(vendor, NOON), 1);
}

/// ElevenLabs makes a sound, unless the project is for commercial use only.
/// The sound is an Asset and a Take, and has no place on the Timeline.
fn a_sound(film: &mut Film<'_>, vendor: &Loopback) {
    step("a sound effect: not for commercial use only, and not on the Timeline");
    film.send(set(studio_ml::ELEVENLABS, NEW_KEY));
    new_shot(film, "Foghorn");
    let prompt = film.add("prompt", [text(SOUND_PROMPT)]);
    let half = Rational::new(1, 2).unwrap();
    let sound = film.add("sound_effect", [("duration", ParamValue::Rational(half))]);
    film.connect((prompt, "text"), (sound, "prompt"));
    film.set_output(sound);
    set_policy(
        film,
        RoutingPolicy {
            commercial_only: true,
            ..economy()
        },
    );

    let errors = compile(film).expect_err("its Provider restricts that");

    let [CompileError::NoEligibleEndpoint { node, rejected, .. }] = &errors[..] else {
        panic!("expected one error, got {errors:?}");
    };
    assert_eq!(*node, sound);
    let restricted = |r: &Rejection| {
        r.endpoint == id(SOUNDS)
            && matches!(
                &r.reason,
                RejectionReason::NotCommercial {
                    rights: Some(OutputRights::Commercial),
                    terms: Some(UsageTerms::Restricted { .. }),
                }
            )
    };
    assert!(rejected.iter().any(restricted), "{rejected:?}");

    set_policy(film, economy());
    let node = compiled(film, sound);
    assert_eq!(endpoint_of(&node), SOUNDS);
    // Half a second at $0.008.
    assert_eq!(node.cost, Some(exactly("0.004")));
    film.start(None).unwrap();
    let events = finish(film);

    let take = yielded(&events);
    let kept = takes(film);
    assert_eq!(kept.iter().map(|t| t.id).collect::<Vec<_>>(), [take]);
    assert_eq!(kinds(film, &kept[0]), [MediaKind::Audio]);
    let asset = kept[0].outputs[0].asset;
    let (project, shot) = (film.project, film.shot);
    let kind = TrackKind::Video;
    let Reply::TrackAdded { track, .. } = film.send(Command::AddTrack { project, kind }) else {
        panic!("expected TrackAdded");
    };
    let mut place = |source| {
        film.studio.request(Request::new(Command::PlaceClip {
            project,
            track,
            source,
            start: Rational::ZERO,
            in_point: Rational::ZERO,
            out_point: half,
            with_sound: false,
        }))
    };
    let of_asset = place(ClipSource::Asset { asset });
    assert_eq!(of_asset, Err(Error::AssetIsAudio { asset }));
    let pinned_take = None;
    let of_shot = place(ClipSource::Shot {
        shot,
        pinned_take,
        output: None,
    });
    assert_eq!(
        of_shot,
        Err(Error::TakeIsAudioOnly {
            owner: shot.into(),
            take
        })
    );

    run_again_for_free(film, vendor);
}

/// A still and its depth map, made on this machine by two Models whose
/// weights are downloaded once, from the vendor, while that is allowed.
///
/// The fixture weights under a restricted licence can't take part. They are
/// sound files that hold no Model, so no Endpoint runs on them. That a Run
/// asks for the licence is in `run_confirmation.rs`, and that the store keeps
/// to it in `models.rs`.
fn offline(film: &mut Film<'_>, vendor: &Loopback) {
    step("offline: a still with a Preview, and its depth map");
    let reach = |reach| RoutingPolicy { reach, ..economy() };
    set_policy(film, reach(Reach::LocalOnly));
    new_shot(film, "Depth");
    let prompt = film.add("prompt", [text(PROMPT)]);
    // The Model on fixture weights makes no larger ones.
    let still = film.add("text_to_image", [at_resolution(72)]);
    film.connect((prompt, "text"), (still, "prompt"));
    let depth = film.add("depth_map", []);
    film.connect((still, "image"), (depth, "media"));
    film.pin(depth, fixtures::DEPTH);
    film.set_output(still);
    film.set_output(depth);
    // The largest build of the three, as any CPU has room for it.
    assert_eq!(endpoint_of(&compiled(film, still)), fixtures::Z_IMAGE);
    let Err(Error::AcceptanceRequired { needs, .. }) = film.start(None) else {
        panic!("it would download weights unasked");
    };
    let manifests = [picture_manifest(fixtures::Z_IMAGE), depth_manifest()];
    let downloads = manifests.clone().map(|manifest| {
        let size = manifest.size();
        RunNeed::Download { manifest, size }
    });
    assert_eq!(needs, downloads);
    film.studio.watch_engine();
    for WeightManifest { endpoint, .. } in manifests {
        download(film, &endpoint);
    }
    let asked = vendor.requests().len();

    set_policy(film, reach(Reach::Offline));
    film.start(None).expect("all it needs is here");
    let events = finish(film);

    let take = yielded(&events);
    for node in [still, depth] {
        assert_eq!(outcomes(&events)[&node], NodeOutcome::Executed);
    }
    let ran_on: BTreeSet<_> = jobs(film).into_iter().map(|job| job.ran_on).collect();
    assert_eq!(ran_on, [fixtures::Z_IMAGE, fixtures::DEPTH].map(id).into());
    let previewed = |event: &Event| matches!(event, Event::Preview { node, .. } if *node == still);
    assert!(events.iter().any(previewed), "{events:#?}");
    let kept = takes(film);
    assert_eq!(kept.iter().map(|t| t.id).collect::<Vec<_>>(), [take]);
    assert_eq!(kinds(film, &kept[0]), [MediaKind::Image; 2]);
    assert_eq!(vendor.requests().len(), asked, "nobody was asked");
}
