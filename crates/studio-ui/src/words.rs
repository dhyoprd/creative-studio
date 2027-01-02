//! The engine's words, as the panels print them, and what they call things.

use studio_core::{
    Owner, PlaybackSource, Project, Rational, SilentReason, Take, TakeId, TimeRange,
};

use crate::snap;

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
        PlaybackSource::NodeOutput { output, .. } => {
            format!("{} of Node {}", output.port, output.node)
        }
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

/// `text` with a full stop, if nothing ends it yet.
pub(crate) fn ended(text: &str) -> String {
    let stop = if text.ends_with(['.', '…']) {
        ""
    } else {
        "."
    };
    format!("{text}{stop}")
}

/// `number` as briefly as it is exact to a thousandth.
pub(crate) fn thousandths(number: f64) -> String {
    let rounded = (number * 1_000.0).round() / 1_000.0;
    // Not "-0".
    (rounded + 0.0).to_string()
}

/// `number` with all that is known of it.
pub(crate) fn exactly(number: f64) -> String {
    // Not "-0".
    (number + 0.0).to_string()
}

/// The number written in `text`.
pub(crate) fn read_number(text: &str) -> Result<f64, String> {
    let text = text.trim();
    let number = text.parse().ok().filter(|number: &f64| number.is_finite());
    number.ok_or_else(|| format!("“{text}” is not a number: write it like 2.8."))
}

/// What stands before a box with a number in `unit`, which is empty if it has none.
pub(crate) fn with_unit(name: &str, unit: &str) -> String {
    match unit {
        "" => name.to_owned(),
        unit => format!("{name} ({unit})"),
    }
}

/// `time` in seconds, as [`thousandths`] has it: a sound has no Frames to count.
pub(crate) fn seconds(time: Rational) -> String {
    thousandths(snap::seconds(time))
}

/// Which part of a sound `range` is.
pub(crate) fn part(range: TimeRange) -> String {
    format!(
        "from {} s to {} s",
        seconds(range.start),
        seconds(range.end)
    )
}

/// `text` with a capital and a full stop.
pub(crate) fn sentence(text: &str) -> String {
    let mut rest = text.chars();
    let first = rest.next().into_iter().flat_map(char::to_uppercase);
    ended(&first.chain(rest).collect::<String>())
}

/// Why nothing is heard of a playback that has sound.
pub(crate) fn why_silent(reason: &SilentReason) -> &str {
    match reason {
        SilentReason::NoOutput { reason } => reason,
        SilentReason::Headless => "this engine plays no sound",
    }
}
