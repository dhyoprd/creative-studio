//! Tickets #200 and #201: a Face Embedding is in the memory of the open project and
//! nowhere else. Everything the engine says and writes while it compares
//! faces is searched for one, as `provider_key_secrecy.rs` searches for keys.
//! One test for the process, as it keeps the process's log.

mod common;

use std::path::Path;

use common::faces::{SIZE, clip, portrait, still};
use common::film::Film;
use common::headless::Headless;
use common::secrecy::Log;
use common::studio::{InProcess, Studio};
use common::{TestRoot, files_under};
use studio_core::api::{Command, EngineEvent, Event, Reply, Request};
use studio_core::{
    Drift, DriftSource, EncodedFrame, Error, FaceEmbedding, FrameOptions, FrameStreamId, ProjectId,
};
use studio_ml::test_provider::embedding_of;

/// Whose faces are compared. None of their numbers is round.
const PEOPLE: [u8; 3] = [41, 58, 73];

/// Every way in which somebody's embedding may be written.
fn traces() -> Vec<Vec<u8>> {
    let traces = PEOPLE.map(|person| {
        let embedding = embedding_of(person);
        let numbers: Vec<f32> = embedding.numbers().collect();
        let whole: Vec<i32> = serde_json::from_str(&json(&embedding)).unwrap();
        let text = |numbers: Vec<String>| [numbers.join(","), numbers.join(", ")];
        let texts = [
            text(whole.iter().map(ToString::to_string).collect()),
            text(numbers.iter().map(ToString::to_string).collect()),
        ];
        let bytes = [
            whole.iter().flat_map(|n| n.to_le_bytes()).collect(),
            numbers.iter().flat_map(|n| n.to_le_bytes()).collect(),
            (numbers.iter())
                .flat_map(|&n| f64::from(n).to_le_bytes())
                .collect(),
        ];
        let texts = texts.into_iter().flatten().map(String::into_bytes);
        texts.chain(bytes).collect::<Vec<_>>()
    });
    traces.concat()
}

fn json(embedding: &FaceEmbedding) -> String {
    serde_json::to_string(embedding).unwrap()
}

fn is_leaked(bytes: &[u8]) -> bool {
    let holds = |trace: &Vec<u8>| bytes.windows(trace.len()).any(|window| window == trace);
    traces().iter().any(holds)
}

/// A client that keeps all it hears.
struct Overheard<'a> {
    studio: &'a mut dyn Studio,
    heard: String,
}

impl Studio for Overheard<'_> {
    fn request(&mut self, request: Request) -> Result<Reply, Error> {
        let result = self.studio.request(request);
        self.heard += &serde_json::to_string(&result.as_ref().ok()).unwrap();
        self.heard += &format!("{result:?}");
        result
    }

    fn watch(&mut self, project: ProjectId) {
        self.studio.watch(project);
    }

    fn next_event(&mut self) -> Event {
        let event = self.studio.next_event();
        self.heard += &serde_json::to_string(&event).unwrap();
        self.heard += &format!("{event:?}");
        event
    }

    fn watch_engine(&mut self) {
        self.studio.watch_engine();
    }

    fn next_engine_event(&mut self) -> EngineEvent {
        self.studio.next_engine_event()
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

/// Compares faces every way there is, with the project open and closed, and
/// says what a client heard of it.
fn compare_faces(studio: &mut dyn Studio, bundles: &Path) -> String {
    let mut studio = Overheard {
        studio,
        heard: String::new(),
    };
    let mut film = Film::new(&mut studio, bundles, 24, SIZE);
    let files = PEOPLE.map(|person| still(bundles, &person.to_string(), &[portrait(person)]));
    let mara = film.cast("Mara", &files);
    film.suggestion_for(mara);
    let embedded = film.jobs().len() - PEOPLE.len();
    assert_eq!(embedded, PEOPLE.len(), "their faces were compared");
    let scenes = PEOPLE.map(|person| vec![portrait(person)]);
    let asset = film.import(&clip(bundles, "all of them", &scenes));
    let drift = film.drift(DriftSource::Asset { asset }, &[mara]);
    assert!(matches!(drift[0], Drift::Scored { seen_in: 3, .. }));
    let project = film.project;
    film.send(Command::CloseProject { project });
    studio.heard
}

fn assert_no_file_leaks(dir: &Path) {
    let files = files_under(dir);
    assert!(!files.is_empty(), "nothing in {}", dir.display());
    for file in files {
        let bytes = std::fs::read(&file).unwrap();
        assert!(!is_leaked(&bytes), "in {}", file.display());
    }
}

#[test]
fn a_face_embedding_is_in_nothing_the_engine_says_or_writes() {
    let known = json(&embedding_of(PEOPLE[0]));
    assert!(is_leaked(known.as_bytes()), "the search finds one");
    let log = Log::keep();
    tracing::trace!("the log is kept");

    let root = TestRoot::with_config(|config| config.providers.test_provider.faces = true);
    let heard = compare_faces(&mut InProcess::new(&root.engine), root.bundles());
    assert!(!is_leaked(heard.as_bytes()), "in what a client heard");
    let dirs = root.stop();
    for dir in &dirs {
        assert_no_file_leaks(dir.path());
    }

    let flags = ["--test-provider-faces"];
    let engine = Headless::start_with(tempfile::tempdir().unwrap(), &flags);
    let heard = compare_faces(&mut engine.client(), &engine.bundles());
    assert!(!is_leaked(heard.as_bytes()), "in what a client heard");
    let dir = engine.stop();
    assert_no_file_leaks(dir.path());

    let log = log.bytes();
    assert!(!log.is_empty(), "it was kept");
    assert!(!is_leaked(&log), "in the log");
}
