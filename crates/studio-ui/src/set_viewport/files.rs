//! Where the bytes of the Assets in a Set are. The engine is asked once for each,
//! as the picture is drawn by this window and not by the engine.

use std::collections::HashMap;
use std::path::PathBuf;

use studio_core::api::{Command, Reply};
use studio_core::{Asset, AssetId, BlobHash, Error, ProjectId, ResolvedSet};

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
    Told(Result<PathBuf, String>),
}

impl Files {
    /// Has the engine asked for what `set` shows, if it wasn't before.
    pub(super) fn want(&mut self, set: &ResolvedSet) {
        let pieces = set.set_pieces.iter();
        let pieces = pieces.map(|placed| (placed.media.blob, placed.piece.asset));
        let environment = set.environment.iter().filter_map(|it| {
            let media = it.media.as_ref()?;
            Some((media.blob, it.environment.picture()?))
        });
        for (blob, asset) in pieces.chain(environment) {
            let answer = self.answers.entry(blob);
            answer.or_insert(Answer::Due(asset));
        }
    }

    /// The same for the bytes of `asset`.
    pub(crate) fn want_asset(&mut self, asset: &Asset) {
        let answer = self.answers.entry(asset.blob);
        answer.or_insert(Answer::Due(asset.id));
    }

    /// Where the bytes `blob` names are, once the engine has told, or why it can't.
    pub(crate) fn at(&self, blob: &BlobHash) -> Option<Result<PathBuf, String>> {
        match self.answers.get(blob)? {
            Answer::Due(_) | Answer::Asked(_) => None,
            Answer::Told(told) => Some(told.clone()),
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
        *answer = Answer::Told(match result {
            Ok(Reply::AssetLocated { file, .. }) => Ok(file.clone()),
            Ok(_) => Err("the engine didn't say where it is".to_owned()),
            Err(error) => Err(error.to_string()),
        });
        true
    }
}
