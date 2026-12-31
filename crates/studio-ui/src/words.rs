//! The engine's words, as the panels print them, and what they call things.

use studio_core::{DriftSource, Project};

/// What the user knows a Take or an Asset by.
pub(crate) fn media_name(project: &Project, source: DriftSource) -> String {
    match source {
        DriftSource::Take { shot, take } => match project.storyboard.shot(shot) {
            Some(shot) => format!("Take {take} of “{}”", shot.name),
            None => "a Take of a Shot that was deleted".to_owned(),
        },
        DriftSource::Asset { asset } => match project.asset(asset) {
            Ok(asset) => format!("“{}”", asset.name),
            Err(_) => format!("Asset {asset}"),
        },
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
