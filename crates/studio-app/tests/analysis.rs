//! Ticket #199: an analysis outside a Run, by what it says of a Character's
//! references. It starts at once, reports by event, can be cancelled, stays
//! on this machine and changes nothing of the project. In process and over
//! JSON-RPC.

mod common;

use std::path::Path;
use std::time::Duration;

use common::TestRoot;
use common::faces::{SIZE, portrait, still};
use common::film::Film;
use common::headless::Headless;
use common::local::ml_fixture;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, Reply, Request};
use studio_core::{
    AnalysisId, AnalysisOutcome, AnalysisSubject, Capability, CharacterId, CharacterReference,
    Crop, Error, JobState, Reach, ReferenceNote, RejectionReason, RoutingPolicy, RunAcceptance,
    RunNeed,
};
use studio_ml::local::{SFACE, YUNET};
use studio_ml::loopback::Loopback;
use studio_ml::test_provider::{FACE_DETECTION_ENDPOINT, FACE_EMBEDDING_ENDPOINT, MadeUpFace};
use studio_ml::weights::{catalog, fixtures};

const RATE: u32 = 24;

/// `check` on an engine whose test Provider finds made-up faces.
fn in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| config.providers.test_provider.faces = true);
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = ["--test-provider-faces"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

/// As [`in_process`], but every Job takes a minute.
fn slowly_in_process(check: fn(&mut dyn Studio, &Path)) {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.faces = true;
        config.providers.test_provider.latency = Duration::from_mins(1);
    });
    check(&mut InProcess::new(&root.engine), root.bundles());
}

fn slowly_over_json_rpc(check: fn(&mut dyn Studio, &Path)) {
    let flags = [
        "--test-provider-faces",
        "--test-provider-latency-ms",
        "60000",
    ];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    check(&mut engine.client(), &engine.bundles());
}

/// Two faces, one on either side of a picture.
fn a_couple() -> [MadeUpFace; 2] {
    [
        MadeUpFace::new(0, (10, 30), 50),
        MadeUpFace::new(200, (100, 30), 50),
    ]
}

fn a_reference_is_noted_by_the_faces_it_shows(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = film.cast(
        "Mara",
        &[
            still(bundles, "one", &[portrait(0)]),
            still(bundles, "none", &[]),
            still(bundles, "two", &a_couple()),
        ],
    );
    // Of the last picture, one reference shows only the face on the left.
    let mut references = film.characters()[0].references.clone();
    let left = Crop {
        x: 0,
        y: 0,
        width: 80,
        height: SIZE.1,
    };
    references.push(CharacterReference {
        crop: Some(left),
        ..references[2]
    });
    film.set_references(mara, &references);
    let before = film.snapshot();

    let command = film.look_at(mara, None);
    let analysis = film.start_analysis(command).unwrap();
    let (outcome, said) = film.finish_analysis(analysis);

    let AnalysisOutcome::Succeeded { .. } = outcome else {
        panic!("expected findings, got {outcome:?}");
    };
    assert!(said.is_sorted(), "{said:?}");
    assert_eq!(said.last(), Some(&1.0));
    let jobs = film.jobs_of(analysis);
    let ran_on = |id: &str| jobs.iter().filter(|job| job.ran_on.0 == id).count();
    assert_eq!(ran_on(FACE_DETECTION_ENDPOINT), 3, "one for each picture");
    assert_eq!(ran_on(FACE_EMBEDDING_ENDPOINT), 3, "one for each face");
    assert_eq!(jobs.len(), 6);
    for job in jobs {
        assert_eq!((job.owner, job.node), (None, None));
        assert_eq!(job.state, JobState::Succeeded);
        let of = job.analysis.unwrap().subject;
        assert_eq!(of, AnalysisSubject::References { character: mara });
    }

    let found = film.references_of(mara);
    let of: Vec<_> = found.iter().map(|found| found.reference).collect();
    assert_eq!(of, references);
    let notes: Vec<_> = found.into_iter().map(|found| found.note).collect();
    let several = ReferenceNote::SeveralFaces { faces: 2 };
    assert_eq!(
        notes,
        [None, Some(ReferenceNote::NoFace), Some(several), None]
    );

    let after = film.snapshot();
    assert_eq!(after, before, "nothing of the project changed");
}

#[test]
fn a_reference_is_noted_by_the_faces_it_shows_in_process() {
    in_process(a_reference_is_noted_by_the_faces_it_shows);
}

#[test]
fn a_reference_is_noted_by_the_faces_it_shows_over_json_rpc() {
    over_json_rpc(a_reference_is_noted_by_the_faces_it_shows);
}

/// Nor does anything run for a picture that was looked at for another
/// Character, or as another part.
fn asking_again_runs_nothing(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let files = [
        still(bundles, "one", &[portrait(0)]),
        still(bundles, "two", &a_couple()),
    ];
    let mara = film.cast("Mara", &files);
    let first = film.references_of(mara);
    let jobs = film.jobs().len();
    assert_eq!(jobs, 5, "two pictures of three faces");

    let again = film.references_of(mara);
    let twin = film.cast("Mara's twin", &files[1..]);
    let twins = film.references_of(twin);

    assert_eq!(again, first);
    assert_eq!(twins[0].note, first[1].note);
    assert_eq!(film.jobs().len(), jobs);
    let nobody = film.create_character("Nobody");
    assert_eq!(film.references_of(nobody), []);
}

#[test]
fn asking_again_runs_nothing_in_process() {
    in_process(asking_again_runs_nothing);
}

#[test]
fn asking_again_runs_nothing_over_json_rpc() {
    over_json_rpc(asking_again_runs_nothing);
}

/// Waits until a Job of an analysis is with its Provider.
fn until_submitted(film: &mut Film) {
    loop {
        if let Event::JobUpdated { job, .. } = film.studio.next_event()
            && job.state == JobState::Submitted
        {
            return;
        }
    }
}

fn a_cancelled_analysis_stops_with_its_job(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let project = film.project;
    let files = [0, 1].map(|n| still(bundles, &n.to_string(), &[portrait(n)]));
    let mara = film.cast("Mara", &files);
    let look = film.look_at(mara, None);
    let analysis = film.start_analysis(look).unwrap();
    until_submitted(&mut film);

    let cancel = Command::CancelAnalysis { project, analysis };
    let reply = film.send(cancel.clone());

    assert_eq!(reply, Reply::AnalysisCancelRequested { analysis });
    let outcome = film.finish_analysis(analysis).0;
    assert_eq!(outcome, AnalysisOutcome::Cancelled);
    while film.jobs()[0].state != JobState::Cancelled {
        film.studio.next_event();
    }
    assert_eq!(film.jobs().len(), 1, "it asked for nothing more");
    let over = film.refusal(cancel);
    assert_eq!(over, Error::AnalysisNotRunning { analysis });
    let unknown = AnalysisId(99);
    let cancel = Command::CancelAnalysis {
        project,
        analysis: unknown,
    };
    let refused = film.refusal(cancel);
    assert_eq!(refused, Error::AnalysisNotRunning { analysis: unknown });
}

#[test]
fn a_cancelled_analysis_stops_with_its_job_in_process() {
    slowly_in_process(a_cancelled_analysis_stops_with_its_job);
}

#[test]
fn a_cancelled_analysis_stops_with_its_job_over_json_rpc() {
    slowly_over_json_rpc(a_cancelled_analysis_stops_with_its_job);
}

fn closing_the_project_ends_its_analyses(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = film.cast("Mara", &[still(bundles, "one", &[portrait(0)])]);
    let look = film.look_at(mara, None);
    let first = film.start_analysis(look).unwrap();
    until_submitted(&mut film);
    let project = film.project;

    film.send(Command::CloseProject { project });

    let path = bundles.join("Lighthouse.studio");
    let Reply::Opened { project, .. } = film.send(Command::OpenProject { path }) else {
        panic!("expected Opened");
    };
    film.project = project;
    film.studio.watch(project);
    let states: Vec<_> = film.jobs().iter().map(|job| job.state).collect();
    assert_eq!(states, [JobState::Cancelled]);
    let look = film.look_at(mara, None);
    let second = film.start_analysis(look).unwrap();
    assert!(second > first, "an id is never handed out again");
}

#[test]
fn closing_the_project_ends_its_analyses_in_process() {
    slowly_in_process(closing_the_project_ends_its_analyses);
}

#[test]
fn closing_the_project_ends_its_analyses_over_json_rpc() {
    slowly_over_json_rpc(closing_the_project_ends_its_analyses);
}

/// `check` on an engine without made-up faces, whose real Model for them is
/// yet to be downloaded from this machine.
fn with_a_model_to_download(headless: bool, may_download: bool, check: fn(&mut Film, CharacterId)) {
    let file = std::fs::read(ml_fixture("yunet/face_detection_yunet_2026may.onnx")).unwrap();
    let mut manifests = catalog().into_iter();
    let manifest = manifests.find(|m| m.endpoint.0 == YUNET).unwrap();
    let served = fixtures::serving([(manifest.files[0].source.clone(), file)]);
    let host = Loopback::replay([served]);
    let run = |studio: &mut dyn Studio, bundles: &Path| {
        let mut film = Film::new(studio, bundles, RATE, SIZE);
        let photo = ml_fixture("rembrandt.png");
        let rembrandt = film.cast("Rembrandt", &[photo]);
        check(&mut film, rembrandt);
    };
    if headless {
        let port = host.port().to_string();
        let mut flags = vec!["--test-loopback-port", &port];
        if may_download {
            flags.push("--allow-model-downloads");
        }
        let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
        run(&mut engine.client(), &engine.bundles());
    } else {
        let root = TestRoot::with_config(|config| {
            config.providers.loopback_port = Some(host.port());
            config.models.jobs_download = may_download;
        });
        run(&mut InProcess::new(&root.engine), root.bundles());
    }
}

fn a_model_is_downloaded_once_it_is_agreed_to(film: &mut Film, rembrandt: CharacterId) {
    let look = film.look_at(rembrandt, None);
    let refused = film.refusal(look);
    let Error::AcceptanceRequired { needs, .. } = refused else {
        panic!("expected AcceptanceRequired, got {refused:?}");
    };
    let [RunNeed::Download { manifest, size }] = &needs[..] else {
        panic!("expected one download, got {needs:?}");
    };
    assert_eq!(manifest.endpoint.0, YUNET);
    assert!(*size > 0 && !manifest.files[0].licence.name.is_empty());
    assert_eq!(film.jobs(), []);

    let agreed = RunAcceptance {
        items: needs,
        ..RunAcceptance::default()
    };
    let look = film.look_at(rembrandt, Some(agreed));
    let analysis = film.start_analysis(look).unwrap();
    let outcome = film.finish_analysis(analysis).0;

    let AnalysisOutcome::Succeeded { .. } = outcome else {
        panic!("expected findings, got {outcome:?}");
    };
    assert_eq!(film.jobs_of(analysis)[0].ran_on.0, YUNET);
    assert_eq!(film.references_of(rembrandt)[0].note, None);
}

/// To compare references with each other takes a second Model.
fn all_that_is_missing_is_asked_for_at_once(film: &mut Film, rembrandt: CharacterId) {
    let mut references = film.characters()[0].references.clone();
    references.push(references[0]);
    film.set_references(rembrandt, &references);

    let look = film.look_at(rembrandt, None);
    let refused = film.refusal(look);

    let Error::AcceptanceRequired { needs, .. } = refused else {
        panic!("expected AcceptanceRequired, got {refused:?}");
    };
    let named: Vec<_> = needs
        .iter()
        .map(|need| match need {
            RunNeed::Download { manifest, .. } => manifest.endpoint.0.as_str(),
            other => panic!("expected a download, got {other:?}"),
        })
        .collect();
    assert_eq!(named, [YUNET, SFACE]);
}

#[test]
fn all_that_is_missing_is_asked_for_at_once_in_process() {
    with_a_model_to_download(false, true, all_that_is_missing_is_asked_for_at_once);
}

#[test]
fn all_that_is_missing_is_asked_for_at_once_over_json_rpc() {
    with_a_model_to_download(true, true, all_that_is_missing_is_asked_for_at_once);
}

#[test]
fn a_model_is_downloaded_once_it_is_agreed_to_in_process() {
    with_a_model_to_download(false, true, a_model_is_downloaded_once_it_is_agreed_to);
}

#[test]
fn a_model_is_downloaded_once_it_is_agreed_to_over_json_rpc() {
    with_a_model_to_download(true, true, a_model_is_downloaded_once_it_is_agreed_to);
}

/// A headless engine downloads nothing unless it is told that it may.
fn an_engine_that_may_not_download_names_the_model(film: &mut Film, rembrandt: CharacterId) {
    let look = film.look_at(rembrandt, None);
    let refused = film.refusal(look);

    assert!(refused.to_string().contains(YUNET), "{refused}");
    let Error::NoLocalEndpoint {
        capability,
        rejected,
    } = refused
    else {
        panic!("expected NoLocalEndpoint, got {refused:?}");
    };
    assert_eq!(capability, Capability::FaceDetection);
    let named = rejected.iter().find(|r| r.endpoint.0 == YUNET).unwrap();
    let reason = &named.reason;
    assert!(
        matches!(reason, RejectionReason::WeightsMissing { .. }),
        "{reason:?}"
    );
    assert_eq!(film.jobs(), []);
}

#[test]
fn an_engine_that_may_not_download_names_the_model_in_process() {
    with_a_model_to_download(
        false,
        false,
        an_engine_that_may_not_download_names_the_model,
    );
}

#[test]
fn an_engine_that_may_not_download_names_the_model_over_json_rpc() {
    with_a_model_to_download(true, false, an_engine_that_may_not_download_names_the_model);
}

fn set_reach(film: &mut Film, reach: Reach) {
    let project = film.project;
    film.send(Command::SetRoutingPolicy {
        project,
        policy: RoutingPolicy {
            reach,
            ..RoutingPolicy::default()
        },
    });
}

/// An offline project gets no download either.
fn an_offline_project_downloads_nothing(film: &mut Film, rembrandt: CharacterId) {
    set_reach(film, Reach::Offline);

    let look = film.look_at(rembrandt, None);
    let refused = film.refusal(look);

    let Error::NoLocalEndpoint { rejected, .. } = refused else {
        panic!("expected NoLocalEndpoint, got {refused:?}");
    };
    assert!(rejected.iter().any(|r| r.endpoint.0 == YUNET));
}

#[test]
fn an_offline_project_downloads_nothing_in_process() {
    with_a_model_to_download(false, true, an_offline_project_downloads_nothing);
}

#[test]
fn an_offline_project_downloads_nothing_over_json_rpc() {
    with_a_model_to_download(true, true, an_offline_project_downloads_nothing);
}

/// With what is on this machine, an offline project looks at faces too.
fn an_offline_project_is_no_obstacle(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = film.cast("Mara", &[still(bundles, "one", &[portrait(0)])]);
    set_reach(&mut film, Reach::Offline);

    assert_eq!(film.references_of(mara)[0].note, None);
}

#[test]
fn an_offline_project_is_no_obstacle_in_process() {
    in_process(an_offline_project_is_no_obstacle);
}

#[test]
fn an_offline_project_is_no_obstacle_over_json_rpc() {
    over_json_rpc(an_offline_project_is_no_obstacle);
}

/// Whatever the project's policy allows, faces go nowhere.
fn a_face_goes_to_no_cloud(studio: &mut dyn Studio, bundles: &Path) {
    let mut film = Film::new(studio, bundles, RATE, SIZE);
    let mara = film.cast("Mara", &[still(bundles, "one", &[portrait(0)])]);
    set_reach(&mut film, Reach::Any);

    let look = film.look_at(mara, None);
    let refused = film.refusal(look);

    let Error::NoLocalEndpoint { rejected, .. } = refused else {
        panic!("expected NoLocalEndpoint, got {refused:?}");
    };
    let mut reasons = rejected.iter();
    let ours = reasons.find(|r| r.endpoint.0 == FACE_DETECTION_ENDPOINT);
    assert_eq!(
        ours.unwrap().reason,
        RejectionReason::OutOfReach {
            reach: Reach::LocalOnly
        }
    );
}

#[test]
fn a_face_goes_to_no_cloud_in_process() {
    let root = TestRoot::with_config(|config| {
        config.providers.test_provider.faces = true;
        config.providers.test_provider.cloud = true;
        config.models.jobs_download = false;
    });
    a_face_goes_to_no_cloud(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn a_face_goes_to_no_cloud_over_json_rpc() {
    let flags = ["--test-provider-faces", "--test-provider-cloud"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    a_face_goes_to_no_cloud(&mut engine.client(), &engine.bundles());
}

#[test]
fn it_is_refused_a_revision_a_character_it_lacks_and_takes_a_current_one() {
    let root = TestRoot::with_config(|config| config.providers.test_provider.faces = true);
    let mut studio = InProcess::new(&root.engine);
    let mut film = Film::new(&mut studio, root.bundles(), RATE, SIZE);
    let look = film.look_at(CharacterId(7), None);
    assert_eq!(
        film.refusal(look),
        Error::CharacterNotFound {
            character: CharacterId(7)
        }
    );
    let mara = film.create_character("Mara");
    let revision = film.snapshot().revision;
    let look = film.look_at(mara, None);

    let current = Request::new(look.clone()).expecting(revision);
    film.studio.request(current).unwrap();
    film.create_character("Tom");
    let stale = Request::new(look).expecting(revision);
    let refused = film.studio.request(stale).unwrap_err();

    assert!(matches!(refused, Error::StaleRevision { .. }), "{refused}");
}
