//! The Jobs of the open project as the window knows them: the engine's list,
//! asked for once, and every change since from its events.

use studio_core::{JobRecord, Spend};

/// Whether the engine's list has arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Listing {
    #[default]
    Asked,
    Listed,
    Refused,
}

#[derive(Debug, Default)]
pub(crate) struct Ledger {
    /// In the order of their ids, which is the order they were recorded in.
    jobs: Vec<JobRecord>,
    spend: Spend,
    listing: Listing,
}

impl Ledger {
    pub(crate) fn listing(&self) -> Listing {
        self.listing
    }

    /// Every Job, oldest first.
    pub(crate) fn jobs(&self) -> &[JobRecord] {
        &self.jobs
    }

    /// What the Jobs cost together, by the engine's own rule.
    pub(crate) fn spend(&self) -> Spend {
        self.spend
    }

    /// The list is on its way again.
    pub(crate) fn asked(&mut self) {
        self.listing = Listing::Asked;
    }

    pub(crate) fn refused(&mut self) {
        self.listing = Listing::Refused;
    }

    /// Takes in the engine's list. What an event said of a Job stands: the
    /// list may have been made before it, and if it was made after it,
    /// another event is on its way.
    pub(crate) fn listed(&mut self, jobs: Vec<JobRecord>) {
        let told = std::mem::replace(&mut self.jobs, jobs);
        self.jobs.sort_by_key(|job| job.id);
        for job in told {
            self.put(job);
        }
        self.spend = Spend::of(&self.jobs);
        self.listing = Listing::Listed;
    }

    /// Takes in what an event says of a Job.
    pub(crate) fn updated(&mut self, job: &JobRecord) {
        self.put(job.clone());
        self.spend = Spend::of(&self.jobs);
    }

    fn put(&mut self, job: JobRecord) {
        match self.jobs.binary_search_by_key(&job.id, |job| job.id) {
            Ok(at) => self.jobs[at] = job,
            Err(at) => self.jobs.insert(at, job),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::job;
    use super::*;
    use studio_core::{Estimate, JobState, Usd};

    fn ids(ledger: &Ledger) -> Vec<u64> {
        ledger.jobs().iter().map(|job| job.id.0).collect()
    }

    #[test]
    fn an_event_that_overtook_the_list_stands() {
        let mut ledger = Ledger::default();
        ledger.updated(&job(2, JobState::Succeeded));
        ledger.updated(&job(3, JobState::Submitted));
        assert_eq!(ledger.listing(), Listing::Asked, "the rest is to come");

        ledger.listed(vec![job(1, JobState::Failed), job(2, JobState::Submitted)]);

        assert_eq!(ids(&ledger), [1, 2, 3]);
        assert_eq!(ledger.jobs()[1].state, JobState::Succeeded);
        assert_eq!(ledger.listing(), Listing::Listed);
    }

    #[test]
    fn the_spend_follows_every_change() {
        let mut ledger = Ledger::default();
        ledger.listed(vec![job(1, JobState::Unknown)]);
        let one = Estimate::exactly(Usd::from_cents(10));
        assert_eq!(ledger.spend().estimated, one);

        let mut second = job(2, JobState::Submitted);
        ledger.updated(&second);
        assert_eq!(ledger.spend().estimated, one + one);

        second.state = JobState::Succeeded;
        second.actual_cost_usd = Some(Usd::from_cents(7));
        ledger.updated(&second);
        assert_eq!(ledger.spend().estimated, one);
        assert_eq!(ledger.spend().actual_usd, Usd::from_cents(7));
    }
}
