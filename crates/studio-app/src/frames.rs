//! Frame subscriptions over previews: each subscription watches a preview
//! stream in [`TextureRegistry`], encodes the newest Frame it shows as JPEG
//! and publishes it, coalescing Frames that arrive while one encodes.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use studio_core::{
    EncodedFrame, FrameError, FrameOptions, FramePublisher, FrameStreamId, FrameSubscriptionHost,
};
use studio_media::encode_jpeg;
use studio_render::TextureRegistry;

/// How often a waiting subscription wakes to notice the publisher closing.
const POLL: Duration = Duration::from_millis(50);

/// Encodes newly presented Frames of preview streams into JPEG for frame
/// subscribers.
pub(crate) struct FrameHost {
    previews: Arc<TextureRegistry>,
}

impl FrameHost {
    pub(crate) fn new(previews: Arc<TextureRegistry>) -> FrameHost {
        FrameHost { previews }
    }
}

impl FrameSubscriptionHost for FrameHost {
    fn subscribe(
        &self,
        stream: FrameStreamId,
        options: FrameOptions,
        publisher: FramePublisher,
    ) -> Result<(), FrameError> {
        let notifier = Arc::new(Notifier::default());
        let watch = {
            let notifier = notifier.clone();
            self.previews.watch(stream, move || notifier.notify())
        };
        // A Frame may already be showing when the watch is installed, as with
        // a Preview stream whose only Frame was pushed before subscribing.
        // Notify once so the encoding thread seeds from the current Frame.
        if self.previews.read_back(stream).is_some() {
            notifier.notify();
        }
        let previews = self.previews.clone();
        if let Err(error) = thread::Builder::new()
            .name(format!("frame-stream-{}", stream.0))
            .spawn(move || {
                encode_stream(&previews, stream, options, publisher, notifier, watch);
            })
        {
            self.previews.unwatch(watch);
            return Err(FrameError::Failed {
                reason: format!("cannot start the frame stream thread: {error}"),
            });
        }
        Ok(())
    }
}

/// What tells an encoding thread that its stream showed another Frame.
#[derive(Default)]
struct Notifier {
    generation: Mutex<u64>,
    changed: Condvar,
}

impl Notifier {
    /// Bumps the generation and wakes the encoding thread. Called from the
    /// thread that pushed the Frame, so it only touches this condvar.
    fn notify(&self) {
        let mut generation = lock(&self.generation);
        *generation = generation.wrapping_add(1);
        self.changed.notify_all();
    }

    fn generation(&self) -> u64 {
        *lock(&self.generation)
    }

    /// Waits until the generation moves past `seen`, or `timeout` passes.
    fn wait(&self, seen: u64, timeout: Duration) {
        let generation = lock(&self.generation);
        let _ = self
            .changed
            .wait_timeout_while(generation, timeout, |current| *current == seen);
    }
}

/// Watches `stream` until `publisher` closes or the stream ends, publishing
/// the newest Frame it can encode without falling behind.
fn encode_stream(
    previews: &TextureRegistry,
    stream: FrameStreamId,
    options: FrameOptions,
    publisher: FramePublisher,
    notifier: Arc<Notifier>,
    watch: u64,
) {
    let mut seen = 0;
    loop {
        if publisher.is_closed() {
            break;
        }
        let before = notifier.generation();
        if before == seen {
            notifier.wait(seen, POLL);
            continue;
        }
        let Some(frame) = previews.read_back(stream) else {
            // Nothing to read, as when the registry has let the stream go:
            // wait for its next Frame.
            seen = before;
            continue;
        };
        // Only encode a snapshot whose generation did not move while it was
        // read; otherwise the same snapshot could be encoded twice or a newer
        // Frame skipped.
        if notifier.generation() != before {
            continue;
        }
        seen = before;
        if publisher.is_closed() {
            break;
        }
        let max_size = options
            .max_size
            .map(|format| (format.width(), format.height()));
        let Ok(image) = encode_jpeg(&frame, max_size, options.quality) else {
            break;
        };
        if !publisher.is_closed() {
            publisher.publish(EncodedFrame {
                stream,
                pts: frame.pts,
                width: image.width,
                height: image.height,
                jpeg: image.data,
            });
        }
    }
    previews.unwatch(watch);
    publisher.end();
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
