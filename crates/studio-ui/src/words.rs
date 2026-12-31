//! The engine's words, as the panels print them, and what they call things.

use studio_core::{PlaybackSource, Project, TakeId};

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
        PlaybackSource::Cue { cue, take } => of(take, &format!("Cue {cue}")),
        PlaybackSource::Asset { asset } => match project.asset(asset) {
            Ok(asset) => format!("“{}”", asset.name),
            Err(_) => format!("Asset {asset}"),
        },
        PlaybackSource::Timeline => "the Timeline".to_owned(),
    }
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
