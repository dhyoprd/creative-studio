//! How well a Take, or an image or video Asset, kept its Characters (ADR-0022).
//! The engine scores only when asked: this asks when a Take with Characters is
//! made, and whenever the user wants to know, and hears of it by event like any
//! client. It decides nothing about the Take.

use std::collections::{BTreeSet, HashMap};

use egui::containers::menu::{MenuButton, MenuConfig};
use egui::{
    Align2, Color32, FontId, PopupCloseBehavior, RichText, Role, Sense, Shape, Stroke, Ui, Vec2,
    WidgetInfo, vec2,
};
use studio_core::api::{Command, Event, Reply};
use studio_core::{
    AnalysisId, AnalysisOutcome, AnalysisSubject, Character, CharacterDrift, CharacterId,
    CharacterReference, Drift, DriftSource, DriftVerdict, Error, Findings, NotScorable, Project,
    ProjectId, Rational, ShotId, TakeId, WeightManifest,
};

use crate::client::Ticket;
use crate::legible;
use crate::rows::action;
use crate::snap::seconds;
use crate::weights;
use crate::words::sentence;

/// What this window knows of each Take and Asset that it asked about.
#[derive(Debug, Default)]
pub(crate) struct Scores {
    sources: HashMap<DriftSource, Score>,
    /// The Takes there were, once the project is known.
    takes: Option<BTreeSet<(ShotId, TakeId)>>,
    /// The weights that are needed before anything can be scored.
    missing: Vec<WeightManifest>,
}

/// How well one Take or Asset kept its `cast`. They are scored together, as a
/// face counts for one of them at most.
#[derive(Debug)]
struct Score {
    cast: Vec<Member>,
    stage: Stage,
}

/// A Character as it was when it was asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    id: CharacterId,
    references: Vec<CharacterReference>,
}

#[derive(Debug)]
enum Stage {
    /// To be asked as soon as the weights are there.
    Due,
    Asked(Ticket),
    Going {
        analysis: AnalysisId,
        progress: f32,
    },
    Found(Vec<CharacterDrift>),
    Failed(String),
}

/// What the user wants after looking at the scores.
#[derive(Debug, Default)]
pub(crate) struct Outcome {
    /// To see what `DriftSource` shows at that time.
    pub(crate) look: Option<(DriftSource, Rational)>,
    /// To see to the Models.
    pub(crate) models: bool,
}

impl Outcome {
    pub(crate) fn or(self, other: Outcome) -> Outcome {
        Outcome {
            look: self.look.or(other.look),
            models: self.models || other.models,
        }
    }
}

impl Scores {
    /// Compares `project` with what was last seen of it, and asks the engine,
    /// through `ask`, about each new Take that has Characters.
    pub(crate) fn sync(
        &mut self,
        id: ProjectId,
        project: &Project,
        ask: &mut dyn FnMut(Command) -> Ticket,
    ) {
        let now: BTreeSet<_> = (project.storyboard.shots())
            .flat_map(|shot| shot.takes.iter().map(|take| (shot.id, take.id)))
            .collect();
        // Those that were there before this window saw them are only scored if
        // the user says so.
        let known = self.takes.get_or_insert_with(|| now.clone());
        for &(shot, take) in now.difference(known) {
            let source = DriftSource::Take { shot, take };
            if let Some(score) = Score::of(project, &cast_of(project, source)) {
                self.sources.entry(source).or_insert(score);
            }
        }
        (self.sources).retain(|source, _| match *source {
            DriftSource::Take { shot, take } => now.contains(&(shot, take)),
            DriftSource::Asset { asset } => project.assets.iter().any(|a| a.id == asset),
        });
        self.takes = Some(now);
        if !self.missing.is_empty() {
            return;
        }
        for (&source, score) in &mut self.sources {
            if !matches!(score.stage, Stage::Due) {
                continue;
            }
            // Whoever was edited meanwhile is scored as they are now.
            let cast: Vec<_> = score.cast.iter().map(|member| member.id).collect();
            let Some(current) = Score::of(project, &cast) else {
                score.stage = Stage::Found(Vec::new());
                continue;
            };
            *score = current;
            score.stage = Stage::Asked(ask(Command::ScoreDrift {
                project: id,
                source,
                characters: score.ids(),
                acceptance: None,
            }));
        }
    }

    /// Takes in the answer to `ticket`, and says whether that was its own. An
    /// analysis that started is heard of by event.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        let mut all = self.sources.values_mut();
        let own = |score: &&mut Score| matches!(score.stage, Stage::Asked(own) if own == ticket);
        let Some(score) = all.find(own) else {
            return false;
        };
        let Err(error) = result else { return true };
        score.stage = match weights::missing_for(error) {
            Some(missing) => {
                self.missing = missing;
                Stage::Due
            }
            None => Stage::Failed(sentence(&error.to_string())),
        };
        true
    }

    /// Takes in what an event says of an analysis that this window asked for.
    pub(crate) fn event(&mut self, event: &Event) {
        match event {
            Event::AnalysisStarted {
                analysis,
                subject: AnalysisSubject::Drift { source, characters },
                ..
            } => {
                // One that somebody else asked for may be of Characters as
                // they no longer are, and nothing here would tell.
                if let Some(score) = self.sources.get_mut(source)
                    && matches!(score.stage, Stage::Asked(_))
                    && score.ids() == *characters
                {
                    score.stage = Stage::Going {
                        analysis: *analysis,
                        progress: 0.0,
                    };
                }
            }
            Event::AnalysisProgress {
                analysis, progress, ..
            } => {
                if let Some(source) = self.going(*analysis)
                    && let Some(Score {
                        stage: Stage::Going { progress: to, .. },
                        ..
                    }) = self.sources.get_mut(&source)
                {
                    *to = *progress;
                }
            }
            Event::AnalysisFinished {
                analysis, outcome, ..
            } => {
                let Some(source) = self.going(*analysis) else {
                    return;
                };
                let after = match outcome {
                    AnalysisOutcome::Succeeded {
                        findings: Findings::Drift { characters, .. },
                    } => Some(Stage::Found(characters.clone())),
                    AnalysisOutcome::Failed { reason, .. } => Some(Stage::Failed(sentence(reason))),
                    AnalysisOutcome::Succeeded { .. } | AnalysisOutcome::Cancelled => None,
                };
                match after.zip(self.sources.get_mut(&source)) {
                    Some((after, score)) => score.stage = after,
                    None => drop(self.sources.remove(&source)),
                }
            }
            _ => {}
        }
    }

    /// A Model was downloaded or deleted.
    pub(crate) fn models_changed(&mut self) {
        self.missing.clear();
    }

    fn going(&self, id: AnalysisId) -> Option<DriftSource> {
        let mut all = self.sources.iter();
        let is_it =
            |stage: &Stage| matches!(stage, Stage::Going { analysis, .. } if *analysis == id);
        all.find_map(|(source, score)| is_it(&score.stage).then_some(*source))
    }

    /// The menu that scores `source`, which the user knows as `name`, against
    /// the Characters ticked in it.
    pub(crate) fn menu(&mut self, ui: &mut Ui, project: &Project, source: DriftSource, name: &str) {
        if project.characters.is_empty() {
            return;
        }
        let score = self.sources.get(&source);
        let mut cast = score.map(Score::ids).unwrap_or_default();
        let mut is_changed = false;
        // It stays open for whoever wants to tick several.
        let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        let button = MenuButton::new(RichText::new("Score…").small()).config(config);
        let (menu, _) = button.ui(ui, |ui| {
            ui.weak("Did it keep the face of…");
            egui::ScrollArea::vertical().show(ui, |ui| {
                for character in &project.characters {
                    let mut is_in = cast.contains(&character.id);
                    if ui.checkbox(&mut is_in, &character.name).changed() {
                        cast.retain(|id| *id != character.id);
                        cast.extend(is_in.then_some(character.id));
                        is_changed = true;
                    }
                }
            });
        });
        let label = format!("Score {name} against Characters");
        menu.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        if is_changed {
            self.ask(project, source, &cast);
        }
    }

    /// Has `source` scored against the Characters `cast`, or forgets its score
    /// if there are none.
    fn ask(&mut self, project: &Project, source: DriftSource, cast: &[CharacterId]) {
        match Score::of(project, cast) {
            Some(score) => drop(self.sources.insert(source, score)),
            None => drop(self.sources.remove(&source)),
        }
    }

    /// The verdict on each Character in `source`, which the user knows as
    /// `name`, or how to get it.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        source: DriftSource,
        name: &str,
    ) -> Outcome {
        let mut out = Outcome::default();
        let own = cast_of(project, source);
        let Some(score) = self.sources.get(&source) else {
            if !own.is_empty()
                && action(ui, "Score its Characters", &format!("Score {name}")).clicked()
            {
                self.ask(project, source, &own);
            }
            return out;
        };
        let mut again = None;
        match &score.stage {
            Stage::Due if !self.missing.is_empty() => {
                let size = weights::download_size(&self.missing);
                ui.weak(format!(
                    "To say whether it kept its Characters, the face Models are needed, a \
                     download of {size}."
                ));
                let label = format!("Get the face Models to score {name}");
                out.models = action(ui, "Get the face Models…", &label).clicked();
            }
            Stage::Due | Stage::Asked(_) => {
                ui.weak("Looking at the faces…");
            }
            Stage::Going { progress, .. } => {
                ui.weak(format!("Looking at the faces… {:.0} %", progress * 100.0));
            }
            Stage::Found(_) if !score.is_of(project) => {
                ui.weak("Its Characters were edited since it was scored.");
                again = Some("Score again");
            }
            Stage::Found(found) => {
                for found in found {
                    let mut all = project.characters.iter();
                    let Some(character) = all.find(|c| c.id == found.character) else {
                        continue;
                    };
                    let at = ui
                        .horizontal_wrapped(|ui| verdict(ui, &character.name, &found.drift, name));
                    out.look = at.inner.map(|at| (source, at)).or(out.look);
                }
            }
            Stage::Failed(why) => {
                ui.colored_label(legible::warning(ui.visuals()), why);
                again = Some("Try again");
            }
        }
        if let Some(text) = again
            && action(ui, text, &format!("{text}: {name}")).clicked()
        {
            let cast = score.ids();
            self.ask(project, source, &cast);
        }
        out
    }
}

impl Score {
    /// One of those of `cast` that `project` still has, to be asked for. `None`
    /// if it has none.
    fn of(project: &Project, cast: &[CharacterId]) -> Option<Score> {
        let characters = project.characters.iter();
        let cast: Vec<_> = characters
            .filter(|character| cast.contains(&character.id))
            .map(Member::of)
            .collect();
        (!cast.is_empty()).then_some(Score {
            cast,
            stage: Stage::Due,
        })
    }

    fn ids(&self) -> Vec<CharacterId> {
        self.cast.iter().map(|member| member.id).collect()
    }

    /// Whether its Characters are as they were when it was asked for.
    fn is_of(&self, project: &Project) -> bool {
        let as_it_was = |member: &Member| {
            let mut now = project.characters.iter();
            now.any(|now| now.id == member.id && now.references == member.references)
        };
        self.cast.iter().all(as_it_was)
    }
}

impl Member {
    fn of(character: &Character) -> Member {
        Member {
            id: character.id,
            references: character.references.clone(),
        }
    }
}

/// The Characters that `source` was made with.
fn cast_of(project: &Project, source: DriftSource) -> Vec<CharacterId> {
    let DriftSource::Take { shot, take } = source else {
        return Vec::new();
    };
    let shot = project.storyboard.shot(shot);
    let take = shot.and_then(|shot| shot.takes.iter().find(|t| t.id == take));
    let made_with = take.map(|take| take.characters.iter().map(|c| c.character));
    let made_with = made_with.into_iter().flatten();
    made_with.collect::<BTreeSet<_>>().into_iter().collect()
}

/// Says in a word, with an icon, what `drift` comes to for the Character `who`
/// in what the user knows as `of`. Returns the time when they were least
/// themselves, if the user wants to see that.
fn verdict(ui: &mut Ui, who: &str, drift: &Drift, of: &str) -> Option<Rational> {
    let weak = ui.visuals().weak_text_color();
    let (verdict, frames, seen_in, likeness) = match drift {
        Drift::Scored {
            verdict,
            frames,
            seen_in,
            likeness,
        } => (*verdict, frames, seen_in, likeness),
        Drift::NotScorable { why } => {
            let why = match why {
                NotScorable::NoFaceInReferences => "none of their images shows one face",
                NotScorable::NoPicture => "there is no picture",
            };
            icon(ui, Icon::Nothing, weak);
            ui.weak(format!("{who}: can't be scored, as {why}."));
            return None;
        }
    };
    let (mark, word, colour) = match verdict {
        DriftVerdict::Holds => (Icon::Tick, "holds", ui.visuals().text_color()),
        DriftVerdict::Unsure => (Icon::Question, "unsure", legible::warning(ui.visuals())),
        DriftVerdict::Drifted => (Icon::Alert, "drifted", legible::error(ui.visuals())),
        DriftVerdict::NotSeen => (Icon::Nothing, "not seen", weak),
    };
    icon(ui, mark, colour);
    let text = format!("{who}: {word}");
    let Some(likeness) = likeness else {
        let looked = format!("None of the {frames} Frames looked at shows a face like theirs.");
        ui.weak(text).on_hover_text(looked);
        return None;
    };
    let at = likeness.lowest_at;
    let label = format!(
        "{who}: {word} in {of}. Go to where they look least like themselves, at {:.2} s",
        seconds(at)
    );
    let seen = format!(
        "Seen in {seen_in} of the {frames} Frames looked at.\nClick to see them where they look \
         least like themselves, at {:.2} s.",
        seconds(at)
    );
    let button = action(ui, &text, &label);
    button.on_hover_text(seen).clicked().then_some(at)
}

/// What goes with the word of a verdict. The fonts have no such characters, so
/// they are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Icon {
    Tick,
    Question,
    Alert,
    Nothing,
}

/// Draws `icon` before what is added to `ui` next. It says nothing to a screen
/// reader that the word after it doesn't.
fn icon(ui: &mut Ui, icon: Icon, colour: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(ICON), Sense::hover());
    let at = |x: f32, y: f32| rect.lerp_inside(vec2(x, y));
    let stroke = Stroke::new(1.5, colour);
    let painter = ui.painter();
    if icon == Icon::Alert {
        let corners = vec![at(0.5, 0.05), at(0.98, 0.93), at(0.02, 0.93)];
        painter.add(Shape::closed_line(corners, stroke));
    } else {
        painter.circle_stroke(rect.center(), ICON / 2.0 - 1.0, stroke);
    }
    let write = |text: &str, y: f32| {
        let font = FontId::proportional(ICON * 0.75);
        painter.text(at(0.5, y), Align2::CENTER_CENTER, text, font, colour);
    };
    match icon {
        Icon::Tick => {
            painter.line(vec![at(0.3, 0.52), at(0.45, 0.67), at(0.7, 0.36)], stroke);
        }
        Icon::Question => write("?", 0.5),
        Icon::Alert => write("!", 0.63),
        Icon::Nothing => {
            painter.line_segment([at(0.3, 0.5), at(0.7, 0.5)], stroke);
        }
    }
}

/// How wide and high an icon is.
const ICON: f32 = 14.0;

#[cfg(test)]
mod tests {
    use studio_core::{Likeness, Similarity};

    use super::*;
    use crate::jobs::tests::project;
    use crate::legible::tests::assert_legible_everywhere;
    use crate::weights::tests::file;

    fn mara() -> Character {
        Character {
            voice: None,
            id: CharacterId(1),
            name: "Mara".to_owned(),
            references: Vec::new(),
        }
    }

    #[test]
    fn every_text_is_legible() {
        let mut project = project();
        project.characters = vec![mara()];
        let source = DriftSource::Asset {
            asset: studio_core::AssetId(1),
        };
        let likeness = Similarity::new(0.4).map(|median| Likeness {
            median,
            lowest: median,
            lowest_at: Rational::ZERO,
        });
        assert!(likeness.is_some());
        let of = |drift| {
            Stage::Found(vec![CharacterDrift {
                character: CharacterId(1),
                drift,
            }])
        };
        let scored = |verdict, likeness| {
            of(Drift::Scored {
                verdict,
                frames: 4,
                seen_in: 2,
                likeness,
            })
        };
        let stages: [fn() -> Stage; 3] = [
            || Stage::Due,
            || Stage::Going {
                analysis: AnalysisId(1),
                progress: 0.5,
            },
            || Stage::Failed("It is broken.".to_owned()),
        ];
        let found = [
            scored(DriftVerdict::Holds, likeness),
            scored(DriftVerdict::Unsure, likeness),
            scored(DriftVerdict::Drifted, likeness),
            scored(DriftVerdict::NotSeen, None),
            of(Drift::NotScorable {
                why: NotScorable::NoFaceInReferences,
            }),
        ];
        for stage in stages.map(|stage| stage()).into_iter().chain(found) {
            let missing = WeightManifest {
                endpoint: studio_core::EndpointId("local/a".to_owned()),
                model: studio_core::ModelId("a".to_owned()),
                files: vec![file(1, 100)],
                note: None,
            };
            let mut scores = Scores {
                missing: vec![missing],
                ..Scores::default()
            };
            let cast = vec![Member::of(&mara())];
            scores.sources.insert(source, Score { cast, stage });
            assert_legible_everywhere(|ui| {
                scores.menu(ui, &project, source, "a.png");
                scores.show(ui, &project, source, "a.png");
            });
        }
    }
}
