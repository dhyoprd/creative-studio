//! Where the bytes of the Assets in a Set are. The engine is asked once for each,
//! as the picture is drawn by this window and not by the engine.

use std::collections::HashMap;
use std::path::PathBuf;

use studio_core::api::{Command, Reply};
use studio_core::{AssetId, BlobHash, Error, ProjectId, ResolvedSet};

use crate::client::Ticket;

/// The files of one project, by what is in them.
#[derive(Debug, Default)]
pub(crate) struct Files {
    answers: HashMap<BlobHash, Answer>,
}

#[derive(Debug)]
enum Answer {
    /// To be asked for.
    Due(AssetId),
    Asked(Ticket),
    At(PathBuf),
    Failed(String),
}

impl Files {
    /// Has the engine asked for what `set` shows, if it wasn't before.
    pub(super) fn want(&mut self, set: &ResolvedSet) {
        for placed in &set.set_pieces {
            let answer = self.answers.entry(placed.media.blob);
            answer.or_insert(Answer::Due(placed.piece.asset));
        }
    }

    /// Where the bytes `blob` names are, once the engine has told.
    pub(super) fn at(&self, blob: &BlobHash) -> Option<PathBuf> {
        match self.answers.get(blob)? {
            Answer::At(file) => Some(file.clone()),
            _ => None,
        }
    }

    /// Why the engine can't tell.
    pub(super) fn failed(&self, blob: &BlobHash) -> Option<&str> {
        match self.answers.get(blob)? {
            Answer::Failed(why) => Some(why),
            _ => None,
        }
    }

    /// Asks the engine, through `ask`, for what is due.
    pub(crate) fn sync(&mut self, project: ProjectId, ask: &mut dyn FnMut(Command) -> Ticket) {
        for answer in self.answers.values_mut() {
            if let Answer::Due(asset) = *answer {
                *answer = Answer::Asked(ask(Command::LocateAsset { project, asset }));
            }
        }
    }

    /// Takes in the answer to `ticket`, and says whether that was for these.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        let mut answers = self.answers.values_mut();
        let Some(answer) =
            answers.find(|answer| matches!(answer, Answer::Asked(own) if *own == ticket))
        else {
            return false;
        };
        *answer = match result {
            Ok(Reply::AssetLocated { file, .. }) => Answer::At(file.clone()),
            Ok(_) => Answer::Failed("the engine didn't say where it is".to_owned()),
            Err(error) => Answer::Failed(error.to_string()),
        };
        true
    }
}
