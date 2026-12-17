//! Encoded preview frames (ADR-0011): the binary JPEG frame wire format,
//! the coalescing frame channel and the host that starts encoding a stream's
//! newest Frames.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::model::Format;
use crate::preview::FrameStreamId;
use crate::time::Rational;

/// The version of the binary frame message format.
pub const FRAME_FORMAT_VERSION: u8 = 1;

/// The length of a binary frame message's fixed header, before its JPEG
/// bytes.
pub const FRAME_HEADER_LEN: usize = 29;

/// The JPEG quality used when a frame subscription does not choose one.
pub const DEFAULT_JPEG_QUALITY: u8 = 85;

/// How a frame subscription encodes newly presented preview Frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameOptions {
    /// Given, encoded frames are scaled down to fit within this size,
    /// keeping their aspect ratio and never upscaling.
    pub max_size: Option<Format>,
    /// The JPEG quality, from 1 to 100.
    pub quality: u8,
}

impl Default for FrameOptions {
    fn default() -> Self {
        FrameOptions {
            max_size: None,
            quality: DEFAULT_JPEG_QUALITY,
        }
    }
}

/// One encoded preview Frame, as carried by a binary frame message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    pub stream: FrameStreamId,
    pub pts: Rational,
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// Why a stream could not be subscribed to.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// The subscription could not start, for `reason`.
    #[error("{reason}")]
    Failed { reason: String },
}

/// Why waiting for the next frame failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameRecvError {
    /// No frame arrived before the timeout.
    #[error("timed out waiting for a frame")]
    Timeout,
    /// The stream ended and every pending frame was received.
    #[error("the frame stream ended")]
    Ended,
    /// The subscription was closed.
    #[error("the frame subscription was closed")]
    Closed,
}

/// The publishing half of a frame channel: a subscription's host keeps the
/// newest encoded frame here.
#[derive(Clone)]
pub struct FramePublisher {
    state: Arc<State>,
}

/// The receiving half of a frame channel. Dropping the last subscription
/// closes the channel and wakes waiters on either half.
pub struct FrameSubscription {
    state: Arc<State>,
}

/// A handle that can close a subscription without keeping it alive.
#[derive(Clone)]
pub(crate) struct FrameCloseHandle {
    state: Arc<State>,
}

struct State {
    inner: Mutex<Inner>,
    condvar: Condvar,
}

struct Inner {
    frame: Option<EncodedFrame>,
    ended: bool,
    closed: bool,
    owners: usize,
}

/// A publisher and subscription sharing one newest-frame slot.
pub fn frame_channel() -> (FramePublisher, FrameSubscription) {
    let state = Arc::new(State {
        inner: Mutex::new(Inner {
            frame: None,
            ended: false,
            closed: false,
            owners: 1,
        }),
        condvar: Condvar::new(),
    });
    (
        FramePublisher {
            state: Arc::clone(&state),
        },
        FrameSubscription { state },
    )
}

impl FramePublisher {
    /// Replaces the newest frame with `frame`, unless the subscription is
    /// closed or the stream has ended.
    pub fn publish(&self, frame: EncodedFrame) {
        {
            let mut inner = lock(&self.state);
            if inner.closed || inner.ended {
                return;
            }
            inner.frame = Some(frame);
        }
        self.state.condvar.notify_all();
    }

    /// Marks the stream as ended: the subscription can still receive the
    /// newest pending frame, then every receive reports [`FrameRecvError::Ended`].
    pub fn end(&self) {
        {
            let mut inner = lock(&self.state);
            inner.ended = true;
        }
        self.state.condvar.notify_all();
    }

    /// Whether the subscription was closed or the stream has ended.
    pub fn is_closed(&self) -> bool {
        let inner = lock(&self.state);
        inner.closed || inner.ended
    }
}

impl Clone for FrameSubscription {
    fn clone(&self) -> Self {
        let mut inner = lock(&self.state);
        inner.owners += 1;
        drop(inner);
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

impl Drop for FrameSubscription {
    fn drop(&mut self) {
        let mut inner = lock(&self.state);
        inner.owners -= 1;
        if inner.owners > 0 || inner.closed {
            return;
        }
        inner.closed = true;
        inner.frame = None;
        drop(inner);
        self.state.condvar.notify_all();
    }
}

impl FrameCloseHandle {
    /// Closes the subscription, waking waiters on either half.
    pub(crate) fn close(&self) {
        close_state(&self.state);
    }

    /// Whether the subscription was closed.
    pub(crate) fn is_closed(&self) -> bool {
        lock(&self.state).closed
    }
}

impl FrameSubscription {
    /// Takes the newest pending frame, if any. `None` once closed.
    pub fn try_recv(&self) -> Option<EncodedFrame> {
        let mut inner = lock(&self.state);
        if inner.closed {
            return None;
        }
        inner.frame.take()
    }

    /// Clones the newest pending frame without taking it. `None` once closed.
    pub fn peek(&self) -> Option<EncodedFrame> {
        let inner = lock(&self.state);
        if inner.closed {
            return None;
        }
        inner.frame.clone()
    }

    /// Waits up to `timeout` for the newest pending frame.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<EncodedFrame, FrameRecvError> {
        let start = Instant::now();
        let mut inner = lock(&self.state);
        loop {
            if inner.closed {
                return Err(FrameRecvError::Closed);
            }
            if let Some(frame) = inner.frame.take() {
                return Ok(frame);
            }
            if inner.ended {
                return Err(FrameRecvError::Ended);
            }
            let Some(remaining) = timeout.checked_sub(start.elapsed()) else {
                return Err(FrameRecvError::Timeout);
            };
            if remaining.is_zero() {
                return Err(FrameRecvError::Timeout);
            }
            let (guard, _) = self
                .state
                .condvar
                .wait_timeout(inner, remaining)
                .unwrap_or_else(|error| error.into_inner());
            inner = guard;
        }
    }

    /// Closes the subscription, discarding any pending frame and waking
    /// waiters on either half.
    pub fn close(&self) {
        close_state(&self.state);
    }

    /// Returns a handle that closes this subscription without owning it.
    pub(crate) fn close_handle(&self) -> FrameCloseHandle {
        FrameCloseHandle {
            state: Arc::clone(&self.state),
        }
    }

    /// Whether the stream has ended.
    pub fn is_ended(&self) -> bool {
        lock(&self.state).ended
    }

    /// Whether the subscription was closed.
    pub fn is_closed(&self) -> bool {
        lock(&self.state).closed
    }
}

/// Starts encoding newly presented preview Frames of a stream into a
/// publisher. `studio-app` implements it (ADR-0018).
pub trait FrameSubscriptionHost: Send + Sync {
    /// Starts encoding newly presented Frames of `stream` with `options` into
    /// `publisher`, keeping its newest frame. Encoding stops when the
    /// publisher is closed or the stream ends, and calls
    /// [`FramePublisher::end`] when done.
    fn subscribe(
        &self,
        stream: FrameStreamId,
        options: FrameOptions,
        publisher: FramePublisher,
    ) -> Result<(), FrameError>;
}

fn lock(state: &State) -> MutexGuard<'_, Inner> {
    state
        .inner
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn close_state(state: &State) {
    {
        let mut inner = lock(state);
        if inner.closed {
            return;
        }
        inner.closed = true;
        inner.frame = None;
    }
    state.condvar.notify_all();
}

/// Encodes `frame` as its binary wire message: the fixed header, then the
/// JPEG bytes.
///
/// The header is little-endian:
///
/// - `0`: format version (`FRAME_FORMAT_VERSION`)
/// - `1..9`: stream id (`u64`)
/// - `9..17`: PTS numerator (`i64`)
/// - `17..21`: PTS denominator (`u32`)
/// - `21..25`: width (`u32`)
/// - `25..29`: height (`u32`)
/// - `29..`: JPEG bytes
pub fn encode_frame_message(frame: &EncodedFrame) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(FRAME_HEADER_LEN + frame.jpeg.len());
    bytes.push(FRAME_FORMAT_VERSION);
    bytes.extend_from_slice(&frame.stream.0.to_le_bytes());
    bytes.extend_from_slice(&frame.pts.num().to_le_bytes());
    bytes.extend_from_slice(&frame.pts.den().to_le_bytes());
    bytes.extend_from_slice(&frame.width.to_le_bytes());
    bytes.extend_from_slice(&frame.height.to_le_bytes());
    bytes.extend_from_slice(&frame.jpeg);
    bytes
}

/// Decodes a binary frame message, or `None` if it is truncated, of another
/// format version, has a zero denominator or carries no JPEG bytes.
pub fn decode_frame_message(bytes: &[u8]) -> Option<EncodedFrame> {
    let header = bytes.get(..FRAME_HEADER_LEN)?;
    if header[0] != FRAME_FORMAT_VERSION {
        return None;
    }
    let jpeg = bytes.get(FRAME_HEADER_LEN..)?;
    if jpeg.is_empty() {
        return None;
    }
    let stream = FrameStreamId(u64::from_le_bytes(header[1..9].try_into().ok()?));
    let numerator = i64::from_le_bytes(header[9..17].try_into().ok()?);
    let denominator = u32::from_le_bytes(header[17..21].try_into().ok()?);
    if denominator == 0 {
        return None;
    }
    let pts = Rational::new(numerator, denominator).ok()?;
    let width = u32::from_le_bytes(header[21..25].try_into().ok()?);
    let height = u32::from_le_bytes(header[25..29].try_into().ok()?);
    Some(EncodedFrame {
        stream,
        pts,
        width,
        height,
        jpeg: jpeg.to_vec(),
    })
}
