//! Cancelling a submitted Job at its Provider (ADR-0004), beside the polls
//! that see it through (`job_watch`). Asking is no end: the Job stays as it is
//! until a poll says how it ended, and one that finishes anyway is kept as any
//! other.

use std::sync::Arc;
use std::time::Duration;

use crate::job_watch::{FIRST_TROUBLE_WAIT, LONGEST_TROUBLE_WAIT, LedgerEntry, blocking};
use crate::jobs::{CancelOutcome, JobFailure, JobHandle};
use crate::ledger::JobChange;
use crate::live_jobs::{LiveJob, LiveJobs};
use crate::providers::{Provider, ProviderError};

/// How long a closing project waits for a submission or a cancel under way:
/// until its answer is in the ledger, nobody can tell how the Job stands.
pub(crate) const CLOSING_PATIENCE: Duration = Duration::from_secs(3);

/// A submitted Job that may be given up, and all it takes to cancel it.
pub(crate) struct Cancelling {
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) handle: JobHandle,
    pub(crate) live: Arc<LiveJob>,
    pub(crate) entry: Option<LedgerEntry>,
}

impl Cancelling {
    /// Waits until the Job is given up, then asks its Provider to cancel it,
    /// again and again for as long as it can't be asked. Says whether the
    /// Provider confirmed that the Job stopped. Once the project closes, a Job
    /// given up is asked about once more at most, and any other left alone.
    pub(crate) async fn run(self, jobs: Arc<LiveJobs>) -> bool {
        tokio::select! {
            biased;
            () = self.live.cancelled() => {}
            () = self.live.left() => return false,
        }
        // First, so that an engine that stops now leaves the next one to ask.
        if let Some(entry) = self.entry.clone() {
            blocking(move || entry.write(JobChange::CancelRequested)).await;
        }
        let mut wait = FIRST_TROUBLE_WAIT;
        loop {
            let error = match self.provider.cancel(&self.handle).await {
                Ok(outcome) => {
                    jobs.cancel_asked(&self.live, None);
                    return outcome == CancelOutcome::Honoured;
                }
                Err(error) => error,
            };
            if matches!(error, ProviderError::UnknownJob { .. }) {
                // Polls hear the same, and end the Job.
                jobs.cancel_asked(&self.live, None);
                return false;
            }
            let trouble = JobFailure {
                kind: error.kind(),
                reason: format!("the Provider could not be asked to cancel it: {error}"),
            };
            jobs.cancel_asked(&self.live, Some(trouble));
            tokio::select! {
                () = self.live.left() => return false,
                () = tokio::time::sleep(wait) => {}
            }
            wait = (wait * 2).min(LONGEST_TROUBLE_WAIT);
        }
    }
}
