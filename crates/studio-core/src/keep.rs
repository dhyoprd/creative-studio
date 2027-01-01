//! Keeping what a Node made as an Asset (ADR-0006), of which the cache has no
//! say: it stays when that is cleared, and anything in the project can use it.

use crate::asset::{Asset, AssetId};
use crate::error::Error;
use crate::exec::MediaRef;
use crate::graph::PortRef;
use crate::made_with::{self, Behind, MadeWith};
use crate::media::{Correction, MediaReader};
use crate::model::Project;
use crate::node_types::NodeRegistry;
use crate::ordered::check_name;
use crate::owner::Owner;
use crate::run::Surroundings;
use crate::sounds::measure_values;
use crate::writer::Compiled;

/// An output to keep as an Asset.
#[derive(Debug, Clone)]
pub(crate) struct Keep {
    pub(crate) owner: Owner,
    pub(crate) output: PortRef,
    /// What the Asset is to be called. Without one it is called after its Node.
    pub(crate) name: Option<String>,
}

/// Media that a Node made, in the project's blobs.
#[derive(Debug, Clone)]
pub(crate) struct Made {
    pub(crate) media: MediaRef,
    /// Whether it derives from the user's media.
    pub(crate) user_media: bool,
    /// The Endpoints behind it.
    pub(crate) made_with: Vec<MadeWith>,
}

impl Made {
    pub(crate) fn into_asset(self, id: AssetId, name: String) -> Asset {
        Asset {
            id,
            name,
            blob: self.media.blob,
            spec: self.media.spec,
            user_media: self.user_media,
            made_with: self.made_with,
            // What a Node makes in 3D is a mesh, which is upright.
            correction: Correction::NONE,
        }
    }
}

/// What is kept, and under which name.
#[derive(Debug, Clone)]
pub(crate) struct Kept {
    pub(crate) name: String,
    pub(crate) made: Made,
}

impl Kept {
    /// Whether `asset` is of this very result: the same bytes, made with the
    /// same.
    pub(crate) fn is(&self, asset: &Asset) -> bool {
        let made = &self.made;
        asset.blob == made.media.blob
            && asset.user_media == made.user_media
            && made_with::are_the_same(&asset.made_with, &made.made_with)
    }
}

impl Keep {
    /// Refuses what no Run could make an Asset of: an output that `project`
    /// doesn't have or that isn't media, and a blank name.
    pub(crate) fn check(&self, project: &Project, types: &NodeRegistry) -> Result<(), Error> {
        if let Some(name) = &self.name {
            check_name("an Asset", name)?;
        }
        let graph = project.owned(self.owner)?.graph;
        let node = self.output.node;
        let node_type = &graph
            .node(node)
            .ok_or(Error::NodeNotFound { node })?
            .node_type;
        // Compile says of an unknown type that it is.
        let Some(node_type) = types.get(node_type) else {
            return Ok(());
        };
        let (owner, output) = (self.owner, self.output.clone());
        match node_type.output(&output.port) {
            None => Err(Error::OutputNotFound { owner, output }),
            Some(makes) if !makes.is_media() => Err(Error::OutputIsNotMedia {
                owner,
                output,
                makes,
            }),
            Some(_) => Ok(()),
        }
    }

    /// The result that the graph, `compiled`, gives for the output, if a Run
    /// would take it out of the cache: [`Error::NoResultToKeep`] if it
    /// wouldn't. Its media is in the project's blobs then.
    pub(crate) fn result(
        self,
        compiled: &Compiled,
        known: &Surroundings,
        reader: &dyn MediaReader,
    ) -> Result<Kept, Error> {
        let Keep {
            owner,
            output,
            name,
        } = self;
        let node = output.node;
        let mut compiled_to = compiled.dag.nodes.iter();
        let node =
            (compiled_to.find(|made| made.id == node)).ok_or(Error::NodeNotFound { node })?;
        let taken = known.taken(node, &compiled.asks).map_err(Error::storage)?;
        let found = taken.and_then(|mut outputs| {
            // Made before M5, so nobody listened to it.
            let blobs = known.cache.blobs();
            measure_values(&mut outputs.values, blobs, reader, &|| false);
            let media = outputs.values.remove(&output.port)?.into_media()?;
            Some((media, outputs.fallbacks))
        });
        let Some((media, fallbacks)) = found else {
            return Err(Error::NoResultToKeep { owner, output });
        };
        let behind = Behind {
            dag: &compiled.dag,
            fallbacks: &fallbacks,
            endpoints: &known.providers.endpoints(),
        };
        Ok(Kept {
            name: match name {
                Some(name) => name.trim().to_owned(),
                None => format!("{owner} Node {} {}", output.node, output.port),
            },
            made: Made {
                media,
                user_media: node.makes_user_media,
                made_with: behind.made_with(node.id, |node| known.cache.record(&node.key)),
            },
        })
    }
}
