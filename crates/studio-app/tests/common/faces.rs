//! Pictures of made-up faces, Characters who have them, and what an analysis
//! says of either.

use std::path::{Path, PathBuf};

use studio_core::api::{Command, Event, Reply, Request};
use studio_core::{
    AnalysisId, AnalysisOutcome, CharacterId, CharacterReference, ColorMeta, ColorRange, Drift,
    DriftSource, Error, Findings, Frame, JobRecord, MediaWriter, PixelFormat, Rational,
    ReferenceFindings, RunAcceptance, YuvMatrix,
};
use studio_media::Writer;
use studio_ml::test_provider::MadeUpFace;

use super::film::Film;

/// The size of the pictures here.
pub const SIZE: (u32, u32) = (160, 120);

/// A grey picture of `faces`.
pub fn picture(faces: &[MadeUpFace]) -> Frame {
    let (width, height) = SIZE;
    let mut picture = Frame {
        pts: Rational::ZERO,
        width,
        height,
        format: PixelFormat::Rgb8,
        color: ColorMeta {
            matrix: YuvMatrix::Bt709,
            range: ColorRange::Full,
        },
        data: vec![90; PixelFormat::Rgb8.frame_len(width, height)],
    };
    for face in faces {
        face.draw(&mut picture);
    }
    picture
}

/// [`picture`] in a file in `dir`.
pub fn still(dir: &Path, name: &str, faces: &[MadeUpFace]) -> PathBuf {
    let file = dir.join(format!("{name}.png"));
    let written = Writer::new().write_still(&file, &picture(faces));
    written.expect("write a picture of made-up faces");
    file
}

/// A video in `dir`, 24 Frames a second, that shows each of `scenes` for half a
/// second.
pub fn clip(dir: &Path, name: &str, scenes: &[Vec<MadeUpFace>]) -> PathBuf {
    let file = dir.join(format!("{name}.mkv"));
    let frames = scenes.iter().flat_map(|faces| vec![picture(faces); 12]);
    super::videos::film(&file, frames.collect());
    file
}

/// A sharp face of `person` in the middle of a picture.
pub fn portrait(person: u8) -> MadeUpFace {
    MadeUpFace::new(person, (50, 30), 60)
}

impl Film<'_> {
    /// Gives `character` these references.
    pub fn set_references(&mut self, character: CharacterId, references: &[CharacterReference]) {
        let project = self.project;
        self.send(Command::SetCharacterReferences {
            project,
            character,
            references: references.to_vec(),
        });
    }

    /// A Character called `name`, shown by all of each of `files`.
    pub fn cast(&mut self, name: &str, files: &[PathBuf]) -> CharacterId {
        let character = self.create_character(name);
        let references: Vec<_> = files
            .iter()
            .map(|file| CharacterReference {
                asset: self.import(file),
                crop: None,
            })
            .collect();
        self.set_references(character, &references);
        character
    }

    pub fn start_analysis(&mut self, command: Command) -> Result<AnalysisId, Error> {
        match self.studio.request(Request::new(command))? {
            Reply::AnalysisStarted { analysis } => Ok(analysis),
            other => panic!("expected AnalysisStarted, got {other:?}"),
        }
    }

    /// How `analysis` ends, and how far it said it was on the way.
    pub fn finish_analysis(&mut self, analysis: AnalysisId) -> (AnalysisOutcome, Vec<f32>) {
        let mut said = Vec::new();
        loop {
            match self.studio.next_event() {
                Event::AnalysisProgress {
                    analysis: of,
                    progress,
                    ..
                } if of == analysis => said.push(progress),
                Event::AnalysisFinished {
                    analysis: of,
                    outcome,
                    ..
                } if of == analysis => return (outcome, said),
                _ => {}
            }
        }
    }

    /// What `command` finds, agreeing to nothing.
    pub fn analyze(&mut self, command: Command) -> Findings {
        let analysis = self.start_analysis(command).unwrap();
        match self.finish_analysis(analysis).0 {
            AnalysisOutcome::Succeeded { findings } => findings,
            other => panic!("the analysis found nothing: {other:?}"),
        }
    }

    /// The command that looks at the references of `character`.
    pub fn look_at(&self, character: CharacterId, acceptance: Option<RunAcceptance>) -> Command {
        Command::AnalyzeReferences {
            project: self.project,
            character,
            acceptance,
        }
    }

    /// What is found of the references of `character`.
    pub fn references_of(&mut self, character: CharacterId) -> Vec<ReferenceFindings> {
        self.suggestion_for(character).0
    }

    /// [`Film::references_of`] and in which order, cut to what, to send them.
    pub fn suggestion_for(
        &mut self,
        character: CharacterId,
    ) -> (Vec<ReferenceFindings>, Vec<CharacterReference>) {
        let command = self.look_at(character, None);
        let Findings::References {
            character: of,
            references,
            suggested,
        } = self.analyze(command)
        else {
            panic!("expected findings of references");
        };
        assert_eq!(of, character);
        (references, suggested)
    }

    /// The command that scores `source` against `characters`, agreeing to
    /// nothing.
    pub fn score(&self, source: DriftSource, characters: &[CharacterId]) -> Command {
        Command::ScoreDrift {
            project: self.project,
            source,
            characters: characters.to_vec(),
            acceptance: None,
        }
    }

    /// How well `source` kept each of `characters`, in their order.
    pub fn drift(&mut self, source: DriftSource, characters: &[CharacterId]) -> Vec<Drift> {
        let command = self.score(source, characters);
        let Findings::Drift {
            source: of,
            characters: found,
        } = self.analyze(command)
        else {
            panic!("expected findings of drift");
        };
        assert_eq!(of, source);
        let ids: Vec<_> = found.iter().map(|found| found.character).collect();
        assert_eq!(ids, characters);
        found.into_iter().map(|found| found.drift).collect()
    }

    /// The Jobs of `analysis`, by the ledger.
    pub fn jobs_of(&mut self, analysis: AnalysisId) -> Vec<JobRecord> {
        let mut jobs = self.jobs();
        jobs.retain(|job| job.analysis.as_ref().is_some_and(|of| of.id == analysis));
        jobs
    }
}
