//! Frame subscriptions: the publishers encoding a stream's latest frames, and
//! the local subscriptions the engine hands to its callers.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::error::Error;
use crate::frames::{
    FrameCloseHandle, FrameError, FrameOptions, FramePublisher, FrameSubscription,
    FrameSubscriptionHost, frame_channel,
};
use crate::preview::FrameStreamId;

struct ActiveState {
    /// The publishers of each stream that is still being encoded. Closed
    /// publishers are pruned before a new subscription joins a stream.
    publishers: BTreeMap<FrameStreamId, Vec<FramePublisher>>,
    /// Streams whose playback has ended, so late subscribers end immediately.
    ended: BTreeSet<FrameStreamId>,
}

/// The frame subscriptions in progress: the publishers a host is encoding
/// into, and the local subscriptions waiting to be taken.
pub(crate) struct FrameSubscriptions {
    host: Arc<dyn FrameSubscriptionHost>,
    active: Mutex<ActiveState>,
    /// The subscriptions made through the Command API, until their caller
    /// takes them or unsubscribes.
    local: Mutex<BTreeMap<FrameStreamId, Vec<FrameSubscription>>>,
    /// Close handles for the subscriptions already taken by their caller.
    /// Handles do not own the subscription, so dropping the caller's
    /// receiver still closes it, while a later UnsubscribeFrames on the same
    /// stream can close it even while the caller holds it.
    taken: Mutex<BTreeMap<FrameStreamId, Vec<FrameCloseHandle>>>,
}

impl FrameSubscriptions {
    pub(crate) fn new(host: Arc<dyn FrameSubscriptionHost>) -> Arc<Self> {
        Arc::new(FrameSubscriptions {
            host,
            active: Mutex::new(ActiveState {
                publishers: BTreeMap::new(),
                ended: BTreeSet::new(),
            }),
            local: Mutex::new(BTreeMap::new()),
            taken: Mutex::new(BTreeMap::new()),
        })
    }

    /// Starts encoding newly presented frames of `stream` into a new
    /// publisher, and returns its subscription. The quality must be 1 to 100.
    pub(crate) fn subscribe(
        &self,
        stream: FrameStreamId,
        options: FrameOptions,
    ) -> Result<FrameSubscription, Error> {
        if !(1..=100).contains(&options.quality) {
            return Err(Error::InvalidArgument {
                reason: format!(
                    "JPEG quality must be between 1 and 100, got {}",
                    options.quality
                ),
            });
        }
        self.prune_local_taken();
        let mut active = self.active();
        prune_publishers(&mut active);
        if active.ended.contains(&stream) {
            drop(active);
            let (publisher, subscription) = frame_channel();
            publisher.end();
            return Ok(subscription);
        }
        let (publisher, subscription) = frame_channel();
        self.host
            .subscribe(stream, options, publisher.clone())
            .map_err(|error| match error {
                FrameError::Failed { reason } => Error::FrameSubscriptionFailed { reason },
            })?;
        active.publishers.entry(stream).or_default().push(publisher);
        Ok(subscription)
    }

    /// Keeps `subscription` as a local subscription of `stream`, for the
    /// caller that made it through the Command API.
    pub(crate) fn stash_local(&self, stream: FrameStreamId, subscription: FrameSubscription) {
        self.local().entry(stream).or_default().push(subscription);
    }

    /// Takes one local subscription of `stream`, if any is waiting.
    pub(crate) fn take_local(&self, stream: FrameStreamId) -> Option<FrameSubscription> {
        self.prune_active();
        let mut local = self.local();
        prune_subscriptions(&mut local);
        let mut taken = self.taken();
        prune_close_handles(&mut taken);
        let subscriptions = local.get_mut(&stream)?;
        let subscription = subscriptions.pop()?;
        if subscriptions.is_empty() {
            local.remove(&stream);
        }
        taken
            .entry(stream)
            .or_default()
            .push(subscription.close_handle());
        Some(subscription)
    }

    /// Closes every local subscription of `stream`, including ones already
    /// taken by their caller, so the stream's host stops encoding for it.
    pub(crate) fn unsubscribe_local(&self, stream: FrameStreamId) {
        self.prune_active();
        let local;
        let taken;
        {
            let mut local_map = self.local();
            let mut taken_map = self.taken();
            prune_subscriptions(&mut local_map);
            prune_close_handles(&mut taken_map);
            local = local_map.remove(&stream).unwrap_or_default();
            taken = taken_map.remove(&stream).unwrap_or_default();
        }
        for subscription in local {
            subscription.close();
        }
        for handle in taken {
            handle.close();
        }
    }

    /// Ends every active publisher of `stream`, as when its playback stops.
    pub(crate) fn end_stream(&self, stream: FrameStreamId) {
        let publishers = {
            let mut active = self.active();
            prune_publishers(&mut active);
            active.ended.insert(stream);
            active.publishers.remove(&stream).unwrap_or_default()
        };
        {
            let mut local = self.local();
            let mut taken = self.taken();
            prune_subscriptions(&mut local);
            prune_close_handles(&mut taken);
            taken.remove(&stream);
        }
        for publisher in publishers {
            publisher.end();
        }
    }

    /// Drops closed local and taken entries.
    fn prune_local_taken(&self) {
        let mut local = self.local();
        prune_subscriptions(&mut local);
        let mut taken = self.taken();
        prune_close_handles(&mut taken);
    }

    /// Drops publishers that are closed or ended.
    fn prune_active(&self) {
        let mut active = self.active();
        prune_publishers(&mut active);
    }

    fn active(&self) -> MutexGuard<'_, ActiveState> {
        self.active.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn local(&self) -> MutexGuard<'_, BTreeMap<FrameStreamId, Vec<FrameSubscription>>> {
        self.local.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn taken(&self) -> MutexGuard<'_, BTreeMap<FrameStreamId, Vec<FrameCloseHandle>>> {
        self.taken.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn prune_publishers(active: &mut ActiveState) {
    active.publishers.retain(|_, publishers| {
        publishers.retain(|publisher| !publisher.is_closed());
        !publishers.is_empty()
    });
}

fn prune_subscriptions(local: &mut BTreeMap<FrameStreamId, Vec<FrameSubscription>>) {
    local.retain(|_, subscriptions| {
        subscriptions.retain(|subscription| !subscription.is_closed());
        !subscriptions.is_empty()
    });
}

fn prune_close_handles(taken: &mut BTreeMap<FrameStreamId, Vec<FrameCloseHandle>>) {
    taken.retain(|_, handles| {
        handles.retain(|handle| !handle.is_closed());
        !handles.is_empty()
    });
}
