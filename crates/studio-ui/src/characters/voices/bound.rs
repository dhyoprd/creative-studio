//! What a Voice speaks with at the Providers, and the clones of it that their
//! accounts have, each with how it stands in words.

use egui::{Align, Label, Layout, Ui};
use studio_core::{CloneGap, Project, ProviderVoice, Voice, VoiceClone, VoiceMade};

use super::at_providers::AtProviders;
use super::edit::VoiceEdit;
use super::ready_made;
use crate::characters::Outcome;
use crate::errands::Errand;
use crate::legible::aside;
use crate::outside::{BRIEF, excerpt};
use crate::rows::{action, row};

/// How a clone stands.
#[derive(Debug, PartialEq, Eq)]
struct Standing {
    /// In a few words.
    brief: &'static str,
    /// What to know or do about it, if anything.
    detail: Option<String>,
}

impl Standing {
    /// That of a clone at `provider` with this `gap`, or of one that the engine
    /// has yet to say anything of.
    fn of(gap: Option<Option<&CloneGap>>, provider: &str) -> Standing {
        let may = |what: &str, permission: &str| {
            format!(
                "The Provider Key may not read {what}. At {provider}, give it the permission \
                 “{}”.",
                excerpt(permission, BRIEF)
            )
        };
        let (brief, detail) = match gap {
            None => ("Cloned, looking up how it stands", None),
            Some(None) => ("Cloned", None),
            Some(Some(CloneGap::OtherAccount)) => (
                "Cloned in another account",
                Some(format!(
                    "The Provider Key for {provider} is for another account than the one that \
                     has it, so nobody can speak with it here, or delete it."
                )),
            ),
            Some(Some(CloneGap::AccountUnknown)) => (
                "Cloned, but it isn't known whether here",
                Some(format!(
                    "Nobody has learned yet which account the Provider Key for {provider} is \
                     for. Without a key for the account that has it, it can't be used."
                )),
            ),
            Some(Some(CloneGap::AccountNotAllowed { permission })) => (
                "Cloned, but it isn't known whether here",
                Some(may("which account it is for", permission)),
            ),
            Some(Some(CloneGap::Unverified)) => (
                "Waiting for verification",
                Some(format!(
                    "{provider} wants you to prove first that you may use this voice. That is \
                     done in your account there."
                )),
            ),
            Some(Some(CloneGap::VerificationNotAllowed { permission })) => (
                "Waiting for verification",
                Some(may("whether it is verified by now", permission)),
            ),
            Some(Some(CloneGap::Removed)) => (
                "Cloned, but deleted since",
                Some(format!("Your account with {provider} no longer has it.")),
            ),
        };
        Standing { brief, detail }
    }

    fn explain(self, ui: &mut Ui) {
        if let Some(detail) = self.detail {
            aside(ui, detail);
        }
    }
}

/// Draws what `voice` speaks with, and its other clones. `can_clone` says
/// whether it can be cloned at a Provider.
pub(super) fn show(
    ui: &mut Ui,
    project: &Project,
    voice: &Voice,
    at: &mut AtProviders,
    can_clone: &dyn Fn(&ProviderVoice) -> bool,
    out: &mut Outcome,
) {
    for binding in &voice.bindings {
        let of = &binding.voice;
        match binding.made {
            VoiceMade::ReadyMade => ready_made_line(ui, voice, of, at, out),
            VoiceMade::Cloned { .. } => clone_line(ui, project, voice, of, at, can_clone, out),
        }
    }
    let is_bound = |clone: &VoiceClone| voice.bindings.iter().any(|b| b.voice == clone.voice);
    for clone in project.clones_of(voice.id).filter(|clone| !is_bound(clone)) {
        unused_line(ui, voice, clone, at, out);
    }
}

/// Draws the ready-made voice `of` that `voice` speaks with.
fn ready_made_line(
    ui: &mut Ui,
    voice: &Voice,
    of: &ProviderVoice,
    at: &mut AtProviders,
    out: &mut Outcome,
) {
    let listed = at.directories.find(of);
    let name = listed.map_or(&of.voice_id, |listed| &listed.name);
    let (name, has_sample) = (excerpt(name, BRIEF), listed.is_none_or(|l| l.has_sample));
    let what = match at.sample.failure(of) {
        Some(why) => format!("Can't be heard: {why}"),
        None => format!("Ready-made, of {}", of.provider.0),
    };
    line(ui, of, &name, &what, |ui| {
        unbind(ui, voice, of, &name, out);
        if has_sample {
            ready_made::hear(ui, of, &name, &mut at.sample);
        }
    });
}

/// Draws the clone `of` that `voice` speaks with.
fn clone_line(
    ui: &mut Ui,
    project: &Project,
    voice: &Voice,
    of: &ProviderVoice,
    at: &mut AtProviders,
    can_clone: &dyn Fn(&ProviderVoice) -> bool,
    out: &mut Outcome,
) {
    let provider = &of.provider.0;
    let clone = project.clones.iter().find(|clone| clone.voice == *of);
    let gap = match clone {
        Some(_) => at.standings.of(ui.ctx(), of),
        None => Some(Some(&CloneGap::Removed)),
    };
    let name = clone.map_or("A clone", |clone| &clone.name);
    let name = excerpt(name, BRIEF);
    let standing = Standing::of(gap, provider);
    let what = format!("{}, at {provider}", standing.brief);
    line(ui, of, &name, &what, |ui| {
        unbind(ui, voice, of, &name, out);
        if let Some(clone) = clone {
            delete(ui, clone, gap, out);
        }
    });
    standing.explain(ui);
    if !gap.flatten().is_some_and(CloneGap::needs_another_clone) {
        return;
    }
    if voice.references.is_empty() {
        ui.label("Add a recording to clone it again.");
    } else if can_clone(of) {
        let label = format!("Clone “{}” again at {provider}", voice.name);
        if action(ui, "Clone again", &label).clicked() {
            out.errand = Some(Errand::Clone {
                voice: voice.id,
                provider: of.provider.clone(),
            });
        }
    }
}

/// Draws a `clone` of `voice` that it doesn't speak with.
fn unused_line(
    ui: &mut Ui,
    voice: &Voice,
    clone: &VoiceClone,
    at: &mut AtProviders,
    out: &mut Outcome,
) {
    let (of, name) = (&clone.voice, excerpt(&clone.name, BRIEF));
    let provider = &of.provider.0;
    let gap = at.standings.of(ui.ctx(), of);
    let standing = Standing::of(gap, provider);
    let what = format!("{}, at {provider}, and not in use", standing.brief);
    line(ui, of, &name, &what, |ui| {
        let label = format!("Have “{}” speak with its clone {name}", voice.name);
        if action(ui, "Use", &label).clicked() {
            out.voices.push(VoiceEdit::Bind {
                voice: voice.id,
                to: of.clone(),
            });
        }
        delete(ui, clone, gap, out);
    });
    standing.explain(ui);
}

/// Draws the clones that are left of Voices which were deleted.
pub(super) fn left(ui: &mut Ui, project: &Project, at: &mut AtProviders, out: &mut Outcome) {
    let is_left = |clone: &&VoiceClone| project.voice(clone.cloned_from).is_err();
    let mut left = project.clones.iter().filter(is_left).peekable();
    if left.peek().is_none() {
        return;
    }
    ui.add_space(4.0);
    ui.label("Clones of deleted Voices, which your accounts still have:");
    for clone in left {
        let name = excerpt(&clone.name, BRIEF);
        let provider = &clone.voice.provider.0;
        let gap = at.standings.of(ui.ctx(), &clone.voice);
        let standing = Standing::of(gap, provider);
        let what = format!("{}, at {provider}", standing.brief);
        line(ui, &clone.voice, &name, &what, |ui| {
            delete(ui, clone, gap, out);
        });
        standing.explain(ui);
    }
}

fn line(ui: &mut Ui, of: &ProviderVoice, name: &str, what: &str, buttons: impl FnOnce(&mut Ui)) {
    let id = ui.scope_id().with(("bound", of));
    row(ui, id, 1, false, None::<()>, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            buttons(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(name).truncate());
            });
        });
    });
    // Beneath the buttons, which leave it too little room.
    aside(ui, what);
}

/// The button that ends the binding of `voice` to `of`, which can be undone.
fn unbind(ui: &mut Ui, voice: &Voice, of: &ProviderVoice, name: &str, out: &mut Outcome) {
    let label = format!(
        "Have “{}” no longer speak with the voice {name}",
        voice.name
    );
    if action(ui, "Don't use", &label).clicked() {
        out.voices.push(VoiceEdit::Unbind {
            voice: voice.id,
            from: of.clone(),
        });
    }
}

/// The button that deletes `clone` from the user's account, once they agree.
/// From another account, as its `gap` may be, it can't be.
pub(super) fn delete(
    ui: &mut Ui,
    clone: &VoiceClone,
    gap: Option<Option<&CloneGap>>,
    out: &mut Outcome,
) {
    if gap == Some(Some(&CloneGap::OtherAccount)) {
        return;
    }
    let (name, provider) = (excerpt(&clone.name, BRIEF), &clone.voice.provider.0);
    let label = format!("Delete the clone {name} from your account with {provider}…");
    if action(ui, "Delete from account…", &label).clicked() {
        out.errand = Some(Errand::RemoveClone(clone.voice.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_of_a_clone_has_its_words() {
        let permission = || "user_read".to_owned();
        let states = [
            (None, "Cloned"),
            (Some(CloneGap::OtherAccount), "Cloned in another account"),
            (Some(CloneGap::Unverified), "Waiting for verification"),
            (
                Some(CloneGap::VerificationNotAllowed {
                    permission: permission(),
                }),
                "Waiting for verification",
            ),
            (Some(CloneGap::Removed), "Cloned, but deleted since"),
        ];
        for (gap, brief) in states {
            let standing = Standing::of(Some(gap.as_ref()), "test");
            assert_eq!(standing.brief, brief);
            assert_eq!(standing.detail.is_none(), gap.is_none(), "{gap:?}");
        }
        let gap = CloneGap::AccountNotAllowed {
            permission: permission(),
        };
        let blind = Standing::of(Some(Some(&gap)), "test").detail.unwrap();
        assert!(blind.contains("“user_read”"), "{blind}");
    }
}
