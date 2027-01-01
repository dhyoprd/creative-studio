//! Exporting the Timeline from the workspace: the dialog that chooses a codec,
//! a path and a range, then follows the Export through the engine's events.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use egui::{Context, Role, TextEdit, WidgetInfo};
use studio_core::api::{Command, Event, ExportOutcome};
use studio_core::{Error, ExportCodec, ExportId, Project, ProjectId, Rational, TimeRange};

use crate::dialogs::Dialogs;
use crate::legible;
use crate::timecode;

/// How much of the Timeline to Export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeMode {
    Whole,
    InOut,
}

/// Why the In/out range can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeError {
    In,
    Out,
    Order,
}

impl RangeError {
    fn message(self) -> &'static str {
        match self {
            Self::In => "In is not a valid timecode",
            Self::Out => "Out is not a valid timecode",
            Self::Order => "Out must be after In",
        }
    }
}

/// How an Export ended, as the dialog tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    /// Whether its sound goes over full scale somewhere.
    Succeeded {
        over_full_scale: bool,
    },
    Failed(String),
    Cancelled,
}

impl Outcome {
    fn message(&self) -> String {
        match self {
            Self::Succeeded {
                over_full_scale: false,
            } => "Export succeeded".to_owned(),
            Self::Succeeded {
                over_full_scale: true,
            } => "Export succeeded. Its sound goes over full \
                                                  scale and may distort: turn down a Clip or a \
                                                  Track to avoid that."
                .to_owned(),
            Self::Failed(reason) => format!("Export failed: {reason}"),
            Self::Cancelled => "Export cancelled".to_owned(),
        }
    }
}

/// An Export event that arrived before the engine's started reply.
#[derive(Debug, Clone, PartialEq)]
struct PreReply {
    progress: f32,
    outcome: Option<ExportOutcome>,
}

/// Where the Export the dialog started is.
#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Idle,
    Starting {
        /// Events that arrived before the reply, keyed by their Export.
        pre: BTreeMap<ExportId, PreReply>,
    },
    Running {
        export: ExportId,
        progress: f32,
        cancelling: bool,
        cancel_note: Option<String>,
    },
    Finished(Outcome),
}

/// The Export dialog of the open project.
#[derive(Debug)]
pub(crate) struct ExportDialog {
    open: bool,
    path: Option<PathBuf>,
    codec: ExportCodec,
    range_mode: RangeMode,
    in_text: String,
    out_text: String,
    out_edited: bool,
    phase: Phase,
}

impl ExportDialog {
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            path: None,
            codec: ExportCodec::Vp9,
            range_mode: RangeMode::Whole,
            in_text: "00:00:00:00".to_owned(),
            out_text: String::new(),
            out_edited: false,
            phase: Phase::Idle,
        }
    }

    /// Opens the dialog window, keeping whatever it last showed.
    pub(crate) fn open(&mut self) {
        self.open = true;
    }

    /// Draws the Export dialog, returning the commands the user asked for.
    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        project: ProjectId,
        data: &Project,
        dialogs: &dyn Dialogs,
    ) -> Vec<Command> {
        if !self.open {
            return Vec::new();
        }
        self.refresh_out(data);
        let editable = !matches!(&self.phase, Phase::Starting { .. } | Phase::Running { .. });
        let mut commands = Vec::new();
        let mut stay_open = true;
        let mut hide = false;

        egui::Window::new("Export Timeline")
            .open(&mut stay_open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Range");
                        ui.radio_value(&mut self.range_mode, RangeMode::Whole, "Whole Timeline");
                        ui.radio_value(&mut self.range_mode, RangeMode::InOut, "In/out range");
                    });
                    if self.range_mode == RangeMode::InOut {
                        egui::Grid::new("export_range_fields")
                            .num_columns(2)
                            .show(ui, |ui| {
                                let _ = labeled_text_edit(ui, "export_in", &mut self.in_text, "In");
                                ui.end_row();
                                if labeled_text_edit(ui, "export_out", &mut self.out_text, "Out")
                                    .changed()
                                {
                                    self.out_edited = true;
                                }
                                ui.end_row();
                            });
                    }
                });

                let range = self.range(data);
                if let Err(error) = &range {
                    ui.colored_label(legible::warning(ui.visuals()), error.message());
                }

                ui.add_enabled_ui(editable, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Codec");
                        ui.radio_value(&mut self.codec, ExportCodec::Av1, "AV1");
                        ui.radio_value(&mut self.codec, ExportCodec::Vp9, "VP9");
                    });
                    ui.horizontal(|ui| {
                        ui.label("Path");
                        if ui.button("Choose path…").clicked() {
                            self.choose_path(dialogs);
                        }
                        match &self.path {
                            Some(path) => {
                                ui.label(path.display().to_string());
                            }
                            None => {
                                ui.weak("No path chosen");
                            }
                        }
                    });
                });

                let can_start = match &range {
                    Ok(range) => self.start_command(project, *range).is_some(),
                    Err(_) => false,
                };
                if ui
                    .add_enabled(can_start, egui::Button::new("Start Export"))
                    .clicked()
                    && let Some(command) = self.begin_start(project, data)
                {
                    commands.push(command);
                }

                if let Some(status) = self.status_text() {
                    ui.label(status);
                }
                let running = match &self.phase {
                    Phase::Running {
                        progress,
                        cancelling,
                        cancel_note,
                        ..
                    } => Some((*progress, *cancelling, cancel_note.clone())),
                    _ => None,
                };
                if let Some((progress, cancelling, cancel_note)) = running {
                    ui.add(egui::ProgressBar::new(progress).show_percentage());
                    let cancel = ui
                        .add_enabled(!cancelling, egui::Button::new("Cancel Export"))
                        .clicked();
                    if cancel && let Some(command) = self.request_cancel(project) {
                        commands.push(command);
                    }
                    if let Some(note) = cancel_note {
                        ui.colored_label(legible::warning(ui.visuals()), note);
                    }
                }

                ui.separator();
                if ui.button("Close").clicked() {
                    hide = true;
                }
            });

        if !stay_open || hide {
            self.open = false;
        }
        commands
    }

    /// Takes in an Export event; events of other kinds and other Exports are
    /// ignored.
    pub(crate) fn event(&mut self, event: &Event) {
        match event {
            Event::ExportProgress {
                export, progress, ..
            } => self.progress(*export, *progress),
            Event::ExportFinished {
                export, outcome, ..
            } => self.finished(*export, outcome),
            _ => {}
        }
    }

    /// The engine started the Export the dialog is waiting on.
    pub(crate) fn started(&mut self, export: ExportId) {
        let pre = match &mut self.phase {
            Phase::Starting { pre } => pre.remove(&export),
            _ => return,
        };
        self.phase = match pre {
            Some(PreReply {
                outcome: Some(outcome),
                ..
            }) => Phase::Finished(map_outcome(&outcome)),
            Some(PreReply { progress, .. }) => Phase::Running {
                export,
                progress,
                cancelling: false,
                cancel_note: None,
            },
            None => Phase::Running {
                export,
                progress: 0.0,
                cancelling: false,
                cancel_note: None,
            },
        };
    }

    /// The engine refused to start the Export.
    pub(crate) fn start_refused(&mut self, error: &Error) {
        if matches!(&self.phase, Phase::Starting { .. }) {
            self.phase = Phase::Finished(Outcome::Failed(error.to_string()));
        }
    }

    /// The engine accepted the cancel request.
    pub(crate) fn cancel_requested(&mut self, export: ExportId) {
        if let Phase::Running {
            export: running,
            cancelling,
            cancel_note,
            ..
        } = &mut self.phase
            && *running == export
        {
            *cancelling = true;
            *cancel_note = None;
        }
    }

    /// The engine refused to cancel the Export; it may still be running.
    pub(crate) fn cancel_refused(&mut self, export: ExportId, error: &Error) {
        if let Phase::Running {
            export: running,
            cancelling,
            cancel_note,
            ..
        } = &mut self.phase
            && *running == export
        {
            *cancelling = false;
            *cancel_note = Some(format!("Cancel failed: {error}"));
        }
    }

    /// Refreshes Out to the Timeline's default until the user edits it.
    fn refresh_out(&mut self, data: &Project) {
        if self.out_edited {
            return;
        }
        self.out_text = default_out(data);
    }

    /// The range the form asks for, or why it can't be used.
    fn range(&self, data: &Project) -> Result<Option<TimeRange>, RangeError> {
        match self.range_mode {
            RangeMode::Whole => Ok(None),
            RangeMode::InOut => {
                let start = timecode::parse(&self.in_text, data.edit_rate).ok_or(RangeError::In)?;
                let end = timecode::parse(&self.out_text, data.edit_rate).ok_or(RangeError::Out)?;
                if end <= start {
                    return Err(RangeError::Order);
                }
                Ok(Some(TimeRange { start, end }))
            }
        }
    }

    /// The command Start would send with this range, if Start is enabled.
    fn start_command(&self, project: ProjectId, range: Option<TimeRange>) -> Option<Command> {
        if matches!(&self.phase, Phase::Starting { .. } | Phase::Running { .. }) {
            return None;
        }
        Some(Command::Export {
            project,
            codec: self.codec,
            path: self.path.clone()?,
            range,
        })
    }

    /// Starts a new Export from the form, clearing whatever the last one
    /// showed. `None` if the form is incomplete or another Export is active.
    fn begin_start(&mut self, project: ProjectId, data: &Project) -> Option<Command> {
        let range = self.range(data).ok()?;
        let command = self.start_command(project, range)?;
        self.phase = Phase::Starting {
            pre: BTreeMap::new(),
        };
        Some(command)
    }

    /// Asks for a cancel of the running Export, once.
    fn request_cancel(&mut self, project: ProjectId) -> Option<Command> {
        let export = match &mut self.phase {
            Phase::Running {
                export,
                cancelling,
                cancel_note,
                ..
            } if !*cancelling => {
                *cancelling = true;
                *cancel_note = None;
                *export
            }
            _ => return None,
        };
        Some(Command::CancelExport { project, export })
    }

    /// Opens the save dialog at the previous path's folder and keeps the
    /// chosen path, if any.
    fn choose_path(&mut self, dialogs: &dyn Dialogs) {
        let start = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .filter(|parent| !parent.as_os_str().is_empty());
        if let Some(picked) = dialogs.save_file("Export video", "Timeline.webm", start) {
            self.path = Some(picked);
        }
    }

    /// The status line the dialog shows, if any.
    fn status_text(&self) -> Option<String> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Starting { .. } => Some("Starting export…".to_owned()),
            Phase::Running {
                progress,
                cancelling,
                ..
            } => Some(if *cancelling {
                "Cancelling…".to_owned()
            } else {
                format!("Exporting… {}%", percent(*progress))
            }),
            Phase::Finished(outcome) => Some(outcome.message()),
        }
    }

    fn progress(&mut self, export: ExportId, progress: f32) {
        let progress = clamp_progress(progress);
        match &mut self.phase {
            Phase::Starting { pre } => {
                pre.entry(export)
                    .or_insert(PreReply {
                        progress: 0.0,
                        outcome: None,
                    })
                    .progress = progress;
            }
            Phase::Running {
                export: running,
                progress: current,
                ..
            } if *running == export => {
                *current = progress;
            }
            _ => {}
        }
    }

    fn finished(&mut self, export: ExportId, outcome: &ExportOutcome) {
        if let Phase::Starting { pre } = &mut self.phase {
            pre.entry(export)
                .or_insert(PreReply {
                    progress: 0.0,
                    outcome: None,
                })
                .outcome = Some(outcome.clone());
            return;
        }
        let applies = matches!(
            &self.phase,
            Phase::Running { export: running, .. } if *running == export
        );
        if applies {
            self.phase = Phase::Finished(map_outcome(outcome));
        }
    }
}

impl Default for ExportDialog {
    fn default() -> Self {
        Self::new()
    }
}

/// A timecode box with a visible caption and its own accessible name.
fn labeled_text_edit(
    ui: &mut egui::Ui,
    id_salt: &str,
    value: &mut String,
    label: &str,
) -> egui::Response {
    let caption = ui.label(label);
    caption.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{label} label")));
    let response = ui.add(
        TextEdit::singleline(value)
            .id_salt(id_salt)
            .desired_width(140.0),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label));
    response
}

/// The Out default: the last Clip's end rounded up to a frame boundary.
fn default_out(data: &Project) -> String {
    let Some(end) = last_clip_end(data).filter(|end| *end > Rational::ZERO) else {
        return String::new();
    };
    let rate = data.edit_rate;
    let numerator = i128::from(end.num()) * i128::from(rate.num());
    let denominator = i128::from(end.den()) * i128::from(rate.den());
    let frames = (numerator + denominator - 1) / denominator;
    let Some(num) = frames
        .checked_mul(i128::from(rate.den()))
        .and_then(|value| i64::try_from(value).ok())
    else {
        return String::new();
    };
    let Some(ceil) = Rational::new(num, rate.num()).ok() else {
        return String::new();
    };
    timecode::format(ceil, rate)
}

fn map_outcome(outcome: &ExportOutcome) -> Outcome {
    match outcome {
        &ExportOutcome::Succeeded { over_full_scale } => Outcome::Succeeded { over_full_scale },
        ExportOutcome::Failed { reason } => Outcome::Failed(reason.clone()),
        ExportOutcome::Cancelled => Outcome::Cancelled,
    }
}

/// When the last Clip of the Timeline ends.
fn last_clip_end(data: &Project) -> Option<Rational> {
    data.timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .filter_map(|clip| clip.end())
        .max()
}

fn clamp_progress(progress: f32) -> f32 {
    if progress.is_nan() {
        0.0
    } else {
        progress.clamp(0.0, 1.0)
    }
}

fn percent(progress: f32) -> i32 {
    (clamp_progress(progress) * 100.0).round() as i32
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use studio_core::{
        AssetId, Clip, ClipId, ClipSound, ClipSource, EditRate, Format, Storyboard, Timeline,
        Track, TrackId, TrackKind,
    };

    use super::*;

    #[derive(Default)]
    struct FakeDialogs {
        answer: RefCell<Option<PathBuf>>,
        calls: RefCell<Vec<(String, String, Option<PathBuf>)>>,
    }

    impl Dialogs for FakeDialogs {
        fn pick_folder(&self, _title: &str, _start: Option<&Path>) -> Option<PathBuf> {
            None
        }

        fn pick_files(&self, _title: &str, _start: Option<&Path>) -> Vec<PathBuf> {
            Vec::new()
        }

        fn save_file(&self, title: &str, file_name: &str, start: Option<&Path>) -> Option<PathBuf> {
            self.calls.borrow_mut().push((
                title.to_owned(),
                file_name.to_owned(),
                start.map(Path::to_owned),
            ));
            self.answer.borrow_mut().take()
        }
    }

    fn project() -> Project {
        Project {
            clones: Vec::new(),
            voices: Vec::new(),
            cues: Vec::new(),
            characters: Vec::new(),
            name: "Pilot".to_owned(),
            script: String::new(),
            edit_rate: EditRate::new(24, 1).unwrap(),
            primary_format: Format::new(1080, 1920).unwrap(),
            storyboard: Storyboard::default(),
            assets: Vec::new(),
            timeline: Timeline {
                tracks: vec![Track {
                    id: TrackId(1),
                    kind: TrackKind::Video,
                    clips: vec![Clip {
                        id: ClipId(1),
                        source: ClipSource::Asset { asset: AssetId(1) },
                        start: Rational::new(1, 1).unwrap(),
                        in_point: Rational::new(0, 1).unwrap(),
                        out_point: Rational::new(2, 1).unwrap(),
                        sound: ClipSound::default(),
                        linked: None,
                    }],
                }],
            },
            routing_policy: Default::default(),
        }
    }

    fn export_event(export: u64, progress: f32) -> Event {
        Event::ExportProgress {
            project: ProjectId(7),
            export: ExportId(export),
            progress,
        }
    }

    const DONE: ExportOutcome = ExportOutcome::Succeeded {
        over_full_scale: false,
    };

    fn finished_event(export: u64, outcome: ExportOutcome) -> Event {
        Event::ExportFinished {
            project: ProjectId(7),
            export: ExportId(export),
            outcome,
        }
    }

    fn starting() -> ExportDialog {
        let data = project();
        let mut dialog = ExportDialog::new();
        dialog.path = Some(PathBuf::from("out.webm"));
        assert!(dialog.begin_start(ProjectId(7), &data).is_some());
        dialog
    }

    #[test]
    fn it_defaults_to_vp9_whole_timeline_and_in_at_zero() {
        let mut dialog = ExportDialog::new();
        assert_eq!(dialog.codec, ExportCodec::Vp9);
        assert_eq!(dialog.range_mode, RangeMode::Whole);
        assert_eq!(dialog.in_text, "00:00:00:00");
        assert_eq!(dialog.out_text, "");
        assert!(!dialog.out_edited);
        assert_eq!(dialog.path, None);
        assert_eq!(dialog.status_text(), None);
        assert!(!dialog.open);
        dialog.open();
        assert!(dialog.open);
    }

    #[test]
    fn save_dialog_uses_previous_parent_and_keeps_path_on_cancel() {
        let mut dialog = ExportDialog::new();
        let dialogs = FakeDialogs::default();
        *dialogs.answer.borrow_mut() = Some(PathBuf::from("exports").join("first.webm"));
        dialog.choose_path(&dialogs);
        assert_eq!(
            dialog.path,
            Some(PathBuf::from("exports").join("first.webm"))
        );

        *dialogs.answer.borrow_mut() =
            Some(PathBuf::from("exports").join("nested").join("second.webm"));
        dialog.choose_path(&dialogs);
        assert_eq!(
            dialog.path,
            Some(PathBuf::from("exports").join("nested").join("second.webm"))
        );

        // Nothing scripted means the dialog was cancelled.
        dialog.choose_path(&dialogs);
        assert_eq!(
            dialog.path,
            Some(PathBuf::from("exports").join("nested").join("second.webm"))
        );

        let calls = dialogs.calls.borrow();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].0, "Export video");
        assert_eq!(calls[0].1, "Timeline.webm");
        assert_eq!(calls[0].2, None);
        assert_eq!(calls[1].2, Some(PathBuf::from("exports")));
        assert_eq!(calls[2].2, Some(PathBuf::from("exports").join("nested")));
    }

    #[test]
    fn out_default_ceils_frame_and_refreshes_until_edited() {
        let mut data = project();
        data.timeline.tracks[0].clips[0].out_point = Rational::new(201, 100).unwrap();
        let mut dialog = ExportDialog::new();
        dialog.refresh_out(&data);
        // 3.01 s at 24 fps is 72.24 frames: the exclusive end rounds up to 73.
        assert_eq!(dialog.out_text, "00:00:03:01");

        // The untouched default follows clips added after the dialog first opened.
        data.timeline.tracks[0].clips.push(Clip {
            id: ClipId(2),
            source: ClipSource::Asset { asset: AssetId(1) },
            start: Rational::new(4, 1).unwrap(),
            in_point: Rational::new(0, 1).unwrap(),
            out_point: Rational::new(1, 1).unwrap(),
            sound: ClipSound::default(),
            linked: None,
        });
        dialog.refresh_out(&data);
        assert_eq!(dialog.out_text, "00:00:05:00");

        // Once edited, the field keeps what the user typed.
        dialog.out_text = "00:00:01:12".to_owned();
        dialog.out_edited = true;
        data.timeline.tracks[0].clips.push(Clip {
            id: ClipId(3),
            source: ClipSource::Asset { asset: AssetId(1) },
            start: Rational::new(6, 1).unwrap(),
            in_point: Rational::new(0, 1).unwrap(),
            out_point: Rational::new(1, 1).unwrap(),
            sound: ClipSound::default(),
            linked: None,
        });
        dialog.refresh_out(&data);
        assert_eq!(dialog.out_text, "00:00:01:12");

        let empty = Project {
            timeline: Timeline::default(),
            ..data
        };
        let mut empty_dialog = ExportDialog::new();
        empty_dialog.refresh_out(&empty);
        assert_eq!(empty_dialog.out_text, "");
    }

    #[test]
    fn range_and_codec_make_the_export_command() {
        let data = project();
        let mut dialog = ExportDialog::new();
        assert!(
            dialog.begin_start(ProjectId(7), &data).is_none(),
            "no path means Start is disabled"
        );

        dialog.path = Some(PathBuf::from("out.webm"));
        let command = dialog.begin_start(ProjectId(7), &data);
        match command {
            Some(Command::Export {
                project,
                codec,
                path,
                range,
            }) => {
                assert_eq!(project, ProjectId(7));
                assert_eq!(codec, ExportCodec::Vp9);
                assert_eq!(path, PathBuf::from("out.webm"));
                assert_eq!(range, None);
            }
            _ => panic!("expected an Export command"),
        }
        assert!(matches!(
            &dialog.phase,
            Phase::Starting { pre } if pre.is_empty()
        ));

        let mut ranged = ExportDialog::new();
        ranged.path = Some(PathBuf::from("out.webm"));
        ranged.codec = ExportCodec::Av1;
        ranged.range_mode = RangeMode::InOut;
        ranged.in_text = "00:00:01:00".to_owned();
        ranged.out_text = "00:00:02:12".to_owned();
        let start = timecode::parse("00:00:01:00", data.edit_rate).unwrap();
        let end = timecode::parse("00:00:02:12", data.edit_rate).unwrap();
        let command = ranged.start_command(ProjectId(7), ranged.range(&data).unwrap());
        match command {
            Some(Command::Export {
                codec,
                range: Some(range),
                ..
            }) => {
                assert_eq!(codec, ExportCodec::Av1);
                assert_eq!(range, TimeRange { start, end });
            }
            _ => panic!("expected a ranged Export command"),
        }
    }

    #[test]
    fn invalid_or_reversed_range_disables_start() {
        let data = project();
        let mut dialog = ExportDialog::new();
        dialog.path = Some(PathBuf::from("out.webm"));
        dialog.range_mode = RangeMode::InOut;

        dialog.in_text = "nope".to_owned();
        dialog.out_text = "00:00:02:00".to_owned();
        assert_eq!(dialog.range(&data), Err(RangeError::In));
        assert!(dialog.begin_start(ProjectId(7), &data).is_none());

        dialog.in_text = "00:00:01:00".to_owned();
        dialog.out_text = "also nope".to_owned();
        assert_eq!(dialog.range(&data), Err(RangeError::Out));
        assert!(dialog.begin_start(ProjectId(7), &data).is_none());

        dialog.out_text = "00:00:01:00".to_owned();
        assert_eq!(dialog.range(&data), Err(RangeError::Order));
        assert!(dialog.begin_start(ProjectId(7), &data).is_none());

        dialog.out_text = "00:00:00:12".to_owned();
        assert_eq!(dialog.range(&data), Err(RangeError::Order));

        dialog.in_text = "00:00:01:00".to_owned();
        dialog.out_text = "00:00:01:12".to_owned();
        assert!(dialog.range(&data).is_ok());
        assert!(dialog.begin_start(ProjectId(7), &data).is_some());
    }

    #[test]
    fn progress_before_started_is_kept_per_export_and_clamped() {
        let mut dialog = starting();
        assert_eq!(dialog.status_text().as_deref(), Some("Starting export…"));

        dialog.event(&export_event(1, 2.0));
        match &dialog.phase {
            Phase::Starting { pre } => {
                let reply = pre.get(&ExportId(1)).expect("export 1's progress");
                assert_eq!(reply.progress, 1.0);
                assert!(reply.outcome.is_none());
            }
            other => panic!("unexpected phase: {other:?}"),
        }
        dialog.event(&export_event(1, -1.0));
        match &dialog.phase {
            Phase::Starting { pre } => {
                let reply = pre.get(&ExportId(1)).expect("export 1's progress");
                assert_eq!(reply.progress, 0.0);
                assert!(reply.outcome.is_none());
            }
            other => panic!("unexpected phase: {other:?}"),
        }
        dialog.event(&export_event(1, 0.25));
        dialog.event(&export_event(2, 0.9));
        assert_eq!(dialog.status_text().as_deref(), Some("Starting export…"));
        match &dialog.phase {
            Phase::Starting { pre } => {
                let first = pre.get(&ExportId(1)).expect("export 1's progress");
                assert!((first.progress - 0.25).abs() < f32::EPSILON);
                let second = pre.get(&ExportId(2)).expect("export 2's progress");
                assert!((second.progress - 0.9).abs() < f32::EPSILON);
            }
            other => panic!("unexpected phase: {other:?}"),
        }

        dialog.started(ExportId(1));
        assert_eq!(dialog.status_text().as_deref(), Some("Exporting… 25%"));
        match &dialog.phase {
            Phase::Running {
                export, progress, ..
            } => {
                assert_eq!(*export, ExportId(1));
                assert!((*progress - 0.25).abs() < f32::EPSILON);
            }
            other => panic!("unexpected phase: {other:?}"),
        }

        dialog.event(&export_event(1, -1.0));
        assert_eq!(dialog.status_text().as_deref(), Some("Exporting… 0%"));
        dialog.event(&export_event(1, 2.0));
        assert_eq!(dialog.status_text().as_deref(), Some("Exporting… 100%"));
        dialog.event(&export_event(2, 0.1));
        assert_eq!(dialog.status_text().as_deref(), Some("Exporting… 100%"));
    }

    #[test]
    fn finished_before_started_is_applied_on_started_and_late_events_are_ignored() {
        let mut dialog = starting();
        dialog.event(&finished_event(5, DONE));
        assert_eq!(dialog.status_text().as_deref(), Some("Starting export…"));
        match &dialog.phase {
            Phase::Starting { pre } => {
                let reply = pre.get(&ExportId(5)).expect("export 5's finish");
                assert_eq!(reply.outcome, Some(DONE));
            }
            other => panic!("unexpected phase: {other:?}"),
        }
        dialog.started(ExportId(5));
        assert_eq!(dialog.status_text().as_deref(), Some("Export succeeded"));
        assert!(matches!(
            &dialog.phase,
            Phase::Finished(Outcome::Succeeded {
                over_full_scale: false
            })
        ));

        // Late replies and events cannot change a finished Export.
        dialog.started(ExportId(5));
        dialog.event(&export_event(5, 0.5));
        dialog.event(&finished_event(5, ExportOutcome::Cancelled));
        let error = Error::InvalidArgument {
            reason: "late".to_owned(),
        };
        dialog.cancel_refused(ExportId(5), &error);
        assert_eq!(dialog.status_text().as_deref(), Some("Export succeeded"));
        assert!(matches!(
            &dialog.phase,
            Phase::Finished(Outcome::Succeeded {
                over_full_scale: false
            })
        ));

        let mut dialog = starting();
        dialog.event(&export_event(9, 0.5));
        dialog.event(&finished_event(10, DONE));
        assert!(matches!(&dialog.phase, Phase::Starting { .. }));
        dialog.event(&finished_event(9, ExportOutcome::Cancelled));
        assert_eq!(dialog.status_text().as_deref(), Some("Starting export…"));
        dialog.started(ExportId(9));
        assert!(matches!(&dialog.phase, Phase::Finished(Outcome::Cancelled)));

        // Finishing another Export before started does not finish the started one.
        let mut dialog = starting();
        dialog.event(&finished_event(10, DONE));
        dialog.event(&export_event(7, 0.4));
        dialog.started(ExportId(7));
        assert_eq!(dialog.status_text().as_deref(), Some("Exporting… 40%"));
        assert!(matches!(
            &dialog.phase,
            Phase::Running { export, .. } if *export == ExportId(7)
        ));
    }

    #[test]
    fn failure_outcomes_and_start_refusal_are_shown() {
        let mut dialog = starting();
        let error = Error::InvalidArgument {
            reason: "bad path".to_owned(),
        };
        dialog.start_refused(&error);
        assert_eq!(
            dialog.status_text().as_deref(),
            Some("Export failed: invalid argument: bad path")
        );
        dialog.started(ExportId(1));
        assert!(matches!(&dialog.phase, Phase::Finished(Outcome::Failed(_))));

        // A refusal after the engine has started the Export is ignored.
        let mut running = starting();
        running.started(ExportId(4));
        running.start_refused(&error);
        assert!(matches!(&running.phase, Phase::Running { .. }));

        let mut dialog = starting();
        dialog.started(ExportId(2));
        dialog.event(&finished_event(
            2,
            ExportOutcome::Failed {
                reason: "disk full".to_owned(),
            },
        ));
        assert_eq!(
            dialog.status_text().as_deref(),
            Some("Export failed: disk full")
        );

        // Starting again clears the prior failure.
        dialog.path = Some(PathBuf::from("out.webm"));
        assert!(dialog.begin_start(ProjectId(7), &project()).is_some());
        assert_eq!(dialog.status_text().as_deref(), Some("Starting export…"));
    }

    #[test]
    fn cancelling_waits_for_finished_and_refusal_restores_running() {
        let mut dialog = starting();
        dialog.started(ExportId(3));
        dialog.event(&export_event(3, 0.5));

        match dialog.request_cancel(ProjectId(7)) {
            Some(Command::CancelExport { project, export }) => {
                assert_eq!(project, ProjectId(7));
                assert_eq!(export, ExportId(3));
            }
            _ => panic!("expected CancelExport"),
        }
        assert_eq!(dialog.status_text().as_deref(), Some("Cancelling…"));
        assert!(dialog.request_cancel(ProjectId(7)).is_none());

        let error = Error::InvalidArgument {
            reason: "busy".to_owned(),
        };
        // A refusal for another Export leaves this one cancelling.
        dialog.cancel_refused(ExportId(99), &error);
        assert_eq!(dialog.status_text().as_deref(), Some("Cancelling…"));

        dialog.cancel_refused(ExportId(3), &error);
        assert_eq!(dialog.status_text().as_deref(), Some("Exporting… 50%"));
        match &dialog.phase {
            Phase::Running {
                cancelling,
                cancel_note,
                ..
            } => {
                assert!(!cancelling);
                assert_eq!(
                    cancel_note.as_deref(),
                    Some("Cancel failed: invalid argument: busy")
                );
            }
            other => panic!("unexpected phase: {other:?}"),
        }

        assert!(dialog.request_cancel(ProjectId(7)).is_some());
        dialog.cancel_requested(ExportId(99));
        assert_eq!(dialog.status_text().as_deref(), Some("Cancelling…"));
        dialog.cancel_requested(ExportId(3));
        assert_eq!(dialog.status_text().as_deref(), Some("Cancelling…"));
        dialog.event(&finished_event(3, ExportOutcome::Cancelled));
        assert_eq!(dialog.status_text().as_deref(), Some("Export cancelled"));

        // A late refusal cannot reopen a finished Export.
        dialog.cancel_refused(ExportId(3), &error);
        assert!(matches!(&dialog.phase, Phase::Finished(Outcome::Cancelled)));
    }
}
