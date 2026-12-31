//! Ticket #43: the Command/Event API served over JSON-RPC 2.0 on WebSocket by
//! the real `studio-app --headless` binary (ADR-0008, ADR-0034).

mod common;

use std::net::{IpAddr, Ipv4Addr, TcpStream, UdpSocket};
use std::time::Duration;

use common::TestRoot;
use common::headless::{Client, Headless};
use serde_json::json;
use studio_core::api::{
    Command, ConnectionCommand, ConnectionReply, Event, Mutation, ProtocolVersion, Reply, Request,
    Role, RunOutcome,
};
use studio_core::{
    CueId, EditRate, Error, Format, NodeId, NodeTypeId, Owner, ParamValue, PlaybackSource, PortRef,
    ProjectId, Rational, Revision, TakeId,
};
use tungstenite::Message;
use tungstenite::protocol::frame::coding::CloseCode;

fn create(client: &mut Client, engine: &Headless, name: &str) -> ProjectId {
    match client.request(Request::new(Command::CreateProject {
        path: engine.bundles(),
        name: name.to_owned(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(1080, 1920).unwrap(),
    })) {
        Ok(Reply::Opened { project, .. }) => project,
        other => panic!("expected Opened, got {other:?}"),
    }
}

fn set_script(client: &mut Client, project: ProjectId, script: &str) -> Result<Reply, Error> {
    client.request(Request::new(Command::SetScript {
        project,
        script: script.to_owned(),
    }))
}

fn changed(project: ProjectId, revision: u64, what: Mutation) -> Event {
    Event::Changed {
        project,
        revision: Revision(revision),
        what,
    }
}

/// The status of a refused upgrade.
fn refusal(engine: &Headless, headers: &[(&str, &str)]) -> u16 {
    match engine.upgrade(headers) {
        Err(tungstenite::Error::Http(response)) => response.status().as_u16(),
        Err(other) => panic!("expected an HTTP refusal, got {other:?}"),
        Ok(_) => panic!("the upgrade with {headers:?} was accepted"),
    }
}

#[test]
fn the_engine_listens_on_127_0_0_1_only() {
    let engine = Headless::start();

    assert_eq!(engine.addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    // This machine's address on its default route, if it has one. Nothing
    // is sent: connecting a UDP socket only picks the local address.
    let outward = UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| socket.connect("192.0.2.1:9").map(|()| socket))
        .and_then(|socket| socket.local_addr())
        .map(|addr| addr.ip())
        .ok()
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified());
    if let Some(ip) = outward {
        let reached =
            TcpStream::connect_timeout(&(ip, engine.addr.port()).into(), Duration::from_secs(2));
        assert!(reached.is_err(), "the engine answered on {ip}");
    }
}

#[test]
fn first_start_writes_a_user_only_token_that_later_starts_reuse() {
    let engine = Headless::start();
    let token = engine.token();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(engine.token_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the token file's mode is {mode:o}");
    }

    let engine = Headless::start_in(engine.stop());

    assert!(token.len() >= 32, "a guessable token: {token:?}");
    assert_eq!(engine.token(), token);
    engine.client();
}

#[test]
fn every_connection_must_present_the_token() {
    let engine = Headless::start();

    assert_eq!(refusal(&engine, &[]), 401);
    assert_eq!(
        refusal(&engine, &[("Authorization", "Bearer not-the-token")]),
        401
    );
    let other_scheme = format!("Basic {}", engine.token());
    assert_eq!(refusal(&engine, &[("Authorization", &other_scheme)]), 401);
    let any_case = format!("bearer {}", engine.token());
    assert!(engine.upgrade(&[("Authorization", &any_case)]).is_ok());
}

#[test]
fn browser_origins_and_hosts_that_are_not_loopback_names_are_refused() {
    let engine = Headless::start();
    let bearer = format!("Bearer {}", engine.token());
    let port = engine.addr.port();
    let with = |name, value: &str| [("Authorization", bearer.clone()), (name, value.to_owned())];
    let attempt = |headers: [(&str, String); 2]| {
        let headers: Vec<_> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
        engine.upgrade(&headers).map(|_| ())
    };

    let from_a_page = attempt(with("Origin", "http://localhost:3000"));
    let rebound = attempt(with("Host", &format!("attacker.example:{port}")));
    let local_names = ["localhost", "127.0.0.1", "[::1]", "LOCALHOST"]
        .map(|host| attempt(with("Host", &format!("{host}:{port}"))));

    for refused in [from_a_page, rebound] {
        match refused {
            Err(tungstenite::Error::Http(response)) => assert_eq!(response.status(), 403),
            other => panic!("expected a 403 refusal, got {other:?}"),
        }
    }
    for accepted in local_names {
        accepted.expect("a loopback Host is accepted");
    }
}

#[test]
fn the_handshake_refuses_an_incompatible_major_version_and_must_come_first() {
    let engine = Headless::start();
    let mut client = engine.connect();

    let early = client.request(Request::new(Command::ListOpenProjects));
    let newer = client.connection(ConnectionCommand::Handshake {
        protocol: ProtocolVersion { major: 2, minor: 0 },
    });
    let later_minor = client.connection(ConnectionCommand::Handshake {
        protocol: ProtocolVersion { major: 1, minor: 7 },
    });
    let after = client.request(Request::new(Command::ListOpenProjects));

    assert_eq!(early, Err(Error::HandshakeRequired));
    assert_eq!(
        newer,
        Err(Error::IncompatibleProtocol {
            client: ProtocolVersion { major: 2, minor: 0 },
            engine: ProtocolVersion::CURRENT,
        })
    );
    assert_eq!(
        later_minor,
        Ok(ConnectionReply::Welcome {
            protocol: ProtocolVersion::CURRENT,
            role: Role::Full,
        })
    );
    assert_eq!(after, Ok(Reply::OpenProjects { projects: vec![] }));
}

#[test]
fn the_in_process_commands_work_over_websocket_with_the_same_typed_errors() {
    let engine = Headless::start();
    let mut client = engine.client();

    let pilot = create(&mut client, &engine, "Pilot");
    let again = client.request(Request::new(Command::CreateProject {
        path: engine.bundles(),
        name: "Pilot".into(),
        script: String::new(),
        edit_rate: EditRate::new(24, 1).unwrap(),
        primary_format: Format::new(1080, 1920).unwrap(),
    }));
    let set = set_script(&mut client, pilot, "Draft one.");
    let stale = client.request(
        Request::new(Command::SetScript {
            project: pilot,
            script: "Lost.".into(),
        })
        .expecting(Revision(0)),
    );
    let undone = client.request(Request::new(Command::Undo { project: pilot }));
    let redone = client.request(Request::new(Command::Redo { project: pilot }));
    let nothing_to_redo = client.request(Request::new(Command::Redo { project: pilot }));
    let snapshot = client.request(Request::new(Command::Snapshot { project: pilot }));
    let listed = client.request(Request::new(Command::ListOpenProjects));
    let closed = client.request(Request::new(Command::CloseProject { project: pilot }));
    let gone = client.request(Request::new(Command::Snapshot { project: pilot }));
    let reopened = client.request(Request::new(Command::OpenProject {
        path: engine.bundles().join("Pilot.studio"),
    }));

    assert!(
        matches!(again, Err(Error::ProjectExists { .. })),
        "{again:?}"
    );
    assert_eq!(
        set,
        Ok(Reply::Applied {
            revision: Revision(1)
        })
    );
    assert_eq!(
        stale,
        Err(Error::StaleRevision {
            expected: Revision(0),
            current: Revision(1),
        })
    );
    assert_eq!(
        undone,
        Ok(Reply::Applied {
            revision: Revision(2)
        })
    );
    assert_eq!(
        redone,
        Ok(Reply::Applied {
            revision: Revision(3)
        })
    );
    assert_eq!(nothing_to_redo, Err(Error::NothingToRedo));
    let Ok(Reply::Snapshot { snapshot }) = snapshot else {
        panic!("expected a Snapshot, got {snapshot:?}");
    };
    assert_eq!(snapshot.revision, Revision(3));
    assert_eq!(snapshot.project.script, "Draft one.");
    let Ok(Reply::OpenProjects { projects }) = listed else {
        panic!("expected OpenProjects, got {listed:?}");
    };
    assert_eq!(projects.len(), 1);
    assert_eq!(
        (projects[0].project, projects[0].name.as_str()),
        (pilot, "Pilot")
    );
    assert_eq!(closed, Ok(Reply::Closed { project: pilot }));
    assert_eq!(gone, Err(Error::ProjectNotOpen { project: pilot }));
    assert!(
        matches!(
            reopened,
            Ok(Reply::Opened {
                revision: Revision(3),
                ..
            })
        ),
        "{reopened:?}"
    );
}

#[test]
fn a_subscriber_gets_its_projects_events_as_notifications() {
    let engine = Headless::start();
    let mut watcher = engine.client();
    let mut editor = engine.client();
    let pilot = create(&mut editor, &engine, "Pilot");
    let teaser = create(&mut editor, &engine, "Teaser");
    set_script(&mut editor, pilot, "Before the subscription.").unwrap();

    let subscribed = watcher.connection(ConnectionCommand::Subscribe { project: pilot });
    set_script(&mut editor, teaser, "Not watched.").unwrap();
    set_script(&mut editor, pilot, "Watched.").unwrap();
    let from_the_editor = watcher.next_event();
    set_script(&mut watcher, pilot, "Watched, by the watcher.").unwrap();
    let before_own_reply = watcher.queued_notifications();
    let from_itself = watcher.next_event();
    watcher
        .connection(ConnectionCommand::Unsubscribe { project: pilot })
        .unwrap();
    set_script(&mut watcher, pilot, "No longer watched.").unwrap();

    assert_eq!(
        subscribed,
        Ok(ConnectionReply::Subscribed {
            project: pilot,
            revision: Revision(1),
        })
    );
    assert_eq!(from_the_editor, changed(pilot, 2, Mutation::SetScript));
    assert_eq!(
        before_own_reply, 1,
        "a change's event comes before its reply"
    );
    assert_eq!(from_itself, changed(pilot, 3, Mutation::SetScript));
    assert_eq!(
        watcher.queued_notifications(),
        0,
        "no events after unsubscribing"
    );
    assert_eq!(
        watcher.connection(ConnectionCommand::Subscribe {
            project: ProjectId(99)
        }),
        Err(Error::ProjectNotOpen {
            project: ProjectId(99)
        })
    );
}

#[test]
fn a_subscriber_follows_a_run_to_its_take() {
    let engine = Headless::start();
    let mut client = engine.client();
    let project = create(&mut client, &engine, "Pilot");
    let mut send = |command: Command| client.request(Request::new(command)).unwrap();
    let Reply::ShotCreated { shot, .. } = send(Command::CreateShot {
        project,
        name: "Lighthouse".to_owned(),
        scene: None,
        index: None,
    }) else {
        panic!("expected ShotCreated");
    };
    let mut add = |node_type: &str, param: &str, value: ParamValue| -> NodeId {
        match send(Command::AddNode {
            project,
            owner: shot.into(),
            node_type: NodeTypeId::new(node_type),
            params: [(param.to_owned(), value)].into(),
        }) {
            Reply::NodeAdded { node, .. } => node,
            other => panic!("expected NodeAdded, got {other:?}"),
        }
    };
    let prompt = add(
        "prompt",
        "text",
        ParamValue::Text("A lighthouse".to_owned()),
    );
    let half_second = ParamValue::Rational(Rational::new(1, 2).unwrap());
    let video = add("text_to_video", "duration", half_second);
    for command in [
        Command::Connect {
            project,
            owner: shot.into(),
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(video, "prompt"),
        },
        Command::SetOutputNode {
            project,
            owner: shot.into(),
            node: video,
            output: true,
        },
    ] {
        client.request(Request::new(command)).unwrap();
    }
    client
        .connection(ConnectionCommand::Subscribe { project })
        .unwrap();

    let Ok(Reply::RunStarted { run }) = client.request(Request::new(Command::Run {
        project,
        owner: shot.into(),
        targets: None,
        acceptance: None,
    })) else {
        panic!("expected RunStarted");
    };

    let mut events = Vec::new();
    loop {
        let event = client.next_event();
        let done = matches!(&event, Event::RunFinished { run: r, .. } if *r == run);
        events.push(event);
        if done {
            break;
        }
    }
    assert!(matches!(events[0], Event::RunStarted { run: r, .. } if r == run));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::JobSubmitted { node, .. } if *node == video))
    );
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Changed {
            what: Mutation::AddTake,
            ..
        }
    )));
    let Some(Event::RunFinished {
        outcome: RunOutcome::Succeeded,
        take: Some(take),
        ..
    }) = events.last()
    else {
        panic!("expected a Run that yielded a Take, got {events:?}");
    };
    assert!(events.contains(&Event::TakeSelected {
        project,
        owner: shot.into(),
        take: Some(*take),
    }));
}

#[test]
fn a_cue_the_project_lacks_is_refused_alike_on_both_transports() {
    let root = TestRoot::new();
    let engine = Headless::start();
    let mut client = engine.client();
    let there = create(&mut client, &engine, "Pilot");
    let here = root.create("Pilot", "").0;
    let cue = CueId(9);
    let on = |project| {
        let owner = Owner::Cue(cue);
        [
            Command::AddNode {
                project,
                owner,
                node_type: NodeTypeId("text_prompt".to_owned()),
                params: Default::default(),
            },
            Command::Compile { project, owner },
            Command::ListTakes { project, owner },
            Command::StartPlayback {
                project,
                source: PlaybackSource::Cue { cue, take: None },
                start: Rational::ZERO,
                range: None,
                looping: false,
                paused: false,
            },
            Command::SelectTake {
                project,
                owner,
                take: TakeId(1),
            },
        ]
    };

    for (over_the_wire, in_process) in on(there).into_iter().zip(on(here)) {
        let expected = Err(Error::CueNotFound { cue });
        assert_eq!(client.request(Request::new(over_the_wire)), expected);
        assert_eq!(root.send(in_process), expected);
    }

    for owners in [json!({}), json!({ "shot": 1, "cue": 1 })] {
        let mut params = owners;
        params["project"] = json!(there);
        let refused = client
            .call(json!({ "method": "list_takes", "params": params }))
            .unwrap_err();
        assert!(
            matches!(refused.typed(), Error::InvalidRequest { .. }),
            "{refused:?}"
        );
    }
}

#[test]
fn malformed_messages_get_json_rpc_errors() {
    let engine = Headless::start();
    let mut client = engine.client();

    client.send_text("{ not json");
    let unparsable = client.receive();
    client.send_text(r#"[{"jsonrpc":"2.0","id":1,"method":"list_open_projects"}]"#);
    let batch = client.receive();
    client.send_text(r#"{"jsonrpc":"1.0","id":2,"method":"list_open_projects"}"#);
    let wrong_version = client.receive();
    let unknown = client
        .call(json!({ "method": "no_such_method" }))
        .unwrap_err();
    let bad_params = client
        .call(json!({ "method": "snapshot", "params": {} }))
        .unwrap_err();

    assert_eq!(unparsable["error"]["code"], -32700, "{unparsable}");
    assert_eq!(unparsable["id"], json!(null), "{unparsable}");
    assert_eq!(batch["error"]["code"], -32600, "{batch}");
    assert_eq!(wrong_version["error"]["code"], -32600, "{wrong_version}");
    assert_eq!(wrong_version["id"], 2, "{wrong_version}");
    assert!(
        matches!(unknown.typed(), Error::InvalidRequest { .. }),
        "{unknown:?}"
    );
    assert!(
        matches!(bad_params.typed(), Error::InvalidRequest { .. }),
        "{bad_params:?}"
    );
}

#[test]
fn a_notification_from_the_client_is_applied_without_a_response() {
    let engine = Headless::start();
    let mut client = engine.client();
    let pilot = create(&mut client, &engine, "Pilot");

    client.send_text(
        &json!({
            "jsonrpc": "2.0",
            "method": "set_script",
            "params": { "project": pilot, "script": "Fire and forget." }
        })
        .to_string(),
    );
    let snapshot = client.request(Request::new(Command::Snapshot { project: pilot }));

    let Ok(Reply::Snapshot { snapshot }) = snapshot else {
        panic!("expected a Snapshot, got {snapshot:?}");
    };
    assert_eq!(snapshot.project.script, "Fire and forget.");
}

#[test]
fn binary_frames_are_refused_by_closing_the_connection() {
    let engine = Headless::start();
    let mut client = engine.client();

    client.send_binary(b"\x00\x01");

    match client.read() {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Unsupported),
        other => panic!("expected a close frame, got {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn a_token_file_other_users_can_read_stops_the_engine_from_starting() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Headless::start().stop();
    let token_file = dir.path().join("engine.token");
    std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o644)).unwrap();

    let started = std::process::Command::new(env!("CARGO_BIN_EXE_studio-app"))
        .args(["--headless", "--cpu-only"])
        .args(["--port", "0"])
        .arg("--token-file")
        .arg(&token_file)
        .arg("--cache-dir")
        .arg(dir.path().join("cache"))
        .output()
        .unwrap();

    assert!(!started.status.success());
    let stderr = String::from_utf8_lossy(&started.stderr);
    assert!(stderr.contains("chmod 600"), "{stderr}");
}
