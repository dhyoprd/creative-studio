//! The Jobs of the open project as the window knows them: the engine's list,
//! asked for once, and every change since from its events.

use std::collections::{BTreeMap, BTreeSet};

use studio_core::api::Event;
use studio_core::{AnalysisId, JobRecord, JobRecordId, JobState, Spend, Timestamp};

/// Whether the engine's list has arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Listing {
    #[default]
    Asked,
    Listed,
    Refused,
}

/// One line of the panel: a Job, or all those of an analysis.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    /// The first of its Jobs, which the line is known by.
    pub(crate) id: JobRecordId,
    pub(crate) created_at: Timestamp,
    /// The Job that says how it stands: the last one, as those of an analysis
    /// follow each other.
    pub(crate) job: JobRecord,
    /// How far the analysis is, while it goes on.
    pub(crate) progress: Option<f32>,
}

#[derive(Debug, Default)]
pub(crate) struct Ledger {
    /// In the order of their ids, which is the order they were recorded in.
    jobs: Vec<JobRecord>,
    /// The first Job of each line, in the same order.
    lines: Vec<JobRecordId>,
    /// The Jobs of each analysis.
    analyses: BTreeMap<AnalysisId, BTreeSet<JobRecordId>>,
    /// How far each analysis that goes on is.
    going: BTreeMap<AnalysisId, f32>,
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

    /// The first Job of each line, oldest first.
    pub(crate) fn lines(&self) -> &[JobRecordId] {
        &self.lines
    }

    /// The line known by `id`, one of [`Ledger::lines`].
    pub(crate) fn line(&self, id: JobRecordId) -> Option<Line> {
        let first = self.job(id)?;
        let analysis = first.analysis.as_ref().map(|analysis| analysis.id);
        let jobs = analysis.and_then(|analysis| self.analyses.get(&analysis));
        let last = jobs.and_then(|jobs| self.job(*jobs.last()?));
        let mut job = last.unwrap_or(first).clone();
        let progress = analysis.and_then(|analysis| self.going.get(&analysis).copied());
        if progress.is_some() && job.state == JobState::Succeeded {
            // The next one is on its way.
            job.state = JobState::Submitted;
        }
        Some(Line {
            id,
            created_at: first.created_at,
            job,
            progress,
        })
    }

    fn job(&self, id: JobRecordId) -> Option<&JobRecord> {
        let at = self.jobs.binary_search_by_key(&id, |job| job.id).ok()?;
        self.jobs.get(at)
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
        let told = std::mem::take(&mut self.jobs);
        self.lines.clear();
        self.analyses.clear();
        for job in jobs.into_iter().chain(told) {
            self.put(job);
        }
        self.spend = Spend::of(&self.jobs);
        self.listing = Listing::Listed;
    }

    /// Takes in what an event says of a Job or an analysis.
    pub(crate) fn event(&mut self, event: &Event) {
        match event {
            Event::JobUpdated { job, .. } => self.updated(job),
            Event::AnalysisStarted { analysis, .. } => {
                self.going.insert(*analysis, 0.0);
            }
            Event::AnalysisProgress {
                analysis, progress, ..
            } => {
                self.going.insert(*analysis, *progress);
            }
            Event::AnalysisFinished { analysis, .. } => {
                self.going.remove(analysis);
            }
            _ => {}
        }
    }

    /// Takes in what an event says of a Job.
    pub(crate) fn updated(&mut self, job: &JobRecord) {
        self.put(job.clone());
        self.spend = Spend::of(&self.jobs);
    }

    fn put(&mut self, job: JobRecord) {
        let id = job.id;
        let at = match self.jobs.binary_search_by_key(&id, |job| job.id) {
            Ok(at) => return self.jobs[at] = job,
            Err(at) => at,
        };
        if let Some(analysis) = &job.analysis {
            let jobs = self.analyses.entry(analysis.id).or_default();
            let first = jobs.first().copied();
            jobs.insert(id);
            match first {
                Some(first) if first < id => return self.jobs.insert(at, job),
                Some(first) => self.lines.retain(|&line| line != first),
                None => {}
            }
        }
        self.jobs.insert(at, job);
        let at = self.lines.partition_point(|&line| line < id);
        self.lines.insert(at, id);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::job;
    use super::*;
    use studio_core::{
        AnalysisOutcome, AnalysisSubject, CharacterId, Estimate, JobAnalysis, ProjectId, Usd,
    };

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

    fn of_analysis(id: u64, state: JobState) -> JobRecord {
        JobRecord {
            owner: None,
            node: None,
            analysis: Some(JobAnalysis {
                id: AnalysisId(1),
                subject: AnalysisSubject::References {
                    character: CharacterId(1),
                },
            }),
            created_at: Timestamp(id),
            ..job(id, state)
        }
    }

    #[test]
    fn the_jobs_of_an_analysis_are_one_line_that_stands_where_its_last_does() {
        let mut ledger = Ledger::default();
        ledger.updated(&of_analysis(4, JobState::Failed));
        assert_eq!(ledger.lines(), [JobRecordId(4)]);

        let first = [
            job(1, JobState::Failed),
            of_analysis(2, JobState::Succeeded),
            job(3, JobState::Submitted),
        ];
        ledger.listed(first.into());

        assert_eq!(ledger.lines(), [1, 2, 3].map(JobRecordId));
        let line = ledger.line(JobRecordId(2)).unwrap();
        assert_eq!(line.created_at, Timestamp(2), "when it started");
        assert_eq!(line.job.id, JobRecordId(4));
        assert_eq!(line.job.state, JobState::Failed);
        assert_eq!(line.progress, None);
        assert_eq!(ledger.jobs().len(), 4, "every Job is known");
    }

    #[test]
    fn an_analysis_between_two_jobs_is_still_in_progress() {
        let project = ProjectId(1);
        let analysis = AnalysisId(1);
        let mut ledger = Ledger::default();
        ledger.listed(vec![of_analysis(1, JobState::Succeeded)]);
        ledger.event(&Event::AnalysisProgress {
            project,
            analysis,
            progress: 0.5,
            phase: None,
        });
        let line = ledger.line(JobRecordId(1)).unwrap();
        assert_eq!(line.job.state, JobState::Submitted);
        assert_eq!(line.progress, Some(0.5));

        ledger.event(&Event::AnalysisFinished {
            project,
            analysis,
            outcome: AnalysisOutcome::Cancelled,
        });
        let line = ledger.line(JobRecordId(1)).unwrap();
        assert_eq!(line.job.state, JobState::Succeeded);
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
