//! Tickets #188 and #189: a Shot's virtual camera through the Command/Event API, in
//! process and over JSON-RPC.

mod common;

use std::path::Path;

use common::TestRoot;
use common::headless::Headless;
use common::shot::Shot;
use common::studio::{InProcess, Studio};
use studio_core::api::{Command, Event, Mutation, Reply, Request};
use studio_core::{
    Camera, CameraKey, CameraMove, CameraPath, CameraProblem, CameraTimes, ClipSource, EditRate,
    Error, Format, Millionths, MoveDirection, ProjectId, Rational, ShotId, TimeRange, TrackKind,
};

fn send(studio: &mut dyn Studio, command: Command) -> Result<Reply, Error> {
    studio.request(Request::new(command))
}

fn number(value: f64) -> Millionths {
    Millionths::new(value).unwrap()
}

fn time(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// A camera at the world's origin that looks down −Z, `ahead` metres on.
fn key(at: Rational, ahead: f64) -> CameraKey {
    CameraKey {
        time: at,
        camera: Camera {
            position: [0.0, 0.0, -ahead].map(number),
            rotation: [0.0, 0.0, 0.0, 1.0].map(number),
            ..Camera::default()
        },
    }
}

fn create(studio: &mut dyn Studio, bundles: &Path) -> ProjectId {
    let created = send(
        studio,
        Command::CreateProject {
            path: bundles.to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1920, 1080).unwrap(),
        },
    );
    match created {
        Ok(Reply::Opened { project, .. }) => project,
        other => panic!("expected Opened, got {other:?}"),
    }
}

fn create_shot(studio: &mut dyn Studio, project: ProjectId, name: &str) -> ShotId {
    let created = send(
        studio,
        Command::CreateShot {
            project,
            name: name.to_owned(),
            scene: None,
            index: None,
        },
    );
    match created {
        Ok(Reply::ShotCreated { shot, .. }) => shot,
        other => panic!("expected ShotCreated, got {other:?}"),
    }
}

/// The Camera Path a snapshot gives a Shot.
fn camera(studio: &mut dyn Studio, project: ProjectId, shot: ShotId) -> CameraPath {
    match send(studio, Command::Snapshot { project }) {
        Ok(Reply::Snapshot { snapshot }) => {
            let shot = snapshot.project.storyboard.shot(shot).unwrap();
            shot.set.camera.clone()
        }
        other => panic!("expected Snapshot, got {other:?}"),
    }
}

/// How far ahead the camera is at each of `times`.
fn ahead(
    studio: &mut dyn Studio,
    project: ProjectId,
    shot: ShotId,
    times: CameraTimes,
) -> Vec<f64> {
    match send(
        studio,
        Command::SampleCamera {
            project,
            shot,
            times,
        },
    ) {
        Ok(Reply::CameraSamples { samples }) => samples
            .iter()
            .map(|sample| -sample.camera.position[2].value())
            .collect(),
        other => panic!("expected CameraSamples, got {other:?}"),
    }
}

/// A client sets, samples, copies, resets, undoes and redoes a camera, and
/// finds it as it was when it reopens the project.
fn a_client_directs_the_camera(studio: &mut dyn Studio, bundles: &Path) {
    let project = create(studio, bundles);
    let shot = create_shot(studio, project, "Lighthouse");
    let other = create_shot(studio, project, "Keeper");
    studio.watch(project);
    let set = |shot, keys| Command::SetCamera {
        project,
        shot,
        keys,
    };
    assert_eq!(camera(studio, project, shot), CameraPath::default());

    // It takes the keys in any order.
    let keys = vec![key(time(2, 1), 4.0), key(time(0, 1), 0.0)];
    let path = CameraPath::new(keys.clone()).unwrap();
    send(studio, set(shot, Some(keys))).unwrap();
    // In process, the changes from before it watched may come first.
    while !matches!(
        studio.next_event(),
        Event::Changed {
            what: Mutation::SetCamera,
            ..
        }
    ) {}
    assert_eq!(camera(studio, project, shot), path);
    assert_eq!(camera(studio, project, other), CameraPath::default());

    let at = CameraTimes::At(vec![time(3, 1), time(1, 1), time(0, 1)]);
    assert_eq!(ahead(studio, project, shot, at), [4.0, 2.0, 0.0]);
    let rate = CameraTimes::Rate {
        rate: EditRate::new(2, 1).unwrap(),
        span: TimeRange {
            start: time(1, 2),
            end: time(3, 1),
        },
    };
    let sampled = ahead(studio, project, shot, rate);
    assert_eq!(sampled, [1.0, 2.0, 3.0, 4.0, 4.0]);

    // Another Shot's camera is copied by giving its keys.
    send(studio, set(other, Some(path.keys().to_vec()))).unwrap();
    assert_eq!(camera(studio, project, other), path);
    send(studio, set(other, None)).unwrap();
    assert_eq!(camera(studio, project, other), CameraPath::default());

    send(studio, Command::Undo { project }).unwrap();
    assert_eq!(camera(studio, project, other), path);
    send(studio, Command::Undo { project }).unwrap();
    send(studio, Command::Undo { project }).unwrap();
    assert_eq!(camera(studio, project, shot), CameraPath::default());
    send(studio, Command::Redo { project }).unwrap();
    assert_eq!(camera(studio, project, shot), path);

    let twice = vec![key(time(1, 1), 0.0), key(time(1, 1), 1.0)];
    for (keys, problem) in [
        (vec![], CameraProblem::NoKeys),
        (twice, CameraProblem::SameTime { time: time(1, 1) }),
    ] {
        let refused = send(studio, set(shot, Some(keys)));
        assert_eq!(refused, Err(Error::CameraRefused { problem }));
    }
    let before = Command::SampleCamera {
        project,
        shot,
        times: CameraTimes::At(vec![time(-1, 1)]),
    };
    let problem = CameraProblem::BeforeStart { time: time(-1, 1) };
    assert_eq!(send(studio, before), Err(Error::CameraRefused { problem }));
    let missing = ShotId(99);
    assert_eq!(
        send(studio, set(missing, None)),
        Err(Error::ShotNotFound { shot: missing })
    );

    send(studio, Command::CloseProject { project }).unwrap();
    let path_on_disk = bundles.join("Pilot.studio");
    let reopened = send(studio, Command::OpenProject { path: path_on_disk });
    let Ok(Reply::Opened { project, .. }) = reopened else {
        panic!("expected Opened, got {reopened:?}");
    };
    assert_eq!(camera(studio, project, shot), path);
}

#[test]
fn a_client_directs_the_camera_in_process() {
    let root = TestRoot::new();
    a_client_directs_the_camera(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn a_client_directs_the_camera_over_json_rpc() {
    let engine = Headless::start();
    a_client_directs_the_camera(&mut engine.client(), &engine.bundles());
}

/// A client directs the camera by name, in one undo step, and reads the names
/// back.
fn a_client_directs_by_name(studio: &mut dyn Studio, bundles: &Path) {
    let project = create(studio, bundles);
    let shot = create_shot(studio, project, "Lighthouse");
    let moves = vec![
        CameraMove {
            direction: MoveDirection::DollyIn,
            amount: number(3.0),
            start: time(0, 1),
            end: time(3, 1),
        },
        CameraMove {
            direction: MoveDirection::PanRight,
            amount: number(200.0),
            start: time(2, 1),
            end: time(4, 1),
        },
    ];
    let apply = |moves| Command::ApplyCameraMoves {
        project,
        shot,
        moves,
    };
    let read = |studio: &mut dyn Studio| {
        let reply = send(studio, Command::ReadCameraMoves { project, shot });
        let Ok(Reply::CameraMoves { reading }) = reply else {
            panic!("expected CameraMoves, got {reply:?}");
        };
        reading
    };

    send(studio, apply(moves.clone())).unwrap();
    let applied = camera(studio, project, shot);
    assert_eq!(applied, CameraPath::default().with_moves(&moves).unwrap());
    assert_eq!(read(studio).moves, moves);
    assert_eq!(read(studio).unexpressed, []);

    send(studio, Command::Undo { project }).unwrap();
    assert_eq!(camera(studio, project, shot), CameraPath::default());
    assert_eq!(read(studio).moves, []);
    send(studio, Command::Redo { project }).unwrap();
    assert_eq!(camera(studio, project, shot), applied);

    // If one of them is refused, none is applied.
    let (start, end) = (time(1, 1), time(1, 1));
    let sudden = CameraMove {
        start,
        end,
        ..moves[0]
    };
    let refused = send(studio, apply(vec![moves[0], sudden]));
    let problem = CameraProblem::EmptySpan { start, end };
    assert_eq!(refused, Err(Error::CameraRefused { problem }));
    assert_eq!(camera(studio, project, shot), applied);
}

#[test]
fn a_client_directs_by_name_in_process() {
    let root = TestRoot::new();
    a_client_directs_by_name(&mut InProcess::new(&root.engine), root.bundles());
}

#[test]
fn a_client_directs_by_name_over_json_rpc() {
    let engine = Headless::start();
    a_client_directs_by_name(&mut engine.client(), &engine.bundles());
}

/// A Clip shows a stretch of a Take that is already made, so nothing done to
/// it reaches the Shot's camera.
#[test]
fn placing_moving_and_trimming_a_clip_never_changes_a_camera() {
    let root = TestRoot::new();
    let filmed = Shot::new(&root);
    let (project, shot) = (filmed.project, filmed.shot);
    let studio = &mut InProcess::new(&root.engine);
    let keys = vec![key(time(0, 1), 0.0), key(time(2, 1), 4.0)];
    let path = CameraPath::new(keys.clone()).unwrap();
    let set = Command::SetCamera {
        project,
        shot,
        keys: Some(keys),
    };
    send(studio, set).unwrap();
    filmed.run_to_end();
    let added = send(
        studio,
        Command::AddTrack {
            project,
            kind: TrackKind::Video,
        },
    );
    let Ok(Reply::TrackAdded { track, .. }) = added else {
        panic!("expected TrackAdded, got {added:?}");
    };
    let placed = send(
        studio,
        Command::PlaceClip {
            project,
            track,
            source: ClipSource::Shot {
                shot,
                pinned_take: None,
                output: None,
            },
            start: time(0, 1),
            in_point: time(0, 1),
            out_point: time(1, 1),
            with_sound: false,
        },
    );
    let Ok(Reply::ClipPlaced { clip, .. }) = placed else {
        panic!("expected ClipPlaced, got {placed:?}");
    };

    for command in [
        Command::MoveClip {
            project,
            clip,
            track: None,
            start: time(5, 1),
        },
        Command::TrimClip {
            project,
            clip,
            in_point: time(1, 2),
            out_point: time(1, 1),
        },
        Command::RemoveClip { project, clip },
    ] {
        send(studio, command).unwrap();
        assert_eq!(camera(studio, project, shot), path);
    }
}
