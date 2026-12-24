//! How many Jobs run at each Provider at once. A Job takes a slot of its
//! Provider before it is submitted, and keeps it until the Job is over.
//! Whoever finds none free waits, in the order they came.
//!
//! A Provider says how many Jobs its smallest account may run at once, and
//! the user can say otherwise. That choice is theirs and not a project's, so
//! it is kept in one small file per user, as their consents are. A Provider
//! that turns a Job away because it has too much to do gets fewer for a while.

use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::providers::{Provider, ProviderId};

/// The most Jobs one Provider can be allowed at once.
pub(crate) const MOST_JOBS: u32 = 64;
/// The longest a Provider's `Retry-After` is believed.
pub(crate) const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// How long a Provider that turned a Job away gets fewer at once.
const LOWERED_FOR: Duration = Duration::from_secs(120);

/// How many of a Provider's Jobs run at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JobLimit {
    /// The most at once. The engine goes below it for a while after the
    /// Provider said that it has too much to do.
    pub max: u32,
    /// Whether the user chose it. Otherwise it is what the Provider allows its
    /// smallest account.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chosen: bool,
}

/// The slots of every Provider of the engine.
pub(crate) struct JobSlots {
    file: PathBuf,
    /// Held while the file is read and written back.
    writing: Mutex<()>,
    lanes: Mutex<BTreeMap<ProviderId, Lane>>,
    /// Told of everything that may let somebody who waits go on.
    changed: Notify,
    lowered_for: Duration,
}

/// What the file holds, as JSON.
#[derive(Default, Serialize, Deserialize)]
struct Chosen {
    /// The most Jobs at once, for each Provider the user chose it for.
    #[serde(default)]
    max_jobs: BTreeMap<ProviderId, u32>,
}

/// One Provider's slots.
#[derive(Default)]
struct Lane {
    /// What its smallest account allows, if that is limited.
    default: Option<u32>,
    chosen: Option<u32>,
    /// The Jobs that have a slot. Those picked up after a restart are among
    /// them, even if that makes more than the limit.
    running: u32,
    /// Those waiting for one, first come first.
    waiting: VecDeque<u64>,
    next_ticket: u64,
    /// Until when it gets no Job at all, because it asked for that.
    paused_until: Option<Instant>,
    /// A lower limit, and until when it holds.
    lowered: Option<(u32, Instant)>,
}

impl Lane {
    /// How many may run now. `None` for any number.
    fn limit(&self, now: Instant) -> Option<u32> {
        let limit = self.chosen.or(self.default);
        match self.lowered.filter(|(_, until)| now < *until) {
            Some((lowered, _)) => Some(limit.map_or(lowered, |limit| limit.min(lowered))),
            None => limit,
        }
    }

    fn has_room(&self, now: Instant) -> bool {
        self.paused_until.is_none_or(|until| until <= now)
            && self.limit(now).is_none_or(|limit| self.running < limit)
    }

    /// When time alone may next make room.
    fn next_change(&self, now: Instant) -> Option<Instant> {
        let lowered = self.lowered.map(|(_, until)| until);
        let times = [self.paused_until, lowered].into_iter().flatten();
        times.filter(|until| *until > now).min()
    }
}

/// A Job's place among those its Provider runs at once, given back when it is
/// dropped.
pub(crate) struct Slot {
    slots: Arc<JobSlots>,
    provider: ProviderId,
    given_back: bool,
}

impl Slot {
    /// Gives the place to the next in line, as dropping this does.
    pub(crate) fn give_back(&mut self) {
        if std::mem::replace(&mut self.given_back, true) {
            return;
        }
        if let Some(lane) = self.slots.lanes().get_mut(&self.provider) {
            lane.running -= 1;
        }
        self.slots.changed.notify_waiters();
    }

    /// The Provider turned this Job away, or a call about it, as it has too
    /// much to do. It gets one Job less at once for a while, and none for as
    /// long as it asked, within reason.
    pub(crate) fn turned_away(&self, asked: Option<Duration>) {
        self.slots.turned_away(&self.provider, asked);
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.give_back();
    }
}

/// A place in the queue, left when it is dropped.
struct Ticket<'a> {
    slots: &'a JobSlots,
    provider: &'a ProviderId,
    number: u64,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if let Some(lane) = self.slots.lanes().get_mut(self.provider) {
            lane.waiting.retain(|number| *number != self.number);
        }
        self.slots.changed.notify_waiters();
    }
}

impl JobSlots {
    /// The slots of `providers`, with the user's choices from `file`, which
    /// need not exist.
    pub(crate) fn new(file: PathBuf, providers: &[Arc<dyn Provider>]) -> JobSlots {
        let defaults = providers.iter().map(|provider| {
            let lane = Lane {
                default: provider.jobs_at_once().map(|max| max.max(1)),
                ..Lane::default()
            };
            (provider.id(), lane)
        });
        let slots = JobSlots {
            file,
            writing: Mutex::new(()),
            lanes: Mutex::new(defaults.collect()),
            changed: Notify::new(),
            lowered_for: LOWERED_FOR,
        };
        for (provider, max) in slots.chosen().max_jobs {
            if (1..=MOST_JOBS).contains(&max) {
                slots.lanes().entry(provider).or_default().chosen = Some(max);
            }
        }
        slots
    }

    /// How many Jobs `provider` runs at once, if that is limited.
    pub(crate) fn limit(&self, provider: &ProviderId) -> Option<JobLimit> {
        let lanes = self.lanes();
        let lane = lanes.get(provider)?;
        let limit = |max, chosen| JobLimit { max, chosen };
        let chosen = lane.chosen.map(|max| limit(max, true));
        chosen.or(lane.default.map(|max| limit(max, false)))
    }

    /// Lets `provider` run `max` Jobs at once from now on, or with `None` as
    /// many as it allows its smallest account. Running ones are left alone.
    pub(crate) fn choose(&self, provider: &ProviderId, max: Option<u32>) -> io::Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        // Read again: another engine may have changed another Provider's.
        let mut chosen = self.chosen();
        match max {
            Some(max) => chosen.max_jobs.insert(provider.clone(), max),
            None => chosen.max_jobs.remove(provider),
        };
        self.write(&chosen)?;
        self.lanes().entry(provider.clone()).or_default().chosen = max;
        self.changed.notify_waiters();
        Ok(())
    }

    /// A slot of `provider`, once one is free. `waits` is called if it isn't
    /// at once. Dropping this gives up the place in the queue.
    pub(crate) async fn take(
        self: &Arc<Self>,
        provider: &ProviderId,
        waits: impl FnOnce(),
    ) -> Slot {
        self.queue(provider, false, waits).await
    }

    /// [`JobSlots::take`] for a Job that had a slot and was turned away, which
    /// goes before all others.
    pub(crate) async fn take_again(
        self: &Arc<Self>,
        provider: &ProviderId,
        waits: impl FnOnce(),
    ) -> Slot {
        self.queue(provider, true, waits).await
    }

    /// A slot for a Job that `provider` already runs, free or not.
    pub(crate) fn hold(self: &Arc<Self>, provider: &ProviderId) -> Slot {
        self.lanes().entry(provider.clone()).or_default().running += 1;
        Slot {
            slots: self.clone(),
            provider: provider.clone(),
            given_back: false,
        }
    }

    async fn queue(
        self: &Arc<Self>,
        provider: &ProviderId,
        first: bool,
        waits: impl FnOnce(),
    ) -> Slot {
        let ticket = {
            let mut lanes = self.lanes();
            let lane = lanes.entry(provider.clone()).or_default();
            let number = lane.next_ticket;
            lane.next_ticket += 1;
            match first {
                true => lane.waiting.push_front(number),
                false => lane.waiting.push_back(number),
            }
            Ticket {
                slots: self,
                provider,
                number,
            }
        };
        let mut waits = Some(waits);
        loop {
            // Listening before looking, so that no change is missed.
            let mut changed = std::pin::pin!(self.changed.notified());
            changed.as_mut().enable();
            let next_change = match self.try_take(&ticket) {
                Ok(slot) => return slot,
                Err(next_change) => next_change,
            };
            if let Some(waits) = waits.take() {
                waits();
            }
            match next_change {
                Some(at) => tokio::select! {
                    () = changed => {}
                    () = tokio::time::sleep_until(at) => {}
                },
                None => changed.await,
            }
        }
    }

    /// A slot for the holder of `ticket`, if it is its turn and there is one,
    /// or else when time alone may make room.
    fn try_take(self: &Arc<Self>, ticket: &Ticket<'_>) -> Result<Slot, Option<Instant>> {
        let now = Instant::now();
        let mut lanes = self.lanes();
        let lane = lanes.entry(ticket.provider.clone()).or_default();
        if lane.waiting.front() != Some(&ticket.number) || !lane.has_room(now) {
            return Err(lane.next_change(now));
        }
        lane.running += 1;
        Ok(Slot {
            slots: self.clone(),
            provider: ticket.provider.clone(),
            given_back: false,
        })
    }

    fn turned_away(&self, provider: &ProviderId, asked: Option<Duration>) {
        let now = Instant::now();
        let pause = asked.unwrap_or_default().min(LONGEST_PAUSE);
        let mut lanes = self.lanes();
        let lane = lanes.entry(provider.clone()).or_default();
        let at_once = lane.limit(now).unwrap_or(u32::MAX).min(lane.running);
        let until = now + pause;
        lane.lowered = Some((at_once.saturating_sub(1).max(1), until + self.lowered_for));
        lane.paused_until = lane.paused_until.max(Some(until));
    }

    fn lanes(&self) -> MutexGuard<'_, BTreeMap<ProviderId, Lane>> {
        // No update can panic half-way.
        self.lanes.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn chosen(&self) -> Chosen {
        let read = std::fs::read(&self.file)
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::from));
        read.unwrap_or_else(|error| {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(
                    file = %self.file.display(),
                    %error,
                    "cannot read how many Jobs the user lets each Provider run; the defaults apply"
                );
            }
            Chosen::default()
        })
    }

    /// Replaces the file whole, so that nobody reads half of it.
    fn write(&self, chosen: &Chosen) -> io::Result<()> {
        let dir = self.file.parent().ok_or(io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec_pretty(chosen)?)?;
        file.as_file().sync_all()?;
        file.persist(&self.file).map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    const SOON: Duration = Duration::from_millis(50);
    const EVENTUALLY: Duration = Duration::from_secs(20);

    fn cloud() -> ProviderId {
        ProviderId("cloud".to_owned())
    }

    /// Slots of one Provider that runs `max` Jobs at once, lowered for
    /// `lowered_for`.
    fn slots(max: Option<u32>, lowered_for: Duration) -> Arc<JobSlots> {
        let file = PathBuf::from("no such folder").join("limits.json");
        let mut slots = JobSlots::new(file, &[]);
        slots.lowered_for = lowered_for;
        slots.lanes().entry(cloud()).or_default().default = max;
        Arc::new(slots)
    }

    async fn is_full(slots: &Arc<JobSlots>) -> bool {
        timeout(SOON, slots.take(&cloud(), || {})).await.is_err()
    }

    async fn take(slots: &Arc<JobSlots>) -> Slot {
        let taken = timeout(EVENTUALLY, slots.take(&cloud(), || {})).await;
        taken.expect("a slot came free")
    }

    #[tokio::test]
    async fn no_more_than_the_limit_have_a_slot_and_the_others_get_one_in_turn() {
        let slots = slots(Some(2), LOWERED_FOR);
        let (one, _two) = (take(&slots).await, take(&slots).await);
        let waiting = Arc::new(AtomicUsize::new(0));
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut queue = Vec::new();
        for n in 0..3 {
            let (slots, told, order) = (slots.clone(), waiting.clone(), order.clone());
            queue.push(tokio::spawn(async move {
                let tell = || {
                    told.fetch_add(1, Ordering::SeqCst);
                };
                let slot = slots.take(&cloud(), tell).await;
                order.lock().unwrap().push(n);
                drop(slot);
            }));
            while waiting.load(Ordering::SeqCst) == n {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        assert!(order.lock().unwrap().is_empty());

        drop(one);

        for place in queue {
            timeout(EVENTUALLY, place).await.unwrap().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), [0, 1, 2]);
    }

    #[tokio::test]
    async fn whoever_stops_waiting_is_not_waited_for() {
        let slots = slots(Some(1), LOWERED_FOR);
        let held = take(&slots).await;
        assert!(is_full(&slots).await, "and that one left the queue");

        drop(held);

        take(&slots).await;
    }

    #[tokio::test]
    async fn a_provider_without_a_limit_or_with_another_one_waits_for_nobody() {
        let slots = slots(None, LOWERED_FOR);
        let mut held = Vec::new();
        for _ in 0..100 {
            held.push(take(&slots).await);
        }
        slots.lanes().get_mut(&cloud()).unwrap().default = Some(1);
        assert!(is_full(&slots).await);

        let other = ProviderId("other".to_owned());

        timeout(EVENTUALLY, slots.take(&other, || {}))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn jobs_that_run_already_count() {
        let slots = slots(Some(1), LOWERED_FOR);
        let resumed = [slots.hold(&cloud()), slots.hold(&cloud())];
        assert!(is_full(&slots).await);
        let [one, two] = resumed;
        drop(one);
        assert!(is_full(&slots).await);

        drop(two);

        take(&slots).await;
    }

    #[tokio::test]
    async fn a_provider_that_turns_a_job_away_gets_fewer_for_a_while() {
        let slots = slots(Some(3), Duration::from_millis(400));
        let (one, _two, turned_away) = (take(&slots).await, take(&slots).await, take(&slots).await);
        turned_away.turned_away(None);
        drop(turned_away);
        let since = Instant::now();
        assert!(is_full(&slots).await, "two run, and that is all it takes");

        let back = take(&slots).await;

        assert!(since.elapsed() >= Duration::from_millis(300));
        drop((one, back));
        // One is always let through, or nothing would ever tell.
        let last = slots.hold(&cloud());
        for _ in 0..5 {
            last.turned_away(None);
        }
        let limit = slots.lanes()[&cloud()].limit(Instant::now());
        assert_eq!(limit, Some(1));
    }

    #[tokio::test]
    async fn a_provider_is_left_alone_for_as_long_as_it_asks_within_reason() {
        let slots = slots(None, Duration::ZERO);
        let since = Instant::now();
        take(&slots)
            .await
            .turned_away(Some(Duration::from_millis(200)));

        take(&slots).await;

        assert!(since.elapsed() >= Duration::from_millis(200));
        slots.hold(&cloud()).turned_away(Some(Duration::MAX));
        let until = slots.lanes()[&cloud()].paused_until.unwrap();
        assert!(until <= Instant::now() + LONGEST_PAUSE);
    }

    #[tokio::test]
    async fn the_users_choice_holds_at_once_and_for_the_next_engine() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not yet there").join("limits.json");
        let engine = || Arc::new(JobSlots::new(file.clone(), &[]));
        let (slots, other) = (engine(), engine());
        assert_eq!(slots.limit(&cloud()), None);
        slots.choose(&cloud(), Some(1)).unwrap();
        let held = take(&slots).await;
        assert!(is_full(&slots).await);

        slots.choose(&cloud(), Some(2)).unwrap();

        take(&slots).await;
        drop(held);
        let elsewhere = ProviderId("elsewhere".to_owned());
        other.choose(&elsewhere, Some(5)).unwrap();
        let limit = |max| Some(JobLimit { max, chosen: true });
        assert_eq!(engine().limit(&cloud()), limit(2));
        assert_eq!(engine().limit(&elsewhere), limit(5));
        slots.choose(&cloud(), None).unwrap();
        assert_eq!(engine().limit(&cloud()), None);
    }

    #[test]
    fn a_damaged_file_or_a_senseless_number_leaves_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("limits.json");
        for text in [
            "{",
            r#"{ "max_jobs": { "cloud": 0 } }"#,
            r#"{ "max_jobs": { "cloud": 1000000 } }"#,
        ] {
            std::fs::write(&file, text).unwrap();
            let slots = JobSlots::new(file.clone(), &[]);
            assert_eq!(slots.limit(&cloud()), None, "{text}");
        }
    }
}
