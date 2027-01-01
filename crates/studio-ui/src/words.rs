//! The engine's words, as the panels print them, and what they call things.

use studio_core::{Owner, PlaybackSource, Project, Take, TakeId};

/// What the user knows by which name, of all that plays.
pub(crate) fn media_name(project: &Project, source: PlaybackSource) -> String {
    let of = |owner, take: Option<TakeId>| match (project.owned(owner), take) {
        (Ok(owned), Some(take)) => format!("Take {take} of “{}”", owned.name),
        (Ok(owned), None) => format!("“{}”", owned.name),
        (Err(_), _) => format!("a Take of a {} that was deleted", kind(owner)),
    };
    match source {
        PlaybackSource::Shot { shot, take } => of(shot.into(), take),
        PlaybackSource::Cue { cue, take } => of(cue.into(), take),
        PlaybackSource::Asset { asset } => match project.asset(asset) {
            Ok(asset) => format!("“{}”", asset.name),
            Err(_) => format!("Asset {asset}"),
        },
        PlaybackSource::VoiceSample { .. } => "a voice sample".to_owned(),
        PlaybackSource::Timeline => "the Timeline".to_owned(),
    }
}

/// What `owner` is.
pub(crate) fn kind(owner: Owner) -> &'static str {
    match owner {
        Owner::Shot(_) => "Shot",
        Owner::Cue(_) => "Cue",
    }
}

/// A Shot or a Cue by its kind and its name, or `None` if it was deleted.
pub(crate) fn full_name(project: &Project, owner: Owner) -> Option<String> {
    let name = project.owned(owner).ok()?.name;
    Some(format!("{} “{name}”", kind(owner)))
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
