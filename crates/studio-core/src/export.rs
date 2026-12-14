//! Export (ADR-0015): rendering the Timeline to a deliverable file outside the
//! project. It is not a Run, yields no Take, and its file is not an Asset.
//!
//! The project's writer plans an Export from the Timeline at its current
//! revision, and the [`SessionHost`] `studio-app` injects renders the plan off
//! the writer, since the work spans engines (ADR-0018). A finished Export is
//! kept in the project's Export history, which changes no revision.

use std::fmt;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::{Event, ExportOutcome};
use crate::blobs::BlobStore;
use crate::bundle::is_bundle;
use crate::error::Error;
use crate::events::EventBus;
use crate::media::VideoCodec;
use crate::model::{Format, Project, ProjectId, Revision};
use crate::time::Rational;
use crate::writer::WriterClient;

/// An Export's id within its project. Like Shot ids, never reused.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct ExportId(pub u64);

impl fmt::Display for ExportId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The video codec an Export is written in, in a WebM container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExportCodec {
    Av1,
    Vp9,
}

impl From<ExportCodec> for VideoCodec {
    fn from(codec: ExportCodec) -> VideoCodec {
        match codec {
            ExportCodec::Av1 => VideoCodec::Av1,
            ExportCodec::Vp9 => VideoCodec::Vp9,
        }
    }
}

/// What a client chose for an Export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExportSettings {
    pub codec: ExportCodec,
    /// Where the file is written, on the engine's machine.
    pub path: PathBuf,
}

/// One entry of the Export history: what was Exported, so it can be repeated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExportRecord {
    pub export: ExportId,
    /// The project's revision whose Timeline was Exported.
    pub revision: Revision,
    pub settings: ExportSettings,
}

/// Everything a [`SessionHost`] needs to render one Export: the Timeline as
/// of one revision, with each Clip's media resolved to a file. It shows the
/// whole Timeline at the Edit Rate and the primary Format's size.
#[derive(Debug, Clone)]
pub struct ExportPlan {
    pub settings: ExportSettings,
    /// The Edit Rate, in frames per second.
    pub frame_rate: Rational,
    /// The primary Format.
    pub format: Format,
    /// How many frames the Export holds: every one that starts before the
    /// last Clip ends.
    pub frames: u64,
    /// Every Clip, those of the bottom Track first.
    pub clips: Vec<PlannedClip>,
}

/// A Clip with its media resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedClip {
    /// The video or image the Clip shows.
    pub file: PathBuf,
    /// When it starts and stops on the Timeline, in seconds.
    pub start: Rational,
    pub end: Rational,
    /// Where in its media it starts, in seconds.
    pub in_point: Rational,
}

impl ExportPlan {
    /// When frame `index` starts, in seconds: `index / frame_rate`. `None`
    /// if that can't be held exactly.
    pub fn frame_time(&self, index: u64) -> Option<Rational> {
        let index = Rational::whole(i64::try_from(index).ok()?);
        self.frame_rate.recip()?.checked_mul(index)
    }

    /// The Clip showing at Timeline time `time`, as its place in
    /// [`ExportPlan::clips`] and the time in its media: of the Clips showing
    /// then, the one on the top-most Track. `None` where no Clip shows.
    pub fn showing(&self, time: Rational) -> Option<(usize, Rational)> {
        let (index, clip) = self
            .clips
            .iter()
            .enumerate()
            .rev()
            .find(|(_, clip)| clip.start <= time && time < clip.end)?;
        let into = time.checked_sub(clip.start)?;
        Some((index, clip.in_point.checked_add(into)?))
    }

    /// Plans an Export of `project`'s whole Timeline. Refused if it has no
    /// Clips, or a Clip's Shot has no Take to show.
    pub(crate) fn new(
        project: &Project,
        blobs: &BlobStore,
        settings: ExportSettings,
    ) -> Result<ExportPlan, Error> {
        let too_long = || Error::InvalidArgument {
            reason: "the Timeline is too long to Export in exact time".to_owned(),
        };
        let mut clips = Vec::new();
        let mut end = Rational::ZERO;
        for clip in project.timeline.clips() {
            let media = project
                .clip_media(clip.id)
                .ok_or(Error::ClipHasNoMedia { clip: clip.id })?;
            let clip_end = clip.end().ok_or_else(too_long)?;
            end = end.max(clip_end);
            clips.push(PlannedClip {
                file: blobs.path(&media.blob),
                start: clip.start,
                end: clip_end,
                in_point: clip.in_point,
            });
        }
        if clips.is_empty() {
            return Err(Error::InvalidArgument {
                reason: "the Timeline has no Clips to Export".to_owned(),
            });
        }
        let rate = project.edit_rate;
        let frame_rate = Rational::new(i64::from(rate.num()), rate.den())?;
        Ok(ExportPlan {
            settings,
            frame_rate,
            format: project.primary_format,
            frames: frames_before(end, frame_rate).ok_or_else(too_long)?,
            clips,
        })
    }
}

/// Where an Export to `path` writes: the absolute path, so that the history
/// names the file and nothing reads the name as anything but a path. Refused
/// if it names no file, or lies in a project bundle, `bundle` or another: a
/// deliverable lives outside the project, and must never overwrite one. A
/// path whose folder doesn't exist is left for the Export to fail on.
pub(crate) fn destination(path: &Path, bundle: &Path) -> Result<PathBuf, Error> {
    let refuse = |why: &str| {
        Err(Error::InvalidArgument {
            reason: format!("cannot Export to {}: {why}", path.display()),
        })
    };
    if path.file_name().is_none() || path.is_dir() {
        return refuse("it doesn't name a file");
    }
    let Ok(absolute) = std::path::absolute(path) else {
        return refuse("it can't be made absolute");
    };
    if absolute.to_str().is_none() {
        return refuse("its path isn't valid UTF-8");
    }
    let bundle = std::fs::canonicalize(bundle).map_err(Error::storage)?;
    // The folder it goes in, and the file it would replace, links followed.
    let targets = [absolute.parent(), Some(absolute.as_path())];
    let inside = targets.into_iter().flatten().any(|target| {
        std::fs::canonicalize(target)
            .is_ok_and(|real| real.starts_with(&bundle) || real.ancestors().any(is_bundle))
    });
    if inside {
        return refuse("it is inside a project");
    }
    Ok(absolute)
}

/// How many frames at `rate` start before `end`: `ceil(end * rate)`.
fn frames_before(end: Rational, rate: Rational) -> Option<u64> {
    let exact = end.checked_mul(rate)?;
    let den = i64::from(exact.den());
    let frames = exact.num().checked_add(den - 1)?.div_euclid(den);
    u64::try_from(frames).ok()
}

/// Why an Export could not be rendered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct ExportError {
    pub reason: String,
}

/// The work of a session that spans engines (ADR-0018), which `studio-app`
/// implements and injects through [`Services`](crate::Services). Playback
/// joins with its milestone.
pub trait SessionHost: Send + Sync {
    /// Renders `plan` into its file, calling `progress` with the number of
    /// frames done as they are. Blocks until the file is complete; on an
    /// error it leaves whatever was at the path as it was.
    fn export(&self, plan: &ExportPlan, progress: &mut dyn FnMut(u64)) -> Result<(), ExportError>;
}

/// One planned Export, to be rendered off the writer.
pub(crate) struct Export {
    pub(crate) project: ProjectId,
    pub(crate) record: ExportRecord,
    pub(crate) plan: ExportPlan,
}

impl Export {
    /// Renders on its own thread, publishing its progress and then how it
    /// finished. A success is recorded in the history first.
    pub(crate) fn start(
        self,
        host: Arc<dyn SessionHost>,
        writer: WriterClient,
        events: EventBus,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name(format!("studio-export-{}", self.record.export))
            .spawn(move || self.run(&*host, &writer, &events))?;
        Ok(())
    }

    fn run(self, host: &dyn SessionHost, writer: &WriterClient, events: &EventBus) {
        let Export {
            project,
            record,
            plan,
        } = self;
        let export = record.export;
        let mut percent = 0;
        let mut progress = |done: u64| {
            let now = u128::from(done) * 100 / u128::from(plan.frames.max(1));
            if now > percent {
                percent = now;
                events.publish(&Event::ExportProgress {
                    project,
                    export,
                    progress: (done as f64 / plan.frames as f64).min(1.0) as f32,
                });
            }
        };
        let rendered =
            std::panic::catch_unwind(AssertUnwindSafe(|| host.export(&plan, &mut progress)))
                .unwrap_or_else(|_| {
                    Err(ExportError {
                        reason: "the Export stopped unexpectedly".to_owned(),
                    })
                });
        let outcome = match rendered {
            Ok(()) => match writer.record_export(record) {
                Ok(()) => ExportOutcome::Succeeded,
                Err(error) => ExportOutcome::Failed {
                    reason: unrecorded(&plan.settings.path, &error),
                },
            },
            Err(error) => ExportOutcome::Failed {
                reason: error.reason,
            },
        };
        events.publish(&Event::ExportFinished {
            project,
            export,
            outcome,
        });
    }
}

fn unrecorded(path: &Path, error: &Error) -> String {
    format!(
        "{} was written, but its history entry could not be recorded: {error}",
        path.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(num: i64, den: u32) -> Rational {
        Rational::new(num, den).unwrap()
    }

    fn clip(start: Rational, end: Rational, in_point: Rational) -> PlannedClip {
        PlannedClip {
            file: PathBuf::new(),
            start,
            end,
            in_point,
        }
    }

    fn plan(clips: Vec<PlannedClip>) -> ExportPlan {
        ExportPlan {
            settings: ExportSettings {
                codec: ExportCodec::Vp9,
                path: PathBuf::from("out.webm"),
            },
            frame_rate: r(30000, 1001),
            format: Format::new(64, 64).unwrap(),
            frames: 0,
            clips,
        }
    }

    #[test]
    fn the_top_most_clip_shows_from_its_start_up_to_its_end() {
        let plan = plan(vec![
            clip(r(0, 1), r(3, 1), r(10, 1)),
            clip(r(1, 1), r(2, 1), r(5, 1)),
        ]);

        assert_eq!(plan.showing(r(0, 1)), Some((0, r(10, 1))));
        assert_eq!(plan.showing(r(1, 1)), Some((1, r(5, 1))));
        assert_eq!(plan.showing(r(3, 2)), Some((1, r(11, 2))));
        assert_eq!(plan.showing(r(2, 1)), Some((0, r(12, 1))));
        assert_eq!(plan.showing(r(3, 1)), None);
    }

    #[test]
    fn frame_times_are_exact_and_count_every_frame_that_starts_before_the_end() {
        let plan = plan(Vec::new());

        assert_eq!(plan.frame_time(3), Some(r(1001, 10000)));
        assert_eq!(frames_before(r(1001, 1000), plan.frame_rate), Some(30));
        assert_eq!(frames_before(r(1, 1), plan.frame_rate), Some(30));
        assert_eq!(frames_before(r(0, 1), plan.frame_rate), Some(0));
    }
}
