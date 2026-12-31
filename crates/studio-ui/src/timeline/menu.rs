//! What can be done with a Clip besides dragging it: its menu, and the buttons
//! of the toolbar for the one that is selected.

use egui::Ui;
use studio_core::{Clip, ClipSource, Project, TrackKind, TrackSound};

use super::draw::source_name;
use super::{Edit, Outcome};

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
    let tracks = &project.timeline.tracks;
    let is_on = |track: &&studio_core::Track| track.clips.iter().any(|on| on.id == clip.id);
    let Some(kind) = tracks.iter().find(is_on).map(|track| track.kind) else {
        return;
    };
    if !kind.is_audio() {
        let sound = TrackKind::Audio(TrackSound::default());
        let lacks = project.media_for(sound, &clip.source).err();
        let button = ui.add_enabled(lacks.is_none(), egui::Button::new("Add its sound"));
        if button.clicked() {
            out.edits.push(Edit::AddSound(clip.id));
        }
        if let Some(lacks) = lacks {
            button.on_disabled_hover_text(crate::words::sentence(&lacks.to_string()));
        }
    }
    let mut found = false;
    for other in linkable(project, kind, clip) {
        found = true;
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
    if !found {
        let other = if kind.is_audio() { "picture" } else { "sound" };
        ui.weak(format!("No {other} at the same time to link it with"));
    }
}

/// The Clips that `clip`, on a Track of `kind`, can be linked with: a picture
/// with a sound that is at some of the same time, and in no link yet.
fn linkable<'a>(
    project: &'a Project,
    kind: TrackKind,
    clip: &'a Clip,
) -> impl Iterator<Item = &'a Clip> {
    let tracks = project.timeline.tracks.iter();
    let others = tracks.filter(move |track| !track.kind.is_alike(kind));
    others.flat_map(|track| &track.clips).filter(|other| {
        let meet = clip.end().is_some_and(|end| other.start < end)
            && other.end().is_some_and(|end| clip.start < end);
        other.linked.is_none() && meet
    })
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
