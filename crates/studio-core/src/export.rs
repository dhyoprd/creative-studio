//! Export (ADR-0015): rendering the Timeline to a deliverable file outside the
//! project. It is not a Run, yields no Take, and its file is not an Asset.
//!
//! The project's writer plans an Export from the Timeline at its current
//! revision, and the [`SessionHost`] `studio-app` injects renders the plan off
//! the writer, since the work spans engines (ADR-0018). A finished Export is
//! kept in the project's Export history, which changes no revision.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::{ControlFlow, Range};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::{Event, ExportOutcome};
use crate::blobs::BlobStore;
use crate::bundle::is_bundle;
use crate::error::Error;
use crate::events::EventBus;
use crate::fades::FadesInEffect;
use crate::links::HasSound;
use crate::media::{SoundFormat, VideoCodec};
use crate::model::{Format, Project, ProjectId, Revision};
use crate::playback::{
    ListeningVolume, PlaybackError, PlaybackObserver, PlaybackPlan, PlaybackSession, PlaybackTrack,
    heard_tracks,
};
use crate::time::{Rational, TimeRange};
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
    /// The part of the Timeline to Export; all of it if `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<TimeRange>,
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
/// of one revision, with each Clip's media resolved to a file. It holds a run
/// of the Timeline's frames at the Edit Rate and the primary Format's size;
/// where no Clip shows, a frame is black.
#[derive(Debug, Clone)]
pub struct ExportPlan {
    pub settings: ExportSettings,
    /// The Edit Rate, in frames per second.
    pub frame_rate: Rational,
    /// The primary Format.
    pub format: Format,
    /// The Timeline frame the file starts with.
    pub first_frame: u64,
    /// How many frames the Export holds: every Timeline frame from
    /// `first_frame` that starts inside the range asked for, or, without
    /// one, before the last Clip ends.
    pub frames: u64,
    /// The Clips on the Timeline during those frames, those of the bottom
    /// Track first. One hidden under a higher Track is among them.
    pub clips: Vec<PlannedClip>,
    /// What is heard of the whole Timeline, as playback plans it. `None` if it
    /// has no Clip on an audio Track, and then the file has no sound.
    pub sounds: Option<Vec<PlaybackTrack>>,
}

/// A Clip with its media resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedClip {
    /// The video or image the Clip shows.
    pub file: PathBuf,
    /// When it starts on the Timeline, and when it stops showing: where the
    /// Clip ends, or sooner where its media runs out
    /// ([`Project::media_end`]). In seconds.
    pub start: Rational,
    pub end: Rational,
    /// Where in its media it starts, in seconds.
    pub in_point: Rational,
}

impl ExportPlan {
    /// When frame `index` of the file starts, in seconds from its first:
    /// `index / frame_rate`. `None` if that can't be held exactly.
    pub fn frame_time(&self, index: u64) -> Option<Rational> {
        frame_time(index, self.frame_rate)
    }

    /// The Timeline time that frame `index` of the file shows.
    pub fn timeline_time(&self, index: u64) -> Option<Rational> {
        self.frame_time(self.first_frame.checked_add(index)?)
    }

    /// The samples of the Timeline that are heard with frame `index` of the file,
    /// the last one excluded. They follow on from those of the frame before.
    pub fn samples(&self, index: u64) -> Option<Range<u64>> {
        let first = |index| Some(SoundFormat::PROJECT.first_sample(self.timeline_time(index)?));
        Some(first(index)?..first(index.checked_add(1)?)?)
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

    /// Plans an Export of `project`'s Timeline, or of `settings.range` of it.
    /// Refused if that holds no frame, if the whole of an empty Timeline is
    /// asked for, or if a Clip on the Timeline during it has no Take, or one
    /// that holds only audio on a video Track, or sound that can't be read or
    /// isn't measured yet on an audio Track.
    pub(crate) fn new(
        project: &Project,
        blobs: &BlobStore,
        settings: ExportSettings,
    ) -> Result<ExportPlan, Error> {
        let invalid = |reason: &str| Error::InvalidArgument {
            reason: reason.to_owned(),
        };
        let too_long = || invalid("the Timeline is too long to Export in exact time");
        let rate = project.edit_rate;
        let frame_rate = Rational::new(i64::from(rate.num()), rate.den())?;
        let frames_before = |time| frames_before(time, frame_rate).ok_or_else(too_long);

        let mut placed = Vec::new();
        for track in &project.timeline.tracks {
            for clip in &track.clips {
                placed.push((track, clip, clip.end().ok_or_else(too_long)?));
            }
        }
        // The Timeline frames to Export, the last one excluded.
        let (first_frame, past_last) = match settings.range {
            Some(TimeRange { start, end }) => {
                if start < Rational::ZERO || end <= start {
                    return Err(invalid(
                        "a range must start at 0 or later and end after its start",
                    ));
                }
                (frames_before(start)?, frames_before(end)?)
            }
            None => {
                let end = placed.iter().map(|&(_, _, end)| end).max();
                let end = end.ok_or_else(|| invalid("the Timeline has no Clips to Export"))?;
                (0, frames_before(end)?)
            }
        };
        if past_last <= first_frame {
            return Err(invalid("no frame starts in the range to Export"));
        }

        let mut clips = Vec::new();
        let mut has_sound = false;
        for (track, clip, end) in placed {
            if track.kind.is_audio() {
                has_sound = true;
                continue;
            }
            if frames_before(end)?.min(past_last) <= frames_before(clip.start)?.max(first_frame) {
                continue;
            }
            let media = project
                .picture(&clip.source)?
                .ok_or(Error::ClipHasNoMedia { clip: clip.id })?;
            clips.push(PlannedClip {
                file: blobs.path(&media.blob),
                start: clip.start,
                // Black, or the Track below, once its media runs out.
                end: project.media_end(track.kind, clip).ok_or_else(too_long)?,
                in_point: clip.in_point,
            });
        }
        let mut sounds = None;
        if has_sound {
            let sample_of = |frame| {
                let time = frame_time(frame, frame_rate).ok_or_else(too_long);
                time.map(|time| SoundFormat::PROJECT.first_sample(time))
            };
            ensure_heard(project, sample_of(first_frame)?..sample_of(past_last)?)?;
            sounds = Some(heard_tracks(project, blobs)?);
        }
        Ok(ExportPlan {
            settings,
            frame_rate,
            format: project.primary_format,
            first_frame,
            frames: past_last - first_frame,
            clips,
            sounds,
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

/// When frame `index` at `rate` starts.
fn frame_time(index: u64, rate: Rational) -> Option<Rational> {
    let index = Rational::whole(i64::try_from(index).ok()?);
    rate.recip()?.checked_mul(index)
}

/// Refuses a Clip that is to be heard in `samples` of the Timeline, but whose
/// Shot has no Take, or of which nobody knows yet whether it has sound. One that
/// is known to be silent is just that, as when it is played.
fn ensure_heard(project: &Project, samples: Range<u64>) -> Result<(), Error> {
    let sample = |time| SoundFormat::PROJECT.first_sample(time);
    let tracks = project.timeline.tracks.iter();
    for track in tracks.filter(|track| track.kind.is_audio()) {
        for (index, clip) in track.clips.iter().enumerate() {
            let end = clip.end().unwrap_or(clip.start);
            // A crossfade lets it be heard outside itself.
            let fades = FadesInEffect::of(&track.clips, index, end);
            let from = sample(clip.start).saturating_sub(fades.reach_before);
            let to = sample(end) + fades.reach_after;
            if to <= samples.start || samples.end <= from {
                continue;
            }
            match project.sound(&clip.source) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Err(match project.has_sound(&clip.source) {
                        HasSound::Unmeasured => Error::SoundUnmeasured { clip: clip.id },
                        _ => Error::ClipHasNoMedia { clip: clip.id },
                    });
                }
                Err(error @ Error::SoundUnreadable { .. }) => return Err(error),
                Err(_) => {}
            }
        }
    }
    Ok(())
}

/// How many frames at `rate` start before `end`: `ceil(end * rate)`.
fn frames_before(end: Rational, rate: Rational) -> Option<u64> {
    let exact = end.checked_mul(rate)?;
    let den = i64::from(exact.den());
    let frames = exact.num().checked_add(den - 1)?.div_euclid(den);
    u64::try_from(frames).ok()
}

/// What a [`SessionHost`] has to say of an Export that is complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Exported {
    /// Whether its sound went over full scale somewhere, where it is cut off.
    pub over_full_scale: bool,
}

/// Why an Export wrote no file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExportError {
    /// Its [`ExportControl`] said to stop.
    #[error("the Export was cancelled")]
    Cancelled,
    /// It could not be rendered, for `reason`.
    #[error("{reason}")]
    Failed { reason: String },
}

/// The work of a session that spans engines (ADR-0018), which `studio-app`
/// implements and injects through [`Services`](crate::Services). Playback
/// joins with its milestone.
pub trait SessionHost: Send + Sync {
    /// Renders `plan` into its file, telling `control` as it goes. Blocks
    /// until the file is complete; on an error, a cancel included, it leaves
    /// whatever was at the path as it was.
    fn export(
        &self,
        plan: &ExportPlan,
        control: &mut dyn ExportControl,
    ) -> Result<Exported, ExportError>;

    /// Starts playing `plan` on its own frame stream, telling `observer` as
    /// frames show, whether its sound is heard, and when it stops. A paused
    /// plan starts paused at its start; otherwise it plays at once.
    fn start_playback(
        &self,
        plan: PlaybackPlan,
        observer: Arc<dyn PlaybackObserver>,
    ) -> Result<Arc<dyn PlaybackSession>, PlaybackError>;

    /// Listens to every playback at `volume`, those in progress too.
    fn set_listening_volume(&self, volume: ListeningVolume);
}

/// What a [`SessionHost`] tells the engine as it renders one Export, and how
/// it learns that the Export is cancelled. `Break` means it is: the host
/// stops and returns [`ExportError::Cancelled`].
pub trait ExportControl {
    /// The first `done` frames of the plan are rendered.
    fn rendered(&mut self, done: u64) -> ControlFlow<()>;

    /// The file is complete and about to be put at its path: the last chance
    /// to cancel. A host calls this before it changes what is there.
    fn commit(&mut self) -> ControlFlow<()>;
}

/// The Exports that can still be cancelled, as `cancel_export` reaches them:
/// those rendering, up to the point where their file is committed.
#[derive(Default)]
pub(crate) struct LiveExports(Mutex<BTreeMap<LiveExport, bool>>);

/// An Export's id is unique only within its project.
type LiveExport = (ProjectId, ExportId);

impl LiveExports {
    /// Whether each of them is cancelled.
    fn exports(&self) -> MutexGuard<'_, BTreeMap<LiveExport, bool>> {
        // Every update is a single insert, remove or flag.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Cancels `export`, of `project`: it finishes as cancelled.
    pub(crate) fn cancel(&self, project: ProjectId, export: ExportId) -> Result<(), Error> {
        let mut exports = self.exports();
        let cancelled = exports
            .get_mut(&(project, export))
            .ok_or(Error::ExportNotRunning { export })?;
        *cancelled = true;
        Ok(())
    }

    fn add(&self, export: LiveExport) {
        self.exports().insert(export, false);
    }

    fn is_cancelled(&self, export: LiveExport) -> bool {
        self.exports().get(&export) == Some(&true)
    }

    /// Forgets `export`, saying whether it was cancelled. No cancel of it is
    /// accepted afterwards, so every accepted one is seen here.
    fn end(&self, export: LiveExport) -> bool {
        self.exports().remove(&export) == Some(true)
    }
}

/// The [`ExportControl`] of one live Export: it publishes its progress.
struct LiveControl<'a> {
    export: LiveExport,
    live: &'a LiveExports,
    events: &'a EventBus,
    frames: u64,
    /// The whole percentage last published.
    percent: u128,
}

impl ExportControl for LiveControl<'_> {
    fn rendered(&mut self, done: u64) -> ControlFlow<()> {
        if self.live.is_cancelled(self.export) {
            return ControlFlow::Break(());
        }
        let now = u128::from(done) * 100 / u128::from(self.frames.max(1));
        if now > self.percent {
            self.percent = now;
            let (project, export) = self.export;
            self.events.publish(&Event::ExportProgress {
                project,
                export,
                progress: (done as f64 / self.frames as f64).min(1.0) as f32,
            });
        }
        ControlFlow::Continue(())
    }

    fn commit(&mut self) -> ControlFlow<()> {
        // A cancelled Export stays known until it ends, so that it is still
        // seen as cancelled then.
        let mut exports = self.live.exports();
        if exports.get(&self.export) == Some(&true) {
            return ControlFlow::Break(());
        }
        exports.remove(&self.export);
        ControlFlow::Continue(())
    }
}

/// One planned Export, to be rendered off the writer.
pub(crate) struct Export {
    pub(crate) project: ProjectId,
    pub(crate) record: ExportRecord,
    pub(crate) plan: ExportPlan,
}

impl Export {
    /// Renders on its own thread, publishing its progress and then how it
    /// finished. A success is recorded in the history first. It can be
    /// cancelled through `live` as soon as this returns.
    pub(crate) fn start(
        self,
        host: Arc<dyn SessionHost>,
        writer: WriterClient,
        events: EventBus,
        live: Arc<LiveExports>,
    ) -> std::io::Result<()> {
        let key = (self.project, self.record.export);
        live.add(key);
        let in_thread = live.clone();
        std::thread::Builder::new()
            .name(format!("studio-export-{}", self.record.export))
            .spawn(move || self.run(&*host, &writer, &events, &in_thread))
            .inspect_err(|_| {
                live.end(key);
            })?;
        Ok(())
    }

    fn run(
        self,
        host: &dyn SessionHost,
        writer: &WriterClient,
        events: &EventBus,
        live: &LiveExports,
    ) {
        let Export {
            project,
            record,
            plan,
        } = self;
        let export = record.export;
        let mut control = LiveControl {
            export: (project, export),
            live,
            events,
            frames: plan.frames,
            percent: 0,
        };
        let rendered =
            std::panic::catch_unwind(AssertUnwindSafe(|| host.export(&plan, &mut control)))
                .unwrap_or_else(|_| {
                    Err(ExportError::Failed {
                        reason: "the Export stopped unexpectedly".to_owned(),
                    })
                });
        // However the host stopped, a cancel that was accepted holds.
        let rendered = if live.end((project, export)) {
            Err(ExportError::Cancelled)
        } else {
            rendered
        };
        let outcome = match rendered {
            Ok(Exported { over_full_scale }) => match writer.record_export(record) {
                Ok(()) => ExportOutcome::Succeeded { over_full_scale },
                Err(error) => ExportOutcome::Failed {
                    reason: unrecorded(&plan.settings.path, &error),
                },
            },
            Err(ExportError::Cancelled) => ExportOutcome::Cancelled,
            Err(ExportError::Failed { reason }) => ExportOutcome::Failed { reason },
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
                range: None,
            },
            frame_rate: r(30000, 1001),
            format: Format::new(64, 64).unwrap(),
            first_frame: 0,
            frames: 0,
            clips,
            sounds: None,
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
        // 1601.6 samples for each frame.
        assert_eq!(plan.samples(0), Some(0..1602));
        assert_eq!(plan.samples(1), Some(1602..3204));
        assert_eq!(plan.samples(4), Some(6407..8008));
        assert_eq!(frames_before(r(1001, 1000), plan.frame_rate), Some(30));
        assert_eq!(frames_before(r(1, 1), plan.frame_rate), Some(30));
        assert_eq!(frames_before(r(0, 1), plan.frame_rate), Some(0));
    }
}
