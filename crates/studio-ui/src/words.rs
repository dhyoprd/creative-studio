//! The engine's words, as the panels print them, and what they call things.

use studio_core::{Owner, PlaybackSource, Project, Take, TakeId};

/// What the user knows by which name, of all that plays.
pub(crate) fn media_name(project: &Project, source: PlaybackSource) -> String {
    let of = |take: Option<TakeId>, name: &str| match take {
        Some(take) => format!("Take {take} of “{name}”"),
        None => format!("“{name}”"),
    };
    match source {
        PlaybackSource::Shot { shot, take } => match project.storyboard.shot(shot) {
            Some(shot) => of(take, &shot.name),
            None => "a Take of a Shot that was deleted".to_owned(),
        },
        PlaybackSource::Cue { cue, take } => match project.cue(cue) {
            Some(cue) => of(take, &cue.name),
            None => "a Take of a Cue that was deleted".to_owned(),
        },
        PlaybackSource::Asset { asset } => match project.asset(asset) {
            Ok(asset) => format!("“{}”", asset.name),
            Err(_) => format!("Asset {asset}"),
        },
        PlaybackSource::Timeline => "the Timeline".to_owned(),
    }
}

/// A Shot or a Cue by its kind and its name, or `None` if it was deleted.
pub(crate) fn full_name(project: &Project, owner: Owner) -> Option<String> {
    let name = project.owned(owner).ok()?.name;
    Some(match owner {
        Owner::Shot(_) => format!("Shot “{name}”"),
        Owner::Cue(_) => format!("Cue “{name}”"),
    })
}

/// The same where only what is no Shot needs to say what it is.
pub(crate) fn short_name(project: &Project, owner: Owner) -> Option<String> {
    match owner {
        Owner::Shot(shot) => Some(format!("“{}”", project.storyboard.shot(shot)?.name)),
        Owner::Cue(_) => full_name(project, owner),
    }
}

/// How many `takes` there are, and whether one is selected.
pub(crate) fn how_many_takes(takes: &[Take], selected: Option<TakeId>) -> String {
    let noun = match takes.len() {
        0 => return "No Takes".to_owned(),
        1 => "Take",
        _ => "Takes",
    };
    let state = match selected {
        Some(_) => "one selected",
        None => "none selected",
    };
    format!("{} {noun}, {state}", takes.len())
}

/// `text` with a full stop, if it has none.
pub(crate) fn ended(text: &str) -> String {
    let stop = if text.ends_with('.') { "" } else { "." };
    format!("{text}{stop}")
}

/// `text` with a capital and a full stop.
pub(crate) fn sentence(text: &str) -> String {
    let mut rest = text.chars();
    let first = rest.next().into_iter().flat_map(char::to_uppercase);
    ended(&first.chain(rest).collect::<String>())
}
