//! The Providers page: whether each Provider has a key, where that is, and
//! what the last check of it found (ADR-0034). A key is typed or pasted into
//! a masked field, sent to the engine, and never seen again.
//!
//! What a Provider's row shows is what the engine last said of it. The
//! engine's subscription is the truth: each of its events is the whole state
//! as a change left it, and they arrive in order. An answer to a request, or a
//! list, may arrive late, so it counts only for a Provider the subscription
//! has said nothing of since it was asked for.
//!
//! # Where a typed key is
//!
//! The text is in [`Typed`] until it is saved, Escape is pressed or the page is
//! left; from then on it is a [`ProviderKey`], on its way to the engine
//! and nowhere else in this crate. egui sees it as it is typed. In egui 0.38 a
//! password field gives AccessKit, its own events and the painter dots only,
//! copies nothing out of the field, and asks for a password input method; what
//! an input method composes goes through the same field. egui keeps a history
//! of the text for undo, which [`Row::field`] empties every frame, so that
//! nothing brings a key back. Nor does egui write the text with the state it
//! saves to disk.
//!
//! None of that wipes memory. The buffers a key was in are freed as any other
//! are, and egui holds a frame's key presses or paste until its next frame.

use egui::{Key, Response, RichText, TextEdit, Ui};
use studio_core::api::{Command, EngineEvent, Reply};
use studio_core::{
    Error, InvalidProviderKey, KeyCheck, KeySource, KeyStatus, ProviderId, ProviderKey,
    ProviderStatus,
};

use super::Send;
use super::parts::{Asked, named, told, waiting};
use crate::client::Ticket;
use crate::legible::{self, aside};
use crate::words::{ended, sentence};

#[derive(Default)]
pub(super) struct ProvidersPage {
    /// Every Provider heard of; once `listed`, all there are, in the engine's
    /// order.
    rows: Vec<Row>,
    listed: bool,
    /// The list that was asked for and has not come.
    listing: Option<Asked>,
    /// Why the last list did not come.
    trouble: Option<String>,
    /// How many times the subscription has said something.
    heard: u64,
}

/// A Provider, and what is going on with its key.
struct Row {
    status: ProviderStatus,
    /// What [`ProvidersPage::heard`] was when the subscription last spoke of
    /// this Provider.
    heard: u64,
    typed: Typed,
    changing: Option<(Asked, Change)>,
    checking: Option<Asked>,
    /// The user is being asked whether to clear the key, which many Providers
    /// show only once.
    asks_to_clear: bool,
    /// The control to give the keyboard to once it is drawn, as the one that
    /// had it is gone.
    focus: Option<Control>,
    /// What went wrong with the last thing the user asked for here.
    trouble: Option<String>,
}

/// A change of a Provider's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Save,
    Clear,
}

/// What is in a key field. It has no `Debug` form, for that would show it.
#[derive(Default)]
struct Typed(String);

impl Typed {
    /// The key that was typed. The field is empty from here on, whether that
    /// was a key or not.
    fn take(&mut self) -> Result<ProviderKey, InvalidProviderKey> {
        ProviderKey::parse(&std::mem::take(&mut self.0))
    }

    fn is_blank(&self) -> bool {
        self.0.trim().is_empty()
    }
}

/// A control of a row that the keyboard is moved to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Field,
    Clear,
    Keep,
}

/// What the user did in a row.
enum Act {
    Save,
    Check,
    /// Clear the key, once they are sure.
    AskToClear,
    Clear,
    /// Not clear it after all.
    Keep,
    /// Ask the store once more.
    Ask,
}

impl ProvidersPage {
    /// Asks for every Provider, unless that is under way.
    pub(super) fn ask(&mut self, send: &mut Send<'_>) {
        if self.listing.is_none() {
            self.trouble = None;
            self.listing = Some(self.asked(send(Command::ListProviders)));
        }
    }

    pub(super) fn event(&mut self, event: &EngineEvent) {
        let EngineEvent::ProviderUpdated { status } = event else {
            return;
        };
        self.heard += 1;
        let heard = self.heard;
        match self.row(&status.provider) {
            Some(row) => {
                row.update(status.clone());
                row.heard = heard;
            }
            None => self.rows.push(Row::new(status.clone(), heard)),
        }
    }

    pub(super) fn answered(&mut self, ticket: Ticket, result: Result<Reply, Error>) {
        if let Some(asked) = self.listing.take_if(|asked| asked.ticket == ticket) {
            match result {
                Ok(Reply::Providers { providers }) => self.list(asked, providers),
                Ok(_) => {}
                Err(error) => self.trouble = Some(told("Not listed", &error)),
            }
            return;
        }
        for row in &mut self.rows {
            if let Some((asked, change)) =
                (row.changing).take_if(|(asked, _)| asked.ticket == ticket)
            {
                match result {
                    Ok(reply) => {
                        // A check still under way is about the key before.
                        row.checking = None;
                        row.replied(asked, reply);
                    }
                    Err(error) => row.trouble = Some(change.refused(&error)),
                }
                return;
            }
            if let Some(asked) = row.checking.take_if(|asked| asked.ticket == ticket) {
                match result {
                    Ok(reply) => row.replied(asked, reply),
                    // What a check of a key now being changed ran into is no
                    // longer of interest.
                    Err(_) if row.changing.is_some() => {}
                    Err(error) => row.trouble = Some(told("Not checked", &error)),
                }
                return;
            }
        }
    }

    pub(super) fn is_changing(&self) -> bool {
        self.rows.iter().any(|row| row.changing.is_some())
    }

    /// Takes the page as left: nothing typed or asked is still there when the
    /// user comes back.
    pub(super) fn leave(&mut self) {
        self.keep_keys();
        self.forget_typed();
    }

    /// Clears no key the user is being asked about, and says whether there
    /// was one.
    pub(super) fn keep_keys(&mut self) -> bool {
        let mut any = false;
        for row in self.rows.iter_mut().filter(|row| row.asks_to_clear) {
            row.keep();
            any = true;
        }
        any
    }

    /// Empties every field, and says whether there was anything in one.
    pub(super) fn forget_typed(&mut self) -> bool {
        let mut any = false;
        for row in &mut self.rows {
            any |= !row.typed.0.is_empty();
            row.typed = Typed::default();
        }
        any
    }

    pub(super) fn show(&mut self, ui: &mut Ui, send: &mut Send<'_>) {
        ui.label(
            "Your keys for your own accounts with Providers. They belong to you, not to a \
             project, and are never shown again once saved.",
        );
        ui.add_space(8.0);
        let mut ask = false;
        if self.listed {
            let heard = self.heard;
            for row in &mut self.rows {
                ask |= row.show(ui, heard, send);
                ui.add_space(4.0);
            }
        }
        if let Some(trouble) = &self.trouble {
            ui.colored_label(legible::warning(ui.visuals()), trouble);
            ask |= ui.button("Ask again").clicked();
        }
        if self.listing.is_some() {
            waiting(
                ui,
                "Looking for your keys. Your system may ask you to unlock them.",
            );
        }
        if ask {
            self.ask(send);
        }
    }

    /// Takes in the list `asked` for: which Providers there are, in order, and
    /// how each stands unless the subscription has said since.
    fn list(&mut self, asked: Asked, providers: Vec<ProviderStatus>) {
        let mut before = std::mem::take(&mut self.rows);
        for status in providers {
            let known = (before.iter()).position(|row| row.status.provider == status.provider);
            self.rows.push(match known {
                Some(index) => {
                    let mut row = before.swap_remove(index);
                    row.apply(asked, status);
                    row
                }
                None => Row::new(status, 0),
            });
        }
        self.listed = true;
    }

    fn row(&mut self, provider: &ProviderId) -> Option<&mut Row> {
        (self.rows.iter_mut()).find(|row| row.status.provider == *provider)
    }

    fn asked(&self, ticket: Ticket) -> Asked {
        Asked {
            ticket,
            heard: self.heard,
        }
    }
}

impl Row {
    fn new(status: ProviderStatus, heard: u64) -> Row {
        Row {
            status,
            heard,
            typed: Typed::default(),
            changing: None,
            checking: None,
            asks_to_clear: false,
            focus: None,
            trouble: None,
        }
    }

    fn replied(&mut self, asked: Asked, reply: Reply) {
        if let Reply::ProviderUpdated { status } = reply {
            self.apply(asked, status);
        }
    }

    /// Shows `status`, the answer to what was `asked`, unless the
    /// subscription has told newer since.
    fn apply(&mut self, asked: Asked, status: ProviderStatus) {
        if self.heard <= asked.heard {
            self.update(status);
        }
    }

    fn update(&mut self, status: ProviderStatus) {
        // The question is about the key there was, and not the next one.
        self.asks_to_clear &= matches!(status.key, KeyStatus::Set { .. });
        self.status = status;
    }

    /// Draws the Provider, sending what the user asks of it. Returns whether
    /// they want the store asked again.
    fn show(&mut self, ui: &mut Ui, heard: u64, send: &mut Send<'_>) -> bool {
        let provider = self.status.provider.clone();
        let act = ui
            .push_id(&provider.0, |ui| {
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    self.contents(ui)
                })
                .inner
            })
            .inner;
        let mut ask = |command| Asked {
            ticket: send(command),
            heard,
        };
        match act {
            None => return false,
            Some(Act::Ask) => return true,
            Some(Act::Save) => match self.typed.take() {
                Ok(key) => {
                    let set = Command::SetProviderKey { provider, key };
                    self.changing = Some((ask(set), Change::Save));
                    self.trouble = None;
                }
                Err(invalid) => {
                    self.trouble = Some(format!(
                        "Not saved: that is no key. {}",
                        sentence(&invalid.to_string())
                    ));
                }
            },
            Some(Act::AskToClear) => {
                self.asks_to_clear = true;
                self.focus = Some(Control::Keep);
            }
            Some(Act::Keep) => self.keep(),
            Some(Act::Clear) => {
                self.asks_to_clear = false;
                self.focus = Some(Control::Field);
                let clear = Command::ClearProviderKey { provider };
                self.changing = Some((ask(clear), Change::Clear));
                self.trouble = None;
            }
            Some(Act::Check) => {
                self.checking = Some(ask(Command::CheckProviderKey { provider }));
                self.trouble = None;
            }
        }
        ui.ctx().request_repaint();
        false
    }

    fn keep(&mut self) {
        self.asks_to_clear = false;
        self.focus = Some(Control::Clear);
    }

    fn contents(&mut self, ui: &mut Ui) -> Option<Act> {
        let ProviderStatus {
            provider,
            name,
            key,
            job_limit: _,
        } = &self.status;
        ui.label(RichText::new(name).strong());
        let source = match key {
            KeyStatus::NotNeeded => {
                aside(ui, "Takes no key.");
                return None;
            }
            KeyStatus::Unavailable { reason } => {
                let reason = format!("Unavailable: {}", ended(reason));
                ui.colored_label(legible::warning(ui.visuals()), reason);
                let again = named(
                    ui,
                    true,
                    "Ask again",
                    &format!("Ask again for the {name} key"),
                );
                return again.clicked().then_some(Act::Ask);
            }
            KeyStatus::Missing => {
                ui.label("No key is set.");
                None
            }
            KeyStatus::Set { source, last_check } => {
                ui.label(format!("A key is set, {}.", place(source)));
                found(ui, name, last_check.as_ref());
                Some(source)
            }
        };

        let idle = self.changing.is_none();
        let mut act = None;
        if let Some(KeySource::Environment { variable }) = source {
            // The engine refuses to change it, in these words.
            let overridden = Error::ProviderKeyOverridden {
                provider: provider.clone(),
                variable: variable.clone(),
            };
            aside(ui, sentence(&overridden.to_string()));
            if named(ui, idle, "Check", &format!("Check the {name} key")).clicked() {
                act = Some(Act::Check);
            }
        } else if self.asks_to_clear && source.is_some() {
            ui.label("Clear this key? You can't get it back from here.");
            ui.horizontal(|ui| {
                let keep = named(ui, true, "Keep", &format!("Keep the {name} key"));
                if self.focus.take_if(|to| *to == Control::Keep).is_some() {
                    keep.request_focus();
                }
                if keep.clicked() {
                    act = Some(Act::Keep);
                }
                let clear = format!("Clear the {name} key for good");
                if named(ui, idle, "Clear", &clear).clicked() {
                    act = Some(Act::Clear);
                }
            });
        } else {
            ui.horizontal(|ui| {
                let field = Self::field(ui, &mut self.typed, name);
                let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                let ready = idle && !self.typed.is_blank();
                let save = if source.is_some() { "Replace" } else { "Save" };
                let save = named(ui, ready, save, &format!("{save} the {name} key"));
                if save.clicked() || (entered && ready) {
                    act = Some(Act::Save);
                }
                if source.is_some() {
                    if named(ui, idle, "Check", &format!("Check the {name} key")).clicked() {
                        act = Some(Act::Check);
                    }
                    let clear = named(ui, idle, "Clear", &format!("Clear the {name} key"));
                    if self.focus.take_if(|to| *to == Control::Clear).is_some() {
                        clear.request_focus();
                    }
                    if clear.clicked() {
                        act = Some(Act::AskToClear);
                    }
                }
                // Enter gives the focus away, and a button that is disabled or
                // gone loses it. Tab would then start over from the menus.
                let to_field = self.focus.take_if(|to| *to == Control::Field).is_some();
                if entered || to_field || matches!(act, Some(Act::Save)) {
                    field.request_focus();
                }
            });
        }
        // The button stays enabled during a check, to keep the focus.
        let act = act.filter(|act| !(matches!(act, Act::Check) && self.checking.is_some()));

        if let Some((_, change)) = &self.changing {
            waiting(ui, change.under_way());
        } else if self.checking.is_some() {
            waiting(ui, &format!("Asking {name} whether it accepts this key…"));
        }
        if let Some(trouble) = &self.trouble {
            ui.colored_label(legible::warning(ui.visuals()), trouble);
        }
        act
    }

    /// The masked field a new key goes into.
    fn field(ui: &mut Ui, typed: &mut Typed, name: &str) -> Response {
        let mut shown = TextEdit::singleline(&mut typed.0)
            .id_salt("key")
            .password(true)
            .hint_text("Paste a new key")
            .desired_width(260.0)
            .show(ui);
        shown.state.clear_undoer();
        (shown.response.response).accessible_name(format!("New {name} key"))
    }
}

impl Change {
    fn under_way(self) -> &'static str {
        match self {
            Change::Save => "Saving the key…",
            Change::Clear => "Clearing the key…",
        }
    }

    /// Why the engine did not make this change.
    fn refused(self, error: &Error) -> String {
        match self {
            Change::Save => format!(
                "{} The key was not kept here either, so paste it again.",
                told("Not saved", error)
            ),
            Change::Clear => told("Not cleared", error),
        }
    }
}

/// What the last check of `name`'s key found. Its first word alone tells one
/// result from another; the colour only repeats it.
fn found(ui: &mut Ui, name: &str, check: Option<&KeyCheck>) {
    let warn = legible::warning(ui.visuals());
    match check {
        None => aside(
            ui,
            "Not checked since Creative Studio started or the key was set.",
        ),
        Some(KeyCheck::Works) => ui.label(format!(
            "Accepted: {name} accepts this key. That says nothing about your credit there."
        )),
        Some(KeyCheck::Rejected) => ui.colored_label(
            legible::error(ui.visuals()),
            format!(
                "Rejected: {name} doesn't accept this key. It is mistyped, revoked or expired."
            ),
        ),
        Some(KeyCheck::Restricted { reason }) => {
            ui.colored_label(warn, format!("Restricted: {}", ended(reason)))
        }
        Some(KeyCheck::NoConnection { reason }) => ui.colored_label(
            warn,
            format!(
                "Not reached: {} That says nothing about the key.",
                ended(reason)
            ),
        ),
        Some(KeyCheck::Undecided { reason }) => ui.colored_label(
            warn,
            format!(
                "Undecided: {} That says nothing about the key.",
                ended(reason)
            ),
        ),
    };
}

/// Where a key is, to follow "A key is set, ".
fn place(source: &KeySource) -> String {
    match source {
        KeySource::CredentialStore => "in your system's credential store".to_owned(),
        KeySource::Environment { variable } => format!("in the environment variable {variable}"),
        KeySource::File { path } => format!("in the file {}", path.display()),
        KeySource::Memory => "until Creative Studio closes".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legible::tests::assert_legible_everywhere;

    const FAL: &str = "fal";

    fn status(provider: &str, key: KeyStatus) -> ProviderStatus {
        ProviderStatus {
            provider: ProviderId(provider.to_owned()),
            name: provider.to_owned(),
            key,
            job_limit: None,
        }
    }

    fn set(last_check: Option<KeyCheck>) -> KeyStatus {
        KeyStatus::Set {
            source: KeySource::CredentialStore,
            last_check,
        }
    }

    fn told_of(page: &mut ProvidersPage, key: KeyStatus) {
        let status = status(FAL, key);
        page.event(&EngineEvent::ProviderUpdated { status });
    }

    fn list(key: KeyStatus) -> Result<Reply, Error> {
        Ok(Reply::Providers {
            providers: vec![status("elevenlabs", KeyStatus::Missing), status(FAL, key)],
        })
    }

    fn updated(key: KeyStatus) -> Result<Reply, Error> {
        Ok(Reply::ProviderUpdated {
            status: status(FAL, key),
        })
    }

    /// A page that asked for the list as request 0.
    fn asking() -> ProvidersPage {
        let mut page = ProvidersPage::default();
        page.ask(&mut |command| {
            assert_eq!(command, Command::ListProviders);
            Ticket(0)
        });
        page
    }

    /// A page that shows fal's key as `key`.
    fn listed(key: KeyStatus) -> ProvidersPage {
        let mut page = asking();
        page.answered(Ticket(0), list(key));
        page
    }

    /// Sends fal's row's next request as `ticket`.
    fn asked(page: &ProvidersPage, ticket: u64) -> Option<Asked> {
        Some(page.asked(Ticket(ticket)))
    }

    fn fal(page: &mut ProvidersPage) -> &mut Row {
        page.row(&ProviderId(FAL.to_owned())).unwrap()
    }

    #[test]
    fn a_list_does_not_overwrite_what_was_heard_since_it_was_asked_for() {
        let mut page = asking();

        told_of(&mut page, set(None));
        page.answered(Ticket(0), list(KeyStatus::Missing));

        assert_eq!(fal(&mut page).status.key, set(None));
        let order: Vec<_> = page.rows.iter().map(|row| &*row.status.name).collect();
        assert_eq!(order, ["elevenlabs", FAL], "in the engine's order");
    }

    #[test]
    fn a_list_asked_for_later_counts_and_keeps_what_is_being_typed() {
        let mut page = listed(KeyStatus::Missing);
        told_of(&mut page, set(None));
        fal(&mut page).typed = Typed("half".to_owned());

        page.ask(&mut |_| Ticket(1));
        page.answered(Ticket(1), list(KeyStatus::Missing));

        assert_eq!(fal(&mut page).status.key, KeyStatus::Missing);
        assert_eq!(fal(&mut page).typed.0, "half");
    }

    #[test]
    fn a_check_that_answers_after_another_key_was_set_changes_nothing() {
        let mut page = listed(set(None));
        fal(&mut page).checking = asked(&page, 1);
        fal(&mut page).changing = asked(&page, 2).map(|asked| (asked, Change::Save));

        told_of(&mut page, set(None));
        page.answered(Ticket(2), updated(set(None)));
        assert!(fal(&mut page).checking.is_none(), "it is about no key here");
        page.answered(Ticket(1), updated(set(Some(KeyCheck::Rejected))));

        assert_eq!(fal(&mut page).status.key, set(None));
    }

    #[test]
    fn a_check_that_fails_while_the_key_is_being_cleared_is_not_told() {
        let mut page = listed(set(None));
        fal(&mut page).checking = asked(&page, 1);
        fal(&mut page).changing = asked(&page, 2).map(|asked| (asked, Change::Clear));

        let provider = ProviderId(FAL.to_owned());
        page.answered(Ticket(1), Err(Error::ProviderKeyMissing { provider }));

        assert_eq!(fal(&mut page).trouble, None);
        assert!(page.is_changing(), "that is still on its way");
    }

    #[test]
    fn an_answer_counts_if_the_subscription_said_nothing_since() {
        let mut page = listed(set(None));
        told_of(&mut page, set(None));
        fal(&mut page).checking = asked(&page, 1);

        // The key went behind the engine's back, which publishes nothing.
        page.answered(Ticket(1), updated(KeyStatus::Missing));

        assert_eq!(fal(&mut page).status.key, KeyStatus::Missing);
    }

    #[test]
    fn a_field_is_empty_once_its_key_was_taken_whatever_was_in_it() {
        for text in ["not-a-real-key", "two words"] {
            let mut typed = Typed(text.to_owned());
            assert_eq!(typed.take().is_ok(), text == "not-a-real-key");
            assert_eq!(typed.0, "");
        }
    }

    #[test]
    fn leaving_the_page_takes_back_the_question_and_what_was_typed() {
        let mut page = listed(set(None));
        fal(&mut page).asks_to_clear = true;
        fal(&mut page).typed = Typed("half".to_owned());

        page.leave();

        assert!(!fal(&mut page).asks_to_clear);
        assert_eq!(fal(&mut page).typed.0, "");
    }

    #[test]
    fn the_question_goes_with_the_key_it_is_about() {
        let mut page = listed(set(None));
        fal(&mut page).asks_to_clear = true;

        told_of(&mut page, set(Some(KeyCheck::Works)));
        assert!(fal(&mut page).asks_to_clear, "it is the same key");
        told_of(&mut page, KeyStatus::Missing);
        told_of(&mut page, set(None));

        assert!(!fal(&mut page).asks_to_clear);
    }

    /// Every state a key and its check can be in, each with something gone
    /// wrong. The hint in an empty field is left out: egui lets nobody choose
    /// its colour.
    #[test]
    fn everything_said_of_a_key_can_be_read() {
        let reason = || "the reason".to_owned();
        for key in [
            KeyStatus::NotNeeded,
            KeyStatus::Missing,
            KeyStatus::Unavailable { reason: reason() },
            set(None),
            set(Some(KeyCheck::Works)),
            set(Some(KeyCheck::Rejected)),
            set(Some(KeyCheck::Restricted { reason: reason() })),
            set(Some(KeyCheck::NoConnection { reason: reason() })),
            set(Some(KeyCheck::Undecided { reason: reason() })),
        ] {
            let mut page = listed(key);
            page.trouble = Some("Not listed: the reason.".to_owned());
            fal(&mut page).trouble = Some("Not saved: the reason.".to_owned());
            for row in &mut page.rows {
                row.typed = Typed("half".to_owned());
            }

            assert_legible_everywhere(|ui| page.show(ui, &mut |_| Ticket(1)));
        }
    }
}
