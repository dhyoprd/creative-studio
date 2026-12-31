//! What to tell of a seed that left something out.

use studio_core::{ClipId, CueLacks, Project, ShotId, UnplacedCue};

/// What a seed did, as the engine says it.
pub(crate) struct Seeded<'a> {
    /// The Clips of Shots and of Cues that it placed.
    pub(crate) shots: &'a [ClipId],
    pub(crate) cues: &'a [ClipId],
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
        let because = |why: &str, shots: &[ShotId]| {
            let names: Vec<_> = (shots.iter())
                .map(|&shot| shot_name(project, shot))
                .collect();
            (!names.is_empty()).then(|| format!(" Skipped, {why}: {}.", names.join(", ")))
        };
        let clips = self.unmeasured.iter();
        let unheard: Vec<_> = clips.map(|clip| format!("Clip {clip}")).collect();
        let unheard = (!unheard.is_empty()).then(|| {
            let clips = unheard.join(", ");
            format!(" Without sound, as it isn't known yet whether there is any: {clips}.")
        });
        let cues = self.unplaced_cues.iter();
        let cues: Vec<_> = cues.map(|cue| left_out(project, cue)).collect();
        let cues = (!cues.is_empty()).then(|| format!(" Cues not placed: {}.", cues.join("; ")));
        let reasons = [
            because("with no Take yet", &unmade),
            because(
                "as they are only audio, which goes on an audio Track",
                &only_audio,
            ),
            unheard,
            cues,
        ];
        let reasons: String = reasons.into_iter().flatten().collect();

        let is_nothing = self.shots.is_empty() && self.cues.is_empty();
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

fn shot_name(project: Option<&Project>, shot: ShotId) -> String {
    let found = project.and_then(|project| project.storyboard.shot(shot));
    found.map_or_else(|| format!("Shot {shot}"), |shot| format!("“{}”", shot.name))
}

/// Which Cue wasn't placed, and why.
fn left_out(project: Option<&Project>, UnplacedCue { cue, lacks }: &UnplacedCue) -> String {
    let found = project.and_then(|project| project.cue(*cue));
    let name = found.map_or_else(|| format!("Cue {cue}"), |cue| format!("“{}”", cue.name));
    match *lacks {
        CueLacks::Take => format!("{name} has no Take yet"),
        CueLacks::AnchoredShots => format!("{name} is anchored to no Shot"),
        CueLacks::ShotClip { shot } => {
            let shot = shot_name(project, shot);
            format!("{name} starts with {shot}, which isn't on the Timeline")
        }
        CueLacks::Sound => format!("nothing is heard of {name}"),
        CueLacks::ExactTime => format!("the times of {name} are too fine to be held exactly"),
        // What a seed is there to add.
        CueLacks::Clip => format!("{name} has no Clip"),
    }
}
