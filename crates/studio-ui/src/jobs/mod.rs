//! The Jobs panel: every Job of the project, newest first, with what the
//! project has spent against its budget. It draws the engine's ledger and
//! hands back what the user asked for; it sends nothing itself.
//!
//! A project can have thousands of Jobs, so only the rows in view are drawn.

mod ledger;
mod rows;
mod words;

use std::collections::BTreeSet;
use std::time::Duration;

use egui::{
    Color32, EventFilter, Key, Label, Modifiers, Rect, Response, RichText, Role, Sense, Sides,
    TextStyle, Ui, UiBuilder, WidgetInfo, vec2,
};
use studio_core::api::{Command, Event};
use studio_core::{
    AnalysisId, JobRecord, JobRecordId, JobState, Project, ProjectId, ProviderId, Spend, Timestamp,
    Usd, VoiceId,
};

use crate::Panel;
use crate::characters::Cloning;
use crate::legible;
use crate::outside::{BRIEF, FULL};
use crate::rows::action;
use crate::selection::Selection;
use crate::words::kind;
use ledger::{Ledger, Line, Listing};
use rows::Rows;

/// What the user asks the engine to do with a Job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    Cancel(JobRecordId),
    Dismiss(JobRecordId),
    CancelAnalysis(AnalysisId),
    /// Before there is a Job to cancel.
    CancelCloning(VoiceId),
}

/// What an [`Ask`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum About {
    Job(JobRecordId),
    Analysis(AnalysisId),
    Cloning(VoiceId),
}

impl Ask {
    /// The API command that asks for this in `project`.
    pub(crate) fn command(self, project: ProjectId) -> Command {
        match self {
            Ask::Cancel(job) => Command::CancelJob { project, job },
            Ask::Dismiss(job) => Command::DismissJob { project, job },
            Ask::CancelAnalysis(analysis) => Command::CancelAnalysis { project, analysis },
            Ask::CancelCloning(voice) => Command::CancelCloning { project, voice },
        }
    }

    /// What `command` asks for, and of which project, if it is one of these.
    pub(crate) fn of(command: &Command) -> Option<(ProjectId, Ask)> {
        match *command {
            Command::CancelJob { project, job } => Some((project, Ask::Cancel(job))),
            Command::DismissJob { project, job } => Some((project, Ask::Dismiss(job))),
            Command::CancelAnalysis { project, analysis } => {
                Some((project, Ask::CancelAnalysis(analysis)))
            }
            Command::CancelCloning { project, voice } => Some((project, Ask::CancelCloning(voice))),
            _ => None,
        }
    }

    fn about(self) -> About {
        match self {
            Ask::Cancel(job) | Ask::Dismiss(job) => About::Job(job),
            Ask::CancelAnalysis(analysis) => About::Analysis(analysis),
            Ask::CancelCloning(voice) => About::Cloning(voice),
        }
    }
}

/// What one frame of the panel asks for.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    pub(crate) ask: Option<Ask>,
    pub(crate) select: Option<Selection>,
    /// List the Jobs again, after that failed.
    pub(crate) list: bool,
}

/// The Job whose row asks whether to dismiss it.
#[derive(Debug, Clone, Copy)]
struct Confirming {
    job: JobRecordId,
    /// It was asked for by keyboard, whose focus has yet to move to the
    /// answers.
    focus: bool,
}

/// The panel's own state: the ledger as the engine told it, and what the user
/// is in the middle of.
#[derive(Debug, Default)]
pub(crate) struct JobsPanel {
    ledger: Ledger,
    rows: Rows,
    selected: Option<JobRecordId>,
    confirming: Option<Confirming>,
    /// What the engine was asked about and has not answered for.
    asked: BTreeSet<About>,
}

impl JobsPanel {
    /// Takes in an event of the open project.
    pub(crate) fn event(&mut self, event: &Event) {
        self.ledger.event(event);
    }

    /// The engine listed every Job.
    pub(crate) fn listed(&mut self, jobs: Vec<JobRecord>) {
        self.ledger.listed(jobs);
    }

    /// What the project spent, once the engine has listed its Jobs.
    pub(crate) fn spend(&self) -> Option<Spend> {
        (self.ledger.listing() == Listing::Listed).then(|| self.ledger.spend())
    }

    pub(crate) fn list_refused(&mut self) {
        self.ledger.refused();
    }

    /// The Jobs are being listed again.
    pub(crate) fn listing(&mut self) {
        self.ledger.asked();
    }

    /// `ask` is on its way to the engine. Says whether it should be: a second
    /// one about the same thing, before the first is answered, should not.
    pub(crate) fn asking(&mut self, ask: Ask) -> bool {
        self.asked.insert(ask.about())
    }

    /// The engine answered `ask`. What came of it is in the ledger, whose
    /// event came first.
    pub(crate) fn answered(&mut self, ask: Ask) {
        self.asked.remove(&ask.about());
    }

    /// The clones that are being made, and those that are `begun` where there
    /// is no slot for their Jobs yet.
    pub(crate) fn clonings(&self, begun: &[(VoiceId, ProviderId)]) -> Vec<Cloning> {
        let waiting = begun.iter().map(|(voice, provider)| Cloning {
            voice: *voice,
            provider: provider.clone(),
            state: "Waiting for a slot",
            cancel: (!self.asked.contains(&About::Cloning(*voice)))
                .then_some(Ask::CancelCloning(*voice)),
        });
        let going = self.ledger.jobs().iter();
        let going = going.filter(|job| job.state.is_going());
        let going = going.filter_map(|job| {
            let cloning = job.cloning.as_ref()?;
            let asked = self.asked.contains(&About::Job(job.id));
            let is_ending = asked || job.cancel_requested_at.is_some();
            Some(Cloning {
                voice: cloning.voice,
                provider: cloning.provider.clone(),
                state: words::state(job, asked),
                cancel: (!is_ending).then_some(Ask::Cancel(job.id)),
            })
        });
        going.chain(waiting).collect()
    }

    /// Whether the engine was asked about `line` and has not answered.
    fn is_asked(&self, line: &Line) -> bool {
        let analysis = line.job.analysis.as_ref();
        self.asked.contains(&About::Job(line.job.id))
            || analysis.is_some_and(|of| self.asked.contains(&About::Analysis(of.id)))
    }

    /// Draws the panel for `project`, whose Jobs these are, as of `now`.
    pub(crate) fn show(&mut self, ui: &mut Ui, project: &Project, now: Timestamp) -> Outcome {
        let mut out = Outcome::default();
        match self.ledger.listing() {
            Listing::Asked => {
                ui.centered_and_justified(|ui| ui.weak("Loading the Jobs…"));
                return out;
            }
            Listing::Refused => {
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    ui.label("The Jobs could not be listed.");
                    out.list = ui.button("List the Jobs again").clicked();
                });
                return out;
            }
            Listing::Listed => {}
        }
        self.spent(ui, project.routing_policy.budget);
        ui.separator();
        if self.ledger.jobs().is_empty() {
            ui.centered_and_justified(|ui| ui.heading(Panel::Jobs.empty_heading()));
        } else {
            self.list(ui, project, now, &mut out);
        }
        out
    }

    /// What the project has spent against `budget`.
    fn spent(&self, ui: &mut Ui, budget: Option<Usd>) {
        let spend = self.ledger.spend();
        let (total, parts) = words::spent(&spend, budget);
        ui.label(RichText::new(total).strong());
        ui.label(RichText::new(parts).small());
        if budget.is_some_and(|budget| spend.total().usd >= budget) {
            let warning = "The budget is used up: nothing that costs money will start.";
            ui.colored_label(legible::warning(ui.visuals()), warning);
        }
    }

    fn list(&mut self, ui: &mut Ui, project: &Project, now: Timestamp, out: &mut Outcome) {
        ui.spacing_mut().item_spacing.y = 2.0;
        let bar = ui.spacing().scroll.allocated_width();
        let width = ui.available_width() - bar;
        let newest_first = self.ledger.lines().iter().rev().copied();
        let stack = self.rows.stack(newest_first, width);
        let mut area = egui::ScrollArea::vertical()
            .id_salt("jobs")
            .auto_shrink([false, false]);
        if let Some(offset) = self.rows.scroll_to(&stack) {
            area = area.vertical_scroll_offset(offset);
        }
        let mut stale = Duration::MAX;
        let count = self.ledger.lines().len();
        let shown = area.show_viewport(ui, |ui, view| {
            ui.set_height(stack.height());
            let origin = ui.max_rect().min;
            for at in stack.within(view.min.y, view.max.y) {
                let (top, bottom) = stack.span(at);
                let rect = Rect::from_min_size(origin + vec2(0.0, top), vec2(width, bottom - top));
                let line = self.ledger.line(self.ledger.lines()[count - 1 - at]);
                let Some(line) = line else { continue };
                let (height, changes) = self.row(ui, rect, &line, project, now, out);
                stale = stale.min(changes);
                if self.rows.measured(line.id, height) {
                    // The rows below it have to move.
                    ui.ctx().request_repaint();
                }
            }
        });
        let height = shown.inner_rect.height();
        self.rows
            .drawn(&stack, shown.state.clamped_offset().y, height);
        // The next time that any of the times shown reads otherwise.
        ui.ctx().request_repaint_after(stale);
    }

    /// Draws `line` at `rect`. Returns how high it came out, and when its time
    /// will read otherwise.
    fn row(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        line: &Line,
        project: &Project,
        now: Timestamp,
        out: &mut Outcome,
    ) -> (f32, Duration) {
        let job = &line.job;
        let selected = self.selected == Some(line.id);
        let asked = self.is_asked(line);
        let state = words::state(job, asked);
        let name = words::name(line);
        let of = words::owner(job, project);
        let cost = words::cost(job);
        let (time, changes) = words::ago(line.created_at, now);

        // Before what it holds, whose buttons then take their clicks first.
        let row = ui.interact(rect, row_id(line.id), Sense::click());
        row.widget_info(|| {
            let ran_on = &job.ran_on;
            let label = format!("{name}: {state}, {of}, {ran_on}, {time}, {cost}");
            WidgetInfo::selected(Role::ListItem, true, selected, label)
        });
        let visuals = ui.visuals();
        let fill = if selected {
            visuals.selection.bg_fill
        } else if row.hovered() {
            // Any stronger, and the small grey text on it is hard to read.
            visuals.faint_bg_color
        } else {
            Color32::TRANSPARENT
        };
        let card = rect.shrink2(vec2(0.0, 1.0));
        ui.painter().rect_filled(card, 3.0, fill);
        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.painter().hline(rect.x_range(), rect.bottom(), stroke);
        if row.has_focus() {
            let stroke = ui.visuals().widgets.active.fg_stroke;
            let inside = egui::StrokeKind::Inside;
            ui.painter().rect_stroke(card, 3.0, stroke, inside);
        }

        let inner = UiBuilder::new()
            .id_salt(line.id)
            .max_rect(rect.shrink2(vec2(6.0, 5.0)));
        let mut inner = ui.new_child(inner);
        let ui = &mut inner;
        ui.style_mut().interaction.selectable_labels = false;
        let go_to = destination(job, project);
        let colour = if selected {
            // The one colour that reads well on the selection's.
            legible::on_selection(ui)
        } else {
            words::colour(job, ui.visuals())
        };
        Sides::new().shrink_left().truncate().show(
            ui,
            |ui| ui.label(RichText::new(state).strong().color(colour)),
            |ui| ui.label(RichText::new(&time).small()),
        );
        Sides::new().shrink_left().truncate().show(
            ui,
            |ui| ui.label(&of),
            |ui| {
                if let Some((to, owner)) = go_to.zip(job.owner) {
                    let label = format!("Go to {of} of Job {}", job.id.0);
                    if action(ui, &format!("Go to {}", kind(owner)), &label).clicked() {
                        out.select = Some(to);
                    }
                }
            },
        );
        ui.add(Label::new(job.ran_on.to_string()).truncate());
        ui.label(RichText::new(&cost).text_style(TextStyle::Monospace));
        if let Some(progress) = line.progress {
            ui.add(egui::ProgressBar::new(progress).desired_height(4.0));
        }
        self.remarks(ui, line, project, selected);
        self.actions(ui, line, out);

        self.keys(&row, line.id);
        (inner.min_rect().height() + 10.0, changes)
    }

    /// What there is to say of `line` beneath its facts: all of it if it is
    /// selected.
    fn remarks(&self, ui: &mut Ui, line: &Line, project: &Project, selected: bool) {
        let job = &line.job;
        let asked = self.is_asked(line);
        let most = if selected { FULL } else { BRIEF };
        if let Some(about) = words::about(job, asked) {
            ui.label(about);
        }
        if let Some(message) = words::message(job, most) {
            // To copy it into a search or a support request.
            let message = Label::new(RichText::new(message).small()).selectable(selected);
            ui.add(message.wrap());
        }
        if let Some(fallback) = &job.fallback {
            for line in words::fell_back(fallback, selected.then_some(BRIEF)) {
                ui.label(RichText::new(line).small());
            }
        }
        if selected {
            let gone = destination(job, project).is_some_and(|to| to.node().is_none());
            let node = match job.node {
                Some(_) if gone => "Its Node was deleted.".to_owned(),
                Some(node) if job.owner.is_some() => format!("For Node {node}."),
                _ => String::new(),
            };
            let known = job.job.as_ref().map_or_else(String::new, |job| {
                let id = crate::outside::excerpt(&job.0, BRIEF);
                format!(" Its Provider knows it as {id}.")
            });
            let analysis = (job.analysis.as_ref()).map_or_else(String::new, |analysis| {
                format!("Analysis {}. ", analysis.id)
            });
            let facts = format!("{analysis}Job {}. {node}{known}", job.id.0);
            ui.add(Label::new(RichText::new(facts).small()).selectable(true));
        }
    }

    /// The buttons of `line`, if there is anything to do about it.
    fn actions(&mut self, ui: &mut Ui, line: &Line, out: &mut Outcome) {
        let job = &line.job;
        let id = job.id;
        let asked = self.is_asked(line);
        if job.state.is_going() && job.cancel_requested_at.is_none() && !asked {
            let label = format!("Cancel {}", words::name(line));
            let mut button = action(ui, "Cancel", &label);
            if job.est_cost.usd != Usd::ZERO {
                button = button.on_hover_text("Its Provider may bill it all the same");
            }
            if button.clicked() {
                // Its next Job would follow if only this one were cancelled.
                out.ask = Some(match &job.analysis {
                    Some(analysis) if line.progress.is_some() => Ask::CancelAnalysis(analysis.id),
                    _ => Ask::Cancel(id),
                });
                hand_back(&button, line.id);
            }
        }
        if job.state != JobState::Unknown || job.dismissed || asked {
            return;
        }
        let Some(confirming) = (self.confirming.as_mut()).filter(|asks| asks.job == id) else {
            let label = format!("Dismiss Job {}", id.0);
            let button = action(ui, "Dismiss…", &label);
            if button.clicked() {
                let focus = button.has_focus();
                self.confirming = Some(Confirming { job: id, focus });
            }
            return;
        };
        ui.label(
            "Dismiss it? It then no longer asks for attention. That gets no money back: \
             what it may have cost still counts as spent.",
        );
        let answered = ui.horizontal(|ui| {
            let dismiss = action(ui, "Dismiss", &format!("Dismiss Job {} for good", id.0));
            let keep = action(ui, "Keep", &format!("Keep Job {}", id.0));
            if std::mem::take(&mut confirming.focus) {
                keep.request_focus();
            }
            let escaped = ui.input(|input| input.key_pressed(Key::Escape));
            if dismiss.clicked() {
                out.ask = Some(Ask::Dismiss(id));
                hand_back(&dismiss, line.id);
            }
            if keep.clicked() {
                hand_back(&keep, line.id);
            }
            dismiss.clicked() || keep.clicked() || escaped
        });
        if answered.inner {
            self.confirming = None;
        }
    }

    /// Selects by click, Space or Enter, and steps through the rows by arrow
    /// keys while `row`, that of `job`, has focus.
    fn keys(&mut self, row: &Response, job: JobRecordId) {
        if row.clicked() {
            // Again to fold it up.
            self.selected = (self.selected != Some(job)).then_some(job);
        }
        if row.gained_focus() {
            self.rows.reveal(job);
        }
        if !row.has_focus() {
            return;
        }
        let ctx = &row.ctx;
        let vertical = EventFilter {
            vertical_arrows: true,
            ..EventFilter::default()
        };
        ctx.memory_mut(|memory| memory.set_focus_lock_filter(row.id, vertical));
        let lines = self.ledger.lines();
        let Ok(at) = lines.binary_search(&job) else {
            return;
        };
        let mut to = at;
        ctx.input_mut(|input| {
            let mut pressed = |key| input.consume_key(Modifiers::NONE, key);
            if pressed(Key::ArrowDown) {
                to = at.saturating_sub(1);
            } else if pressed(Key::ArrowUp) {
                to = (at + 1).min(lines.len() - 1);
            } else if pressed(Key::Home) {
                to = lines.len() - 1;
            } else if pressed(Key::End) {
                to = 0;
            }
        });
        if to != at {
            let to = lines[to];
            self.selected = Some(to);
            self.rows.reveal(to);
            ctx.memory_mut(|memory| memory.request_focus(row_id(to)));
            ctx.request_repaint();
        }
    }
}

/// The same wherever the row is drawn, so that focus finds it.
fn row_id(job: JobRecordId) -> egui::Id {
    egui::Id::unique(("job", job))
}

/// Moves the keyboard's focus from `button`, which is about to go, to the row
/// of `job`. A click by mouse moves none.
fn hand_back(button: &Response, job: JobRecordId) {
    if button.has_focus() {
        let ctx = &button.ctx;
        ctx.memory_mut(|memory| memory.request_focus(row_id(job)));
    }
}

/// What to select to see where `job` came from: its Node, or its Shot or Cue if
/// the Node is gone, or nothing if that is gone too.
fn destination(job: &JobRecord, project: &Project) -> Option<Selection> {
    let owner = job.owner?;
    let from = match job.node {
        Some(node) => Selection::Node { owner, node },
        None => owner.into(),
    };
    Some(from.within(project)).filter(|&to| to != Selection::Nothing)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::legible::tests::assert_legible;
    use studio_core::{
        BlobHash, CacheKey, EditRate, EndpointId, Estimate, FailedTry, FailureKind, Fallback,
        Format, JobFailure, NodeId, ShotId, Storyboard, Timeline,
    };

    /// A Job in `state` that its Provider took, of $0.10.
    pub(super) fn job(id: u64, state: JobState) -> JobRecord {
        JobRecord {
            cloning: None,
            analysis: None,
            id: JobRecordId(id),
            owner: Some(ShotId(1).into()),
            node: Some(NodeId(1)),
            key: CacheKey(BlobHash::of(&id.to_le_bytes())),
            endpoint: EndpointId("test/one".to_owned()),
            ran_on: EndpointId("test/one".to_owned()),
            fallback: None,
            state,
            job: None,
            est_cost: Estimate::exactly(Usd::from_cents(10)),
            actual_cost_usd: None,
            created_at: Timestamp(1),
            submitted_at: Some(Timestamp(2)),
            cancel_requested_at: None,
            finished_at: None,
            error: None,
            dismissed: false,
        }
    }

    #[test]
    fn a_second_ask_waits_for_the_answer_to_the_first() {
        let mut panel = JobsPanel::default();
        let cancel = Ask::Cancel(JobRecordId(1));
        assert!(panel.asking(cancel));
        assert!(!panel.asking(cancel));
        assert!(panel.asking(Ask::Cancel(JobRecordId(2))));

        panel.answered(cancel);
        assert!(panel.asking(cancel));
    }

    pub(crate) fn project() -> Project {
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
            timeline: Timeline::default(),
            routing_policy: Default::default(),
        }
    }

    /// The panel in a window of its own, drawn without a screen.
    struct Window {
        ctx: egui::Context,
        panel: JobsPanel,
        project: Project,
        now: Timestamp,
        /// How long until egui wants another frame.
        next: Duration,
    }

    impl Window {
        fn of(jobs: Vec<JobRecord>) -> Window {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx);
            legible::install(&ctx);
            let mut panel = JobsPanel::default();
            panel.listed(jobs);
            let mut window = Window {
                ctx,
                panel,
                project: project(),
                now: Timestamp(1),
                next: Duration::ZERO,
            };
            // egui measures its fonts, and the rows, before all is in place.
            for _ in 0..3 {
                window.frame(Vec::new());
            }
            window
        }

        /// Draws a frame with `events` as its input, and returns each text in
        /// view with the height it starts at.
        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, f32)> {
            let mut texts = Vec::new();
            for clipped in self.shapes(events) {
                if let egui::Shape::Text(text) = &clipped.shape {
                    texts.push((text.galley.text().to_owned(), text.pos.y));
                }
            }
            texts
        }

        /// Draws a frame with `events` as its input.
        fn shapes(&mut self, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
            let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(320.0, 480.0));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let (panel, project, now) = (&mut self.panel, &self.project, self.now);
            let mut drawn = self.ctx.run_ui(input, |ui| {
                panel.show(ui, project, now);
            });
            // No screen, so no textures to keep.
            drawn.textures_delta.clear();
            self.next = drawn.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            std::mem::take(&mut drawn.shapes)
        }

        fn job(&mut self, job: &JobRecord) {
            self.panel.ledger.updated(job);
        }
    }

    /// Jobs 1 to `last`, each on an Endpoint named after it.
    fn many(last: u64) -> Vec<JobRecord> {
        (1..=last).map(numbered).collect()
    }

    fn numbered(id: u64) -> JobRecord {
        JobRecord {
            ran_on: EndpointId(format!("test/{id}")),
            ..job(id, JobState::Succeeded)
        }
    }

    fn at(texts: &[(String, f32)], text: &str) -> Option<f32> {
        texts.iter().find(|(is, _)| is == text).map(|&(_, y)| y)
    }

    fn wheel(points: f32) -> egui::Event {
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -points),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn only_the_rows_in_view_are_drawn_however_many_there_are() {
        let mut few = Window::of(many(50));
        let mut thousands = Window::of(many(20_000));

        let (few, thousands) = (few.frame(Vec::new()), thousands.frame(Vec::new()));

        assert!(at(&thousands, "test/20000").is_some(), "the newest on top");
        assert!(at(&thousands, "test/1").is_none());
        assert_eq!(few.len(), thousands.len(), "as much work for either");
    }

    #[test]
    fn a_scrolled_list_and_its_selection_stay_when_new_jobs_arrive() {
        let mut window = Window::of(many(200));
        let over_list = egui::Event::PointerMoved(egui::pos2(100.0, 300.0));
        window.frame(vec![over_list, wheel(2_000.0)]);
        let mut texts = Vec::new();
        for _ in 0..60 {
            texts = window.frame(Vec::new());
        }
        let (seen, y) = (texts.iter())
            .find(|(text, y)| text.starts_with("test/") && *y > 200.0)
            .cloned()
            .unwrap();
        let id: u64 = seen["test/".len()..].parse().unwrap();
        assert!(id < 190, "it did not scroll: {seen}");
        window.panel.selected = Some(JobRecordId(id));
        // The selected row holds more, which moves only what is below it.
        window.frame(Vec::new());
        window.frame(Vec::new());

        for new in 201..=205 {
            window.job(&numbered(new));
            window.frame(Vec::new());
        }
        let texts = window.frame(Vec::new());

        let now = at(&texts, &seen).expect("it is still in view");
        assert!((now - y).abs() < 1.0, "it moved from {y} to {now}");
        assert_eq!(window.panel.selected, Some(JobRecordId(id)));
        assert!(at(&texts, "test/205").is_none());
    }

    #[test]
    fn the_keyboard_steps_through_the_list_and_takes_the_view_along() {
        let mut window = Window::of(many(20_000));
        let focus = |window: &Window| window.ctx.memory(|memory| memory.focused());
        let newest = row_id(JobRecordId(20_000));
        (window.ctx).memory_mut(|memory| memory.request_focus(newest));
        window.frame(Vec::new());
        window.frame(Vec::new());
        let mut press = |key| {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            window.frame(vec![event]);
            // The view follows, and the row there is measured.
            window.frame(Vec::new());
            window.frame(Vec::new());
            let texts = window.frame(Vec::new());
            let job = window.panel.selected.expect("it selects as it goes");
            assert_eq!(focus(&window), Some(row_id(job)));
            assert!(
                at(&texts, &format!("test/{}", job.0)).is_some(),
                "out of view"
            );
            job.0
        };

        assert_eq!(press(Key::ArrowDown), 19_999);
        assert_eq!(press(Key::ArrowDown), 19_998);
        assert_eq!(press(Key::ArrowUp), 19_999);
        assert_eq!(press(Key::End), 1);
        assert_eq!(press(Key::ArrowUp), 2);
        assert_eq!(press(Key::Home), 20_000);
    }

    #[test]
    fn a_list_at_its_top_shows_a_new_job_on_top() {
        let mut window = Window::of(many(200));

        window.job(&numbered(201));
        let texts = window.frame(Vec::new());

        assert!(at(&texts, "test/201").unwrap() < at(&texts, "test/200").unwrap());
    }

    #[test]
    fn a_cancel_that_is_on_its_way_can_not_be_asked_for_again() {
        let mut window = Window::of(vec![job(1, JobState::Submitted)]);
        let texts = window.frame(Vec::new());
        assert!(at(&texts, "In progress").is_some());
        assert!(at(&texts, "Cancel").is_some());

        assert!(window.panel.asking(Ask::Cancel(JobRecordId(1))));
        let texts = window.frame(Vec::new());
        assert!(at(&texts, "Cancelling").is_some());
        assert!(at(&texts, "Cancel").is_none());

        // The engine agreed, and the Provider is yet to answer.
        let mut asked = job(1, JobState::Submitted);
        asked.cancel_requested_at = Some(Timestamp(3));
        window.job(&asked);
        window.panel.answered(Ask::Cancel(JobRecordId(1)));
        let texts = window.frame(Vec::new());
        assert!(at(&texts, "Cancelling").is_some());
        assert!(at(&texts, "Cancel").is_none());
    }

    #[test]
    fn every_text_is_legible_on_a_plain_a_hovered_and_the_selected_row() {
        let told = JobFailure::new(FailureKind::Unavailable, "503");
        let mut waiting = job(2, JobState::Submitted);
        waiting.error = Some(told.clone());
        let mut failed = job(3, JobState::Failed);
        failed.error = Some(told.clone());
        failed.fallback = Some(Fallback {
            voice_references: None,
            references: None,
            camera: None,
            chosen: EndpointId("test/zero".to_owned()),
            ran_on: EndpointId("test/one".to_owned()),
            other_model: None,
            tried: vec![FailedTry {
                endpoint: EndpointId("test/zero".to_owned()),
                error: told,
            }],
            changed: Vec::new(),
        });
        let unknown = job(1, JobState::Unknown);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            for one in [&unknown, &waiting, &failed] {
                for (hovered, selected) in [(false, false), (true, false), (false, true)] {
                    let mut window = Window::of(vec![one.clone()]);
                    window.project.routing_policy.budget = Some(Usd::ZERO);
                    window.ctx.set_theme(theme);
                    window.panel.selected = selected.then_some(one.id);
                    if hovered {
                        let over = egui::Event::PointerMoved(egui::pos2(200.0, 160.0));
                        window.frame(vec![over]);
                    }
                    window.frame(Vec::new());
                    window.frame(Vec::new());
                    let shapes = window.shapes(Vec::new());
                    let when = format!("{theme:?}, hovered {hovered}, selected {selected}");
                    assert_legible(&window.ctx, shapes, &when);
                }
            }
        }
    }

    #[test]
    fn a_time_follows_the_clock_and_asks_for_a_frame_only_when_it_changes() {
        let mut window = Window::of(vec![job(1, JobState::Succeeded)]);
        assert!(at(&window.frame(Vec::new()), "just now").is_some());
        assert_eq!(window.next, Duration::from_mins(1), "nothing else moves");

        window.now = Timestamp(1 + 5 * 60_000 + 20_000);

        assert!(at(&window.frame(Vec::new()), "5 min ago").is_some());
        assert_eq!(window.next, Duration::from_secs(40));
    }
}
