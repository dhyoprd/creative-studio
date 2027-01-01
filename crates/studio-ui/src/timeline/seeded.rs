//! What to tell of a seed that left something out.

use studio_core::{ClipId, CueLacks, Owner, Project, ShotId, UnplacedCue};

/// What a seed did, as the engine says it.
pub(crate) struct Seeded<'a> {
    /// The Clips of Shots and of Cues that it placed.
    pub(crate) shot_clips: &'a [ClipId],
    pub(crate) cue_clips: &'a [ClipId],
    /// The Clips it placed without knowing yet whether they have sound.
    pub(crate) unmeasured: &'a [ClipId],
    /// The Shots it skipped, as they have no Take or, for `audio_only`, one
    /// without a picture.
    pub(crate) skipped: &'a [ShotId],
    pub(crate) audio_only: &'a [ShotId],
    pub(crate) unplaced_cues: &'a [UnplacedCue],
}

impl Seeded<'_> {
    /// What it left out, and why. A seed that placed all needs no telling: its
    /// Clips are there to see.
    pub(crate) fn notice(&self, project: Option<&Project>) -> Option<String> {
        let (only_audio, unmade): (Vec<ShotId>, Vec<ShotId>) =
            (self.skipped.iter()).partition(|shot| self.audio_only.contains(shot));
        let shots = |shots: &[ShotId]| -> Vec<_> {
            let names = shots.iter().map(|&shot| name(project, shot.into()));
            names.collect()
        };
        let clips = self.unmeasured.iter().map(|clip| format!("Clip {clip}"));
        let cues = self.unplaced_cues.iter().map(|cue| left_out(project, cue));
        let reasons = [
            listed("Skipped, with no Take yet", &shots(&unmade), ", "),
            listed(
                "Skipped, as they are only audio, which goes on an audio Track",
                &shots(&only_audio),
                ", ",
            ),
            listed(
                "Without sound, as it isn't known yet whether there is any",
                &Vec::from_iter(clips),
                ", ",
            ),
            listed("Cues not placed", &Vec::from_iter(cues), "; "),
        ];
        let reasons: String = reasons.into_iter().flatten().collect();

        let is_nothing = self.shot_clips.is_empty() && self.cue_clips.is_empty();
        match (is_nothing, reasons.is_empty()) {
            (true, true) => {
                Some("Nothing to seed: no Shot in a Scene is waiting to be placed.".to_owned())
            }
            (false, true) => None,
            (true, false) => Some(format!("Nothing was seeded.{reasons}")),
            (false, false) => Some(format!("Seeded the Timeline.{reasons}")),
        }
    }
}

/// A sentence that names `items`, if there are any.
fn listed(lead: &str, items: &[String], between: &str) -> Option<String> {
    (!items.is_empty()).then(|| format!(" {lead}: {}.", items.join(between)))
}

fn name(project: Option<&Project>, owner: Owner) -> String {
    let found = project.and_then(|project| project.owned(owner).ok());
    found.map_or_else(|| owner.to_string(), |owned| format!("“{}”", owned.name))
}

/// Which Cue wasn't placed, and why.
fn left_out(project: Option<&Project>, UnplacedCue { cue, lacks }: &UnplacedCue) -> String {
    let cue = name(project, (*cue).into());
    match *lacks {
        CueLacks::Take => format!("{cue} has no Take yet"),
        CueLacks::AnchoredShots => format!("{cue} is anchored to no Shot"),
        CueLacks::ShotClip { shot } => {
            let shot = name(project, shot.into());
            format!("{cue} starts with {shot}, which isn't on the Timeline")
        }
        CueLacks::Sound => format!("{cue} has no sound in its selected Take"),
        CueLacks::ExactTime => format!("{cue} can't start at exactly the time its first Shot does"),
        // What a seed is there to add.
        CueLacks::Clip => format!("{cue} has no Clip"),
    }
}
