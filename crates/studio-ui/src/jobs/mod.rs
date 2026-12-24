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
use studio_core::{JobRecord, JobRecordId, JobState, Project, ProjectId, Timestamp, Usd};

use crate::Panel;
use crate::outside::{BRIEF, FULL};
use crate::selection::Selection;
use ledger::{Ledger, Listing};
use rows::Rows;

/// What the user asks the engine to do with a Job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    Cancel(JobRecordId),
    Dismiss(JobRecordId),
}

impl Ask {
    /// The API command that asks for this in `project`.
    pub(crate) fn command(self, project: ProjectId) -> Command {
        match self {
            Ask::Cancel(job) => Command::CancelJob { project, job },
            Ask::Dismiss(job) => Command::DismissJob { project, job },
        }
    }

    fn job(self) -> JobRecordId {
        match self {
            Ask::Cancel(job) | Ask::Dismiss(job) => job,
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
    /// The Jobs the engine was asked about and has not answered for.
    asked: BTreeSet<JobRecordId>,
}

impl JobsPanel {
    /// Takes in an event of the open project.
    pub(crate) fn event(&mut self, event: &Event) {
        if let Event::JobUpdated { job, .. } = event {
            self.ledger.updated(job);
        }
    }

    /// The engine listed every Job.
    pub(crate) fn listed(&mut self, jobs: Vec<JobRecord>) {
        self.ledger.listed(jobs);
    }

    pub(crate) fn list_refused(&mut self) {
        self.ledger.refused();
    }

    /// The Jobs are being listed again.
    pub(crate) fn listing(&mut self) {
        self.ledger.asked();
    }

    /// `ask` is on its way to the engine. Says whether it should be: a second
    /// one for the same Job, before the first is answered, should not.
    pub(crate) fn asking(&mut self, ask: Ask) -> bool {
        self.asked.insert(ask.job())
    }

    /// The engine answered what it was asked about `job`. What came of it is
    /// in the ledger, whose event came first.
    pub(crate) fn answered(&mut self, job: JobRecordId) {
        self.asked.remove(&job);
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
            ui.colored_label(words::warning(ui.visuals()), warning);
        }
    }

    fn list(&mut self, ui: &mut Ui, project: &Project, now: Timestamp, out: &mut Outcome) {
        ui.spacing_mut().item_spacing.y = 2.0;
        let bar = ui.spacing().scroll.allocated_width();
        let width = ui.available_width() - bar;
        let newest_first = self.ledger.jobs().iter().rev().map(|job| job.id);
        let stack = self.rows.stack(newest_first, width);
        let mut area = egui::ScrollArea::vertical()
            .id_salt("jobs")
            .auto_shrink([false, false]);
        if let Some(offset) = self.rows.scroll_to(&stack) {
            area = area.vertical_scroll_offset(offset);
        }
        let mut stale = Duration::MAX;
        let count = self.ledger.jobs().len();
        let shown = area.show_viewport(ui, |ui, view| {
            ui.set_height(stack.height());
            let origin = ui.max_rect().min;
            for at in stack.within(view.min.y, view.max.y) {
                let (top, bottom) = stack.span(at);
                let rect = Rect::from_min_size(origin + vec2(0.0, top), vec2(width, bottom - top));
                let job = self.ledger.jobs()[count - 1 - at].clone();
                let (height, changes) = self.row(ui, rect, &job, project, now, out);
                stale = stale.min(changes);
                if self.rows.measured(job.id, height) {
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

    /// Draws `job` at `rect`. Returns how high it came out, and when its time
    /// will read otherwise.
    fn row(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        job: &JobRecord,
        project: &Project,
        now: Timestamp,
        out: &mut Outcome,
    ) -> (f32, Duration) {
        let selected = self.selected == Some(job.id);
        let asked = self.asked.contains(&job.id);
        let state = words::state(job, asked);
        let shot = words::shot(job, project);
        let cost = words::cost(job);
        let (time, changes) = words::ago(job.created_at, now);

        // Before what it holds, whose buttons then take their clicks first.
        let row = ui.interact(rect, row_id(job.id), Sense::click());
        row.widget_info(|| {
            let ran_on = &job.ran_on;
            let label = format!(
                "Job {}: {state}, {shot}, {ran_on}, {time}, {cost}",
                job.id.0
            );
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
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.painter().hline(rect.x_range(), rect.bottom(), line);
        if row.has_focus() {
            let stroke = ui.visuals().widgets.active.fg_stroke;
            let inside = egui::StrokeKind::Inside;
            ui.painter().rect_stroke(card, 3.0, stroke, inside);
        }

        let inner = UiBuilder::new()
            .id_salt(job.id)
            .max_rect(rect.shrink2(vec2(6.0, 5.0)));
        let mut inner = ui.new_child(inner);
        let ui = &mut inner;
        ui.style_mut().interaction.selectable_labels = false;
        let go_to = destination(job, project);
        let colour = if selected {
            // The one colour that reads well on the selection's.
            let on_selection = ui.visuals().selection.stroke.color;
            ui.visuals_mut().override_text_color = Some(on_selection);
            on_selection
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
            |ui| ui.label(&shot),
            |ui| {
                if let Some(to) = go_to {
                    let label = format!("Go to Shot {shot} of Job {}", job.id.0);
                    if action(ui, "Go to Shot", &label).clicked() {
                        out.select = Some(to);
                    }
                }
            },
        );
        ui.add(Label::new(job.ran_on.to_string()).truncate());
        ui.label(RichText::new(&cost).text_style(TextStyle::Monospace));
        self.remarks(ui, job, project, selected);
        self.actions(ui, job, out);

        self.keys(&row, job.id);
        (inner.min_rect().height() + 10.0, changes)
    }

    /// What there is to say of `job` beneath its facts: all of it if it is
    /// selected.
    fn remarks(&self, ui: &mut Ui, job: &JobRecord, project: &Project, selected: bool) {
        let asked = self.asked.contains(&job.id);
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
            let gone = matches!(destination(job, project), Some(Selection::Shot(_)));
            let node = match job.node {
                Some(_) if gone => "Its Node was deleted.".to_owned(),
                Some(node) if job.shot.is_some() => format!("For Node {node}."),
                _ => String::new(),
            };
            let known = job.job.as_ref().map_or_else(String::new, |job| {
                let id = crate::outside::excerpt(&job.0, BRIEF);
                format!(" Its Provider knows it as {id}.")
            });
            let facts = format!("Job {}. {node}{known}", job.id.0);
            ui.add(Label::new(RichText::new(facts).small()).selectable(true));
        }
    }

    /// The buttons of `job`, if there is anything to do about it.
    fn actions(&mut self, ui: &mut Ui, job: &JobRecord, out: &mut Outcome) {
        let id = job.id;
        let asked = self.asked.contains(&id);
        if job.state.is_going() && job.cancel_requested_at.is_none() && !asked {
            let label = format!("Cancel Job {}", id.0);
            let button =
                action(ui, "Cancel", &label).on_hover_text("Its Provider may bill it all the same");
            if button.clicked() {
                out.ask = Some(Ask::Cancel(id));
                hand_back(&button, id);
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
                hand_back(&dismiss, id);
            }
            if keep.clicked() {
                hand_back(&keep, id);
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
        let jobs = self.ledger.jobs();
        let Ok(at) = jobs.binary_search_by_key(&job, |job| job.id) else {
            return;
        };
        let mut to = at;
        ctx.input_mut(|input| {
            let mut pressed = |key| input.consume_key(Modifiers::NONE, key);
            if pressed(Key::ArrowDown) {
                to = at.saturating_sub(1);
            } else if pressed(Key::ArrowUp) {
                to = (at + 1).min(jobs.len() - 1);
            } else if pressed(Key::Home) {
                to = jobs.len() - 1;
            } else if pressed(Key::End) {
                to = 0;
            }
        });
        if to != at {
            let to = jobs[to].id;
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

/// What to select to see where `job` came from: its Node, or its Shot if the
/// Node is gone, or nothing if that is gone too.
fn destination(job: &JobRecord, project: &Project) -> Option<Selection> {
    let shot = job.shot?;
    let from = match job.node {
        Some(node) => Selection::Node { shot, node },
        None => Selection::Shot(shot),
    };
    Some(from.within(project)).filter(|&to| to != Selection::Nothing)
}

/// A small button that a screen reader, and a test, can tell from the same
/// button on another row by `label`.
fn action(ui: &mut Ui, text: &str, label: &str) -> Response {
    let response = ui.small_button(text);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::{
        BlobHash, CacheKey, EditRate, EndpointId, Estimate, FailedTry, FailureKind, Fallback,
        Format, JobFailure, NodeId, ShotId, Storyboard, Timeline,
    };

    /// A Job in `state` that its Provider took, of $0.10.
    pub(super) fn job(id: u64, state: JobState) -> JobRecord {
        JobRecord {
            id: JobRecordId(id),
            shot: Some(ShotId(1)),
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

        panel.answered(JobRecordId(1));
        assert!(panel.asking(cancel));
    }

    fn project() -> Project {
        Project {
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
        window.panel.answered(JobRecordId(1));
        let texts = window.frame(Vec::new());
        assert!(at(&texts, "Cancelling").is_some());
        assert!(at(&texts, "Cancel").is_none());
    }

    /// How much lighter one colour is than the other, as WCAG 2 has it.
    fn contrast(one: Color32, other: Color32) -> f32 {
        let light = |colour| {
            let colour = egui::Rgba::from(colour);
            0.2126 * colour.r() + 0.7152 * colour.g() + 0.0722 * colour.b() + 0.05
        };
        let (one, other) = (light(one), light(other));
        one.max(other) / one.min(other)
    }

    /// Each text drawn, with its colour and that of what is behind it.
    fn drawn_colours(window: &mut Window) -> Vec<(String, Color32, Color32)> {
        let shapes = window.shapes(Vec::new());
        let mut behind = vec![(
            Rect::EVERYTHING,
            window.ctx.global_style().visuals.panel_fill,
        )];
        let mut texts = Vec::new();
        for clipped in shapes {
            match clipped.shape {
                egui::Shape::Rect(rect) if rect.fill != Color32::TRANSPARENT => {
                    let at = rect.rect.center();
                    let under = behind.iter().rev().find(|(area, _)| area.contains(at));
                    behind.push((rect.rect, under.unwrap().1.blend(rect.fill)));
                }
                egui::Shape::Text(text) => {
                    let at = text.pos + text.galley.size() / 2.0;
                    let under = behind.iter().rev().find(|(area, _)| area.contains(at));
                    let colour = text.override_text_color.unwrap_or_else(|| {
                        match text.galley.job.sections[0].format.color {
                            Color32::PLACEHOLDER => text.fallback_color,
                            colour => colour,
                        }
                    });
                    let said = text.galley.text().to_owned();
                    texts.push((said, colour, under.unwrap().1));
                }
                _ => {}
            }
        }
        texts
    }

    #[test]
    fn every_text_is_legible_on_a_plain_a_hovered_and_the_selected_row() {
        let told = JobFailure::new(FailureKind::Unavailable, "503");
        let mut waiting = job(2, JobState::Submitted);
        waiting.error = Some(told.clone());
        let mut failed = job(3, JobState::Failed);
        failed.error = Some(told.clone());
        failed.fallback = Some(Fallback {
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
                    for (text, colour, behind) in drawn_colours(&mut window) {
                        let contrast = contrast(colour, behind);
                        assert!(
                            contrast >= 4.5,
                            "{contrast:.1} for “{text}”, {colour:?} on {behind:?}, {theme:?}, \
                             hovered {hovered}, selected {selected}"
                        );
                    }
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
