//! What the Jobs panel says of a Job, in plain words.

use std::time::Duration;

use egui::{Color32, Visuals};
use studio_core::{
    AnalysisSubject, CharacterId, Estimate, Fallback, JobFailure, JobRecord, JobState, Project,
    Spend, Timestamp, Usd,
};

use super::ledger::Line;
use crate::compiled::{dollars, estimated};
use crate::legible;
use crate::outside::excerpt;
use crate::words::{full_name, kind, media_name};

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

/// How long ago `then` was at `now`, and how long that stays true.
pub(super) fn ago(then: Timestamp, now: Timestamp) -> (String, Duration) {
    // A clock that was set back makes it no earlier than now.
    let past = now.0.saturating_sub(then.0);
    let (unit, text) = match past {
        ..MINUTE => (MINUTE, "just now".to_owned()),
        MINUTE..HOUR => (MINUTE, format!("{} min ago", past / MINUTE)),
        HOUR..DAY => (HOUR, format!("{} h ago", past / HOUR)),
        _ if past / DAY == 1 => (DAY, "1 day ago".to_owned()),
        _ => (DAY, format!("{} days ago", past / DAY)),
    };
    (text, Duration::from_millis(unit - past % unit))
}

/// Where a Job stands, in a word or two. `asked` if its cancel is on its way
/// to the engine.
pub(super) fn state(job: &JobRecord, asked: bool) -> &'static str {
    match job.state {
        state if state.is_going() && (asked || job.cancel_requested_at.is_some()) => "Cancelling",
        JobState::Submitting => "Submitting",
        JobState::Submitted if job.error.is_some() => "Waiting",
        JobState::Submitted => "In progress",
        JobState::Succeeded => "Succeeded",
        JobState::Failed => "Failed",
        JobState::Cancelled => "Cancelled",
        JobState::Expired => "Expired",
        JobState::Unknown if job.dismissed => "Unknown, dismissed",
        JobState::Unknown => "Unknown",
    }
}

/// The colour of that word, which says no more than the word does.
pub(super) fn colour(job: &JobRecord, visuals: &Visuals) -> Color32 {
    match job.state {
        JobState::Failed | JobState::Expired => legible::error(visuals),
        JobState::Unknown if !job.dismissed => legible::warning(visuals),
        JobState::Submitted if job.error.is_some() => legible::warning(visuals),
        _ => visuals.strong_text_color(),
    }
}

/// What a Job cost, or may have.
pub(super) fn cost(job: &JobRecord) -> String {
    if let Some(actual) = job.actual_cost_usd {
        return format!("{} reported", dollars(actual));
    }
    let counted = Spend::of(std::slice::from_ref(job)).estimated;
    if is_free(job) {
        "Free".to_owned()
    } else if counted == Estimate::default() {
        "Not billed".to_owned()
    } else {
        format!("{} estimated", estimated(counted))
    }
}

/// Whether nobody expected `job` to cost anything, as one on this machine.
fn is_free(job: &JobRecord) -> bool {
    job.est_cost == Estimate::default()
}

/// What an analysis looks at.
fn subject(subject: &AnalysisSubject, project: &Project) -> String {
    let name = |character: &CharacterId| {
        let mut characters = project.characters.iter();
        let found = characters.find(|other| other.id == *character);
        found.map_or("a Character that was deleted".to_owned(), |character| {
            format!("“{}”", character.name)
        })
    };
    match subject {
        AnalysisSubject::References { character } => {
            format!("The references of {}", name(character))
        }
        AnalysisSubject::Drift { source, characters } => {
            let characters: Vec<String> = characters.iter().map(name).collect();
            let characters = characters.join(" and ");
            format!("{characters} in {}", media_name(project, (*source).into()))
        }
    }
}

/// What a line is of, as its buttons and a screen reader call it.
pub(super) fn name(line: &Line) -> String {
    match &line.job.analysis {
        Some(analysis) => format!("analysis {}", analysis.id),
        None => format!("Job {}", line.id.0),
    }
}

/// The Shot or Cue a Job is for, or what its analysis looks at or it clones.
pub(super) fn owner(job: &JobRecord, project: &Project) -> String {
    let Some(owner) = job.owner else {
        return match (&job.analysis, &job.cloning) {
            (Some(analysis), _) => subject(&analysis.subject, project),
            (None, Some(cloning)) => {
                let voice = project.voices.iter().find(|v| v.id == cloning.voice);
                let name = voice.map_or(&cloning.name, |voice| &voice.name);
                format!("A clone of the Voice {name}")
            }
            (None, None) => "Not for a Shot or a Cue".to_owned(),
        };
    };
    full_name(project, owner).unwrap_or_else(|| format!("A {} that was deleted", kind(owner)))
}

/// What to know about where a Job stands, if anything.
pub(super) fn about(job: &JobRecord, asked: bool) -> Option<String> {
    let kind = job.error.as_ref().map(cause);
    let text = match job.state {
        state if state.is_going() && (asked || job.cancel_requested_at.is_some()) => {
            let waits = kind.map_or_else(String::new, |kind| {
                format!(" It can't be asked for now: {kind}.")
            });
            let billed = if is_free(job) {
                ""
            } else {
                ", and it may be billed"
            };
            format!(
                "Cancel asked for. Until its Provider has answered, it may still \
                 finish{billed}.{waits}"
            )
        }
        JobState::Submitted => {
            format!("It waits, and carries on once it can: {}.", kind?)
        }
        JobState::Succeeded if job.cancel_requested_at.is_some() => {
            "It finished before the cancel reached its Provider.".to_owned()
        }
        JobState::Failed => format!("It failed: {}.", kind?),
        JobState::Cancelled
            if job.actual_cost_usd.is_none() && job.submitted_at.is_some() && !is_free(job) =>
        {
            "Its Provider may bill what ran until then, so the estimate counts as spent.".to_owned()
        }
        JobState::Expired => "It finished, but its Provider no longer has the output.".to_owned(),
        JobState::Unknown if job.dismissed => {
            "Nobody can tell whether it ran. What it may have cost still counts as spent."
                .to_owned()
        }
        JobState::Unknown => "The answer to its request was lost, so nobody can tell whether it \
                              ran and was billed. What it may have cost counts as spent."
            .to_owned(),
        JobState::Submitting | JobState::Succeeded | JobState::Cancelled => return None,
    };
    Some(text)
}

/// What went wrong, in the engine's words.
fn cause(failure: &JobFailure) -> String {
    failure.kind.map_or_else(
        || "for a reason of its own".to_owned(),
        |kind| kind.to_string(),
    )
}

/// The message that came with where `job` stands, at most `most` characters of
/// it, marked as whose it is.
pub(super) fn message(job: &JobRecord, most: usize) -> Option<String> {
    let failure = job.error.as_ref()?;
    if job.state != JobState::Unknown {
        return said(failure, most);
    }
    // The answer was lost, so this is the app's own account of that.
    let reason = excerpt(&failure.reason, most);
    (!reason.is_empty()).then(|| format!("What went wrong: “{reason}”"))
}

/// What the Provider itself said, marked as the Provider's.
fn said(failure: &JobFailure, most: usize) -> Option<String> {
    let said = excerpt(&failure.reason, most);
    (!said.is_empty()).then(|| format!("The Provider said: “{said}”"))
}

/// Why a Job went to another Endpoint than the one compiled, one line for
/// each that failed before it, with what its Provider said if `most` leaves
/// room for that.
pub(super) fn fell_back(fallback: &Fallback, most: Option<usize>) -> Vec<String> {
    let mut lines = vec![match &fallback.other_model {
        Some(model) => format!(
            "Fell back from {} to another Model, {}.",
            fallback.chosen, model.0
        ),
        None => format!("Fell back from {}.", fallback.chosen),
    }];
    for tried in &fallback.tried {
        let failure = &tried.error;
        let kind = failure
            .kind
            .map_or_else(|| "it failed".to_owned(), |kind| kind.to_string());
        let said = most.and_then(|most| said(failure, most));
        let said = said.map_or_else(String::new, |said| format!(" {said}"));
        lines.push(format!("{}: {kind}.{said}", tried.endpoint));
    }
    if let Some(form) = &fallback.camera {
        lines.push(format!("{} takes {form} only.", fallback.ran_on));
    }
    if let Some(sent) = &fallback.references {
        let sent: Vec<String> = sent.iter().map(ToString::to_string).collect();
        lines.push(format!(
            "{} was sent fewer images of the Characters: {}.",
            fallback.ran_on,
            sent.join(" and ")
        ));
    }
    if let Some(sent) = fallback.voice_references {
        let ran_on = &fallback.ran_on;
        lines.push(format!(
            "{ran_on} was sent only {sent} of the sounds of the Voice."
        ));
    }
    lines
}

/// What the project has spent, and what part of it is an estimate.
pub(super) fn spent(spend: &Spend, budget: Option<Usd>) -> (String, String) {
    let total = estimated(spend.total());
    let of = match budget {
        Some(budget) => format!("Spent {total} of a budget of {}", dollars(budget)),
        None => format!("Spent {total}, with no budget set"),
    };
    let parts = format!(
        "{} reported by Providers, {} estimated",
        dollars(spend.actual_usd),
        estimated(spend.estimated)
    );
    (of, parts)
}

#[cfg(test)]
mod tests {
    use super::super::tests::job;
    use super::*;
    use studio_core::{CameraForm, EndpointId, FailedTry, FailureKind, ModelId};

    fn cents(cents: u64) -> Usd {
        Usd::from_cents(cents)
    }

    #[test]
    fn a_time_reads_as_how_long_ago_and_says_when_that_changes() {
        let then = Timestamp(1_000_000);
        let after = |past: u64| {
            let (text, left) = ago(then, Timestamp(then.0 + past));
            (text, left.as_millis() as u64)
        };
        assert_eq!(after(0), ("just now".to_owned(), MINUTE));
        assert_eq!(after(59_999), ("just now".to_owned(), 1));
        assert_eq!(after(MINUTE), ("1 min ago".to_owned(), MINUTE));
        assert_eq!(after(HOUR - 1), ("59 min ago".to_owned(), 1));
        assert_eq!(after(HOUR + 1), ("1 h ago".to_owned(), HOUR - 1));
        assert_eq!(after(DAY), ("1 day ago".to_owned(), DAY));
        assert_eq!(after(9 * DAY), ("9 days ago".to_owned(), DAY));
        assert_eq!(ago(then, Timestamp(0)).0, "just now", "a clock set back");
    }

    #[test]
    fn an_actual_cost_reads_apart_from_an_estimate() {
        let mut one = job(1, JobState::Submitted);
        assert_eq!(cost(&one), "$0.10 estimated");
        one.est_cost.minimum = true;
        assert_eq!(cost(&one), "at least $0.10 estimated");
        one.actual_cost_usd = Some(cents(8));
        assert_eq!(cost(&one), "$0.08 reported");
        one.actual_cost_usd = Some(Usd::ZERO);
        assert_eq!(cost(&one), "$0.00 reported");

        let mut never_taken = job(2, JobState::Failed);
        never_taken.submitted_at = None;
        assert_eq!(cost(&never_taken), "Not billed");
        never_taken.est_cost = Estimate::default();
        assert_eq!(cost(&never_taken), "Free");
    }

    #[test]
    fn the_total_is_against_the_budget_and_a_minimum_says_so() {
        let mut spend = Spend {
            actual_usd: cents(80),
            estimated: Estimate::exactly(cents(43)),
        };
        assert_eq!(
            spent(&spend, Some(cents(1_000))),
            (
                "Spent $1.23 of a budget of $10.00".to_owned(),
                "$0.80 reported by Providers, $0.43 estimated".to_owned()
            )
        );
        spend.estimated.minimum = true;
        assert_eq!(
            spent(&spend, None),
            (
                "Spent at least $1.23, with no budget set".to_owned(),
                "$0.80 reported by Providers, at least $0.43 estimated".to_owned()
            )
        );
    }

    #[test]
    fn a_cancel_reads_as_asked_for_until_the_provider_answered() {
        let mut one = job(1, JobState::Submitted);
        assert_eq!(state(&one, false), "In progress");
        assert_eq!(about(&one, false), None);
        assert_eq!(state(&one, true), "Cancelling", "on its way");

        one.cancel_requested_at = Some(Timestamp(5));
        assert_eq!(state(&one, false), "Cancelling");
        assert!(about(&one, false).unwrap().contains("may be billed"));

        one.state = JobState::Cancelled;
        assert_eq!(state(&one, false), "Cancelled");
        assert!(about(&one, false).unwrap().contains("counts as spent"));

        let mut free = job(2, JobState::Submitted);
        free.est_cost = Estimate::default();
        assert!(!about(&free, true).unwrap().contains("billed"));
        free.state = JobState::Cancelled;
        assert_eq!(about(&free, false), None);

        one.state = JobState::Succeeded;
        assert_eq!(state(&one, false), "Succeeded");
        assert!(about(&one, false).unwrap().contains("before the cancel"));
    }

    #[test]
    fn a_job_that_waits_for_its_provider_says_why() {
        let mut one = job(1, JobState::Submitted);
        one.error = Some(JobFailure::new(FailureKind::BadKey, "no key is set"));
        assert_eq!(state(&one, false), "Waiting");
        assert_eq!(
            about(&one, false).unwrap(),
            "It waits, and carries on once it can: the Provider Key was not accepted."
        );
    }

    #[test]
    fn a_failure_is_in_the_engines_words_then_the_providers() {
        let mut one = job(1, JobState::Failed);
        let failure = JobFailure::new(FailureKind::Overloaded, "429 <a href=x>slow\ndown</a>");
        one.error = Some(failure.clone());
        assert_eq!(
            about(&one, false).unwrap(),
            "It failed: the Provider is overloaded."
        );
        assert_eq!(
            message(&one, 200).unwrap(),
            "The Provider said: “429 <a href=x>slow down</a>”"
        );
        one.state = JobState::Unknown;
        assert!(message(&one, 200).unwrap().starts_with("What went wrong:"));
        assert_eq!(said(&failure, 3).unwrap(), "The Provider said: “429…”");
        assert_eq!(said(&JobFailure::other(" "), 3), None);
    }

    #[test]
    fn a_fallback_names_each_endpoint_that_failed_and_how() {
        let fallback = Fallback {
            voice_references: None,
            references: None,
            camera: None,
            chosen: EndpointId("test/one".to_owned()),
            ran_on: EndpointId("test/two".to_owned()),
            other_model: Some(ModelId("other".to_owned())),
            tried: vec![FailedTry {
                endpoint: EndpointId("test/one".to_owned()),
                error: JobFailure::new(FailureKind::Unavailable, "503"),
            }],
            changed: Vec::new(),
        };
        assert_eq!(
            fell_back(&fallback, None),
            [
                "Fell back from test/one to another Model, other.",
                "test/one: the Endpoint is unavailable."
            ]
        );
        assert_eq!(
            fell_back(&fallback, Some(200))[1],
            "test/one: the Endpoint is unavailable. The Provider said: “503”"
        );
        let in_words = Fallback {
            camera: Some(CameraForm::Words),
            ..fallback
        };
        assert_eq!(
            fell_back(&in_words, None)[2],
            "test/two takes the camera in words only."
        );
        let of_fewer = Fallback {
            references: Some(vec![2, 1]),
            camera: None,
            ..in_words
        };
        assert_eq!(
            fell_back(&of_fewer, None)[2],
            "test/two was sent fewer images of the Characters: 2 and 1."
        );
        let of_less = Fallback {
            voice_references: Some(1),
            references: None,
            ..of_fewer
        };
        assert_eq!(
            fell_back(&of_less, None)[2],
            "test/two was sent only 1 of the sounds of the Voice."
        );
    }
}
