//! Binary preview frame wire format and the frame channel's coalescing rules.

use std::time::Duration;

use studio_core::{
    DEFAULT_JPEG_QUALITY, EncodedFrame, FRAME_FORMAT_VERSION, FRAME_HEADER_LEN, FrameRecvError,
    FrameStreamId, Rational, decode_frame_message, encode_frame_message, frame_channel,
};

fn frame(stream: u64, pts: Rational, width: u32, height: u32, jpeg: &[u8]) -> EncodedFrame {
    EncodedFrame {
        stream: FrameStreamId(stream),
        pts,
        width,
        height,
        jpeg: jpeg.to_vec(),
    }
}

#[test]
fn the_shared_defaults_are_stable() {
    assert_eq!(FRAME_FORMAT_VERSION, 1);
    assert_eq!(FRAME_HEADER_LEN, 29);
    assert_eq!(DEFAULT_JPEG_QUALITY, 85);
}

#[test]
fn an_encoded_frame_round_trips_with_nonzero_pts_and_arbitrary_jpeg_bytes() {
    // Not valid UTF-8, so the payload cannot be mistaken for text.
    let jpeg = vec![
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x80, 0xfe, 0x01, 0x7f, 0xff, 0xd9,
    ];
    let pts = Rational::new(1001, 30000).unwrap();
    let original = frame(0x0102_0304_0506_0708, pts, 640, 360, &jpeg);

    let bytes = encode_frame_message(&original);

    assert_eq!(bytes.len(), FRAME_HEADER_LEN + jpeg.len());
    assert_eq!(
        decode_frame_message(&bytes),
        Some(original),
        "decode must recover the exact frame"
    );
}

#[test]
fn the_header_fields_sit_at_their_documented_little_endian_offsets() {
    let pts = Rational::new(-7, 3).unwrap();
    let original = frame(
        0x1122_3344_5566_7788,
        pts,
        0x0a0b_0c0d,
        0x0102_0304,
        &[0xaa],
    );

    let bytes = encode_frame_message(&original);

    assert_eq!(bytes[0], 1, "version");
    assert_eq!(&bytes[1..9], &0x1122_3344_5566_7788u64.to_le_bytes());
    assert_eq!(&bytes[9..17], &(-7i64).to_le_bytes());
    assert_eq!(&bytes[17..21], &3u32.to_le_bytes());
    assert_eq!(&bytes[21..25], &0x0a0b_0c0du32.to_le_bytes());
    assert_eq!(&bytes[25..29], &0x0102_0304u32.to_le_bytes());
    assert_eq!(&bytes[29..], &[0xaa]);
}

#[test]
fn invalid_binary_messages_are_rejected() {
    let valid = frame(
        1,
        Rational::new(1, 24).unwrap(),
        32,
        16,
        &[0xff, 0xd8, 0xff, 0xd9],
    );
    let encoded = encode_frame_message(&valid);
    assert!(decode_frame_message(&encoded).is_some());

    // Too short to hold a header.
    assert_eq!(decode_frame_message(&[]), None);
    assert_eq!(decode_frame_message(&encoded[..FRAME_HEADER_LEN - 1]), None);

    // Header present but no JPEG bytes.
    assert_eq!(decode_frame_message(&encoded[..FRAME_HEADER_LEN]), None);

    // Wrong format version.
    let mut wrong_version = encoded.clone();
    wrong_version[0] = FRAME_FORMAT_VERSION + 1;
    assert_eq!(decode_frame_message(&wrong_version), None);

    // Zero PTS denominator.
    let mut zero_denominator = encoded.clone();
    zero_denominator[17..21].fill(0);
    assert_eq!(decode_frame_message(&zero_denominator), None);
}

#[test]
fn publishing_overwrites_the_newest_slot_and_leaves_no_stale_frame() {
    let (publisher, subscription) = frame_channel();
    let frames = [0u8, 1, 2].map(|n| frame(7, Rational::whole(i64::from(n)), 16, 16, &[n]));
    for f in &frames {
        publisher.publish(f.clone());
    }

    assert_eq!(subscription.try_recv(), Some(frames[2].clone()));
    assert_eq!(
        subscription.try_recv(),
        None,
        "earlier frames were replaced"
    );
    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(10)),
        Err(FrameRecvError::Timeout),
        "the channel is now empty"
    );
}

#[test]
fn peek_returns_the_newest_frame_without_consuming_it() {
    let (publisher, subscription) = frame_channel();
    let first = frame(3, Rational::whole(0), 8, 8, &[1]);
    let second = frame(3, Rational::whole(1), 8, 8, &[2]);
    publisher.publish(first);
    publisher.publish(second.clone());

    assert_eq!(subscription.peek(), Some(second.clone()));
    assert_eq!(subscription.peek(), Some(second.clone()));
    assert_eq!(subscription.try_recv(), Some(second));
    assert_eq!(subscription.peek(), None);

    assert_eq!(subscription.try_recv(), None);
}

#[test]
fn recv_timeout_wakes_with_a_published_frame() {
    let (publisher, subscription) = frame_channel();
    let f = frame(9, Rational::new(1, 24).unwrap(), 4, 4, &[9]);
    let expected = f.clone();
    let sender = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        publisher.publish(f);
    });

    assert_eq!(
        subscription.recv_timeout(Duration::from_secs(2)),
        Ok(expected)
    );
    sender.join().unwrap();
}

#[test]
fn closing_the_subscription_returns_closed_and_drops_pending_frames() {
    let (publisher, subscription) = frame_channel();
    publisher.publish(frame(1, Rational::whole(0), 8, 8, &[1]));
    publisher.publish(frame(1, Rational::whole(1), 8, 8, &[2]));

    subscription.close();

    assert!(subscription.is_closed());
    assert!(publisher.is_closed());
    assert_eq!(subscription.try_recv(), None);
    assert_eq!(subscription.peek(), None);
    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(10)),
        Err(FrameRecvError::Closed)
    );

    // Publishing after close is ignored.
    publisher.publish(frame(1, Rational::whole(2), 8, 8, &[3]));
    assert_eq!(subscription.try_recv(), None);
    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(10)),
        Err(FrameRecvError::Closed)
    );
}

#[test]
fn ending_drains_the_pending_frame_then_returns_ended() {
    let (publisher, subscription) = frame_channel();
    publisher.publish(frame(5, Rational::whole(0), 8, 8, &[0]));
    let latest = frame(5, Rational::whole(1), 8, 8, &[1]);
    publisher.publish(latest.clone());

    publisher.end();

    assert!(subscription.is_ended());
    assert!(publisher.is_closed());
    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(10)),
        Ok(latest)
    );
    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(10)),
        Err(FrameRecvError::Ended)
    );
    assert_eq!(subscription.try_recv(), None);
}

#[test]
fn ending_an_empty_channel_returns_ended_immediately() {
    let (publisher, subscription) = frame_channel();

    publisher.end();

    assert!(subscription.is_ended());
    assert_eq!(
        subscription.recv_timeout(Duration::from_millis(10)),
        Err(FrameRecvError::Ended)
    );
}
