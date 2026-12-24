//! The workspace's client of the Command/Event API: requests go out from a
//! worker thread, and replies and events wake the UI.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::TestRoot;
use studio_core::Error;
use studio_core::api::{Command, Event, Mutation, Reply, Request};
use studio_ui::{Client, Incoming};

/// A client of `root`'s engine, and how many times it has woken its UI.
fn client(root: &TestRoot) -> (Client, Arc<AtomicUsize>) {
    let ctx = egui::Context::default();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = wakes.clone();
    ctx.set_request_repaint_callback(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    (Client::new(root.engine.clone(), ctx), wakes)
}

/// Everything the client receives until `done` says to stop.
fn until(client: &Client, mut done: impl FnMut(&[Incoming]) -> bool) -> Vec<Incoming> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut got = Vec::new();
    while Instant::now() < deadline {
        got.extend(client.poll());
        if done(&got) {
            return got;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("the client never received what it waited for; got {got:#?}");
}

/// Waits until the client has woken its UI, which it does just after what it
/// wakes it for can be received.
fn until_woken(wakes: &AtomicUsize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while wakes.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "the client never woke its UI");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn replies(got: &[Incoming]) -> usize {
    got.iter()
        .filter(|incoming| matches!(incoming, Incoming::Replied(_)))
        .count()
}

#[test]
fn a_request_is_sent_without_waiting_for_the_engine() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    // The engine's writer applies a change and then runs its subscribers
    // before it replies, so a subscriber that waits holds the reply back.
    let (release, held) = mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    root.engine.subscribe_with(move |event| {
        if matches!(event, Event::Changed { .. }) {
            let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(30));
        }
        true
    });
    let (client, _) = client(&root);

    let started = Instant::now();
    client.send(Request::new(Command::CreateScene {
        project,
        name: "Cold open".to_owned(),
        index: None,
    }));

    assert!(
        started.elapsed() < Duration::from_secs(5),
        "send waited for the engine"
    );
    assert!(client.is_busy());
    assert!(client.poll().is_empty(), "no reply can have arrived yet");

    release.send(()).unwrap();
    let got = until(&client, |got| replies(got) == 1);
    let Some(Incoming::Replied(answer)) = got.last() else {
        panic!("expected a reply: {got:#?}");
    };
    assert!(
        matches!(answer.result, Ok(Reply::SceneCreated { .. })),
        "{got:#?}"
    );
    assert!(!client.is_busy());
}

#[test]
fn a_reply_comes_after_its_events_and_carries_the_request_it_answers() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let (client, _) = client(&root);
    let request = Request::new(Command::CreateScene {
        project,
        name: "Cold open".to_owned(),
        index: None,
    });

    client.send(request.clone());
    let got = until(&client, |got| replies(got) == 1);

    let [Incoming::Event(event), Incoming::Replied(answer)] = got.as_slice() else {
        panic!("expected the event, then the reply: {got:#?}");
    };
    assert!(matches!(
        event,
        Event::Changed {
            what: Mutation::CreateScene,
            ..
        }
    ));
    assert_eq!(answer.request, request);
}

#[test]
fn a_reply_wakes_the_ui() {
    let root = TestRoot::new();
    let (client, wakes) = client(&root);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    client.send(Request::new(Command::ListOpenProjects));
    until(&client, |got| replies(got) == 1);

    until_woken(&wakes);
}

#[test]
fn an_event_from_somewhere_else_wakes_the_ui() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let (client, wakes) = client(&root);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    root.create_scene(project, "The door").unwrap();

    until(&client, |got| !got.is_empty());
    until_woken(&wakes);
}

#[test]
fn finishing_waits_for_every_request_sent() {
    let root = TestRoot::new();
    let (project, _, _) = root.create("Pilot", "");
    let (mut client, _) = client(&root);

    for name in ["One", "Two", "Three"] {
        client.send(Request::new(Command::CreateScene {
            project,
            name: name.to_owned(),
            index: None,
        }));
    }
    client.finish();

    assert_eq!(root.storyboard(project).scenes.len(), 3);
}

#[test]
fn a_request_sent_aside_is_known_by_its_ticket_and_comes_after_its_event() {
    let root = TestRoot::new();
    let (client, _) = client(&root);

    let missing = client.send_aside(Request::new(common::secrecy::check("fal")));
    let set = client.send_aside(Request::new(common::secrecy::set(
        "elevenlabs",
        common::secrecy::KEY,
    )));
    assert_ne!(missing, set);
    assert!(!client.is_busy(), "nothing else waits for them");

    let answer = |got: &[Incoming], asked| {
        got.iter().position(
            |incoming| matches!(incoming, Incoming::Aside { ticket, .. } if *ticket == asked),
        )
    };
    let got = until(&client, |got| {
        answer(got, missing).is_some() && answer(got, set).is_some()
    });

    let result = |asked| match &got[answer(&got, asked).unwrap()] {
        Incoming::Aside { result, .. } => (**result).clone(),
        other => panic!("expected an answer, got {other:?}"),
    };
    assert!(matches!(
        result(missing),
        Err(Error::ProviderKeyMissing { .. })
    ));
    assert!(matches!(result(set), Ok(Reply::ProviderUpdated { .. })));
    let event = got
        .iter()
        .position(|incoming| matches!(incoming, Incoming::Engine(_)));
    assert!(event < answer(&got, set) && event.is_some(), "{got:?}");
}
