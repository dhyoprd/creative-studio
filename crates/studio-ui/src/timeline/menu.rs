//! What can be done with a Clip besides dragging it: its menu, and the buttons
//! of the toolbar for the one that is selected.

use egui::Ui;
use studio_core::{Clip, ClipSource, Project, Rational, TrackKind};

use super::draw::source_name;
use super::{Edit, Outcome};

/// How many Clips are offered to link one with.
const MOST_LINKABLE: usize = 8;

/// All of it, for the menu of `clip`.
pub(super) fn clip(ui: &mut Ui, project: &Project, clip: &Clip, out: &mut Outcome) {
    links(ui, project, clip, out);
    ui.separator();
    pin(ui, project, clip, out);
    remove(ui, clip, out);
}

/// Unlinks a Clip, or links it with one that is there or with its own sound.
pub(super) fn links(ui: &mut Ui, project: &Project, clip: &Clip, out: &mut Outcome) {
    if let Some(linked) = clip.linked {
        if ui.button(format!("Unlink from Clip {linked}")).clicked() {
            out.edits.push(Edit::Unlink(clip.id));
        }
        return;
    }
    let timeline = &project.timeline;
    let track = (timeline.clip(clip.id)).and_then(|(track, _)| timeline.track(track).ok());
    let Some(kind) = track.map(|track| track.kind) else {
        return;
    };
    if !kind.is_audio() {
        let lacks = project.sound(&clip.source).err();
        let button = ui.add_enabled(lacks.is_none(), egui::Button::new("Add its sound"));
        if button.clicked() {
            out.edits.push(Edit::AddSound(clip.id));
        }
        if let Some(lacks) = lacks {
            button.on_disabled_hover_text(crate::words::sentence(&lacks.to_string()));
        }
    }
    let others = linkable(project, kind, clip);
    if others.is_empty() {
        let other = if kind.is_audio() { "picture" } else { "sound" };
        ui.weak(format!("There is no {other} to link it with"));
    }
    for other in others.into_iter().take(MOST_LINKABLE) {
        let name = source_name(project, &other.source);
        let text = format!("Link with Clip {}, “{name}”", other.id);
        if ui.button(text).clicked() {
            let (picture, sound) = match kind {
                TrackKind::Video => (clip.id, other.id),
                TrackKind::Audio(_) => (other.id, clip.id),
            };
            out.edits.push(Edit::Link { picture, sound });
        }
    }
}

/// The Clips that `clip`, on a Track of `kind`, can be linked with: a picture
/// with a sound that is in no link yet. The one nearest in time comes first.
fn linkable<'a>(project: &'a Project, kind: TrackKind, clip: &Clip) -> Vec<&'a Clip> {
    let tracks = project.timeline.tracks.iter();
    let others = tracks.filter(|track| !track.kind.is_alike(kind));
    let mut others: Vec<_> = others
        .flat_map(|track| &track.clips)
        .filter(|other| other.linked.is_none())
        .collect();
    others.sort_by_key(|other| {
        let between = |end: Option<Rational>, start| {
            let apart = end.and_then(|end| Rational::checked_sub(start, end));
            apart.map_or(Rational::ZERO, |apart| apart.max(Rational::ZERO))
        };
        // How far apart they are, and for those that meet, how far their
        // starts are.
        let starts = clip
            .start
            .max(other.start)
            .checked_sub(clip.start.min(other.start));
        let apart = between(clip.end(), other.start).max(between(other.end(), clip.start));
        (apart, starts)
    });
    others
}

pub(super) fn remove(ui: &mut Ui, clip: &Clip, out: &mut Outcome) {
    if ui.button("Remove Clip").clicked() {
        out.edits.push(Edit::Remove(clip.id));
    }
}

/// Pins a Shot's Clip to the Take it shows now, or lets a pinned one follow.
pub(super) fn pin(ui: &mut Ui, project: &Project, clip: &Clip, out: &mut Outcome) {
    let ClipSource::Shot {
        shot, pinned_take, ..
    } = clip.source
    else {
        return;
    };
    let edit = |take| Edit::Pin {
        clip: clip.id,
        take,
    };
    if pinned_take.is_some() {
        if ui.button("Unpin Clip").clicked() {
            out.edits.push(edit(None));
        }
    } else {
        let showing = project.storyboard.shot(shot).and_then(|s| s.selected_take);
        let button = ui.add_enabled(showing.is_some(), egui::Button::new("Pin Clip"));
        if button.clicked() {
            out.edits.push(edit(showing));
        }
    }
}
