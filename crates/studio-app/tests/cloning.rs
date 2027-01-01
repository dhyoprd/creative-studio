//! Ticket #268: Voices cloned at a Provider, through the Command/Event API
//! against the test Provider, whose Provider Key says whose account it is for.
//! The main walk runs in process and over JSON-RPC.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::film::Film;
use common::headless::Headless;
use common::secrecy::{Log, clear, set};
use common::sounds::{compiled, refusals, write};
use common::spoken::{agreeing_to, cast, line, recording, refer, speech};
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_app::AppConfig;
use studio_core::api::{Command, EngineEvent, Event, Mutation, Reply, Request, RunOutcome};
use studio_core::{
    CloneGap, CloneRefusal, CloneStanding, CloningOutcome, CompileError, CompileWarning,
    EncodedFrame, EndpointId, Error, FailureKind, FrameOptions, FrameStreamId, JobState,
    LimitUnmet, NodeId, ProjectId, ProviderId, ProviderVoice, Reach, RejectionReason,
    RoutingPolicy, RunAcceptance, RunNeed, SoundLayout, ToldVoice, Usd, VoiceBinding, VoiceChoice,
    VoiceClone, VoiceGap, VoiceId, VoiceMade,
};
use studio_ml::test_provider::{
    ACCOUNT_PERMISSION, BLIND_KEY, LOSE_ANSWER_MARKER, PROVIDER, SPEECH_ENDPOINT, SpokenStamp,
    UNREACHABLE_KEY, UNVERIFIED_KEY, VOICE_CLONE_ENDPOINT, VOICES_ENDPOINT, account_of_key,
    fail_marker,
};

const LINE: &str = "Nobody has lit the lamp for years.";
const ADA: &str = "ada-not-a-real-key";
const BO: &str = "bo-not-a-real-key";

/// The test Provider in the cloud, with accounts.
fn cloud(config: &mut AppConfig) {
    let test = &mut config.providers.test_provider;
    (test.sounds, test.cloud, test.accounts) = (true, true, true);
}

/// A client that notes all it is told.
struct Overhearing<'a> {
    client: &'a mut dyn Studio,
    heard: String,
}

impl Overhearing<'_> {
    fn note(&mut self, heard: &impl std::fmt::Debug, as_sent: Option<String>) {
        self.heard.push_str(&format!("{heard:?}\n"));
        self.heard.push_str(&as_sent.unwrap_or_default());
    }
}

impl Studio for Overhearing<'_> {
    fn request(&mut self, request: Request) -> Result<Reply, Error> {
        let reply = self.client.request(request);
        let as_sent = match &reply {
            Ok(reply) => serde_json::to_string(reply).unwrap(),
            Err(error) => format!("{error}\n"),
        };
        self.note(&reply, Some(as_sent));
        reply
    }

    fn watch(&mut self, project: ProjectId) {
        self.client.watch(project);
    }

    fn next_event(&mut self) -> Event {
        let event = self.client.next_event();
        self.note(&event, serde_json::to_string(&event).ok());
        event
    }

    fn watch_engine(&mut self) {
        self.client.watch_engine();
    }

    fn next_engine_event(&mut self) -> EngineEvent {
        let event = self.client.next_engine_event();
        self.note(&event, serde_json::to_string(&event).ok());
        event
    }

    fn subscribe_frames(&mut self, stream: FrameStreamId, options: FrameOptions) {
        self.client.subscribe_frames(stream, options);
    }

    fn next_frame(&mut self, stream: FrameStreamId) -> EncodedFrame {
        self.client.next_frame(stream)
    }

    fn unsubscribe_frames(&mut self, stream: FrameStreamId) {
        self.client.unsubscribe_frames(stream);
    }
}

fn clone_voice(film: &Film<'_>, voice: VoiceId, acceptance: Option<RunAcceptance>) -> Command {
    Command::CloneVoice {
        project: film.project,
        voice,
        provider: None,
        acceptance,
    }
}

/// What cloning `voice` needs agreed to.
fn needs_to_clone(film: &mut Film<'_>, voice: VoiceId) -> Vec<RunNeed> {
    match film.refusal(clone_voice(film, voice, None)) {
        Error::AcceptanceRequired { needs, .. } => needs,
        other => panic!("expected AcceptanceRequired, got {other:?}"),
    }
}

/// Why `voice` can't be cloned.
fn cannot_clone(film: &mut Film<'_>, voice: VoiceId) -> CloneRefusal {
    match film.refusal(clone_voice(film, voice, None)) {
        Error::CloneRefused { why } => why,
        other => panic!("expected CloneRefused, got {other:?}"),
    }
}

/// Agrees to whatever cloning `voice` needs, and starts it.
fn start_cloning(film: &mut Film<'_>, voice: VoiceId) {
    let command = clone_voice(film, voice, None);
    let acceptance = match film.studio.request(Request::new(command)) {
        Ok(_) => return,
        Err(Error::AcceptanceRequired { needs, .. }) => RunAcceptance {
            max_cost_usd: Some(Usd::from_cents(5)),
            items: needs,
        },
        Err(other) => panic!("expected AcceptanceRequired, got {other:?}"),
    };
    let started = film.send(clone_voice(film, voice, Some(acceptance)));
    assert!(
        matches!(&started, Reply::VoiceCloningStarted { voice: of, endpoint, .. }
            if *of == voice && endpoint.0 == VOICE_CLONE_ENDPOINT),
        "{started:?}"
    );
}

/// Waits until a Voice has been cloned, or not.
fn cloned(film: &mut Film<'_>) -> CloningOutcome {
    loop {
        if let Event::VoiceCloningFinished { outcome, .. } = film.studio.next_event() {
            return outcome;
        }
    }
}

/// Clones `voice`, agreeing to whatever that needs, and returns the newest
/// clone of the project.
fn cloning(film: &mut Film<'_>, voice: VoiceId) -> VoiceClone {
    start_cloning(film, voice);
    assert_eq!(cloned(film), CloningOutcome::Succeeded);
    film.snapshot().project.clones.pop().expect("a clone")
}

/// The Voices' clones, and whether each can be used.
fn clones(film: &mut Film<'_>) -> Vec<CloneStanding> {
    let project = film.project;
    match film.send(Command::ListVoices { project }) {
        Reply::Voices { clones, .. } => clones,
        other => panic!("expected Voices, got {other:?}"),
    }
}

/// Waits until nobody has to ask any more which account the key is for, and
/// returns why each clone can't be used.
fn gaps(film: &mut Film<'_>) -> Vec<Option<CloneGap>> {
    gaps_but(film, &CloneGap::AccountUnknown)
}

/// Waits until `passing` is no longer why a clone can't be used, and returns
/// what is.
fn gaps_but(film: &mut Film<'_>, passing: &CloneGap) -> Vec<Option<CloneGap>> {
    let since = Instant::now();
    loop {
        let gaps = Vec::from_iter(clones(film).into_iter().map(|clone| clone.gap));
        if !gaps.contains(&Some(passing.clone())) {
            return gaps;
        }
        let waited = since.elapsed();
        assert!(waited < Duration::from_secs(60), "{gaps:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn bindings(film: &mut Film<'_>, voice: VoiceId) -> Vec<VoiceBinding> {
    let project = film.snapshot().project;
    project.voice(voice).unwrap().bindings.clone()
}

fn binding(clone: &VoiceClone) -> VoiceBinding {
    VoiceBinding {
        voice: clone.voice.clone(),
        made: VoiceMade::Cloned {
            account: clone.account,
        },
    }
}

fn remove(film: &Film<'_>, clone: &VoiceClone, agreed: bool) -> Command {
    Command::RemoveClone {
        project: film.project,
        clone: clone.voice.clone(),
        acceptance: agreed.then(|| agreeing_to(vec![removing(clone)])).flatten(),
    }
}

/// What the user has to agree to before `clone` is removed.
fn removing(clone: &VoiceClone) -> RunNeed {
    RunNeed::RemoveClone {
        clone: clone.voice.clone(),
        name: clone.name.clone(),
    }
}

/// Has the project ask above a cent.
fn ask_above_a_cent(film: &mut Film<'_>) {
    set_policy(film, |policy| policy.confirm_threshold = Usd::from_cents(1));
}

fn set_policy(film: &mut Film<'_>, change: impl FnOnce(&mut RoutingPolicy)) {
    let mut policy = film.snapshot().project.routing_policy;
    change(&mut policy);
    film.send(Command::SetRoutingPolicy {
        project: film.project,
        policy,
    });
}

/// Who said the line of `node`, by what compile makes of it.
fn told(film: &mut Film<'_>, node: NodeId) -> ToldVoice {
    compiled(film, node).voice.expect("a Voice").told
}

/// A Character whose Voice goes by a recording of the user's.
fn recorded_cast(film: &mut Film<'_>, bundles: &Path) -> (VoiceChoice, VoiceId) {
    let recording = film.import(&recording(bundles));
    let (ana, voice) = cast(film, "Ana");
    refer(film, voice, recording, None);
    (ana, voice)
}

/// Ana is cloned in one account and, once the key is for another, again.
fn a_voice_is_cloned_in_two_accounts(studio: &mut dyn Studio, bundles: &Path) {
    let film = &mut Film::new(studio, bundles, 24, (640, 360));
    let project = film.project;
    ask_above_a_cent(film);
    film.send(set(PROVIDER, ADA));
    let (ana, voice) = recorded_cast(film, bundles);

    // Everything is asked for at once, and all of it is needed.
    let needs = needs_to_clone(film, voice);
    let [cost, media, to_the_voice] = &needs[..] else {
        panic!("expected three needs, got {needs:?}");
    };
    let above = Usd::from_cents(1);
    assert_eq!(*cost, RunNeed::Cost { above });
    let endpoint = EndpointId(VOICE_CLONE_ENDPOINT.to_owned());
    assert!(matches!(media, RunNeed::MediaConsent { endpoint: to, .. } if *to == endpoint));
    assert!(matches!(to_the_voice, RunNeed::VoiceConsent { name, .. } if name == "Ana"));
    let without_cost = agreeing_to(needs.clone());
    let refused = film.refusal(clone_voice(film, voice, without_cost));
    assert!(matches!(refused, Error::AcceptanceRequired { .. }));
    assert_eq!(film.jobs(), []);

    let before = film.snapshot();
    let of_ada = cloning(film, voice);
    assert_eq!((of_ada.name.as_str(), of_ada.verified), ("Ana", true));
    assert_eq!(bindings(film, voice), [binding(&of_ada)]);
    assert_eq!(film.snapshot().revision.0, before.revision.0 + 1);
    let jobs = film.jobs();
    let [job] = &jobs[..] else {
        panic!("expected one Job, got {jobs:?}");
    };
    assert_eq!(
        (job.owner, job.node, job.state),
        (None, None, JobState::Succeeded)
    );
    assert_eq!(job.est_cost.usd, Usd::from_cents(5));
    assert_eq!(job.cloning.as_ref().unwrap().voice, voice);

    // What can be undone is the binding.
    film.send(Command::Undo { project });
    let undone = film.snapshot().project;
    assert_eq!(undone.voices, before.project.voices);
    assert_eq!(undone.clones, std::slice::from_ref(&of_ada));
    film.send(Command::Redo { project });
    assert_eq!(bindings(film, voice), [binding(&of_ada)]);

    // She speaks in it, with no more to agree to.
    let (_, speaks) = line(film, ana, LINE);
    film.pin(speaks, VOICES_ENDPOINT);
    let seed = compiled(film, speaks).seed;
    let heard = speech(film, bundles, Vec::new());
    assert_eq!(
        heard,
        SpokenStamp::by_id(LINE, &of_ada.voice.voice_id, seed)
    );

    // With a key for another account it isn't there, and the line is said by
    // the recording where an Endpoint takes that.
    film.send(set(PROVIDER, BO));
    assert_eq!(gaps(film), [Some(CloneGap::OtherAccount)]);
    let absent = VoiceGap::CloneAbsent {
        gap: CloneGap::OtherAccount,
    };
    let refused = refusals(film);
    assert!(
        matches!(&refused[..], [CompileError::LimitUnmet {
            unmet: LimitUnmet::Voice { why, .. }, ..
        }] if *why == absent),
        "{refused:?}"
    );
    film.send(Command::PinEndpoint {
        project,
        owner: film.owner,
        node: speaks,
        endpoint: None,
    });
    let node = compiled(film, speaks);
    assert_eq!(node.endpoint.unwrap().id.0, SPEECH_ENDPOINT);
    let warning = CompileWarning::CloneAbsent {
        voice,
        name: "Ana".to_owned(),
        clone: of_ada.voice.clone(),
        gap: CloneGap::OtherAccount,
    };
    assert!(node.warnings.contains(&warning), "{:?}", node.warnings);
    let media = RunNeed::MediaConsent {
        endpoint: EndpointId(SPEECH_ENDPOINT.to_owned()),
        terms: None,
    };
    let heard = speech(film, bundles, vec![media]);
    let sent = std::fs::read(bundles.join("mara.wav")).unwrap();
    assert_eq!(heard, SpokenStamp::by_sounds(LINE, &[sent], node.seed));

    // Another clone is another voice, so nothing said in the first one is
    // reused for it. The user agreed to the rest before.
    assert_eq!(needs_to_clone(film, voice), [RunNeed::Cost { above }]);
    let of_bo = cloning(film, voice);
    assert_ne!(of_bo.voice, of_ada.voice);
    assert_ne!(of_bo.account, of_ada.account);
    assert_eq!(bindings(film, voice), [binding(&of_bo), binding(&of_ada)]);
    film.pin(speaks, VOICES_ENDPOINT);
    let bound_to = of_bo.voice.clone();
    assert_eq!(told(film, speaks), ToldVoice::Bound { bound_to });
    let jobs = film.jobs().len();
    let heard = speech(film, bundles, Vec::new());
    assert_eq!(heard, SpokenStamp::by_id(LINE, &of_bo.voice.voice_id, seed));
    assert_eq!(film.jobs().len(), jobs + 1);

    // Removing one asks first, needs its account, and can't be undone.
    let refused = film.refusal(remove(film, &of_bo, false));
    assert!(
        matches!(&refused, Error::AcceptanceRequired { needs, .. } if *needs == [removing(&of_bo)])
    );
    let refused = film.refusal(remove(film, &of_ada, true));
    let why = CloneRefusal::OtherAccount;
    assert_eq!(refused, Error::CloneRefused { why });
    let removed = film.send(remove(film, &of_bo, true));
    assert!(matches!(removed, Reply::CloneRemoved { clone, .. } if clone == of_bo.voice));
    assert_eq!(bindings(film, voice), [binding(&of_ada)]);
    let again = film.refusal(remove(film, &of_bo, true));
    assert!(matches!(again, Error::CloneNotFound { clone } if clone == of_bo.voice));
    film.send(Command::Undo { project });
    film.send(Command::Redo { project });
    assert_eq!(
        film.snapshot().project.clones,
        std::slice::from_ref(&of_ada)
    );

    // Deleting the Voice leaves the other where it is, and says so.
    let deleted = film.send(Command::DeleteVoice { project, voice });
    assert!(
        matches!(&deleted, Reply::VoiceDeleted { clones_left, .. } if *clones_left == [of_ada.clone()]),
        "{deleted:?}"
    );
    film.send(set(PROVIDER, ADA));
    assert_eq!(gaps(film), [None]);
    film.send(remove(film, &of_ada, true));
    assert_eq!(clones(film), []);
}

/// [`a_voice_is_cloned_in_two_accounts`], with nothing said of the accounts
/// but their hashes: not in what a client is told, nor in a file in `dirs`.
fn overheard(studio: &mut dyn Studio, bundles: &Path, dirs: &[&Path]) {
    let mut studio = Overhearing {
        client: studio,
        heard: String::new(),
    };
    a_voice_is_cloned_in_two_accounts(&mut studio, bundles);
    assert!(studio.heard.contains("account"));
    assert!(!names_an_account(studio.heard.as_bytes()));
    for file in dirs.iter().flat_map(|dir| files_under(dir)) {
        let named = names_an_account(&std::fs::read(&file).unwrap());
        assert!(!named, "{}", file.display());
    }
}

fn names_an_account(bytes: &[u8]) -> bool {
    [ADA, BO].map(account_of_key).iter().any(|account| {
        let mut windows = bytes.windows(account.len());
        windows.any(|window| window == account.as_bytes())
    })
}

/// Its log is the whole process's: what the tests beside it log is searched
/// too, and may name no account either.
#[test]
fn a_voice_is_cloned_in_two_accounts_in_process() {
    let log = Log::keep();
    tracing::trace!("the log is kept");
    let root = TestRoot::with_config(cloud);
    let mut studio = InProcess::new(&root.engine);
    overheard(&mut studio, root.bundles(), &[root.bundles(), root.dir()]);
    assert!(!log.bytes().is_empty());
    assert!(!names_an_account(&log.bytes()));
}

#[test]
fn a_voice_is_cloned_in_two_accounts_over_json_rpc() {
    let flags = [
        "--test-provider-sounds",
        "--test-provider-cloud",
        "--test-provider-accounts",
    ];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    overheard(&mut engine.client(), &engine.bundles(), &[engine.dir()]);
}

/// Runs `check` against a project in which Ana has a recording.
fn with_a_recorded_voice(key: &str, check: impl FnOnce(&mut Film<'_>, &Path, VoiceId)) {
    let root = TestRoot::with_config(cloud);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (640, 360));
    film.send(set(PROVIDER, key));
    let (_, voice) = recorded_cast(film, root.bundles());
    check(film, root.bundles(), voice);
}

#[test]
fn a_key_that_may_not_read_its_account_cannot_clone() {
    with_a_recorded_voice(&format!("{BLIND_KEY}1"), |film, bundles, voice| {
        let refused = film.refusal(clone_voice(film, voice, None));
        let why = CloneRefusal::AccountNotAllowed {
            provider: ProviderId(PROVIDER.to_owned()),
            permission: ACCOUNT_PERMISSION.to_owned(),
        };
        assert!(refused.to_string().contains(ACCOUNT_PERMISSION));
        assert_eq!(refused, Error::CloneRefused { why });
        assert_eq!(film.jobs(), []);

        let (bo, voice) = cast(film, "Bo");
        film.bind(voice, "bo-1");
        line(film, bo, LINE);
        let heard = speech(film, bundles, Vec::new());
        assert_eq!(heard.voice, SpokenStamp::by_id(LINE, "bo-1", 0).voice);
    });
}

#[test]
fn a_clone_is_absent_for_its_own_reason_while_the_account_is_not_known() {
    with_a_recorded_voice(ADA, |film, _, voice| {
        let clone = cloning(film, voice);
        film.send(set(PROVIDER, &format!("{UNREACHABLE_KEY}1")));
        for _ in 0..3 {
            let standing = clones(film).pop().unwrap();
            assert_eq!(standing.gap, Some(CloneGap::AccountUnknown));
            std::thread::sleep(Duration::from_millis(100));
        }
        let refused = film.refusal(clone_voice(film, voice, None));
        assert!(
            matches!(
                &refused,
                Error::CloneRefused {
                    why: CloneRefusal::AccountUnknown { .. }
                }
            ),
            "{refused:?}"
        );
        let refused = film.refusal(remove(film, &clone, true));
        assert!(
            matches!(
                &refused,
                Error::CloneRefused {
                    why: CloneRefusal::AccountUnknown { .. }
                }
            ),
            "{refused:?}"
        );

        film.send(set(PROVIDER, &format!("{BLIND_KEY}1")));
        let permission = ACCOUNT_PERMISSION.to_owned();
        assert_eq!(
            gaps(film),
            [Some(CloneGap::AccountNotAllowed { permission })]
        );
        film.send(set(PROVIDER, ADA));
        assert_eq!(gaps(film), [None]);
    });
}

#[test]
fn a_clone_to_be_verified_is_kept_and_speaks_once_it_is() {
    with_a_recorded_voice(&format!("{UNVERIFIED_KEY}1"), |film, _, voice| {
        let clone = cloning(film, voice);
        assert!(!clone.verified);
        assert_eq!(bindings(film, voice), [binding(&clone)]);
        assert_eq!(clones(film)[0].gap, Some(CloneGap::Unverified));
        assert_eq!(gaps_but(film, &CloneGap::Unverified), [None]);
        film.await_change(Mutation::VerifyClone);
    });
}

#[test]
fn what_cannot_be_cloned_is_refused_with_the_reason() {
    with_a_recorded_voice(ADA, |film, _, voice| {
        let silent = film.create_voice("Silent");
        assert_eq!(cannot_clone(film, silent), CloneRefusal::NoReferences);

        film.send(clear(PROVIDER));
        let CloneRefusal::NoEndpoint { rejected } = cannot_clone(film, voice) else {
            panic!("expected NoEndpoint");
        };
        let reasons = Vec::from_iter(rejected.into_iter().map(|rejected| rejected.reason));
        assert_eq!(
            reasons,
            [RejectionReason::KeyMissing {
                provider: ProviderId(PROVIDER.to_owned()),
            }]
        );
        film.send(set(PROVIDER, ADA));

        set_policy(film, |policy| policy.reach = Reach::LocalOnly);
        let refused = cannot_clone(film, voice);
        assert!(
            matches!(refused, CloneRefusal::NoEndpoint { .. }),
            "{refused:?}"
        );
        set_policy(film, |policy| policy.reach = Reach::Any);

        // Whatever the user agrees to, a budget holds.
        set_policy(film, |policy| policy.budget = Some(Usd::from_cents(4)));
        let refused = film.refusal(clone_voice(film, voice, None));
        assert!(matches!(refused, Error::OverBudget { .. }), "{refused:?}");
        set_policy(film, |policy| policy.budget = Some(Usd::from_cents(7)));
        cloning(film, voice);
        let refused = film.refusal(clone_voice(film, voice, None));
        assert!(matches!(refused, Error::OverBudget { .. }), "{refused:?}");

        let unknown = ProviderVoice {
            provider: ProviderId(PROVIDER.to_owned()),
            set: None,
            voice_id: "nobody's".to_owned(),
        };
        let refused = film.refusal(Command::RemoveClone {
            project: film.project,
            clone: unknown.clone(),
            acceptance: None,
        });
        assert_eq!(refused, Error::CloneNotFound { clone: unknown });
    });
}

#[test]
fn a_cloning_that_fails_leaves_no_clone_and_says_why() {
    with_a_recorded_voice(ADA, |film, _, voice| {
        let before = film.snapshot().project.clones;
        film.send(Command::RenameVoice {
            project: film.project,
            voice,
            name: fail_marker(FailureKind::RefusedContent),
        });
        start_cloning(film, voice);
        let outcome = cloned(film);
        let blocked = Some(FailureKind::RefusedContent);
        assert!(
            matches!(&outcome, CloningOutcome::Failed { failure, .. } if *failure == blocked),
            "{outcome:?}"
        );
        assert_eq!(film.snapshot().project.clones, before);
        assert_eq!(bindings(film, voice), []);
    });
}

/// An engine whose Jobs take a while.
fn slow(config: &mut AppConfig) {
    cloud(config);
    config.providers.test_provider.latency = Duration::from_secs(2);
}

#[test]
fn a_cloning_goes_on_without_its_voice_and_over_a_restart() {
    let root = TestRoot::with_config(slow);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (640, 360));
    film.send(set(PROVIDER, ADA));
    let (_, ana) = recorded_cast(film, root.bundles());
    let other = root.bundles().join("bea.wav");
    write(&other, SoundLayout::Mono, &[0.25; 9600]);
    let other = film.import(&other);
    let (_, bea) = cast(film, "Bea");
    refer(film, bea, other, None);

    start_cloning(film, ana);
    assert_eq!(cannot_clone(film, ana), CloneRefusal::UnderWay);
    start_cloning(film, bea);
    film.send(Command::DeleteVoice {
        project: film.project,
        voice: bea,
    });
    film.job_once(|job| job.job.is_some() && job.cloning.as_ref().unwrap().voice == ana);
    film.job_once(|job| job.job.is_some() && job.cloning.as_ref().unwrap().voice == bea);
    let shot = film.shot;

    let root = root.restart_with(slow);
    let mut studio = InProcess::new(&root.engine);
    let path = root.bundles().join("Lighthouse.studio");
    let film = &mut Film::reopened(&mut studio, &path, shot);
    let mut outcomes = [cloned(film), cloned(film)].into_iter();
    assert!(outcomes.all(|outcome| outcome == CloningOutcome::Succeeded));
    let clones = film.snapshot().project.clones;
    let mut names = Vec::from_iter(clones.iter().map(|clone| &*clone.name));
    names.sort_unstable();
    assert_eq!(
        names,
        ["Ana", "Bea"],
        "each Job made one, and both are kept"
    );
    let of_ana = clones.iter().find(|clone| clone.name == "Ana").unwrap();
    assert_eq!(bindings(film, ana), [binding(of_ana)]);
    assert_eq!(film.jobs().len(), 2, "nobody paid twice");
}

#[test]
fn a_cloning_can_be_cancelled() {
    let root = TestRoot::with_config(slow);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (640, 360));
    film.send(set(PROVIDER, ADA));
    let (_, voice) = recorded_cast(film, root.bundles());

    start_cloning(film, voice);
    let job = film.job_once(|job| job.job.is_some()).id;
    film.send(Command::CancelJob {
        project: film.project,
        job,
    });
    assert_eq!(cloned(film), CloningOutcome::Cancelled);
    assert_eq!(film.snapshot().project.clones, []);
    assert_eq!(bindings(film, voice), []);
}

#[test]
fn a_clone_is_in_the_account_of_the_key_it_was_made_with() {
    let root = TestRoot::with_config(slow);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (640, 360));
    film.send(set(PROVIDER, ADA));
    let (_, voice) = recorded_cast(film, root.bundles());

    start_cloning(film, voice);
    film.job_once(|job| job.job.is_some());
    film.send(set(PROVIDER, BO));
    assert_eq!(cloned(film), CloningOutcome::Succeeded);
    assert_eq!(gaps(film), [Some(CloneGap::OtherAccount)]);
    film.send(set(PROVIDER, ADA));
    assert_eq!(gaps(film), [None]);
}

#[test]
fn a_cloning_whose_fate_is_unknown_asks_before_another() {
    with_a_recorded_voice(ADA, |film, _, voice| {
        film.send(Command::RenameVoice {
            project: film.project,
            voice,
            name: LOSE_ANSWER_MARKER.to_owned(),
        });
        start_cloning(film, voice);
        let outcome = cloned(film);
        assert!(
            matches!(outcome, CloningOutcome::Failed { .. }),
            "{outcome:?}"
        );
        let job = film.jobs().pop().unwrap();
        assert_eq!(job.state, JobState::Unknown);
        let repeat = RunNeed::RepeatUnknownJob {
            node: NodeId::NONE,
            job: job.id,
        };
        assert_eq!(needs_to_clone(film, voice), [repeat]);
    });
}

#[test]
fn a_ready_made_voice_does_not_stand_in_for_a_clone_unsaid() {
    with_a_recorded_voice(ADA, |film, _, voice| {
        film.bind(voice, "bo-1");
        let clone = cloning(film, voice);
        let (_, speaks) = line(film, VoiceChoice::Voice(voice), LINE);
        film.pin(speaks, VOICES_ENDPOINT);
        let bound_to = clone.voice.clone();
        assert_eq!(told(film, speaks), ToldVoice::Bound { bound_to });

        film.send(set(PROVIDER, BO));
        assert_eq!(gaps(film), [Some(CloneGap::OtherAccount)]);
        let node = compiled(film, speaks);
        assert!(matches!(
            node.voice.unwrap().told,
            ToldVoice::Bound { bound_to } if bound_to.voice_id == "bo-1"
        ));
        let warning = CompileWarning::CloneAbsent {
            voice,
            name: "Ana".to_owned(),
            clone: clone.voice.clone(),
            gap: CloneGap::OtherAccount,
        };
        assert_eq!(node.warnings, [warning]);

        // It is what the user wants if they choose it after they cloned.
        film.bind(voice, "bo-1");
        assert_eq!(compiled(film, speaks).warnings, []);
    });
}

#[test]
fn deleting_a_voice_names_the_clones_it_is_no_longer_bound_to() {
    with_a_recorded_voice(ADA, |film, _, voice| {
        let project = film.project;
        let clone = cloning(film, voice);
        film.send(Command::Undo { project });
        let deleted = film.send(Command::DeleteVoice { project, voice });
        assert!(
            matches!(&deleted, Reply::VoiceDeleted { clones_left, .. }
                if *clones_left == [clone.clone()]),
            "{deleted:?}"
        );
    });
}

/// Whose account the key is for isn't known right after a start. The first Run
/// learns it, and so finds what was said before.
#[test]
fn a_line_said_by_a_clone_is_not_said_again_after_a_restart() {
    let root = TestRoot::with_config(cloud);
    let mut studio = InProcess::new(&root.engine);
    let film = &mut Film::new(&mut studio, root.bundles(), 24, (640, 360));
    film.send(set(PROVIDER, ADA));
    let (ana, voice) = recorded_cast(film, root.bundles());
    cloning(film, voice);
    line(film, ana, LINE);
    assert_eq!(film.run(), RunOutcome::Succeeded);
    let (shot, owner, jobs) = (film.shot, film.owner, film.jobs().len());

    let root = root.restart_with(cloud);
    let mut studio = InProcess::new(&root.engine);
    let path = root.bundles().join("Lighthouse.studio");
    studio
        .request(Request::new(set(PROVIDER, ADA)))
        .expect("a key");
    let film = &mut Film::reopened(&mut studio, &path, shot);
    film.owner = owner;
    assert_eq!(film.run(), RunOutcome::Succeeded);
    assert_eq!(film.jobs().len(), jobs);
}
