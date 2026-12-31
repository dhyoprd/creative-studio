//! Ticket #83: frame subscriptions over the real headless binary's
//! WebSocket API. A subscribed preview stream arrives as binary messages
//! whose JPEG decodes back to the Take's stamped frame.

mod common;

use std::collections::BTreeMap;

use common::blob;
use common::headless::{Client, Headless};
use studio_core::api::{
    Command, ConnectionCommand, ConnectionReply, Event, Reply, Request, RunOutcome,
};
use studio_core::{
    EditRate, Format, FrameRequest, MediaReader, NodeId, NodeTypeId, ParamValue, PixelFormat,
    PlaybackSource, PortRef, ProjectId, Rational, ShotId,
};
use studio_media::{Decoding, Reader};
use studio_ml::test_provider::read_stamp;
use tungstenite::Message;

const WIDTH: u32 = 128;
const HEIGHT: u32 = 96;
const FPS: u32 = 24;

fn send(client: &mut Client, command: Command) -> Reply {
    client.request(Request::new(command)).expect("request")
}

fn add_node<const N: usize>(
    client: &mut Client,
    project: ProjectId,
    shot: ShotId,
    node_type: &str,
    params: [(&str, ParamValue); N],
) -> NodeId {
    let params = params
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect::<BTreeMap<_, _>>();
    match send(
        client,
        Command::AddNode {
            project,
            owner: shot.into(),
            node_type: NodeTypeId::new(node_type),
            params,
        },
    ) {
        Reply::NodeAdded { node, .. } => node,
        other => panic!("expected NodeAdded, got {other:?}"),
    }
}

#[test]
fn a_frame_subscription_streams_jpeg_frames_over_json_rpc() {
    let engine = Headless::start();
    let mut client = engine.client();

    let reply = send(
        &mut client,
        Command::CreateProject {
            path: engine.bundles(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(FPS, 1).unwrap(),
            primary_format: Format::new(WIDTH, HEIGHT).unwrap(),
        },
    );
    let Reply::Opened {
        project, bundle, ..
    } = reply
    else {
        panic!("expected Opened, got {reply:?}");
    };

    let reply = send(
        &mut client,
        Command::CreateShot {
            project,
            name: "Lighthouse".to_owned(),
            scene: None,
            index: None,
        },
    );
    let Reply::ShotCreated { shot, .. } = reply else {
        panic!("expected ShotCreated, got {reply:?}");
    };

    let prompt = add_node(
        &mut client,
        project,
        shot,
        "prompt",
        [("text", ParamValue::Text("A lighthouse at dusk".to_owned()))],
    );
    let video = add_node(
        &mut client,
        project,
        shot,
        "text_to_video",
        [(
            "duration",
            ParamValue::Rational(Rational::new(1, 2).unwrap()),
        )],
    );
    send(
        &mut client,
        Command::Connect {
            project,
            owner: shot.into(),
            from: PortRef::new(prompt, "text"),
            to: PortRef::new(video, "prompt"),
        },
    );
    send(
        &mut client,
        Command::SetOutputNode {
            project,
            owner: shot.into(),
            node: video,
            output: true,
        },
    );

    match client.connection(ConnectionCommand::Subscribe { project }) {
        Ok(ConnectionReply::Subscribed {
            project: subscribed,
            ..
        }) => assert_eq!(subscribed, project),
        other => panic!("expected Subscribed, got {other:?}"),
    }

    let reply = send(
        &mut client,
        Command::Run {
            project,
            owner: shot.into(),
            targets: None,
            acceptance: None,
        },
    );
    let Reply::RunStarted { run } = reply else {
        panic!("expected RunStarted, got {reply:?}");
    };
    let take = loop {
        match client.next_event() {
            Event::RunFinished {
                run: finished,
                outcome: RunOutcome::Succeeded,
                take: Some(take),
                ..
            } if finished == run => break take,
            Event::RunFinished {
                run: finished,
                outcome,
                ..
            } if finished == run => panic!("the Run did not yield a Take: {outcome:?}"),
            _ => {}
        }
    };

    let take_record = match send(
        &mut client,
        Command::ListTakes {
            project,
            owner: shot.into(),
        },
    ) {
        Reply::Takes { takes, selected } => {
            assert_eq!(selected, Some(take));
            takes
                .into_iter()
                .find(|t| t.id == take)
                .expect("the Take the Run yielded")
        }
        other => panic!("expected Takes, got {other:?}"),
    };
    let asset_id = take_record.outputs[0].asset;
    let snapshot = match send(&mut client, Command::Snapshot { project }) {
        Reply::Snapshot { snapshot } => snapshot,
        other => panic!("expected Snapshot, got {other:?}"),
    };
    let asset = snapshot
        .project
        .assets
        .iter()
        .find(|asset| asset.id == asset_id)
        .expect("the Take's Asset");
    let take_file = blob(&bundle, &asset.blob.to_hex());
    let reader = Reader::new(Decoding::Software);
    let mut media = reader
        .open(&take_file, FrameRequest::new(PixelFormat::Nv12))
        .expect("open the Take's media");
    let first = media.next_frame().expect("decode").expect("a first frame");
    let stamp = read_stamp(&first).expect("the test Provider's stamp");
    assert_eq!(stamp.frame, 0);
    let seed = stamp.seed;

    let reply = send(
        &mut client,
        Command::StartPlayback {
            project,
            source: PlaybackSource::Shot {
                shot,
                take: Some(take),
            },
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: true,
        },
    );
    let Reply::PlaybackStarted { stream } = reply else {
        panic!("expected PlaybackStarted, got {reply:?}");
    };

    assert_eq!(
        send(
            &mut client,
            Command::SubscribeFrames {
                stream,
                max_size: None,
                quality: 85,
            },
        ),
        Reply::FramesSubscribed { stream }
    );

    let read_frame = |client: &mut Client| loop {
        match client.read() {
            Message::Binary(bytes) => {
                let encoded = studio_core::decode_frame_message(&bytes)
                    .expect("the binary message is an encoded frame");
                assert_eq!(encoded.stream, stream);
                assert_eq!((encoded.width, encoded.height), (WIDTH, HEIGHT));
                return encoded;
            }
            // Events may still arrive while a Frame encodes.
            Message::Text(_) => continue,
            other => panic!("expected a binary frame, got {other:?}"),
        }
    };

    // Subscribing after the paused playback already showed frame 0 delivers it.
    let initial = read_frame(&mut client);
    assert_eq!(initial.pts, Rational::ZERO);

    let frame2 = Rational::new(2, 24).unwrap();
    assert_eq!(
        send(
            &mut client,
            Command::SeekPlayback {
                project,
                stream,
                time: frame2,
            },
        ),
        Reply::PlaybackSeeked { stream }
    );

    let encoded = read_frame(&mut client);
    assert_eq!(encoded.pts, frame2);

    let dir = tempfile::tempdir().unwrap();
    let jpeg_file = dir.path().join("frame.jpg");
    std::fs::write(&jpeg_file, &encoded.jpeg).expect("write the JPEG");
    let reader = Reader::new(Decoding::Software);
    let mut jpeg = reader
        .open(&jpeg_file, FrameRequest::new(PixelFormat::Rgb8))
        .expect("open the encoded JPEG");
    let frame = jpeg.next_frame().expect("decode").expect("a frame");
    let stamp = read_stamp(&frame).expect("the frame's stamp survives JPEG");
    assert_eq!((stamp.seed, stamp.frame), (seed, 2));

    assert_eq!(
        send(&mut client, Command::UnsubscribeFrames { stream }),
        Reply::FramesUnsubscribed { stream }
    );
}
