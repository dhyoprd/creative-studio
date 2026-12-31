//! What the engine suggests of a Character's images: which to send first and
//! how to crop them, and what to know of each (ADR-0022). The panel asks when
//! images are added, and hears of it by event like any client.

use std::collections::BTreeMap;

use egui::{Checkbox, ProgressBar, Ui};
use studio_core::api::{Command, Event, Reply};
use studio_core::{
    AnalysisId, AnalysisOutcome, AnalysisSubject, Asset, AssetId, Character, CharacterId,
    CharacterReference, Crop, Error, Findings, ProjectId, ReferenceFindings, ReferenceNote,
    RunNeed, WeightManifest, size_in_words,
};

use crate::client::Ticket;
use crate::legible::{self, aside};
use crate::rows::action;
use crate::weights;
use crate::words::sentence;

/// What is known of the images of each Character.
#[derive(Debug, Default)]
pub(crate) struct Suggestions {
    characters: BTreeMap<CharacterId, Looked>,
    /// The weights that are needed before anything can be looked at.
    missing: Vec<WeightManifest>,
}

/// The images of one Character as this window last saw them, and what an
/// analysis made of them.
#[derive(Debug)]
struct Looked {
    references: Vec<CharacterReference>,
    /// They are to be looked at once nothing else is under way.
    is_due: bool,
    /// The user is offered what it comes to: not after they put the images in
    /// order themselves.
    is_offered: bool,
    stage: Stage,
}

#[derive(Debug, Default)]
enum Stage {
    #[default]
    Nothing,
    Asked(Ticket),
    Going {
        analysis: AnalysisId,
        progress: f32,
        /// The user wants it to stop, and the engine may know already.
        cancel: Cancel,
    },
    Found {
        findings: Vec<ReferenceFindings>,
        draft: Vec<Suggested>,
    },
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cancel {
    No,
    Wanted,
    Sent,
}

/// One image of a suggestion, which the user may change before they accept it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Suggested {
    asset: AssetId,
    /// The crop suggested, and the one it has now.
    crops: [Option<Crop>; 2],
    /// Whether to crop it as suggested.
    crop: bool,
}

impl Suggested {
    fn reference(self) -> CharacterReference {
        let [suggested, now] = self.crops;
        CharacterReference {
            asset: self.asset,
            crop: if self.crop { suggested } else { now },
        }
    }
}

/// What the user did with a suggestion.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    /// The references they accepted.
    pub(super) accepted: Option<Vec<CharacterReference>>,
    /// They want to see to the Models.
    pub(super) models: bool,
}

impl Suggestions {
    /// Compares the project's `characters` with what was last seen of them,
    /// and asks the engine, through `ask`, about images that changed.
    pub(crate) fn sync(
        &mut self,
        project: ProjectId,
        characters: &[Character],
        ask: &mut dyn FnMut(Command) -> Ticket,
    ) {
        (self.characters).retain(|id, _| characters.iter().any(|character| character.id == *id));
        for character in characters {
            // Those that were there before this window saw them are only
            // looked at if the user says so.
            let looked = (self.characters.entry(character.id)).or_insert_with(|| Looked {
                references: character.references.clone(),
                is_due: false,
                is_offered: false,
                stage: Stage::Nothing,
            });
            if looked.see(&character.references) {
                // One image has nobody to be compared with, so two may need
                // more weights.
                self.missing.clear();
            }
            if let Some(command) = looked.due(project, character.id, self.missing.is_empty()) {
                let ticket = ask(command);
                if let Stage::Going { cancel, .. } = &mut looked.stage {
                    *cancel = Cancel::Sent;
                } else {
                    looked.stage = Stage::Asked(ticket);
                    looked.is_due = false;
                }
            }
        }
    }

    /// Takes in the answer to `ticket`, and says whether that was its own. An
    /// analysis that started is heard of by event.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        let mut all = self.characters.values_mut();
        let own = |looked: &&mut Looked| matches!(looked.stage, Stage::Asked(own) if own == ticket);
        let Some(looked) = all.find(own) else {
            return false;
        };
        let Err(error) = result else { return true };
        looked.stage = Stage::Nothing;
        match error {
            Error::AcceptanceRequired { needs, .. } if needs.iter().any(is_download) => {
                let manifests = needs.iter().filter_map(|need| match need {
                    RunNeed::Download { manifest, .. } => Some(manifest.clone()),
                    _ => None,
                });
                self.missing = manifests.collect();
                looked.is_due = true;
            }
            error => looked.stage = Stage::Failed(sentence(&error.to_string())),
        }
        true
    }

    /// Takes in what an event says of an analysis of references, whoever
    /// started it.
    pub(crate) fn event(&mut self, event: &Event) {
        match event {
            Event::AnalysisStarted {
                analysis,
                subject: AnalysisSubject::References { character },
                ..
            } => {
                if let Some(looked) = self.characters.get_mut(character) {
                    looked.stage = Stage::Going {
                        analysis: *analysis,
                        progress: 0.0,
                        cancel: Cancel::No,
                    };
                }
            }
            Event::AnalysisProgress {
                analysis, progress, ..
            } => {
                if let Some(Stage::Going { progress: to, .. }) = self.going(*analysis) {
                    *to = *progress;
                }
            }
            Event::AnalysisFinished {
                analysis, outcome, ..
            } => {
                if let Some(stage) = self.going(*analysis) {
                    *stage = Stage::after(outcome);
                }
            }
            _ => {}
        }
    }

    /// A Model was downloaded or deleted.
    pub(crate) fn models_changed(&mut self) {
        self.missing.clear();
    }

    fn going(&mut self, id: AnalysisId) -> Option<&mut Stage> {
        let mut stages = self.characters.values_mut().map(|looked| &mut looked.stage);
        stages.find(|stage| matches!(stage, Stage::Going { analysis, .. } if *analysis == id))
    }

    /// What to know of each image of `character`, in their order, if that is
    /// known.
    pub(super) fn note(&self, character: &Character, index: usize) -> Option<&ReferenceNote> {
        let (findings, _) = self.characters.get(&character.id)?.found()?;
        findings.get(index)?.note.as_ref()
    }

    /// The crop on offer for an image of `character`, if it is another than it
    /// has.
    pub(super) fn crop(&self, character: &Character, index: usize) -> Option<Crop> {
        let looked = self.characters.get(&character.id)?;
        let (_, draft) = looked.found().filter(|_| looked.is_offered)?;
        let reference = character.references.get(index)?;
        let offered = draft.iter().find(|one| one.asset == reference.asset)?;
        let crop = offered.reference().crop;
        crop.filter(|_| crop != reference.crop)
    }

    /// Draws what is on offer for `character`, how far it is, or how to get
    /// it.
    pub(super) fn show(&mut self, ui: &mut Ui, character: &Character, assets: &[Asset]) -> Outcome {
        let mut out = Outcome::default();
        let Some(looked) = self.characters.get_mut(&character.id) else {
            return out;
        };
        let name = &character.name;
        let is_current = looked.found().is_some();
        match &mut looked.stage {
            _ if !self.missing.is_empty() && looked.is_due => {
                out.models = missing(ui, &self.missing, name);
            }
            Stage::Asked(_) => {
                ui.weak("Looking at the images…");
            }
            Stage::Going {
                progress, cancel, ..
            } => {
                ui.weak(format!("Looking at the images… {:.0} %", *progress * 100.0));
                ui.add(ProgressBar::new(*progress).desired_height(4.0));
                let label = format!("Stop looking at the images of “{name}”");
                let going = *cancel == Cancel::No;
                let button = ui.add_enabled_ui(going, |ui| action(ui, "Cancel", &label));
                if button.inner.clicked() {
                    *cancel = Cancel::Wanted;
                }
            }
            Stage::Found { draft, .. } if is_current && looked.is_offered => {
                let now = &character.references;
                match offer(ui, name, draft, now, assets) {
                    Some(Answer::Accept) => {
                        out.accepted = Some(draft.iter().map(|one| one.reference()).collect());
                    }
                    Some(Answer::Ignore) => looked.is_offered = false,
                    None => {}
                }
            }
            Stage::Nothing | Stage::Failed(_) | Stage::Found { .. } => {
                if let Stage::Failed(why) = &looked.stage {
                    ui.colored_label(legible::warning(ui.visuals()), why.as_str());
                }
                let label = format!("Suggest what to send first of “{name}”");
                if action(ui, "Suggest order and crops", &label).clicked() {
                    looked.is_offered = true;
                    looked.is_due = !is_current;
                }
            }
        }
        aside(ui, "Faces are looked for on this machine only.");
        out
    }
}

impl Looked {
    /// Takes in what the references are now, and says whether they changed.
    fn see(&mut self, references: &[CharacterReference]) -> bool {
        if self.references == references {
            return false;
        }
        let was = |asset| self.references.iter().any(|r| r.asset == asset);
        self.is_offered = references.iter().any(|r| !was(r.asset))
            // One that was added a moment ago, before any answer.
            || (self.is_offered && self.is_due);
        self.references = references.to_vec();
        self.is_due = !references.is_empty();
        if matches!(self.stage, Stage::Failed(_)) {
            self.stage = Stage::Nothing;
        }
        true
    }

    /// What to tell the engine now, if anything.
    fn due(&self, project: ProjectId, character: CharacterId, has_models: bool) -> Option<Command> {
        match self.stage {
            Stage::Going {
                analysis,
                cancel: Cancel::Wanted,
                ..
            } => Some(Command::CancelAnalysis { project, analysis }),
            Stage::Asked(_) | Stage::Going { .. } => None,
            _ if self.is_due && has_models => Some(Command::AnalyzeReferences {
                project,
                character,
                acceptance: None,
            }),
            _ => None,
        }
    }

    /// What was found, if it is of the references as they are.
    fn found(&self) -> Option<(&[ReferenceFindings], &[Suggested])> {
        let Stage::Found { findings, draft } = &self.stage else {
            return None;
        };
        let of = findings.iter().map(|found| found.reference);
        of.eq(self.references.iter().copied())
            .then_some((findings, draft))
    }
}

impl Stage {
    /// Where an analysis leaves things once it is over.
    fn after(outcome: &AnalysisOutcome) -> Stage {
        match outcome {
            AnalysisOutcome::Succeeded {
                findings:
                    Findings::References {
                        references,
                        suggested,
                        ..
                    },
            } => Stage::Found {
                findings: references.clone(),
                draft: draft(references, suggested),
            },
            AnalysisOutcome::Failed { reason, .. } => Stage::Failed(sentence(reason)),
            AnalysisOutcome::Succeeded { .. } | AnalysisOutcome::Cancelled => Stage::Nothing,
        }
    }
}

fn is_download(need: &RunNeed) -> bool {
    matches!(need, RunNeed::Download { .. })
}

/// The `suggested` references, each with the crop it has among the `found`.
fn draft(found: &[ReferenceFindings], suggested: &[CharacterReference]) -> Vec<Suggested> {
    let mut left: Vec<_> = found.iter().map(|found| found.reference).collect();
    let suggested = suggested.iter().map(|reference| {
        // One image may be there twice, for two parts of it.
        let at = left.iter().position(|now| now.asset == reference.asset);
        let now = at.map(|at| left.remove(at));
        Suggested {
            asset: reference.asset,
            crops: [reference.crop, now.and_then(|now| now.crop)],
            crop: true,
        }
    });
    suggested.collect()
}

/// Says which weights are needed first and under which licences, and returns
/// whether the user wants to see to them.
fn missing(ui: &mut Ui, manifests: &[WeightManifest], name: &str) -> bool {
    // A file that two Models share is downloaded once.
    let files: BTreeMap<_, _> = manifests
        .iter()
        .flat_map(|manifest| &manifest.files)
        .map(|file| (file.sha256, file.size))
        .collect();
    let size = size_in_words(files.values().sum());
    ui.label(format!(
        "To suggest which image to send first and how to crop each, the face Models are \
         needed, a download of {size}."
    ));
    for manifest in manifests {
        weights::terms(ui, manifest);
    }
    let label = format!("Get the face Models for “{name}”");
    action(ui, "Get the face Models…", &label).clicked()
}

/// What the user says to a suggestion.
enum Answer {
    Accept,
    Ignore,
}

/// Draws the `draft` of a suggestion for the Character `name`, whose
/// references are now `now`, and lets the user change it first.
fn offer(
    ui: &mut Ui,
    name: &str,
    draft: &mut [Suggested],
    now: &[CharacterReference],
    assets: &[Asset],
) -> Option<Answer> {
    let suggested = draft.iter().map(|one| CharacterReference {
        asset: one.asset,
        crop: one.crops[0],
    });
    if suggested.eq(now.iter().copied()) {
        ui.weak("There is nothing to suggest: they are in order and cropped.");
        return None;
    }
    ui.strong("Suggested");
    let mut raised = None;
    for (index, one) in draft.iter_mut().enumerate() {
        let asset = assets.iter().find(|asset| asset.id == one.asset);
        let of = asset.map_or("An image that is gone", |asset| &asset.name);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{}. {of}", index + 1));
            if index > 0 {
                let label = format!("Send {of} earlier in the suggestion for “{name}”");
                if action(ui, "Earlier", &label).clicked() {
                    raised = Some(index);
                }
            }
            if let [Some(crop), now] = one.crops
                && now != Some(crop)
            {
                let text = format!("Crop to {}×{}", crop.width, crop.height);
                ui.add(Checkbox::new(&mut one.crop, text));
            }
        });
    }
    if let Some(index) = raised {
        draft.swap(index - 1, index);
    }
    let mut answer = None;
    ui.horizontal(|ui| {
        let accept = format!("Accept the suggestion for “{name}”");
        if action(ui, "Accept", &accept).clicked() {
            answer = Some(Answer::Accept);
        }
        let ignore = format!("Ignore the suggestion for “{name}”");
        if action(ui, "Ignore", &ignore).clicked() {
            answer = Some(Answer::Ignore);
        }
    });
    answer
}

/// What a note says, in a few words.
pub(super) fn in_words(note: &ReferenceNote) -> String {
    match note {
        ReferenceNote::NoFace => "No face found".to_owned(),
        ReferenceNote::SeveralFaces { faces } => format!("Shows {faces} faces"),
        ReferenceNote::UnlikeTheOthers => "May be somebody else".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: ProjectId = ProjectId(1);
    const MARA: CharacterId = CharacterId(3);

    fn reference(asset: u64) -> CharacterReference {
        CharacterReference {
            asset: AssetId(asset),
            crop: None,
        }
    }

    /// A window on Mara, who has these images.
    #[derive(Default)]
    struct Window {
        suggestions: Suggestions,
        images: Vec<CharacterReference>,
        tickets: u64,
    }

    impl Window {
        fn mara(&self) -> Character {
            Character {
                id: MARA,
                name: "Mara".to_owned(),
                references: self.images.clone(),
            }
        }

        /// What the next frame sends.
        fn sent(&mut self) -> Vec<&'static str> {
            let mut sent = Vec::new();
            let mara = self.mara();
            let tickets = &mut self.tickets;
            self.suggestions.sync(PROJECT, &[mara], &mut |command| {
                sent.push(match command {
                    Command::AnalyzeReferences {
                        acceptance: None, ..
                    } => "analyze",
                    Command::CancelAnalysis { .. } => "cancel",
                    other => panic!("unexpected {other:?}"),
                });
                *tickets += 1;
                Ticket(*tickets)
            });
            sent
        }

        fn starts(&mut self, analysis: u64) {
            self.suggestions.event(&Event::AnalysisStarted {
                project: PROJECT,
                analysis: AnalysisId(analysis),
                subject: AnalysisSubject::References { character: MARA },
            });
        }

        /// The analysis ends, and suggests its images the other way round.
        fn ends(&mut self, analysis: u64, images: &[CharacterReference]) {
            let found = |&reference| ReferenceFindings {
                reference,
                note: Some(ReferenceNote::NoFace),
            };
            let findings = Findings::References {
                character: MARA,
                references: images.iter().map(found).collect(),
                suggested: images.iter().rev().copied().collect(),
            };
            self.suggestions.event(&Event::AnalysisFinished {
                project: PROJECT,
                analysis: AnalysisId(analysis),
                outcome: AnalysisOutcome::Succeeded { findings },
            });
        }

        fn offered(&self) -> bool {
            let looked = &self.suggestions.characters[&MARA];
            looked.is_offered && looked.found().is_some()
        }

        fn is_noted(&self) -> bool {
            self.suggestions.note(&self.mara(), 0).is_some()
        }
    }

    #[test]
    fn images_are_looked_at_when_they_are_added_and_not_before() {
        let mut window = Window {
            images: vec![reference(1)],
            ..Window::default()
        };
        assert!(window.sent().is_empty(), "they were there before");

        window.images.push(reference(2));
        assert_eq!(window.sent(), ["analyze"]);
        assert!(window.sent().is_empty());
        window.starts(1);
        // Another is added meanwhile: what comes of the first two is of no use.
        let two = window.images.clone();
        window.images.push(reference(3));
        assert!(window.sent().is_empty());
        window.ends(1, &two);
        assert!(!window.offered() && !window.is_noted());
        assert_eq!(window.sent(), ["analyze"]);
        window.starts(2);
        let three = window.images.clone();
        window.ends(2, &three);
        assert!(window.offered() && window.is_noted());

        // Put in order by hand, they are looked at for their notes alone.
        window.images.swap(0, 1);
        assert_eq!(window.sent(), ["analyze"]);
        assert!(!window.offered() && !window.is_noted());
        window.starts(3);
        let swapped = window.images.clone();
        window.ends(3, &swapped);
        assert!(!window.offered() && window.is_noted());
    }

    #[test]
    fn missing_models_are_asked_for_once_and_then_again_when_there_is_one_more() {
        let mut window = Window::default();
        assert!(window.sent().is_empty());
        window.images.push(reference(1));
        assert_eq!(window.sent(), ["analyze"]);
        let manifest = WeightManifest {
            endpoint: studio_core::EndpointId("local/faces".to_owned()),
            model: studio_core::ModelId("faces".to_owned()),
            files: vec![weights::tests::file(1, 100)],
        };
        let refused = Err(Error::AcceptanceRequired {
            new_cost: studio_core::Estimate::default(),
            needs: vec![RunNeed::Download {
                manifest,
                size: 100,
            }],
        });
        assert!(window.suggestions.answered(Ticket(1), &refused));
        assert!(window.sent().is_empty());
        window.images.push(reference(2));
        assert_eq!(window.sent(), ["analyze"]);
        assert!(window.suggestions.answered(Ticket(2), &refused));
        assert!(window.sent().is_empty());

        window.suggestions.models_changed();
        assert_eq!(window.sent(), ["analyze"]);

        // Any other refusal is not tried again.
        let refused = Err(Error::CharacterNotFound { character: MARA });
        assert!(window.suggestions.answered(Ticket(3), &refused));
        assert!(window.sent().is_empty());
    }

    #[test]
    fn a_part_of_a_suggestion_can_be_left_out() {
        let crop = |x| {
            Some(Crop {
                x,
                y: 0,
                width: 5,
                height: 5,
            })
        };
        let with = |asset, crop| CharacterReference {
            asset: AssetId(asset),
            crop,
        };
        // The same image twice, for two people in it.
        let now = [with(1, None), with(2, crop(1)), with(2, crop(2))];
        let found = now.map(|reference| ReferenceFindings {
            reference,
            note: None,
        });
        let suggested = [with(2, crop(8)), with(2, crop(9)), with(1, crop(7))];

        let mut draft = draft(&found, &suggested);

        let of = |draft: &[Suggested]| draft.iter().map(|one| one.reference()).collect::<Vec<_>>();
        assert_eq!(of(&draft), suggested);
        draft.iter_mut().for_each(|one| one.crop = false);
        let kept = [with(2, crop(1)), with(2, crop(2)), with(1, None)];
        assert_eq!(of(&draft), kept);
    }
}
