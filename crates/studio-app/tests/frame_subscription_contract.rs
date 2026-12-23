//! Ticket #83: frame subscriptions through the composed engine. A subscriber
//! asks for a preview stream at a size and JPEG quality; the host encodes the
//! newest presented Frame, coalescing slow readers, and closes or ends the
//! subscription when it is unsubscribed or its playback stops.

mod common;

use std::time::{Duration, Instant};

use common::TestRoot;
use common::shot::{Shot, yielded};
use studio_core::api::{Command, Reply};
use studio_core::{
    ColorMeta, ColorRange, DEFAULT_JPEG_QUALITY, EditRate, EncodedFrame, Error, Format, Frame,
    FrameOptions, FrameRecvError, FrameRequest, FrameStreamId, FrameSubscription, MediaReader,
    MediaSpec, PixelFormat, PlaybackSource, PreviewSink, ProjectId, Rational, YuvMatrix,
};
use studio_media::{Decoding, Reader};
use studio_render::TextureRegistry;

/// How long a test waits for a frame or a notification before failing.
const TIMEOUT: Duration = Duration::from_secs(30);

/// How long a receive waits before re-presenting or re-seeking when the
/// subscription's watch may not have been installed yet.
const RETRY: Duration = Duration::from_millis(500);

/// The preview Frame size for the synthetic size and quality tests.
const WIDTH: u32 = 160;
const HEIGHT: u32 = 120;

/// The small project size for the playback test.
const SMALL_WIDTH: u32 = 128;
const SMALL_HEIGHT: u32 = 96;
const FPS: u32 = 24;

fn r(num: i64, den: u32) -> Rational {
    Rational::new(num, den).unwrap()
}

/// A detailed 4:3 Frame with deterministic noise, gradients and a checker
/// pattern, so a higher JPEG quality has visibly more to encode.
fn detailed_frame(width: u32, height: u32, pts: Rational) -> Frame {
    let mut data = Vec::with_capacity((width as usize) * (height as usize) * 4);
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    for y in 0..height {
        for x in 0..width {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let noise = (state >> 33) as u8;
            let checker = if ((x / 2) + (y / 2)) % 2 == 0 {
                0
            } else {
                0x80
            };
            let red = noise ^ checker;
            let green = noise.wrapping_mul(3).wrapping_add((x * 255 / width) as u8);
            let blue = noise.rotate_left(3) ^ (y * 255 / height) as u8;
            data.extend_from_slice(&[red, green, blue, 255]);
        }
    }
    Frame {
        pts,
        width,
        height,
        format: PixelFormat::Rgba8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data,
    }
}

/// Polls `check` until it yields a value, failing after [`TIMEOUT`].
fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Presents `frame` on `stream` and waits for its encoded frame. Presenting
/// again after a timeout covers a subscription thread whose watch was
/// installed after the first present.
fn receive_presented(
    previews: &TextureRegistry,
    subscription: &FrameSubscription,
    stream: FrameStreamId,
    frame: &Frame,
) -> EncodedFrame {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        previews.present(stream, frame).expect("present the frame");
        match subscription.recv_timeout(RETRY) {
            Ok(encoded) => return encoded,
            Err(FrameRecvError::Timeout) => assert!(
                Instant::now() < deadline,
                "timed out waiting for stream {stream:?} to encode a frame"
            ),
            Err(error) => panic!("frame subscription failed: {error}"),
        }
    }
}

/// Seeks paused playback on `stream` until the subscription receives the
/// encoded frame at `time`.
fn receive_seeked(
    root: &TestRoot,
    subscription: &FrameSubscription,
    project: ProjectId,
    stream: FrameStreamId,
    time: Rational,
) -> EncodedFrame {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let reply = root
            .send(Command::SeekPlayback {
                project,
                stream,
                time,
            })
            .expect("seek playback");
        assert_eq!(reply, Reply::PlaybackSeeked { stream });
        match subscription.recv_timeout(RETRY) {
            Ok(encoded) => return encoded,
            Err(FrameRecvError::Timeout) => assert!(
                Instant::now() < deadline,
                "timed out waiting for a frame at {time} after seeking"
            ),
            Err(error) => panic!("frame subscription ended while seeking: {error}"),
        }
    }
}

/// Writes `jpeg` to a temporary file, probes it as an image of `width` by
/// `height`, and decodes it to check its dimensions.
fn probe_jpeg(jpeg: &[u8], width: u32, height: u32) {
    let dir = tempfile::tempdir().expect("temporary JPEG directory");
    let path = dir.path().join("frame.jpg");
    std::fs::write(&path, jpeg).expect("write JPEG");
    let reader = Reader::new(Decoding::Software);
    match reader.probe(&path).expect("probe JPEG") {
        MediaSpec::Image(image) => {
            assert_eq!((image.width, image.height), (width, height));
            assert_eq!(image.codec, "jpeg");
        }
        other => panic!("expected an Image, got {other:?}"),
    }
    let mut stream = reader
        .open(&path, FrameRequest::new(PixelFormat::Rgba8))
        .expect("open JPEG");
    let decoded = stream
        .next_frame()
        .expect("decode JPEG")
        .expect("one decoded frame");
    assert_eq!((decoded.width, decoded.height), (width, height));
}

fn create_small_project(root: &TestRoot) -> ProjectId {
    match root
        .send(Command::CreateProject {
            path: root.bundles().to_owned(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(FPS, 1).unwrap(),
            primary_format: Format::new(SMALL_WIDTH, SMALL_HEIGHT).unwrap(),
        })
        .expect("create project")
    {
        Reply::Opened { project, .. } => project,
        other => panic!("expected Opened, got {other:?}"),
    }
}

#[test]
fn frames_are_scaled_and_encoded_at_the_requested_size_and_quality() {
    let root = TestRoot::new();
    let frame = detailed_frame(WIDTH, HEIGHT, Rational::ZERO);
    let fit = Some(Format::new(80, 60).unwrap());

    let receive = |quality: u8, max_size: Option<Format>| -> EncodedFrame {
        let stream = root.previews.open_stream();
        let subscription = root
            .engine
            .subscribe_frames(stream, FrameOptions { max_size, quality })
            .expect("subscribe to frames");
        let encoded = receive_presented(&root.previews, &subscription, stream, &frame);
        assert_eq!(encoded.stream, stream);
        assert_eq!(encoded.pts, frame.pts);
        subscription.close();
        encoded
    };

    let low = receive(30, fit);
    assert_eq!((low.width, low.height), (80, 60));
    probe_jpeg(&low.jpeg, 80, 60);

    let high = receive(90, fit);
    assert_eq!((high.width, high.height), (80, 60));
    probe_jpeg(&high.jpeg, 80, 60);
    assert!(
        high.jpeg.len() > low.jpeg.len(),
        "quality 90 encoded {} bytes, quality 30 encoded {}",
        high.jpeg.len(),
        low.jpeg.len()
    );

    let full = receive(DEFAULT_JPEG_QUALITY, None);
    assert_eq!((full.width, full.height), (WIDTH, HEIGHT));
    probe_jpeg(&full.jpeg, WIDTH, HEIGHT);
}

#[test]
fn a_slow_subscriber_receives_only_the_newest_frame() {
    let root = TestRoot::new();
    let stream = root.previews.open_stream();
    let subscription = root
        .engine
        .subscribe_frames(
            stream,
            FrameOptions {
                max_size: None,
                quality: DEFAULT_JPEG_QUALITY,
            },
        )
        .expect("subscribe to frames");

    // Make sure the host's watch is registered before the frames under test;
    // a present that races the subscription thread would otherwise be missed.
    let warmup = detailed_frame(WIDTH, HEIGHT, r(99, 24));
    let _ = receive_presented(&root.previews, &subscription, stream, &warmup);
    while subscription.try_recv().is_some() {}

    let zero = detailed_frame(WIDTH, HEIGHT, r(0, 24));
    let one = detailed_frame(WIDTH, HEIGHT, r(1, 24));
    let two = detailed_frame(WIDTH, HEIGHT, r(2, 24));
    root.previews
        .present(stream, &zero)
        .expect("present frame 0");
    root.previews
        .present(stream, &one)
        .expect("present frame 1");
    root.previews
        .present(stream, &two)
        .expect("present frame 2");

    let newest = wait_for("the newest frame to be published", || {
        subscription.peek().filter(|frame| frame.pts == two.pts)
    });
    assert_eq!((newest.width, newest.height), (WIDTH, HEIGHT));

    let received = subscription
        .recv_timeout(Duration::from_secs(1))
        .expect("the newest encoded frame");
    assert_eq!(received.pts, two.pts, "the newest frame wins");
    assert_eq!(received.jpeg, newest.jpeg);
    assert!(subscription.try_recv().is_none(), "no stale frame remains");
    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(50)),
        Err(FrameRecvError::Timeout),
        "the channel is empty after the newest frame"
    );
    subscription.close();
}

#[test]
fn unsubscribe_closes_the_subscription_and_stops_encoding() {
    let root = TestRoot::new();
    let stream = root.previews.open_stream();

    let reply = root
        .send(Command::SubscribeFrames {
            stream,
            max_size: None,
            quality: DEFAULT_JPEG_QUALITY,
        })
        .expect("subscribe via the command API");
    assert_eq!(reply, Reply::FramesSubscribed { stream });

    let subscription = root
        .engine
        .take_frame_subscription(stream)
        .expect("the subscription is waiting for its receiver");

    let first = detailed_frame(WIDTH, HEIGHT, r(0, 24));
    let encoded = receive_presented(&root.previews, &subscription, stream, &first);
    assert_eq!(encoded.pts, first.pts);

    let reply = root
        .send(Command::UnsubscribeFrames { stream })
        .expect("unsubscribe via the command API");
    assert_eq!(reply, Reply::FramesUnsubscribed { stream });

    let later = detailed_frame(WIDTH, HEIGHT, r(1, 24));
    root.previews
        .present(stream, &later)
        .expect("present another frame");

    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(500)),
        Err(FrameRecvError::Closed),
        "stream {stream:?} must be closed right after unsubscribing"
    );
    assert!(
        subscription.try_recv().is_none(),
        "no frame remains after unsubscribing"
    );
}

#[test]
fn a_subscription_ends_when_its_playback_stream_stops() {
    let root = TestRoot::new();
    let project = create_small_project(&root);
    let shot = Shot::in_project(&root, project);
    let (_, events) = shot.run_to_end();
    let take = yielded(&events);

    let stream = match root
        .send(Command::StartPlayback {
            project,
            source: PlaybackSource::Shot {
                shot: shot.shot,
                take: Some(take),
            },
            start: Rational::ZERO,
            range: None,
            looping: false,
            paused: true,
        })
        .expect("start playback")
    {
        Reply::PlaybackStarted { stream } => stream,
        other => panic!("expected PlaybackStarted, got {other:?}"),
    };

    // Let pause's initial frame show so the subscription hears it first.
    wait_for("playback's initial frame", || {
        root.previews
            .read_back(stream)
            .filter(|frame| frame.pts == Rational::ZERO)
    });

    let subscription = root
        .engine
        .subscribe_frames(
            stream,
            FrameOptions {
                max_size: Some(Format::new(64, 48).unwrap()),
                quality: DEFAULT_JPEG_QUALITY,
            },
        )
        .expect("subscribe to playback frames");

    let initial = subscription
        .recv_timeout(TIMEOUT)
        .expect("the already presented frame");
    assert_eq!(initial.stream, stream);
    assert_eq!(initial.pts, Rational::ZERO);
    assert_eq!((initial.width, initial.height), (64, 48));

    let target = r(2, 24);
    let encoded = receive_seeked(&root, &subscription, project, stream, target);
    assert_eq!(encoded.stream, stream);
    assert_eq!(encoded.pts, target);
    assert_eq!((encoded.width, encoded.height), (64, 48));

    let reply = root
        .send(Command::StopPlayback { project, stream })
        .expect("stop playback");
    assert_eq!(reply, Reply::PlaybackStopped { stream });

    // Drain any last frame, then the stream reports Ended.
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match subscription.recv_timeout(Duration::from_millis(200)) {
            Err(FrameRecvError::Ended) => break,
            Ok(_) => assert!(
                Instant::now() < deadline,
                "timed out draining frames before the stream ended"
            ),
            Err(FrameRecvError::Timeout) => {
                panic!("timed out waiting for the frame stream to end")
            }
            Err(FrameRecvError::Closed) => panic!("frame stream closed instead of ending"),
        }
    }
    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(10)),
        Err(FrameRecvError::Ended)
    );
    assert!(subscription.try_recv().is_none());
}

#[test]
fn a_subscription_receives_the_frame_already_presented() {
    let root = TestRoot::new();
    let stream = root.previews.open_stream();
    let frame = detailed_frame(WIDTH, HEIGHT, r(7, 24));
    root.previews
        .present(stream, &frame)
        .expect("present the frame before subscribing");

    let subscription = root
        .engine
        .subscribe_frames(
            stream,
            FrameOptions {
                max_size: None,
                quality: DEFAULT_JPEG_QUALITY,
            },
        )
        .expect("subscribe after present");
    let encoded = subscription
        .recv_timeout(TIMEOUT)
        .expect("receive the existing frame");
    assert_eq!(encoded.stream, stream);
    assert_eq!(encoded.pts, frame.pts);
    assert_eq!((encoded.width, encoded.height), (WIDTH, HEIGHT));
    probe_jpeg(&encoded.jpeg, WIDTH, HEIGHT);
    subscription.close();
}

#[test]
fn invalid_jpeg_qualities_are_refused_with_invalid_argument() {
    let root = TestRoot::new();
    for quality in [0u8, 101u8] {
        let stream = root.previews.open_stream();
        match root.engine.subscribe_frames(
            stream,
            FrameOptions {
                max_size: None,
                quality,
            },
        ) {
            Err(Error::InvalidArgument { .. }) => {}
            Err(other) => panic!("quality {quality} failed with {other}"),
            Ok(subscription) => {
                subscription.close();
                panic!("quality {quality} was accepted by subscribe_frames");
            }
        }
        match root.send(Command::SubscribeFrames {
            stream,
            max_size: None,
            quality,
        }) {
            Err(Error::InvalidArgument { .. }) => {}
            Err(other) => panic!("quality {quality} via command failed with {other}"),
            Ok(other) => panic!("quality {quality} via command replied {other:?}"),
        }
        assert!(
            root.engine.take_frame_subscription(stream).is_none(),
            "an invalid subscription is not stashed"
        );
    }
}

/// A stream left idle while many newer ones open still reaches its
/// subscriber once it shows a Frame again, as a paused playback does.
#[test]
fn a_stream_idle_behind_many_newer_ones_still_reaches_its_subscriber() {
    let root = TestRoot::new();
    let previews = &root.previews;
    let stream = previews.open_stream();
    let shown = |index| detailed_frame(WIDTH, HEIGHT, r(index, FPS));
    previews.present(stream, &shown(0)).unwrap();
    let subscription = root
        .engine
        .subscribe_frames(stream, FrameOptions::default())
        .unwrap();
    assert_eq!(subscription.recv_timeout(TIMEOUT).unwrap().pts, r(0, FPS));

    for _ in 0..TextureRegistry::MAX_STREAMS {
        let newer = previews.open_stream();
        previews.present(newer, &shown(0)).unwrap();
    }
    previews.present(stream, &shown(1)).unwrap();

    assert_eq!(subscription.recv_timeout(TIMEOUT).unwrap().pts, r(1, FPS));
}
