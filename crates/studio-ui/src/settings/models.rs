//! The Models page: the local Models this version knows, what their weights
//! take on this disk, and downloading, verifying and deleting them (ADR-0023,
//! ADR-0035).
//!
//! What a build's row shows is what the engine last said of it. Its events
//! are the truth while something is going on, so a download goes on being
//! shown whoever started it and whether or not the page was open. An answer to
//! a request, or a list, may arrive late, so it counts only for a build the
//! engine has said nothing of since it was asked for.
//!
//! The engine doesn't announce everything: a Job that takes up a Model, or
//! another program that downloads one, is found only by looking. So the page
//! asks for the list again every [`LOOK_AGAIN`] while it is on screen.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use egui::{CollapsingHeader, Id, ProgressBar, Response, RichText, Ui};
use studio_core::api::{Command, EngineEvent, Reply};
use studio_core::{
    EndpointId, Error, Licence, ModelId, ModelState, ModelStatus, OutputRights, WeightFailure,
    WeightManifest,
};

use super::Send;
use super::parts::{Asked, ended, named, told, waiting};
use crate::client::Ticket;
use crate::node_graph::ERROR;

/// How old the list may get while the page is on screen.
const LOOK_AGAIN: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct ModelsPage {
    /// A row for each build heard of; once `looked` is set, all there are, in
    /// the engine's order.
    rows: Vec<Row>,
    /// When the last list came, or why it didn't was told.
    looked: Option<Instant>,
    /// The list that was asked for and has not come.
    listing: Option<Asked>,
    /// Why the last list did not come.
    trouble: Option<String>,
    /// How many times the engine has announced something.
    heard: u64,
}

/// One build of a Model, and what is going on with it.
struct Row {
    status: ModelStatus,
    /// What [`ModelsPage::heard`] was when the engine last spoke of it.
    heard: u64,
    /// What the user asked for that has not been answered.
    asked: Option<(Asked, Act)>,
    question: Option<Question>,
    /// The last thing done to it was a verification, which found nothing.
    sound: bool,
    speed: Speed,
    /// What went wrong with the last thing the user asked for here.
    trouble: Option<String>,
    focus: Focus,
}

/// What the user asks of the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Download { accept_licences: bool },
    Cancel,
    Verify,
    Delete,
}

/// What the user is asked before something is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Question {
    /// Whether they accept the licences.
    Licence,
    Delete,
}

/// A button of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Download,
    Cancel,
    Verify,
    Delete,
    /// The answer to a question that does nothing.
    No,
    Yes,
}

/// What the user did in a row.
enum Did {
    Act(Act),
    Ask(Question),
    /// Not do what they were asked about.
    Refuse,
}

impl ModelsPage {
    /// Asks for every Model, unless that is under way.
    pub(super) fn ask(&mut self, send: &mut Send<'_>) {
        if self.listing.is_none() {
            self.listing = Some(self.asked(send(Command::ListModels)));
        }
    }

    pub(super) fn event(&mut self, event: &EngineEvent) {
        let EngineEvent::ModelUpdated { status } = event else {
            return;
        };
        self.heard += 1;
        let heard = self.heard;
        let known = (self.rows.iter_mut()).find(|row| row.endpoint() == &status.manifest.endpoint);
        match known {
            Some(row) => {
                row.update(status.clone(), Instant::now());
                row.heard = heard;
            }
            None => self.rows.push(Row::new(status.clone(), heard)),
        }
    }

    pub(super) fn answered(&mut self, ticket: Ticket, result: Result<Reply, Error>) {
        if let Some(asked) = self.listing.take_if(|asked| asked.ticket == ticket) {
            self.looked = Some(Instant::now());
            self.trouble = None;
            match result {
                Ok(Reply::Models { models }) => self.list(asked, models),
                Ok(_) => {}
                Err(error) => self.trouble = Some(told("Not listed", &error)),
            }
            return;
        }
        for row in &mut self.rows {
            if let Some((asked, act)) = row.asked.take_if(|(asked, _)| asked.ticket == ticket) {
                row.answered(asked, act, result);
                return;
            }
        }
    }

    /// Whether a Model is being deleted.
    pub(super) fn is_changing(&self) -> bool {
        let mut rows = self.rows.iter();
        rows.any(|row| matches!(row.asked, Some((_, Act::Delete))))
    }

    /// Takes the page as left: nothing asked is still there when the user
    /// comes back. What is under way goes on.
    pub(super) fn leave(&mut self) {
        self.refuse();
        for row in &mut self.rows {
            row.focus = Focus::default();
        }
    }

    /// Answers every question with no, and says whether there was one.
    pub(super) fn refuse(&mut self) -> bool {
        let mut any = false;
        for row in &mut self.rows {
            any |= row.refuse();
        }
        any
    }

    pub(super) fn show(&mut self, ui: &mut Ui, send: &mut Send<'_>) {
        ui.label(
            "Models that run on this machine. Their files are downloaded once and shared by all \
             your projects.",
        );
        if let Some(looked) = self.looked {
            if self.trouble.is_none() {
                self.summary(ui);
            }
            // Waking up later is enough: what the engine announces wakes the
            // UI by itself.
            let left = LOOK_AGAIN.saturating_sub(looked.elapsed());
            if left.is_zero() {
                self.ask(send);
            } else {
                ui.ctx().request_repaint_after(left);
            }
        } else if self.listing.is_some() {
            waiting(ui, "Looking at what is downloaded.");
        }
        if let Some(trouble) = &self.trouble {
            ui.colored_label(ui.visuals().warn_fg_color, trouble);
        }
        ui.add_space(8.0);

        let mut models: Vec<ModelId> = Vec::new();
        for row in &self.rows {
            if !models.contains(&row.status.manifest.model) {
                models.push(row.status.manifest.model.clone());
            }
        }
        for model in &models {
            ui.group(|ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(&model.0).strong());
                for index in 0..self.rows.len() {
                    if self.rows[index].status.manifest.model != *model {
                        continue;
                    }
                    ui.separator();
                    let stays = self.stays(index);
                    let heard = self.heard;
                    self.rows[index].show(ui, stays, |command| Asked {
                        ticket: send(command),
                        heard,
                    });
                }
            });
            ui.add_space(4.0);
        }
    }

    /// What all of it takes, or that there is nothing.
    fn summary(&self, ui: &mut Ui) {
        if self.rows.is_empty() {
            ui.add_space(8.0);
            ui.label("This version of Creative Studio has no Models that run on this machine.");
            ui.weak("The Models of a Provider need no download, only your key for it.");
            return;
        }
        let there = self.rows.iter().filter(|row| row.status.disk_use > 0);
        let there: Vec<&ModelStatus> = there.map(|row| &row.status).collect();
        let total = size(there.iter().map(|status| status.disk_use).sum());
        // The engine counts a file for each Model that has it.
        let shared = there.iter().enumerate().any(|(index, status)| {
            let mut others = there[index + 1..].iter();
            others.any(|other| other.manifest.shares_a_file_with(&status.manifest))
        });
        ui.label(if shared {
            format!("On this disk: {total} at most, as some of them share files.")
        } else {
            format!("On this disk: {total}.")
        });
    }

    /// How much of the files of the row at `index` stays when it is deleted,
    /// as another Model that is all there needs them.
    fn stays(&self, index: usize) -> u64 {
        let others = self.rows.iter().enumerate();
        let whole: Vec<&WeightManifest> = others
            .filter(|(other, row)| *other != index && row.is_whole())
            .map(|(_, row)| &row.status.manifest)
            .collect();
        let needed = |hash| {
            let mut files = whole.iter().flat_map(|manifest| &manifest.files);
            files.any(|file| file.sha256 == hash)
        };
        let files = self.rows[index].status.manifest.files.iter();
        files
            .filter(|file| needed(file.sha256))
            .map(|file| file.size)
            .sum()
    }

    /// Takes in the list `asked` for: which builds there are, in order, and
    /// how each stands unless the engine has announced it since.
    fn list(&mut self, asked: Asked, models: Vec<ModelStatus>) {
        let mut before = std::mem::take(&mut self.rows);
        for status in models {
            let endpoint = &status.manifest.endpoint;
            let known = before.iter().position(|row| row.endpoint() == endpoint);
            self.rows.push(match known {
                Some(index) => {
                    let mut row = before.swap_remove(index);
                    row.apply(asked, status);
                    row
                }
                None => Row::new(status, 0),
            });
        }
    }

    fn asked(&self, ticket: Ticket) -> Asked {
        Asked {
            ticket,
            heard: self.heard,
        }
    }
}

impl Row {
    fn new(status: ModelStatus, heard: u64) -> Row {
        let mut row = Row {
            status: status.clone(),
            heard,
            asked: None,
            question: None,
            sound: false,
            speed: Speed::default(),
            trouble: None,
            focus: Focus::default(),
        };
        row.update(status, Instant::now());
        row
    }

    fn endpoint(&self) -> &EndpointId {
        &self.status.manifest.endpoint
    }

    /// Whether every file is there.
    fn is_whole(&self) -> bool {
        let state = self.status.state;
        matches!(state, ModelState::Downloaded | ModelState::Verifying { .. })
    }

    fn answered(&mut self, asked: Asked, act: Act, result: Result<Reply, Error>) {
        match result {
            Ok(Reply::ModelUpdated { status }) => self.apply(asked, status),
            Ok(_) => {}
            // It ended just before.
            Err(Error::ModelDownloadNotRunning { .. })
                if !matches!(self.status.state, ModelState::Downloading { .. }) => {}
            Err(error) => self.trouble = Some(act.refused(&error)),
        }
    }

    /// Shows `status`, the answer to what was `asked`, unless the engine has
    /// announced newer since.
    fn apply(&mut self, asked: Asked, status: ModelStatus) {
        if self.heard <= asked.heard {
            self.update(status, Instant::now());
        }
    }

    fn update(&mut self, status: ModelStatus, now: Instant) {
        let before = std::mem::replace(&mut self.status, status);
        let ModelStatus {
            state,
            in_use,
            last_failure,
            ..
        } = &self.status;
        match state {
            ModelState::Downloading { received, .. } => self.speed.note(*received, now),
            _ => self.speed = Speed::default(),
        }
        let moved = std::mem::discriminant(state) != std::mem::discriminant(&before.state);
        if moved {
            self.sound = matches!(before.state, ModelState::Verifying { .. })
                && *state == ModelState::Downloaded
                && last_failure.is_none();
        }
        if moved || *in_use != before.in_use {
            self.trouble = None;
        }
        if self
            .question
            .is_some_and(|question| !self.may_ask(question))
        {
            self.refuse();
        }
    }

    /// Whether `question` still makes sense.
    fn may_ask(&self, question: Question) -> bool {
        let ModelStatus {
            state,
            disk_use,
            in_use,
            licences_to_accept,
            ..
        } = &self.status;
        match question {
            Question::Licence => {
                *state == ModelState::NotDownloaded && !licences_to_accept.is_empty()
            }
            Question::Delete => {
                let still = matches!(state, ModelState::NotDownloaded | ModelState::Downloaded);
                still && *disk_use > 0 && !in_use
            }
        }
    }

    /// Answers the question with no, if there is one.
    fn refuse(&mut self) -> bool {
        let Some(question) = self.question.take() else {
            return false;
        };
        self.focus.move_to(match question {
            Question::Licence => Control::Download,
            Question::Delete => Control::Delete,
        });
        true
    }

    /// Draws the build. `ask` sends what the user asks of it. `stays` is how
    /// much of it deleting it would leave.
    fn show(&mut self, ui: &mut Ui, stays: u64, ask: impl FnOnce(Command) -> Asked) {
        let endpoint = self.endpoint().clone();
        let did = ui.push_id(&endpoint.0, |ui| self.contents(ui, stays)).inner;
        match did {
            None => return,
            Some(Did::Ask(question)) => {
                self.question = Some(question);
                self.focus.move_to(Control::No);
            }
            Some(Did::Refuse) => {
                self.refuse();
            }
            Some(Did::Act(act)) => {
                self.question = None;
                self.trouble = None;
                self.focus.move_to(act.next());
                self.asked = Some((ask(act.command(endpoint)), act));
            }
        }
        ui.ctx().request_repaint();
    }

    fn contents(&mut self, ui: &mut Ui, stays: u64) -> Option<Did> {
        ui.label(&self.endpoint().0);
        ui.label(format!(
            "Size {}, of which {} on this disk. From {}.",
            size(self.status.manifest.size()),
            size(self.status.disk_use),
            hosts(&self.status.manifest),
        ));
        if self.question != Some(Question::Licence) {
            for (licence, rights) in licences(&self.status.manifest) {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Licence:");
                    ui.hyperlink_to(&licence.name, &licence.url);
                    ui.label(allowed(rights));
                });
            }
        }
        files(ui, &self.status.manifest);
        self.standing(ui);

        let mut buttons = Buttons::default();
        let did = match self.question {
            Some(Question::Licence) => self.ask_for_licence(ui, &mut buttons),
            Some(Question::Delete) => self.ask_to_delete(ui, &mut buttons, stays),
            None => self.offer(ui, &mut buttons, stays),
        };
        self.focus.follow(ui, &buttons);
        // Below the buttons, which so stay where they are.
        self.failures(ui);
        did
    }

    /// How the build stands. The first word of each line tells it; colour only
    /// repeats that.
    fn standing(&self, ui: &mut Ui) {
        let ModelStatus {
            manifest,
            state,
            disk_use,
            in_use,
            ..
        } = &self.status;
        match *state {
            ModelState::NotDownloaded if *disk_use > 0 => {
                ui.label(format!(
                    "Partly downloaded: {} of {}. A download goes on from there.",
                    size(*disk_use),
                    size(manifest.size())
                ));
            }
            ModelState::NotDownloaded => {
                ui.label("Not downloaded.");
            }
            ModelState::Downloading { received, total } => {
                let speed = self.speed.per_second();
                let speed = speed.map_or(String::new(), |speed| format!(", {}/s", size(speed)));
                progress(ui, "Downloading", received, total, &speed);
            }
            ModelState::Verifying { checked, total } => {
                progress(ui, "Verifying", checked, total, "");
            }
            ModelState::Downloaded if self.sound => {
                ui.label("Downloaded, and verified: every file is the one it should be.");
            }
            ModelState::Downloaded => {
                ui.label("Downloaded.");
            }
        }
        let idle = matches!(state, ModelState::NotDownloaded | ModelState::Downloaded);
        if *in_use && idle {
            ui.label(
                "In use on this machine, so it can't be verified or deleted until that is over.",
            );
        }
    }

    /// What went wrong with it, and what the user can do about that.
    fn failures(&self, ui: &mut Ui) {
        let warn = ui.visuals().warn_fg_color;
        if let Some(failure) = &self.status.last_failure {
            let color = if is_unsound(failure) { ERROR } else { warn };
            let failure = format!(
                "Failed: {} {}",
                ended(&failure.to_string()),
                advice(failure)
            );
            ui.colored_label(color, failure);
        }
        if let Some(trouble) = &self.trouble {
            ui.colored_label(warn, trouble);
        }
    }

    /// What can be done with the build as it stands.
    fn offer(&self, ui: &mut Ui, buttons: &mut Buttons, stays: u64) -> Option<Did> {
        let ModelStatus {
            manifest,
            state,
            disk_use,
            in_use,
            licences_to_accept,
            last_failure,
        } = &self.status;
        let endpoint = &manifest.endpoint;
        let idle = self.asked.is_none();
        let mut did = None;
        ui.horizontal(|ui| {
            match state {
                ModelState::NotDownloaded => {
                    let (text, name) = match last_failure {
                        Some(failure) if is_unsound(failure) => {
                            ("Download again", format!("Download again {endpoint}"))
                        }
                        _ if *disk_use > 0 => ("Go on", format!("Go on downloading {endpoint}")),
                        _ => ("Download", format!("Download {endpoint}")),
                    };
                    let (text, download) = if licences_to_accept.is_empty() {
                        let accept_licences = false;
                        (text.to_owned(), Did::Act(Act::Download { accept_licences }))
                    } else {
                        (format!("{text}…"), Did::Ask(Question::Licence))
                    };
                    if buttons.add(ui, Control::Download, idle, &text, &name) {
                        did = Some(download);
                    }
                }
                ModelState::Downloading { .. } => {
                    let name = format!("Cancel the download of {endpoint}");
                    if buttons.add(ui, Control::Cancel, idle, "Cancel", &name) {
                        did = Some(Did::Act(Act::Cancel));
                    }
                }
                ModelState::Verifying { .. } => {}
                ModelState::Downloaded => {
                    let name = format!("Verify {endpoint}");
                    if buttons.add(ui, Control::Verify, idle && !in_use, "Verify", &name) {
                        did = Some(Did::Act(Act::Verify));
                    }
                }
            }
            let kept = *disk_use > 0 && stays >= *disk_use;
            if matches!(state, ModelState::NotDownloaded | ModelState::Downloaded) && *disk_use > 0
            {
                let name = format!("Delete {endpoint}");
                let enabled = idle && !in_use && !kept;
                if buttons.add(ui, Control::Delete, enabled, "Delete…", &name) {
                    did = Some(Did::Ask(Question::Delete));
                }
            }
            if let Some((_, act)) = &self.asked {
                waiting(ui, act.under_way());
            } else if kept {
                ui.weak("Another downloaded Model needs these files.");
            }
        });
        did
    }

    fn ask_for_licence(&self, ui: &mut Ui, buttons: &mut Buttons) -> Option<Did> {
        ui.label("To download this Model you must accept its licence. Read it first:");
        for licence in &self.status.licences_to_accept {
            ui.hyperlink_to(&licence.name, &licence.url);
            for (_, rights) in (licences(&self.status.manifest).into_iter())
                .filter(|(theirs, _)| *theirs == licence)
            {
                ui.label(allowed(rights));
            }
        }
        let accept = "Accept and download";
        let endpoint = self.endpoint();
        let did = Did::Act(Act::Download {
            accept_licences: true,
        });
        ask(
            ui,
            buttons,
            ("Not now", format!("Not now: {endpoint}")),
            (accept, format!("{accept} {endpoint}")),
            did,
        )
    }

    fn ask_to_delete(&self, ui: &mut Ui, buttons: &mut Buttons, stays: u64) -> Option<Did> {
        let frees = size(self.status.disk_use.saturating_sub(stays));
        let rest = match stays {
            0 => String::new(),
            _ => format!(
                " {} stays, as another downloaded Model needs it.",
                size(stays)
            ),
        };
        ui.label(format!(
            "Delete this Model's files? That frees {frees}.{rest} To use it again you would have \
             to download it again."
        ));
        let endpoint = self.endpoint();
        ask(
            ui,
            buttons,
            ("Keep", format!("Keep {endpoint}")),
            ("Delete", format!("Delete {endpoint} for good")),
            Did::Act(Act::Delete),
        )
    }
}

/// The buttons of a question: what each reads and is called. `yes` does `did`.
fn ask(
    ui: &mut Ui,
    buttons: &mut Buttons,
    no: (&str, String),
    yes: (&str, String),
    did: Did,
) -> Option<Did> {
    ui.horizontal(|ui| {
        let refused = buttons.add(ui, Control::No, true, no.0, &no.1);
        let accepted = buttons.add(ui, Control::Yes, true, yes.0, &yes.1);
        match (refused, accepted) {
            (true, _) => Some(Did::Refuse),
            (_, true) => Some(did),
            _ => None,
        }
    })
    .inner
}

impl Act {
    fn command(self, endpoint: EndpointId) -> Command {
        match self {
            Act::Download { accept_licences } => Command::DownloadModel {
                endpoint,
                accept_licences,
            },
            Act::Cancel => Command::CancelModelDownload { endpoint },
            Act::Verify => Command::VerifyModel { endpoint },
            Act::Delete => Command::DeleteModel { endpoint },
        }
    }

    /// The button that takes the place of the one that did this.
    fn next(self) -> Control {
        match self {
            Act::Download { .. } => Control::Cancel,
            Act::Cancel | Act::Delete => Control::Download,
            Act::Verify => Control::Verify,
        }
    }

    fn under_way(self) -> &'static str {
        match self {
            Act::Download { .. } => "Starting the download…",
            Act::Cancel => "Stopping the download…",
            Act::Verify => "Starting the verification…",
            Act::Delete => "Deleting…",
        }
    }

    /// Why the engine didn't do this, and what the user can do.
    fn refused(self, error: &Error) -> String {
        let what = match self {
            Act::Download { .. } => "Not downloaded",
            Act::Cancel => "Not cancelled",
            Act::Verify => "Not verified",
            Act::Delete => "Not deleted",
        };
        if let Error::ModelDownloadNotRunning { .. } = error {
            return format!("{what}: a Run or another program is downloading it. Cancel it there.");
        }
        let what = told(what, error);
        match error {
            Error::WeightsFailed { failure, .. } => format!("{what} {}", advice(failure)),
            _ => what,
        }
    }
}

/// Whether a file was not the one it should be, and so was not kept.
fn is_unsound(failure: &WeightFailure) -> bool {
    match failure {
        WeightFailure::HashMismatch { .. }
        | WeightFailure::WrongSize { .. }
        | WeightFailure::WrongFormat { .. } => true,
        WeightFailure::NoSpace { .. }
        | WeightFailure::Source { .. }
        | WeightFailure::Store { .. } => false,
    }
}

/// What the user can do about `failure`.
fn advice(failure: &WeightFailure) -> String {
    match failure {
        WeightFailure::HashMismatch { .. }
        | WeightFailure::WrongSize { .. }
        | WeightFailure::WrongFormat { .. } => {
            "Download it again. If that fails the same way, its source may have another file now \
             than this version of Creative Studio knows."
                .to_owned()
        }
        WeightFailure::NoSpace { needed, available } => format!(
            "Free {} on that disk, then go on. What was downloaded is kept.",
            size(needed.saturating_sub(*available))
        ),
        WeightFailure::Source { .. } => {
            "Check your connection, or try again later. What was downloaded is kept.".to_owned()
        }
        WeightFailure::Store { .. } => {
            "Check that its disk is there and that you may write to it, then try again.".to_owned()
        }
    }
}

/// `what` is going on, and how far it is.
fn progress(ui: &mut Ui, what: &str, done: u64, total: u64, speed: &str) {
    let part = match total {
        0 => 1.0,
        _ => done as f64 / total as f64,
    };
    // Not 100 % before it is.
    let percent = (part * 100.0).floor();
    ui.label(format!(
        "{what}: {} of {}, {percent} %{speed}",
        size(done),
        size(total)
    ));
    ui.add(ProgressBar::new(part as f32).desired_height(6.0));
}

/// What the licence of a Model says of what it makes.
fn allowed(rights: OutputRights) -> &'static str {
    match rights {
        OutputRights::Commercial => "What it makes may be used for anything, paid work included.",
        OutputRights::NonCommercial => {
            "What it makes may not be used for anything that earns money."
        }
    }
}

/// The licences of the files, with what each allows, each once.
fn licences(manifest: &WeightManifest) -> Vec<(&Licence, OutputRights)> {
    let mut all = Vec::new();
    for file in &manifest.files {
        let licence = (&file.licence, file.output_rights);
        if !all.contains(&licence) {
            all.push(licence);
        }
    }
    all
}

/// The hosts the files come from, each once.
fn hosts(manifest: &WeightManifest) -> String {
    let mut all: Vec<&str> = Vec::new();
    for file in &manifest.files {
        let rest = file.source.split_once("://").map_or("", |(_, rest)| rest);
        let host = rest.split('/').next().unwrap_or_default();
        if !all.contains(&host) {
            all.push(host);
        }
    }
    all.join(" and ")
}

/// Every file, for whoever wants to know.
fn files(ui: &mut Ui, manifest: &WeightManifest) {
    let shown = CollapsingHeader::new("Files").show(ui, |ui| {
        for file in &manifest.files {
            ui.label(format!(
                "{}, {}, {}",
                file.name,
                size(file.size),
                file.format
            ));
            ui.weak(format!("From {}", file.source));
            ui.weak(format!("SHA-256 {}", file.sha256));
            if let Some(from) = &file.converted_from {
                ui.weak(format!(
                    "Converted by us from {}, SHA-256 {}",
                    from.source, from.sha256
                ));
            }
        }
    });
    let name = format!("Files of {}", manifest.endpoint);
    shown.header_response.accessible_name(name);
}

/// `bytes` as people read it, in powers of ten as disks are sold.
fn size(bytes: u64) -> String {
    let mut rest = bytes as f64;
    for unit in ["B", "kB", "MB"] {
        if rest < 999.5 {
            return match unit {
                "B" => format!("{bytes} B"),
                _ => format!("{rest:.0} {unit}"),
            };
        }
        rest /= 1000.0;
    }
    format!("{rest:.1} GB")
}

/// How fast a download has been these last seconds.
#[derive(Default)]
struct Speed {
    seen: VecDeque<(Instant, u64)>,
}

impl Speed {
    /// How far back it looks.
    const WINDOW: Duration = Duration::from_secs(5);
    /// Over less than this it would say little.
    const ENOUGH: Duration = Duration::from_secs(2);
    /// What comes closer together was waiting for the UI to look, so the last
    /// of it is what was received by then.
    const TOGETHER: Duration = Duration::from_millis(50);

    fn note(&mut self, received: u64, now: Instant) {
        let last = self.seen.back_mut();
        match last {
            // It threw away what it had and began again.
            Some((_, before)) if received < *before => self.seen.clear(),
            Some((at, before)) if now.duration_since(*at) < Speed::TOGETHER => {
                *before = received;
                return;
            }
            _ => {}
        }
        self.seen.push_back((now, received));
        while (self.seen.get(1)).is_some_and(|(at, _)| now.duration_since(*at) >= Speed::WINDOW) {
            self.seen.pop_front();
        }
    }

    /// In bytes, if it is known and anything came.
    fn per_second(&self) -> Option<u64> {
        let ((from, before), (to, after)) = (self.seen.front()?, self.seen.back()?);
        let took = to.duration_since(*from);
        let speed = ((after - before) as f64 / took.as_secs_f64()) as u64;
        (took >= Speed::ENOUGH && speed > 0).then_some(speed)
    }
}

/// The buttons a row drew in this frame.
#[derive(Default)]
struct Buttons(Vec<(Control, Response)>);

impl Buttons {
    /// Draws one, and says whether it was clicked.
    fn add(&mut self, ui: &mut Ui, what: Control, enabled: bool, text: &str, name: &str) -> bool {
        let button = named(ui, enabled, text, name);
        let clicked = button.clicked();
        if clicked {
            // So that the keyboard goes on from here, as after a key press.
            button.request_focus();
        }
        self.0.push((what, button));
        clicked
    }

    fn usable(&self) -> impl Iterator<Item = &(Control, Response)> {
        self.0.iter().filter(|(_, button)| button.enabled())
    }
}

/// Where the keyboard is in a row. A button that had it may go, such as
/// Cancel when a download ends, and Tab would then start over from the menus.
#[derive(Default)]
struct Focus {
    /// The button that has it.
    on: Option<(Control, Id)>,
    /// The button that is to have it, once it can.
    next: Option<Control>,
}

impl Focus {
    fn move_to(&mut self, control: Control) {
        self.next = Some(control);
    }

    /// Takes in where the keyboard is, and gives it to the button that is to
    /// have it, or else to the first there is.
    fn follow(&mut self, ui: &Ui, buttons: &Buttons) {
        let focused = ui.memory(|memory| memory.focused());
        let now = buttons.usable().find(|(_, button)| button.has_focus());
        if let Some((control, button)) = now {
            self.on = Some((*control, button.id));
        } else {
            let Some((control, id)) = self.on else {
                // It wasn't in this row, so nothing here may take it: a
                // question can also end because of what the engine announced.
                self.next = None;
                return;
            };
            let gone = !buttons.usable().any(|(_, button)| button.id == id);
            if focused.is_some_and(|focused| focused != id) {
                // The user went elsewhere.
                *self = Focus::default();
            } else if gone {
                self.next.get_or_insert(control);
            } else {
                self.on = None;
            }
        }
        let Some(next) = self.next else { return };
        let wanted = buttons.usable().find(|(control, _)| *control == next);
        if let Some((control, button)) = wanted.or_else(|| buttons.usable().next()) {
            button.request_focus();
            button.scroll_to_me(None);
            self.on = Some((*control, button.id));
            self.next = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use studio_core::{WeightFile, WeightFormat, WeightHash};

    use super::*;

    const A: &str = "local/a";
    const B: &str = "local/b";

    /// A file of `size` bytes, which is another file for each `hash`.
    fn file(hash: u8, size: u64) -> WeightFile {
        WeightFile {
            name: format!("{hash}.gguf"),
            source: format!("https://weights.example/{hash}.gguf"),
            size,
            sha256: WeightHash::new([hash; 32]),
            format: WeightFormat::Gguf,
            licence: Licence {
                id: "test".to_owned(),
                name: "Test Licence".to_owned(),
                url: "https://weights.example/licence".to_owned(),
                permissive: false,
            },
            output_rights: OutputRights::Commercial,
            converted_from: None,
        }
    }

    fn status(endpoint: &str, files: &[WeightFile], state: ModelState) -> ModelStatus {
        let manifest = WeightManifest {
            endpoint: EndpointId(endpoint.to_owned()),
            model: ModelId("a-model".to_owned()),
            files: files.to_vec(),
        };
        ModelStatus {
            disk_use: match state {
                ModelState::NotDownloaded => 0,
                _ => manifest.size(),
            },
            manifest,
            state,
            in_use: false,
            licences_to_accept: Vec::new(),
            last_failure: None,
        }
    }

    fn a(state: ModelState) -> ModelStatus {
        status(A, &[file(1, 100)], state)
    }

    fn announce(page: &mut ModelsPage, status: ModelStatus) {
        page.event(&EngineEvent::ModelUpdated { status });
    }

    /// Asks for the list as request `ticket`.
    fn ask(page: &mut ModelsPage, ticket: u64) {
        page.ask(&mut |command| {
            assert_eq!(command, Command::ListModels);
            Ticket(ticket)
        });
    }

    fn list(page: &mut ModelsPage, ticket: u64, models: Vec<ModelStatus>) {
        page.answered(Ticket(ticket), Ok(Reply::Models { models }));
    }

    fn listed(models: Vec<ModelStatus>) -> ModelsPage {
        let mut page = ModelsPage::default();
        ask(&mut page, 0);
        list(&mut page, 0, models);
        page
    }

    #[test]
    fn an_answer_does_not_overwrite_what_was_announced_since_it_was_asked_for() {
        let mut page = listed(vec![a(ModelState::NotDownloaded)]);

        ask(&mut page, 1);
        page.rows[0].asked = Some((page.asked(Ticket(2)), Act::Verify));
        announce(&mut page, a(ModelState::Downloaded));
        list(&mut page, 1, vec![a(ModelState::NotDownloaded)]);
        let status = a(ModelState::Verifying {
            checked: 0,
            total: 100,
        });
        page.answered(Ticket(2), Ok(Reply::ModelUpdated { status }));

        assert_eq!(page.rows[0].status.state, ModelState::Downloaded);
        assert_eq!(page.rows[0].asked, None);

        // What nothing announced is found by looking.
        ask(&mut page, 3);
        list(&mut page, 3, vec![a(ModelState::NotDownloaded)]);
        assert_eq!(page.rows[0].status.state, ModelState::NotDownloaded);
    }

    #[test]
    fn a_question_is_withdrawn_once_it_makes_no_sense() {
        let there = a(ModelState::Downloaded);
        let mut in_use = there.clone();
        in_use.in_use = true;
        let gone = a(ModelState::NotDownloaded);
        for (now, still_asked) in [(there.clone(), true), (in_use, false), (gone, false)] {
            let mut page = listed(vec![there.clone()]);
            page.rows[0].question = Some(Question::Delete);
            announce(&mut page, now);
            assert_eq!(page.rows[0].question.is_some(), still_asked);
        }

        let mut unaccepted = a(ModelState::NotDownloaded);
        unaccepted.licences_to_accept = vec![unaccepted.manifest.files[0].licence.clone()];
        let mut page = listed(vec![unaccepted]);
        page.rows[0].question = Some(Question::Licence);
        announce(&mut page, a(ModelState::NotDownloaded));
        assert_eq!(page.rows[0].question, None, "accepted elsewhere");
    }

    #[test]
    fn a_file_stays_if_another_model_that_is_all_there_needs_it() {
        let shared = file(1, 100);
        let a = status(A, &[shared.clone(), file(2, 20)], ModelState::Downloaded);
        for (state, stays) in [
            (ModelState::Downloaded, 100),
            (
                ModelState::Verifying {
                    checked: 0,
                    total: 103,
                },
                100,
            ),
            (ModelState::NotDownloaded, 0),
        ] {
            let b = status(B, &[shared.clone(), file(3, 3)], state);
            let page = listed(vec![a.clone(), b]);
            assert_eq!(page.stays(0), stays, "{state:?}");
        }
        assert_eq!(listed(vec![a]).stays(0), 0);
    }

    #[test]
    fn only_a_verification_that_found_nothing_is_said_to_be_one() {
        let verifying = a(ModelState::Verifying {
            checked: 0,
            total: 100,
        });
        let mut page = listed(vec![a(ModelState::Downloaded)]);
        assert!(!page.rows[0].sound);

        announce(&mut page, verifying.clone());
        announce(&mut page, a(ModelState::Downloaded));
        assert!(page.rows[0].sound);
        ask(&mut page, 1);
        list(&mut page, 1, vec![a(ModelState::Downloaded)]);
        assert!(page.rows[0].sound, "until something is done to it");

        announce(&mut page, verifying);
        let mut unreadable = a(ModelState::Downloaded);
        unreadable.last_failure = Some(WeightFailure::Store {
            reason: "it can't be read".to_owned(),
        });
        announce(&mut page, unreadable);
        assert!(!page.rows[0].sound);
    }

    #[test]
    fn a_speed_is_of_the_last_seconds_and_only_told_if_known() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut speed = Speed::default();
        assert_eq!(speed.per_second(), None);

        // What was there before the download went on is not part of it.
        speed.note(1_000_000, at(0));
        speed.note(1_100_000, at(1_000));
        assert_eq!(speed.per_second(), None, "too early to tell");
        speed.note(1_200_000, at(2_000));
        assert_eq!(speed.per_second(), Some(100_000));

        // It slows down, and then nothing comes any more.
        for second in 3..=8 {
            speed.note(1_200_000 + (second - 2) * 1_000, at(second * 1_000));
        }
        assert_eq!(speed.per_second(), Some(1_000));
        for second in 9..=14 {
            speed.note(1_206_000, at(second * 1_000));
        }
        assert_eq!(speed.per_second(), None);

        // The window was hidden, and all that was announced comes at once.
        for step in 1..=100 {
            speed.note(1_206_000 + step * 100_000, at(34_000));
        }
        let speed_then = speed.per_second().unwrap();
        assert!((400_000..=500_000).contains(&speed_then), "{speed_then}");

        speed.note(0, at(35_000));
        assert_eq!(speed.per_second(), None, "it began again");
    }

    #[test]
    fn sizes_are_short() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (300_070, "300 kB"),
            (999_999, "1 MB"),
            (12_345_678_901, "12.3 GB"),
        ] {
            assert_eq!(size(bytes), text);
        }
    }
}
