//! Project mutations as data: the [`Change`] a client asks for, and the
//! reversible [`Edit`] that makes it. Applying an edit returns the edit that
//! reverts it, which is how undo and redo work for every mutation alike.

use std::collections::BTreeMap;

use crate::api::Mutation;
use crate::asset::{Asset, AssetId, Ingested};
use crate::error::Error;
use crate::graph::{Connection, Detached, Node, NodeId, ParamValue};
use crate::model::{Project, State};
use crate::node_types::NodeTypeId;
use crate::providers::EndpointId;
use crate::storyboard::{Scene, SceneId, Shot, ShotId, Slot};

/// A project mutation as a client asks for it.
pub(crate) enum Change {
    SetScript(String),
    CreateScene {
        name: String,
        index: Option<usize>,
    },
    RenameScene {
        scene: SceneId,
        name: String,
    },
    ReorderScene {
        scene: SceneId,
        index: usize,
    },
    DeleteScene {
        scene: SceneId,
    },
    CreateShot {
        name: String,
        slot: Slot,
    },
    RenameShot {
        shot: ShotId,
        name: String,
    },
    MoveShot {
        shot: ShotId,
        to: Slot,
    },
    DeleteShot {
        shot: ShotId,
    },
    AddNode {
        shot: ShotId,
        node_type: NodeTypeId,
        params: BTreeMap<String, ParamValue>,
    },
    RemoveNode {
        shot: ShotId,
        node: NodeId,
    },
    Connect {
        shot: ShotId,
        connection: Connection,
    },
    Disconnect {
        shot: ShotId,
        connection: Connection,
    },
    SetParam {
        shot: ShotId,
        node: NodeId,
        name: String,
        value: Option<ParamValue>,
    },
    SetOutputNode {
        shot: ShotId,
        node: NodeId,
        output: bool,
    },
    PinEndpoint {
        shot: ShotId,
        node: NodeId,
        endpoint: Option<EndpointId>,
    },
    /// Adds media already ingested into the bundle's blobs as an Asset.
    ImportMedia(Ingested),
}

/// An id a change handed out.
pub(crate) enum NewId {
    Scene(SceneId),
    Shot(ShotId),
    Node(NodeId),
    Asset(AssetId),
}

impl Change {
    /// The name its `changed` event carries.
    pub(crate) fn mutation(&self) -> Mutation {
        match self {
            Change::SetScript(_) => Mutation::SetScript,
            Change::CreateScene { .. } => Mutation::CreateScene,
            Change::RenameScene { .. } => Mutation::RenameScene,
            Change::ReorderScene { .. } => Mutation::ReorderScene,
            Change::DeleteScene { .. } => Mutation::DeleteScene,
            Change::CreateShot { .. } => Mutation::CreateShot,
            Change::RenameShot { .. } => Mutation::RenameShot,
            Change::MoveShot { .. } => Mutation::MoveShot,
            Change::DeleteShot { .. } => Mutation::DeleteShot,
            Change::AddNode { .. } => Mutation::AddNode,
            Change::RemoveNode { .. } => Mutation::RemoveNode,
            Change::Connect { .. } => Mutation::Connect,
            Change::Disconnect { .. } => Mutation::Disconnect,
            Change::SetParam { .. } => Mutation::SetParam,
            Change::SetOutputNode { .. } => Mutation::SetOutputNode,
            Change::PinEndpoint { .. } => Mutation::PinEndpoint,
            Change::ImportMedia(_) => Mutation::ImportMedia,
        }
    }

    /// The edit that makes this change, taking any new id from `state`.
    pub(crate) fn into_edit(self, state: &mut State) -> Result<(Edit, Option<NewId>), Error> {
        Ok(match self {
            Change::SetScript(script) => (Edit::SetScript(script), None),
            Change::CreateScene { name, index } => {
                let id = state.next_ids.scene();
                let scene = Scene::new(id, name);
                (Edit::InsertScene { scene, index }, Some(NewId::Scene(id)))
            }
            Change::RenameScene { scene, name } => (Edit::RenameScene { scene, name }, None),
            Change::ReorderScene { scene, index } => (Edit::ReorderScene { scene, index }, None),
            Change::DeleteScene { scene } => (Edit::RemoveScene { scene }, None),
            Change::CreateShot { name, slot } => {
                let id = state.next_ids.shot();
                let shot = Shot::new(id, name);
                (Edit::InsertShot { shot, slot }, Some(NewId::Shot(id)))
            }
            Change::RenameShot { shot, name } => (Edit::RenameShot { shot, name }, None),
            Change::MoveShot { shot, to } => (Edit::MoveShot { shot, to }, None),
            Change::DeleteShot { shot } => (Edit::RemoveShot { shot }, None),
            Change::AddNode {
                shot,
                node_type,
                params,
            } => {
                let id = state.project.storyboard.graph_mut(shot)?.allocate();
                let node = Node {
                    params,
                    ..Node::new(id, node_type)
                };
                let edit = Edit::InsertNode {
                    shot,
                    node,
                    index: None,
                    detached: Vec::new(),
                };
                (edit, Some(NewId::Node(id)))
            }
            Change::RemoveNode { shot, node } => (Edit::RemoveNode { shot, node }, None),
            Change::Connect { shot, connection } => (
                Edit::Connect {
                    shot,
                    connection,
                    index: None,
                },
                None,
            ),
            Change::Disconnect { shot, connection } => {
                (Edit::Disconnect { shot, connection }, None)
            }
            Change::SetParam {
                shot,
                node,
                name,
                value,
            } => (
                Edit::SetParam {
                    shot,
                    node,
                    name,
                    value,
                },
                None,
            ),
            Change::SetOutputNode { shot, node, output } => {
                (Edit::SetOutputNode { shot, node, output }, None)
            }
            Change::PinEndpoint {
                shot,
                node,
                endpoint,
            } => (
                Edit::PinEndpoint {
                    shot,
                    node,
                    endpoint,
                },
                None,
            ),
            Change::ImportMedia(Ingested { name, blob, spec }) => {
                let id = state.next_ids.asset();
                let asset = Asset {
                    id,
                    name,
                    blob,
                    spec,
                };
                (Edit::InsertAsset { asset }, Some(NewId::Asset(id)))
            }
        })
    }
}

/// A reversible change to a project.
#[derive(Clone)]
pub(crate) enum Edit {
    SetScript(String),
    InsertScene {
        scene: Scene,
        index: Option<usize>,
    },
    RemoveScene {
        scene: SceneId,
    },
    RenameScene {
        scene: SceneId,
        name: String,
    },
    ReorderScene {
        scene: SceneId,
        index: usize,
    },
    InsertShot {
        shot: Shot,
        slot: Slot,
    },
    RemoveShot {
        shot: ShotId,
    },
    RenameShot {
        shot: ShotId,
        name: String,
    },
    MoveShot {
        shot: ShotId,
        to: Slot,
    },
    InsertNode {
        shot: ShotId,
        node: Node,
        index: Option<usize>,
        detached: Detached,
    },
    RemoveNode {
        shot: ShotId,
        node: NodeId,
    },
    Connect {
        shot: ShotId,
        connection: Connection,
        index: Option<usize>,
    },
    Disconnect {
        shot: ShotId,
        connection: Connection,
    },
    SetParam {
        shot: ShotId,
        node: NodeId,
        name: String,
        value: Option<ParamValue>,
    },
    SetOutputNode {
        shot: ShotId,
        node: NodeId,
        output: bool,
    },
    PinEndpoint {
        shot: ShotId,
        node: NodeId,
        endpoint: Option<EndpointId>,
    },
    InsertAsset {
        asset: Asset,
    },
    RemoveAsset {
        asset: AssetId,
    },
}

impl Edit {
    /// Applies the edit, returning the edit that reverts it. On error
    /// nothing has changed.
    pub(crate) fn apply(self, project: &mut Project) -> Result<Edit, Error> {
        let storyboard = &mut project.storyboard;
        Ok(match self {
            Edit::SetScript(script) => {
                Edit::SetScript(std::mem::replace(&mut project.script, script))
            }
            Edit::InsertScene { scene, index } => {
                let id = scene.id;
                storyboard.insert_scene(scene, index)?;
                Edit::RemoveScene { scene: id }
            }
            Edit::RemoveScene { scene } => {
                let (scene, index) = storyboard.remove_scene(scene)?;
                Edit::InsertScene {
                    scene,
                    index: Some(index),
                }
            }
            Edit::RenameScene { scene, name } => Edit::RenameScene {
                scene,
                name: storyboard.rename_scene(scene, name)?,
            },
            Edit::ReorderScene { scene, index } => Edit::ReorderScene {
                scene,
                index: storyboard.reorder_scene(scene, index)?,
            },
            Edit::InsertShot { shot, slot } => {
                let id = shot.id;
                storyboard.insert_shot(shot, slot)?;
                Edit::RemoveShot { shot: id }
            }
            Edit::RemoveShot { shot } => {
                let (shot, slot) = storyboard.remove_shot(shot)?;
                Edit::InsertShot { shot, slot }
            }
            Edit::RenameShot { shot, name } => Edit::RenameShot {
                shot,
                name: storyboard.rename_shot(shot, name)?,
            },
            Edit::MoveShot { shot, to } => Edit::MoveShot {
                shot,
                to: storyboard.move_shot(shot, to)?,
            },
            Edit::InsertNode {
                shot,
                node,
                index,
                detached,
            } => {
                let id = node.id;
                storyboard
                    .graph_mut(shot)?
                    .insert_node(node, index, detached)?;
                Edit::RemoveNode { shot, node: id }
            }
            Edit::RemoveNode { shot, node } => {
                let (node, index, detached) = storyboard.graph_mut(shot)?.remove_node(node)?;
                Edit::InsertNode {
                    shot,
                    node,
                    index: Some(index),
                    detached,
                }
            }
            Edit::Connect {
                shot,
                connection,
                index,
            } => {
                storyboard
                    .graph_mut(shot)?
                    .connect(connection.clone(), index)?;
                Edit::Disconnect { shot, connection }
            }
            Edit::Disconnect { shot, connection } => {
                let index = storyboard.graph_mut(shot)?.disconnect(&connection)?;
                Edit::Connect {
                    shot,
                    connection,
                    index: Some(index),
                }
            }
            Edit::SetParam {
                shot,
                node,
                name,
                value,
            } => Edit::SetParam {
                shot,
                node,
                value: storyboard
                    .graph_mut(shot)?
                    .set_param(node, name.clone(), value)?,
                name,
            },
            Edit::SetOutputNode { shot, node, output } => Edit::SetOutputNode {
                shot,
                node,
                output: storyboard.graph_mut(shot)?.set_output(node, output)?,
            },
            Edit::PinEndpoint {
                shot,
                node,
                endpoint,
            } => Edit::PinEndpoint {
                shot,
                node,
                endpoint: storyboard.graph_mut(shot)?.pin(node, endpoint)?,
            },
            Edit::InsertAsset { asset } => {
                let id = asset.id;
                let assets = &mut project.assets;
                let index = assets.partition_point(|a| a.id < id);
                if assets.get(index).is_some_and(|a| a.id == id) {
                    return Err(Error::Internal {
                        message: format!("Asset {id} already exists"),
                    });
                }
                assets.insert(index, asset);
                Edit::RemoveAsset { asset: id }
            }
            Edit::RemoveAsset { asset } => {
                let assets = &mut project.assets;
                let index = assets
                    .iter()
                    .position(|a| a.id == asset)
                    .ok_or(Error::Internal {
                        message: format!("Asset {asset} does not exist"),
                    })?;
                Edit::InsertAsset {
                    asset: assets.remove(index),
                }
            }
        })
    }
}
