//! Project mutations as data: the [`Change`] a client asks for, and the
//! reversible [`Edit`] that makes it. Applying an edit returns the edit that
//! reverts it, which is how undo and redo work for every mutation alike.

use std::collections::{BTreeMap, BTreeSet};

use crate::api::Mutation;
use crate::asset::{Asset, AssetId, Ingested};
use crate::camera::CameraPath;
use crate::camera_moves::CameraMove;
use crate::character::{self, Character, CharacterId, CharacterReference};
use crate::cloning::VoiceClone;
use crate::cue::{self, Cue, CueId};
use crate::cue_fit::UnplacedCue;
use crate::error::Error;
use crate::fades;
use crate::graph::{Connection, Detached, Node, NodeEditor, NodeId, NodePin, ParamValue};
use crate::keep::Kept;
use crate::lights::Environment;
use crate::links::{self, HasSound, WithSound};
use crate::media::Correction;
use crate::mixing::{ClipSound, ClipSoundChange, Gain, Pan, TrackSound};
use crate::model::{NextIds, Project, State};
use crate::node_types::NodeTypeId;
use crate::owner::{Owner, find_take};
use crate::providers::{EndpointId, ModelId};
use crate::routing::RoutingPolicy;
use crate::run::{NewTake, TakeMedia};
use crate::seed::{SeededClip, SeededCue, Seeding};
use crate::sets::{NewSetItem, SetHolder, SetItemChange, SetItemId, SetItemKind, SetItems};
use crate::simple_shape::PlacedShape;
use crate::storyboard::{Scene, SceneId, Shot, ShotId, Slot};
use crate::take::{Take, TakeId, TakeOutput};
use crate::time::Rational;
use crate::timeline::{Clip, ClipId, ClipSource, PlacedTake, Timeline, Track, TrackId, TrackKind};
use crate::voice::{self, ProviderVoice, Voice, VoiceBinding, VoiceId, VoiceReference};

/// A project mutation as a client asks for it.
pub(crate) enum Change {
    SetScript(String),
    SetRoutingPolicy(RoutingPolicy),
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
    CreateCue {
        name: String,
        index: Option<usize>,
    },
    RenameCue {
        cue: CueId,
        name: String,
    },
    ReorderCue {
        cue: CueId,
        index: usize,
    },
    DeleteCue {
        cue: CueId,
    },
    SetAnchoredShots {
        cue: CueId,
        shots: Vec<ShotId>,
    },
    SetCamera {
        shot: ShotId,
        camera: CameraPath,
    },
    ApplyCameraMoves {
        shot: ShotId,
        moves: Vec<CameraMove>,
    },
    PlaceSetItem {
        holder: SetHolder,
        new: NewSetItem,
    },
    /// Places a shape that ships with the app, and adds it as an Asset first unless
    /// there is one of it.
    PlaceSimpleShape {
        shape: Kept,
        place: PlacedShape,
    },
    UpdateSetItem {
        item: SetItemId,
        change: SetItemChange,
    },
    /// Puts a changed copy of what a Shot inherits in its place.
    UpdateSetItemInShot {
        shot: ShotId,
        item: SetItemId,
        change: SetItemChange,
    },
    RemoveSetItem {
        item: SetItemId,
    },
    HideSetItem {
        shot: ShotId,
        item: SetItemId,
    },
    ShowSetItem {
        shot: ShotId,
        item: SetItemId,
    },
    SetEnvironment {
        scene: SceneId,
        environment: Option<Environment>,
    },
    HideEnvironment {
        shot: ShotId,
    },
    ShowEnvironment {
        shot: ShotId,
    },
    CreateCharacter {
        name: String,
    },
    RenameCharacter {
        character: CharacterId,
        name: String,
    },
    DeleteCharacter {
        character: CharacterId,
    },
    SetCharacterReferences {
        character: CharacterId,
        references: Vec<CharacterReference>,
    },
    SetCharacterVoice {
        character: CharacterId,
        voice: Option<VoiceId>,
    },
    CreateVoice {
        name: String,
    },
    RenameVoice {
        voice: VoiceId,
        name: String,
    },
    DeleteVoice {
        voice: VoiceId,
    },
    SetVoiceDescription {
        voice: VoiceId,
        description: Option<String>,
    },
    SetVoiceReferences {
        voice: VoiceId,
        references: Vec<VoiceReference>,
    },
    AddVoiceBinding {
        voice: VoiceId,
        of: ProviderVoice,
    },
    RemoveVoiceBinding {
        voice: VoiceId,
        of: ProviderVoice,
    },
    AddNode {
        owner: Owner,
        node_type: NodeTypeId,
        params: BTreeMap<String, ParamValue>,
    },
    RemoveNode {
        owner: Owner,
        node: NodeId,
    },
    Connect {
        owner: Owner,
        connection: Connection,
    },
    Disconnect {
        owner: Owner,
        connection: Connection,
    },
    SetParam {
        owner: Owner,
        node: NodeId,
        name: String,
        value: Option<ParamValue>,
    },
    SetOutputNode {
        owner: Owner,
        node: NodeId,
        output: bool,
    },
    /// Pins a Node to an Endpoint, or unpins it, and leaves whether other
    /// Models are allowed.
    PinEndpoint {
        owner: Owner,
        node: NodeId,
        endpoint: Option<EndpointId>,
    },
    /// Pins a Node to a Model, or unpins it, and sets whether other Models
    /// are allowed.
    SetNodeRouting {
        owner: Owner,
        node: NodeId,
        model: Option<ModelId>,
        allow_other_models: bool,
    },
    /// Gives a Node a seed it hasn't got.
    Reroll {
        owner: Owner,
        node: NodeId,
    },
    /// Sets the editor metadata of one or more Nodes of a Shot or a Cue, each once.
    SetNodeEditor {
        owner: Owner,
        nodes: Vec<(NodeId, NodeEditor)>,
    },
    AddTrack {
        kind: TrackKind,
    },
    PlaceClip {
        track: TrackId,
        source: ClipSource,
        start: Rational,
        in_point: Rational,
        out_point: Rational,
        with_sound: bool,
    },
    AddClipSound {
        clip: ClipId,
    },
    LinkClips {
        picture: ClipId,
        sound: ClipId,
    },
    UnlinkClip {
        clip: ClipId,
    },
    MoveClip {
        clip: ClipId,
        track: Option<TrackId>,
        start: Rational,
    },
    TrimClip {
        clip: ClipId,
        in_point: Rational,
        out_point: Rational,
    },
    RemoveClip {
        clip: ClipId,
    },
    PinClip {
        clip: ClipId,
        take: Option<TakeId>,
    },
    SetClipOutput {
        clip: ClipId,
        output: Option<NodeId>,
    },
    /// Sets of how a Clip sounds what is given.
    SetClipSound {
        clip: ClipId,
        change: ClipSoundChange,
    },
    /// Sets of how a Track sounds what is given.
    SetTrackSound {
        track: TrackId,
        gain: Option<Gain>,
        pan: Option<Pan>,
        muted: Option<bool>,
    },
    /// Places the selected Take of every Storyboard Shot not yet on the
    /// Timeline, on `track` or the first video Track.
    SeedTimeline {
        track: Option<TrackId>,
    },
    /// Adds media already ingested into the bundle's blobs as an Asset.
    ImportMedia(Ingested),
    /// Adds what a Node made, its media in the bundle's blobs, as an Asset
    /// unless there is one of it.
    KeepAsAsset(Kept),
    /// The same with a shape that ships with the app.
    AddSimpleShape(Kept),
    SetCorrection {
        asset: AssetId,
        correction: Correction,
    },
    SelectTake {
        owner: Owner,
        take: TakeId,
    },
    /// Adds a Run's Take, its media already ingested into the bundle's
    /// blobs, and makes it the selected Take.
    AddTake {
        owner: Owner,
        made: NewTake,
    },
}

/// What a change has to tell its client.
pub(crate) enum Report {
    Scene(SceneId),
    Shot(ShotId),
    SetItem(SetItemId),
    Cue(CueId),
    Character(CharacterId),
    Voice(VoiceId),
    /// A Voice is deleted, and these clones of it stay with their Providers.
    VoiceDeleted {
        clones: Vec<VoiceClone>,
    },
    Node(NodeId),
    Asset(AssetId),
    /// The Asset of what was to be kept, and whether there was one already.
    Kept {
        asset: AssetId,
        already: bool,
    },
    Take(TakeId),
    Track(TrackId),
    /// A Clip, the one with its sound if that was placed too, and whether it
    /// wasn't as nobody knows yet whether there is any.
    Clip {
        clip: ClipId,
        sound: Option<ClipId>,
        unmeasured: bool,
    },
    /// What seeding the Timeline placed, of pictures and of sounds, of which
    /// pictures nobody knows yet whether they have any, which Shots it skipped,
    /// and which of those hold only audio. Then the Clips of Cues, and the
    /// Cues that couldn't be placed.
    Seeded {
        placed: Vec<ClipId>,
        sounds: Vec<ClipId>,
        unmeasured: Vec<ClipId>,
        skipped: Vec<ShotId>,
        audio_only: Vec<ShotId>,
        cues: Vec<ClipId>,
        unplaced_cues: Vec<UnplacedCue>,
    },
}

impl Change {
    /// The name its `changed` event carries.
    pub(crate) fn mutation(&self) -> Mutation {
        match self {
            Change::SetScript(_) => Mutation::SetScript,
            Change::SetRoutingPolicy(_) => Mutation::SetRoutingPolicy,
            Change::CreateScene { .. } => Mutation::CreateScene,
            Change::RenameScene { .. } => Mutation::RenameScene,
            Change::ReorderScene { .. } => Mutation::ReorderScene,
            Change::DeleteScene { .. } => Mutation::DeleteScene,
            Change::CreateShot { .. } => Mutation::CreateShot,
            Change::RenameShot { .. } => Mutation::RenameShot,
            Change::MoveShot { .. } => Mutation::MoveShot,
            Change::DeleteShot { .. } => Mutation::DeleteShot,
            Change::CreateCue { .. } => Mutation::CreateCue,
            Change::RenameCue { .. } => Mutation::RenameCue,
            Change::ReorderCue { .. } => Mutation::ReorderCue,
            Change::DeleteCue { .. } => Mutation::DeleteCue,
            Change::SetAnchoredShots { .. } => Mutation::SetAnchoredShots,
            Change::SetCamera { .. } => Mutation::SetCamera,
            Change::ApplyCameraMoves { .. } => Mutation::ApplyCameraMoves,
            Change::PlaceSetItem { new, .. } => match new.kind() {
                SetItemKind::SetPiece => Mutation::PlaceSetPiece,
                SetItemKind::Light => Mutation::PlaceLight,
            },
            Change::PlaceSimpleShape { .. } => Mutation::PlaceSimpleShape,
            Change::UpdateSetItem { change, .. } => match change.kind() {
                SetItemKind::SetPiece => Mutation::UpdateSetPiece,
                SetItemKind::Light => Mutation::UpdateLight,
            },
            Change::UpdateSetItemInShot { change, .. } => match change.kind() {
                SetItemKind::SetPiece => Mutation::UpdateSetPieceInShot,
                SetItemKind::Light => Mutation::UpdateLightInShot,
            },
            Change::RemoveSetItem { .. } => Mutation::RemoveSetItem,
            Change::HideSetItem { .. } => Mutation::HideSetItem,
            Change::ShowSetItem { .. } => Mutation::ShowSetItem,
            Change::SetEnvironment { .. } => Mutation::SetEnvironment,
            Change::HideEnvironment { .. } => Mutation::HideEnvironment,
            Change::ShowEnvironment { .. } => Mutation::ShowEnvironment,
            Change::CreateCharacter { .. } => Mutation::CreateCharacter,
            Change::RenameCharacter { .. } => Mutation::RenameCharacter,
            Change::DeleteCharacter { .. } => Mutation::DeleteCharacter,
            Change::SetCharacterReferences { .. } => Mutation::SetCharacterReferences,
            Change::SetCharacterVoice { .. } => Mutation::SetCharacterVoice,
            Change::CreateVoice { .. } => Mutation::CreateVoice,
            Change::RenameVoice { .. } => Mutation::RenameVoice,
            Change::DeleteVoice { .. } => Mutation::DeleteVoice,
            Change::SetVoiceDescription { .. } => Mutation::SetVoiceDescription,
            Change::SetVoiceReferences { .. } => Mutation::SetVoiceReferences,
            Change::AddVoiceBinding { .. } => Mutation::AddVoiceBinding,
            Change::RemoveVoiceBinding { .. } => Mutation::RemoveVoiceBinding,
            Change::AddNode { .. } => Mutation::AddNode,
            Change::RemoveNode { .. } => Mutation::RemoveNode,
            Change::Connect { .. } => Mutation::Connect,
            Change::Disconnect { .. } => Mutation::Disconnect,
            Change::SetParam { .. } => Mutation::SetParam,
            Change::SetOutputNode { .. } => Mutation::SetOutputNode,
            Change::PinEndpoint { .. } => Mutation::PinEndpoint,
            Change::SetNodeRouting { .. } => Mutation::SetNodeRouting,
            Change::Reroll { .. } => Mutation::Reroll,
            Change::SetNodeEditor { .. } => Mutation::SetNodeEditor,
            Change::AddTrack { .. } => Mutation::AddTrack,
            Change::PlaceClip { .. } => Mutation::PlaceClip,
            Change::AddClipSound { .. } => Mutation::AddClipSound,
            Change::LinkClips { .. } => Mutation::LinkClips,
            Change::UnlinkClip { .. } => Mutation::UnlinkClip,
            Change::MoveClip { .. } => Mutation::MoveClip,
            Change::TrimClip { .. } => Mutation::TrimClip,
            Change::RemoveClip { .. } => Mutation::RemoveClip,
            Change::PinClip { .. } => Mutation::PinClip,
            Change::SetClipOutput { .. } => Mutation::SetClipOutput,
            Change::SetClipSound { .. } => Mutation::SetClipSound,
            Change::SetTrackSound { .. } => Mutation::SetTrackSound,
            Change::SeedTimeline { .. } => Mutation::SeedTimeline,
            Change::ImportMedia(_) => Mutation::ImportMedia,
            Change::KeepAsAsset(_) => Mutation::KeepAsAsset,
            Change::AddSimpleShape(_) => Mutation::AddSimpleShape,
            Change::SetCorrection { .. } => Mutation::SetCorrection,
            Change::SelectTake { .. } => Mutation::SelectTake,
            Change::AddTake { .. } => Mutation::AddTake,
        }
    }

    /// The edit that makes this change, taking any new id from `state`.
    pub(crate) fn into_edit(self, state: &mut State) -> Result<(Edit, Option<Report>), Error> {
        Ok(match self {
            Change::SetScript(script) => (Edit::SetScript(script), None),
            Change::SetRoutingPolicy(policy) => (Edit::SetRoutingPolicy(policy), None),
            Change::CreateScene { name, index } => {
                let id = state.next_ids.scene();
                let scene = Scene::new(id, name);
                (Edit::InsertScene { scene, index }, Some(Report::Scene(id)))
            }
            Change::RenameScene { scene, name } => (Edit::RenameScene { scene, name }, None),
            Change::ReorderScene { scene, index } => (Edit::ReorderScene { scene, index }, None),
            Change::DeleteScene { scene } => {
                let found = state.project.storyboard.scene(scene);
                let shots = found.map_or(&[][..], |scene| &scene.shots);
                let shots = Vec::from_iter(shots.iter().map(|shot| shot.id));
                let mut edits = edits_unanchoring(&state.project, &shots);
                edits.push(Edit::RemoveScene { scene });
                (Edit::All(edits), None)
            }
            Change::CreateShot { name, slot } => {
                let id = state.next_ids.shot();
                let shot = Shot::new(id, name);
                (Edit::InsertShot { shot, slot }, Some(Report::Shot(id)))
            }
            Change::RenameShot { shot, name } => (Edit::RenameShot { shot, name }, None),
            Change::MoveShot { shot, to } => (Edit::MoveShot { shot, to }, None),
            Change::DeleteShot { shot } => {
                let mut edits = edits_unanchoring(&state.project, &[shot]);
                edits.push(Edit::RemoveShot { shot });
                (Edit::All(edits), None)
            }
            Change::CreateCue { name, index } => {
                let id = state.next_ids.cue();
                let cue = Cue::new(id, name);
                (Edit::InsertCue { cue, index }, Some(Report::Cue(id)))
            }
            Change::RenameCue { cue, name } => (Edit::RenameCue { cue, name }, None),
            Change::ReorderCue { cue, index } => (Edit::ReorderCue { cue, index }, None),
            Change::DeleteCue { cue } => (Edit::RemoveCue { cue }, None),
            Change::SetAnchoredShots { cue, shots } => {
                (Edit::SetAnchoredShots { cue, shots }, None)
            }
            Change::SetCamera { shot, camera } => (Edit::SetCamera { shot, camera }, None),
            Change::ApplyCameraMoves { shot, moves } => {
                let set = &state.project.storyboard.shot_mut(shot)?.set;
                let camera = set.camera.with_moves(&moves)?;
                (Edit::SetCamera { shot, camera }, None)
            }
            Change::PlaceSetItem { holder, new } => {
                let project = &state.project;
                let items = project.storyboard.set_items(holder)?;
                let item = state.next_ids.set_item();
                let items = items.clone().with(project.new_set_item(item, new)?);
                let edit = Edit::SetItems { holder, items };
                (edit, Some(Report::SetItem(item)))
            }
            Change::PlaceSimpleShape { shape, place } => {
                let PlacedShape {
                    holder,
                    name,
                    transform,
                } = place;
                let known = state.project.assets.iter().find(|asset| shape.is(asset));
                let (asset, added) = match known.map(|asset| asset.id) {
                    Some(asset) => (asset, None),
                    None => {
                        let id = state.next_ids.asset();
                        (id, Some(shape.made.into_asset(id, shape.name)))
                    }
                };
                let item = state.next_ids.set_item();
                let is_new = added.is_some();
                // So that it is checked and named as any other.
                state.project.assets.extend(added);
                let new = NewSetItem::SetPiece {
                    asset,
                    name,
                    transform,
                };
                let project = &state.project;
                let items = project.storyboard.set_items(holder)?.clone();
                let items = items.with(project.new_set_item(item, new)?);
                let added = is_new.then(|| state.project.assets.pop()).flatten();
                let mut edits = Vec::from_iter(added.map(|asset| Edit::InsertAsset { asset }));
                edits.push(Edit::SetItems { holder, items });
                (Edit::All(edits), Some(Report::SetItem(item)))
            }
            Change::UpdateSetItem { item, change } => {
                if change.is_empty() {
                    return Err(names_nothing(match change.kind() {
                        SetItemKind::SetPiece => "update_set_piece",
                        SetItemKind::Light => "update_light",
                    }));
                }
                let project = &state.project;
                let (holder, items, old) = project.storyboard.set_item(item)?;
                let changed = project.changed_set_item(old.clone(), change)?;
                if changed == old {
                    return Ok((Edit::All(Vec::new()), None));
                }
                let items = items.clone().with(changed);
                (Edit::SetItems { holder, items }, None)
            }
            Change::UpdateSetItemInShot { shot, item, change } => {
                if change.is_empty() {
                    return Err(names_nothing(match change.kind() {
                        SetItemKind::SetPiece => "update_set_piece_in_shot",
                        SetItemKind::Light => "update_light_in_shot",
                    }));
                }
                let project = &state.project;
                let storyboard = &project.storyboard;
                storyboard.check_inherited(shot, item)?;
                let set = storyboard.set(shot)?;
                let mut hidden = set.hidden.clone();
                if !hidden.insert(item) {
                    return Err(Error::SetItemIsHidden { shot, item });
                }
                let (_, _, old) = storyboard.set_item(item)?;
                let changed = project.changed_set_item(old, change)?;
                let id = state.next_ids.set_item();
                let edits = vec![
                    Edit::SetHidden { shot, hidden },
                    Edit::SetItems {
                        holder: SetHolder::Shot(shot),
                        items: set.items.clone().with(changed.with_id(id)),
                    },
                ];
                (Edit::All(edits), Some(Report::SetItem(id)))
            }
            Change::RemoveSetItem { item } => {
                let (holder, items) = state.project.storyboard.holder_of(item)?;
                let items = items.without(item);
                (Edit::SetItems { holder, items }, None)
            }
            Change::HideSetItem { shot, item } => {
                let storyboard = &state.project.storyboard;
                storyboard.check_inherited(shot, item)?;
                let mut hidden = storyboard.set(shot)?.hidden.clone();
                let edit = match hidden.insert(item) {
                    true => Edit::SetHidden { shot, hidden },
                    false => Edit::All(Vec::new()),
                };
                (edit, None)
            }
            Change::ShowSetItem { shot, item } => {
                let storyboard = &state.project.storyboard;
                let mut hidden = storyboard.set(shot)?.hidden.clone();
                if hidden.remove(&item) {
                    return Ok((Edit::SetHidden { shot, hidden }, None));
                }
                // It is there already, if the Shot inherits it at all.
                storyboard.check_inherited(shot, item)?;
                (Edit::All(Vec::new()), None)
            }
            Change::SetEnvironment { scene, environment } => {
                let project = &state.project;
                let environment = environment
                    .map(|environment| project.checked_environment(environment))
                    .transpose()?;
                let found = project.storyboard.scene(scene);
                let old = found.ok_or(Error::SceneNotFound { scene })?;
                let edit = match old.location.environment == environment {
                    true => Edit::All(Vec::new()),
                    false => Edit::SetEnvironment { scene, environment },
                };
                (edit, None)
            }
            Change::HideEnvironment { shot } => (hide_environment(state, shot, true)?, None),
            Change::ShowEnvironment { shot } => (hide_environment(state, shot, false)?, None),
            Change::CreateCharacter { name } => {
                let id = state.next_ids.character();
                let character = Character {
                    id,
                    name,
                    references: Vec::new(),
                    voice: None,
                };
                let edit = Edit::InsertCharacter {
                    character,
                    index: None,
                };
                (edit, Some(Report::Character(id)))
            }
            Change::RenameCharacter { character, name } => {
                (Edit::RenameCharacter { character, name }, None)
            }
            Change::DeleteCharacter { character } => (Edit::RemoveCharacter { character }, None),
            Change::SetCharacterReferences {
                character,
                references,
            } => {
                let edit = Edit::SetCharacterReferences {
                    character,
                    references,
                };
                (edit, None)
            }
            Change::SetCharacterVoice { character, voice } => {
                (Edit::SetCharacterVoice { character, voice }, None)
            }
            Change::CreateVoice { name } => {
                let id = state.next_ids.voice();
                let voice = Voice {
                    id,
                    name,
                    description: None,
                    references: Vec::new(),
                    bindings: Vec::new(),
                };
                let edit = Edit::InsertVoice {
                    voice,
                    index: None,
                    characters: Vec::new(),
                };
                (edit, Some(Report::Voice(id)))
            }
            Change::RenameVoice { voice, name } => (Edit::RenameVoice { voice, name }, None),
            Change::DeleteVoice { voice } => {
                let clones = state.project.clones_of(voice).cloned().collect();
                (
                    Edit::RemoveVoice { voice },
                    Some(Report::VoiceDeleted { clones }),
                )
            }
            Change::SetVoiceDescription { voice, description } => {
                (Edit::SetVoiceDescription { voice, description }, None)
            }
            Change::SetVoiceReferences { voice, references } => {
                (Edit::SetVoiceReferences { voice, references }, None)
            }
            Change::AddVoiceBinding { voice, of } => {
                let bindings = state.project.bindings_with(voice, of)?;
                (Edit::SetVoiceBindings { voice, bindings }, None)
            }
            Change::RemoveVoiceBinding { voice, of } => {
                let bindings = state.project.bindings_without(voice, of)?;
                (Edit::SetVoiceBindings { voice, bindings }, None)
            }
            Change::AddNode {
                owner,
                node_type,
                params,
            } => {
                let graph = state.project.graph_mut(owner)?;
                let id = graph.allocate();
                let node = Node {
                    params,
                    editor: NodeEditor {
                        position: graph.free_position(),
                        ..NodeEditor::default()
                    },
                    ..Node::new(id, node_type)
                };
                let edit = Edit::InsertNode {
                    owner,
                    node,
                    index: None,
                    detached: Vec::new(),
                };
                (edit, Some(Report::Node(id)))
            }
            Change::RemoveNode { owner, node } => (Edit::RemoveNode { owner, node }, None),
            Change::Connect { owner, connection } => (
                Edit::Connect {
                    owner,
                    connection,
                    index: None,
                },
                None,
            ),
            Change::Disconnect { owner, connection } => {
                (Edit::Disconnect { owner, connection }, None)
            }
            Change::SetParam {
                owner,
                node,
                name,
                value,
            } => (
                Edit::SetParam {
                    owner,
                    node,
                    name,
                    value,
                },
                None,
            ),
            Change::SetOutputNode {
                owner,
                node,
                output,
            } => (
                Edit::SetOutputNode {
                    owner,
                    node,
                    output,
                },
                None,
            ),
            Change::PinEndpoint {
                owner,
                node,
                endpoint,
            } => {
                let graph = state.project.graph_mut(owner)?;
                let allow_other_models = graph
                    .node(node)
                    .ok_or(Error::NodeNotFound { node })?
                    .allow_other_models;
                let edit = Edit::SetNodeRouting {
                    owner,
                    node,
                    pin: endpoint.map(NodePin::Endpoint),
                    allow_other_models,
                };
                (edit, None)
            }
            Change::SetNodeRouting {
                owner,
                node,
                model,
                allow_other_models,
            } => (
                Edit::SetNodeRouting {
                    owner,
                    node,
                    pin: model.map(|model| NodePin::Model { model }),
                    allow_other_models,
                },
                None,
            ),
            Change::Reroll { owner, node } => {
                let old = state
                    .project
                    .graph_mut(owner)?
                    .node(node)
                    .ok_or(Error::NodeNotFound { node })?
                    .seed;
                let seed = new_seed(old)?;
                (Edit::SetSeed { owner, node, seed }, None)
            }
            Change::SetNodeEditor { owner, nodes } => {
                if nodes.is_empty() {
                    return Err(Error::InvalidArgument {
                        reason: "set_node_editor needs at least one Node".to_owned(),
                    });
                }
                let mut seen = std::collections::BTreeSet::new();
                if let Some((node, _)) = nodes.iter().find(|(node, _)| !seen.insert(*node)) {
                    return Err(Error::InvalidArgument {
                        reason: format!("set_node_editor names Node {node} more than once"),
                    });
                }
                let nodes = nodes
                    .into_iter()
                    .map(|(node, editor)| (node, editor.tidied()))
                    .collect();
                (Edit::SetNodeEditor { owner, nodes }, None)
            }
            Change::AddTrack { kind } => {
                let id = state.next_ids.track();
                let track = Track {
                    id,
                    kind,
                    clips: Vec::new(),
                };
                (
                    Edit::InsertTrack { track, index: None },
                    Some(Report::Track(id)),
                )
            }
            Change::PlaceClip {
                track,
                source,
                start,
                in_point,
                out_point,
                with_sound,
            } => {
                let kind = state.project.timeline.track(track)?.kind;
                state.project.media_for(kind, &source)?;
                let mut clip = Clip {
                    id: state.next_ids.clip(),
                    source,
                    start,
                    in_point,
                    out_point,
                    linked: None,
                    sound: ClipSound::default(),
                };
                let has_sound = match with_sound && !kind.is_audio() {
                    true => state.project.has_sound(&clip.source),
                    false => HasSound::No,
                };
                let id = clip.id;
                let (mut edits, mut sound) = (Vec::new(), None);
                if let HasSound::Yes(_) = has_sound {
                    let mut timeline = state.project.timeline.clone();
                    let made = links::with_sound(&mut state.next_ids, &mut timeline, clip)?;
                    (clip, edits, sound) = (made.picture, made.edits, Some(made.sound));
                }
                edits.push(Edit::InsertClip { track, clip });
                let report = Report::Clip {
                    clip: id,
                    sound,
                    unmeasured: matches!(has_sound, HasSound::Unmeasured),
                };
                (Edit::All(edits), Some(report))
            }
            Change::AddClipSound { clip } => {
                let (track, clip) = placed_on_video(state, clip)?;
                ensure_unlinked(&clip)?;
                let project = &state.project;
                let sound = match project.has_sound(&clip.source) {
                    HasSound::Yes(sound) => sound,
                    HasSound::Unmeasured => return Err(Error::SoundUnmeasured { clip: clip.id }),
                    HasSound::No => {
                        // Why, if there is any media.
                        project.sound(&clip.source)?;
                        return Err(Error::ClipHasNoMedia { clip: clip.id });
                    }
                };
                if let Some(clip) = project.sound_beside(&clip, sound) {
                    return Err(Error::SoundIsPlaced { clip });
                }
                let mut timeline = project.timeline.clone();
                let WithSound {
                    picture: clip,
                    sound,
                    mut edits,
                } = links::with_sound(&mut state.next_ids, &mut timeline, clip)?;
                edits.push(Edit::ReplaceClip { track, clip });
                let report = Report::Clip {
                    clip: sound,
                    sound: None,
                    unmeasured: false,
                };
                (Edit::All(edits), Some(report))
            }
            Change::LinkClips { picture, sound } => {
                let (seen_on, mut picture) = placed_on_video(state, picture)?;
                let (heard_on, mut sound) = placed_on_audio(state, sound)?;
                ensure_unlinked(&picture)?;
                ensure_unlinked(&sound)?;
                picture.linked = Some(sound.id);
                sound.linked = Some(picture.id);
                let edits = [(seen_on, picture), (heard_on, sound)];
                let edits = edits.map(|(track, clip)| Edit::ReplaceClip { track, clip });
                (Edit::All(edits.into()), None)
            }
            Change::UnlinkClip { clip } => {
                let (_, clip) = placed(state, clip)?;
                let linked = clip
                    .linked
                    .ok_or(Error::ClipIsNotLinked { clip: clip.id })?;
                let mut edits = Vec::new();
                for clip in [clip.id, linked] {
                    let (track, mut clip) = placed(state, clip)?;
                    clip.linked = None;
                    edits.push(Edit::ReplaceClip { track, clip });
                }
                (Edit::All(edits), None)
            }
            Change::MoveClip { clip, track, start } => {
                let (on, clip) = placed(state, clip)?;
                let track = track.unwrap_or(on);
                let timeline = &state.project.timeline;
                let onto = timeline.track(track)?.kind;
                if !onto.is_alike(timeline.track(on)?.kind) {
                    return Err(match onto {
                        TrackKind::Audio(_) => Error::TrackIsAudio { track },
                        TrackKind::Video => Error::TrackIsVideo { track },
                    });
                }
                let now = Clip {
                    start,
                    ..clip.clone()
                };
                let edit = links::replace_both(&state.project, track, now.clone(), |other, _| {
                    *other = other.alongside(&clip, &now)?;
                    Ok(())
                })?;
                (edit, None)
            }
            Change::TrimClip {
                clip,
                in_point,
                out_point,
            } => {
                let (track, clip) = placed(state, clip)?;
                let now = Clip {
                    in_point,
                    out_point,
                    ..clip.clone()
                };
                let edit = links::replace_both(&state.project, track, now.clone(), |other, _| {
                    *other = other.alongside(&clip, &now)?;
                    Ok(())
                })?;
                (edit, None)
            }
            Change::RemoveClip { clip } => {
                let (_, found) = placed(state, clip)?;
                let both = std::iter::once(clip).chain(found.linked);
                let edits = both.map(|clip| Edit::RemoveClip { clip });
                (Edit::All(edits.collect()), None)
            }
            Change::PinClip { clip, take } => {
                let (track, mut clip) = placed(state, clip)?;
                let Some(placed) = clip.source.take() else {
                    return Err(Error::InvalidArgument {
                        reason: format!("Clip {} places an Asset, which has no Takes", clip.id),
                    });
                };
                let pinned = |placed| {
                    ClipSource::from(PlacedTake {
                        pinned_take: take,
                        ..placed
                    })
                };
                clip.source = pinned(placed);
                let project = &state.project;
                let kind = project.timeline.track(track)?.kind;
                project.media_for(kind, &clip.source)?;
                // The one linked with it may place something else.
                let edit = links::replace_both(project, track, clip, |other, kind| {
                    if let Some(too) = other.source.take()
                        && too.owner == placed.owner
                    {
                        other.source = pinned(too);
                        project.media_for(kind, &other.source)?;
                    }
                    Ok(())
                })?;
                (edit, None)
            }
            Change::SetClipOutput { clip, output } => {
                let (track, mut clip) = placed_on_audio(state, clip)?;
                let Some(placed) = clip.source.take() else {
                    return Err(Error::InvalidArgument {
                        reason: format!(
                            "Clip {} places an Asset, which has no Output Nodes",
                            clip.id
                        ),
                    });
                };
                clip.source = PlacedTake { output, ..placed }.into();
                // The sound of the whole Take can be gone back to at any time.
                if output.is_some() {
                    state.project.sound(&clip.source)?;
                }
                (Edit::ReplaceClip { track, clip }, None)
            }
            Change::SetClipSound { clip, change } => {
                let (track, before) = placed_on_audio(state, clip)?;
                if change.is_empty() {
                    return Err(names_nothing("set_clip_sound"));
                }
                change.of(before.sound).check()?;
                let placed = &state.project.timeline.track(track)?.clips;
                let clips = fades::with_sound(placed, clip, change);
                // Those that a trim left no room for don't stand in the way of
                // the gain, or of taking one away.
                if change.fades() {
                    fades::ensure_fit(&clips, clip, change.crossfades())?;
                }
                let changed = clips.into_iter().zip(placed);
                let changed = changed.filter(|(clip, placed)| clip != *placed);
                let edits = changed.map(|(clip, _)| Edit::ReplaceClip { track, clip });
                (Edit::All(edits.collect()), None)
            }
            Change::SetTrackSound {
                track,
                gain,
                pan,
                muted,
            } => {
                let TrackKind::Audio(mut sound) = state.project.timeline.track(track)?.kind else {
                    return Err(Error::TrackIsVideo { track });
                };
                if (gain, pan, muted) == (None, None, None) {
                    return Err(names_nothing("set_track_sound"));
                }
                sound.gain = gain.unwrap_or(sound.gain);
                sound.pan = pan.unwrap_or(sound.pan);
                sound.muted = muted.unwrap_or(sound.muted);
                (Edit::SetTrackSound { track, sound }, None)
            }
            Change::SeedTimeline { track } => {
                let Seeding {
                    track,
                    clips,
                    skipped,
                    audio_only,
                } = state.project.seeding(track)?;
                let mut edits = Vec::new();
                let (mut placed, mut sounds) = (Vec::new(), Vec::new());
                let mut unmeasured = Vec::new();
                let mut timeline = state.project.timeline.clone();
                if !clips.is_empty() {
                    let track = track.unwrap_or_else(|| {
                        let track = Track {
                            id: state.next_ids.track(),
                            kind: TrackKind::Video,
                            clips: Vec::new(),
                        };
                        let id = track.id;
                        edits.push(Edit::InsertTrack { track, index: None });
                        id
                    });
                    for SeededClip {
                        shot,
                        start,
                        out_point,
                    } in clips
                    {
                        let id = state.next_ids.clip();
                        let mut clip = Clip::following(id, shot, start, out_point);
                        placed.push(clip.id);
                        // One that was placed by itself stays the only one.
                        let has_sound = match state.project.timeline.lets_hear(shot) {
                            true => HasSound::No,
                            false => state.project.has_sound(&clip.source),
                        };
                        match has_sound {
                            HasSound::Yes(_) => {
                                let made =
                                    links::with_sound(&mut state.next_ids, &mut timeline, clip)?;
                                edits.extend(made.edits);
                                sounds.push(made.sound);
                                clip = made.picture;
                            }
                            HasSound::Unmeasured => unmeasured.push(clip.id),
                            HasSound::No => {}
                        }
                        edits.push(Edit::InsertClip { track, clip });
                    }
                }
                // As it is with the Shots placed.
                let mut after = state.project.clone();
                Edit::All(edits.clone()).apply(&mut after)?;
                let seeded = seed_cues(&mut state.next_ids, after)?;
                let (cues, unplaced_cues) = (seeded.placed, seeded.left);
                edits.extend(seeded.edits);
                let report = Report::Seeded {
                    cues,
                    unplaced_cues,
                    placed,
                    sounds,
                    unmeasured,
                    skipped,
                    audio_only,
                };
                (Edit::All(edits), Some(report))
            }
            Change::ImportMedia(Ingested { name, blob, spec }) => {
                let id = state.next_ids.asset();
                let asset = Asset {
                    id,
                    name,
                    blob,
                    correction: spec.upright(),
                    spec,
                    user_media: true,
                    made_with: Vec::new(),
                };
                (Edit::InsertAsset { asset }, Some(Report::Asset(id)))
            }
            Change::KeepAsAsset(kept) | Change::AddSimpleShape(kept) => {
                let has_it = |asset: &&Asset| kept.is(asset);
                if let Some(asset) = state.project.assets.iter().find(has_it) {
                    let report = Report::Kept {
                        asset: asset.id,
                        already: true,
                    };
                    return Ok((Edit::All(Vec::new()), Some(report)));
                }
                let id = state.next_ids.asset();
                let asset = kept.made.into_asset(id, kept.name);
                let report = Report::Kept {
                    asset: id,
                    already: false,
                };
                (Edit::InsertAsset { asset }, Some(report))
            }
            Change::SetCorrection { asset, correction } => {
                let old = state.project.three_d_asset(asset)?.correction;
                let correction = correction.checked()?;
                let edit = match old == correction {
                    true => Edit::All(Vec::new()),
                    false => Edit::SetCorrection { asset, correction },
                };
                (edit, None)
            }
            Change::SelectTake { owner, take } => (
                Edit::SelectTake {
                    owner,
                    take: Some(take),
                },
                None,
            ),
            Change::AddTake { owner, made } => {
                let NewTake {
                    compiled_at,
                    media,
                    fallbacks,
                    characters,
                } = made;
                let id = state.next_ids.take();
                let mut assets = Vec::new();
                let mut outputs = Vec::new();
                for made in media {
                    let TakeMedia {
                        node,
                        key,
                        made,
                        words,
                    } = made;
                    let asset = state.next_ids.asset();
                    let name = format!("{owner} Take {id} Node {node}");
                    assets.push(made.into_asset(asset, name));
                    outputs.push(TakeOutput {
                        node,
                        key,
                        asset,
                        words,
                    });
                }
                let take = Take {
                    id,
                    compiled_at,
                    outputs,
                    fallbacks,
                    characters,
                };
                let edit = Edit::InsertTake {
                    owner,
                    take,
                    assets,
                    select: Some(id),
                };
                (edit, Some(Report::Take(id)))
            }
        })
    }
}

/// What seeding does with the Cues.
struct SeededCues {
    edits: Vec<Edit>,
    placed: Vec<ClipId>,
    left: Vec<UnplacedCue>,
}

/// Places the Cues that wait for it in `project`, whose Shots are placed.
fn seed_cues(next_ids: &mut NextIds, mut project: Project) -> Result<SeededCues, Error> {
    let (mut edits, mut placed, mut left) = (Vec::new(), Vec::new(), Vec::new());
    for (cue, seeded) in project.cues_to_seed() {
        match seeded {
            Ok(SeededCue { start, out_point }) => {
                let clip = Clip::following(next_ids.clip(), cue, start, out_point);
                placed.push(clip.id);
                edits.extend(place_on_audio(next_ids, &mut project.timeline, clip)?);
            }
            Err(lacks) => left.push(UnplacedCue { cue, lacks }),
        }
    }
    Ok(SeededCues {
        edits,
        placed,
        left,
    })
}

/// The edits that put `clip` on the first audio Track of `timeline` with room,
/// or on a new one. `timeline` has it then.
pub(crate) fn place_on_audio(
    next_ids: &mut NextIds,
    timeline: &mut Timeline,
    clip: Clip,
) -> Result<Vec<Edit>, Error> {
    let mut edits = Vec::new();
    let mut tracks = timeline.tracks.iter();
    let has_room =
        |track: &&Track| track.kind.is_audio() && timeline.room_for(track.id, &clip).is_ok();
    let track = match tracks.find(has_room) {
        Some(track) => track.id,
        None => {
            let track = Track {
                id: next_ids.track(),
                kind: TrackKind::Audio(TrackSound::default()),
                clips: Vec::new(),
            };
            let id = track.id;
            timeline.insert_track(track.clone(), None)?;
            edits.push(Edit::InsertTrack { track, index: None });
            id
        }
    };
    timeline.insert_clip(track, clip.clone())?;
    edits.push(Edit::InsertClip { track, clip });
    Ok(edits)
}

/// The edits that take `shots`, which are to go, out of every Cue anchored to them.
fn edits_unanchoring(project: &Project, shots: &[ShotId]) -> Vec<Edit> {
    let anchored = |cue: &&Cue| cue.anchored_shots.iter().any(|shot| shots.contains(shot));
    let cues = project.cues.iter().filter(anchored);
    let edits = cues.map(|cue| {
        let mut left = cue.anchored_shots.clone();
        left.retain(|shot| !shots.contains(shot));
        Edit::SetAnchoredShots {
            cue: cue.id,
            shots: left,
        }
    });
    edits.collect()
}

/// A copy of a Clip on the Timeline and the Track it is on.
fn placed(state: &State, clip: ClipId) -> Result<(TrackId, Clip), Error> {
    let (track, found) = state
        .project
        .timeline
        .clip(clip)
        .ok_or(Error::ClipNotFound { clip })?;
    Ok((track, found.clone()))
}

/// A copy of a Clip that is on an audio Track, and that Track.
fn placed_on_audio(state: &State, clip: ClipId) -> Result<(TrackId, Clip), Error> {
    let (track, clip) = placed(state, clip)?;
    match state.project.timeline.track(track)?.kind {
        TrackKind::Audio(_) => Ok((track, clip)),
        TrackKind::Video => Err(Error::TrackIsVideo { track }),
    }
}

/// A copy of a Clip that is on a video Track, and that Track.
fn placed_on_video(state: &State, clip: ClipId) -> Result<(TrackId, Clip), Error> {
    let (track, clip) = placed(state, clip)?;
    match state.project.timeline.track(track)?.kind {
        TrackKind::Video => Ok((track, clip)),
        TrackKind::Audio(_) => Err(Error::TrackIsAudio { track }),
    }
}

/// Refuses a Clip that is linked.
fn ensure_unlinked(clip: &Clip) -> Result<(), Error> {
    match clip.linked {
        Some(_) => Err(Error::ClipIsLinked { clip: clip.id }),
        None => Ok(()),
    }
}

/// What makes `shot` hide its Location's environment, or show it.
fn hide_environment(state: &State, shot: ShotId, hides: bool) -> Result<Edit, Error> {
    let set = state.project.storyboard.set(shot)?;
    Ok(match set.hides_environment == hides {
        true => Edit::All(Vec::new()),
        false => Edit::SetHidesEnvironment { shot, hides },
    })
}

/// The refusal of a command that is to change some values and gives none.
fn names_nothing(command: &str) -> Error {
    Error::InvalidArgument {
        reason: format!("{command} needs at least one value to change"),
    }
}

/// A random seed other than `old`. It is random rather than counted up, so
/// that re-rolling after an undo, or in another project, still asks for a
/// result the cache doesn't hold. It fits in 32 bits, which every JSON
/// client reads exactly.
fn new_seed(old: u64) -> Result<u64, Error> {
    loop {
        let seed = getrandom::u32().map_err(|error| Error::Internal {
            message: format!("cannot draw a seed: {error}"),
        })?;
        if u64::from(seed) != old {
            return Ok(seed.into());
        }
    }
}

/// A reversible change to a project.
#[derive(Clone)]
pub(crate) enum Edit {
    SetScript(String),
    SetRoutingPolicy(RoutingPolicy),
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
    InsertCue {
        cue: Cue,
        index: Option<usize>,
    },
    RemoveCue {
        cue: CueId,
    },
    RenameCue {
        cue: CueId,
        name: String,
    },
    ReorderCue {
        cue: CueId,
        index: usize,
    },
    SetAnchoredShots {
        cue: CueId,
        shots: Vec<ShotId>,
    },
    SetCamera {
        shot: ShotId,
        camera: CameraPath,
    },
    /// Gives a Location or a Shot's Set other things to hold.
    SetItems {
        holder: SetHolder,
        items: SetItems,
    },
    /// Hides these of its Location in a Shot, and no others.
    SetHidden {
        shot: ShotId,
        hidden: BTreeSet<SetItemId>,
    },
    SetEnvironment {
        scene: SceneId,
        environment: Option<Environment>,
    },
    /// Says whether a Shot hides its Location's environment.
    SetHidesEnvironment {
        shot: ShotId,
        hides: bool,
    },
    InsertCharacter {
        character: Character,
        index: Option<usize>,
    },
    RemoveCharacter {
        character: CharacterId,
    },
    RenameCharacter {
        character: CharacterId,
        name: String,
    },
    SetCharacterReferences {
        character: CharacterId,
        references: Vec<CharacterReference>,
    },
    SetCharacterVoice {
        character: CharacterId,
        voice: Option<VoiceId>,
    },
    InsertVoice {
        voice: Voice,
        index: Option<usize>,
        /// Who gets it.
        characters: Vec<CharacterId>,
    },
    RemoveVoice {
        voice: VoiceId,
    },
    RenameVoice {
        voice: VoiceId,
        name: String,
    },
    SetVoiceDescription {
        voice: VoiceId,
        description: Option<String>,
    },
    SetVoiceReferences {
        voice: VoiceId,
        references: Vec<VoiceReference>,
    },
    SetVoiceBindings {
        voice: VoiceId,
        bindings: Vec<VoiceBinding>,
    },
    InsertNode {
        owner: Owner,
        node: Node,
        index: Option<usize>,
        detached: Detached,
    },
    RemoveNode {
        owner: Owner,
        node: NodeId,
    },
    Connect {
        owner: Owner,
        connection: Connection,
        index: Option<usize>,
    },
    Disconnect {
        owner: Owner,
        connection: Connection,
    },
    SetParam {
        owner: Owner,
        node: NodeId,
        name: String,
        value: Option<ParamValue>,
    },
    SetOutputNode {
        owner: Owner,
        node: NodeId,
        output: bool,
    },
    /// Sets a Node's pin and whether other Models are allowed, together, so
    /// that either command's inverse brings back the pin it replaced.
    SetNodeRouting {
        owner: Owner,
        node: NodeId,
        pin: Option<NodePin>,
        allow_other_models: bool,
    },
    SetSeed {
        owner: Owner,
        node: NodeId,
        seed: u64,
    },
    /// Sets each Node's editor metadata; each Node is named once.
    SetNodeEditor {
        owner: Owner,
        nodes: Vec<(NodeId, NodeEditor)>,
    },
    InsertTrack {
        track: Track,
        index: Option<usize>,
    },
    RemoveTrack {
        track: TrackId,
    },
    InsertClip {
        track: TrackId,
        clip: Clip,
    },
    RemoveClip {
        clip: ClipId,
    },
    /// Puts `clip` on `track` in place of the Clip with its id.
    ReplaceClip {
        track: TrackId,
        clip: Clip,
    },
    SetTrackSound {
        track: TrackId,
        sound: TrackSound,
    },
    InsertAsset {
        asset: Asset,
    },
    RemoveAsset {
        asset: AssetId,
    },
    SetCorrection {
        asset: AssetId,
        correction: Correction,
    },
    SelectTake {
        owner: Owner,
        take: Option<TakeId>,
    },
    /// Appends a Take to its owner's, with the Assets holding its media, and
    /// makes `select` the selected one.
    InsertTake {
        owner: Owner,
        take: Take,
        assets: Vec<Asset>,
        select: Option<TakeId>,
    },
    /// Removes an owner's newest Take and its Assets, and makes `select` the
    /// selected one.
    RemoveTake {
        owner: Owner,
        take: TakeId,
        select: Option<TakeId>,
    },
    /// Several edits made as one, in order: all of them or none.
    All(Vec<Edit>),
}

impl Edit {
    /// Whether applying it would change nothing at all.
    pub(crate) fn changes_nothing(&self) -> bool {
        matches!(self, Edit::All(edits) if edits.iter().all(Edit::changes_nothing))
    }

    /// Applies the edit, returning the edit that reverts it. On error
    /// nothing has changed.
    pub(crate) fn apply(self, project: &mut Project) -> Result<Edit, Error> {
        if let Edit::All(edits) = self {
            let mut next = project.clone();
            let mut inverses = edits
                .into_iter()
                .map(|edit| edit.apply(&mut next))
                .collect::<Result<Vec<_>, _>>()?;
            inverses.reverse();
            *project = next;
            return Ok(Edit::All(inverses));
        }
        let storyboard = &mut project.storyboard;
        let timeline = &mut project.timeline;
        Ok(match self {
            Edit::All(_) => unreachable!("handled above"),
            Edit::SetScript(script) => {
                Edit::SetScript(std::mem::replace(&mut project.script, script))
            }
            Edit::SetRoutingPolicy(policy) => {
                Edit::SetRoutingPolicy(std::mem::replace(&mut project.routing_policy, policy))
            }
            Edit::InsertScene { scene, index } => {
                let id = scene.id;
                storyboard.insert_scene(scene, index)?;
                Edit::RemoveScene { scene: id }
            }
            Edit::RemoveScene { scene } => {
                if let Some(target) = storyboard.scene(scene) {
                    for shot in &target.shots {
                        timeline.ensure_unused(shot.id.into())?;
                    }
                }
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
                timeline.ensure_unused(shot.into())?;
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
            Edit::InsertCue { cue, index } => {
                let id = cue.id;
                cue::insert(&mut project.cues, cue, index)?;
                Edit::RemoveCue { cue: id }
            }
            Edit::RemoveCue { cue } => {
                timeline.ensure_unused(cue.into())?;
                let (cue, index) = cue::remove(&mut project.cues, cue)?;
                Edit::InsertCue {
                    cue,
                    index: Some(index),
                }
            }
            Edit::RenameCue { cue, name } => Edit::RenameCue {
                cue,
                name: cue::rename(&mut project.cues, cue, name)?,
            },
            Edit::ReorderCue { cue, index } => Edit::ReorderCue {
                cue,
                index: cue::reorder(&mut project.cues, cue, index)?,
            },
            Edit::SetAnchoredShots { cue, shots } => Edit::SetAnchoredShots {
                cue,
                shots: cue::anchor(&mut project.cues, cue, shots, storyboard)?,
            },
            Edit::SetCamera { shot, camera } => Edit::SetCamera {
                shot,
                camera: storyboard.set_camera(shot, camera)?,
            },
            Edit::SetItems { holder, items } => Edit::SetItems {
                holder,
                items: std::mem::replace(storyboard.set_items_mut(holder)?, items),
            },
            Edit::SetHidden { shot, hidden } => Edit::SetHidden {
                shot,
                hidden: std::mem::replace(&mut storyboard.shot_mut(shot)?.set.hidden, hidden),
            },
            Edit::SetEnvironment { scene, environment } => Edit::SetEnvironment {
                scene,
                environment: storyboard.set_environment(scene, environment)?,
            },
            Edit::SetHidesEnvironment { shot, hides } => {
                let set = &mut storyboard.shot_mut(shot)?.set;
                let hides = std::mem::replace(&mut set.hides_environment, hides);
                Edit::SetHidesEnvironment { shot, hides }
            }
            Edit::InsertCharacter { character, index } => {
                let id = character.id;
                character::insert(&mut project.characters, character, index)?;
                Edit::RemoveCharacter { character: id }
            }
            Edit::RemoveCharacter { character } => {
                let (character, index) = character::remove(&mut project.characters, character)?;
                Edit::InsertCharacter {
                    character,
                    index: Some(index),
                }
            }
            Edit::RenameCharacter { character, name } => Edit::RenameCharacter {
                character,
                name: character::rename(&mut project.characters, character, &name)?,
            },
            Edit::SetCharacterReferences {
                character,
                references,
            } => Edit::SetCharacterReferences {
                character,
                references: character::set_references(
                    &mut project.characters,
                    character,
                    references,
                    &project.assets,
                )?,
            },
            Edit::SetCharacterVoice { character, voice } => {
                voice.map(|voice| project.voice(voice)).transpose()?;
                Edit::SetCharacterVoice {
                    character,
                    voice: character::set_voice(&mut project.characters, character, voice)?,
                }
            }
            Edit::InsertVoice {
                voice,
                index,
                characters,
            } => {
                let id = voice.id;
                project.insert_voice(voice, index, &characters)?;
                Edit::RemoveVoice { voice: id }
            }
            Edit::RemoveVoice { voice } => {
                let (voice, index, characters) = project.remove_voice(voice)?;
                Edit::InsertVoice {
                    voice,
                    index: Some(index),
                    characters,
                }
            }
            Edit::RenameVoice { voice, name } => Edit::RenameVoice {
                voice,
                name: voice::rename(&mut project.voices, voice, &name)?,
            },
            Edit::SetVoiceDescription { voice, description } => Edit::SetVoiceDescription {
                voice,
                description: voice::describe(&mut project.voices, voice, description)?,
            },
            Edit::SetVoiceReferences { voice, references } => {
                let voices = &mut project.voices;
                let before = voice::set_references(voices, voice, references, &project.assets)?;
                Edit::SetVoiceReferences {
                    voice,
                    references: before,
                }
            }
            Edit::SetVoiceBindings { voice, bindings } => Edit::SetVoiceBindings {
                voice,
                bindings: voice::set_bindings(&mut project.voices, voice, bindings)?,
            },
            Edit::InsertNode {
                owner,
                node,
                index,
                detached,
            } => {
                let id = node.id;
                project
                    .graph_mut(owner)?
                    .insert_node(node, index, detached)?;
                Edit::RemoveNode { owner, node: id }
            }
            Edit::RemoveNode { owner, node } => {
                let (node, index, detached) = project.graph_mut(owner)?.remove_node(node)?;
                Edit::InsertNode {
                    owner,
                    node,
                    index: Some(index),
                    detached,
                }
            }
            Edit::Connect {
                owner,
                connection,
                index,
            } => {
                project
                    .graph_mut(owner)?
                    .connect(connection.clone(), index)?;
                Edit::Disconnect { owner, connection }
            }
            Edit::Disconnect { owner, connection } => {
                let index = project.graph_mut(owner)?.disconnect(&connection)?;
                Edit::Connect {
                    owner,
                    connection,
                    index: Some(index),
                }
            }
            Edit::SetParam {
                owner,
                node,
                name,
                value,
            } => Edit::SetParam {
                owner,
                node,
                value: project
                    .graph_mut(owner)?
                    .set_param(node, name.clone(), value)?,
                name,
            },
            Edit::SetOutputNode {
                owner,
                node,
                output,
            } => Edit::SetOutputNode {
                owner,
                node,
                output: project.graph_mut(owner)?.set_output(node, output)?,
            },
            Edit::SetNodeRouting {
                owner,
                node,
                pin,
                allow_other_models,
            } => {
                let graph = project.graph_mut(owner)?;
                let (pin, allow_other_models) = graph.set_routing(node, pin, allow_other_models)?;
                Edit::SetNodeRouting {
                    owner,
                    node,
                    pin,
                    allow_other_models,
                }
            }
            Edit::SetSeed { owner, node, seed } => Edit::SetSeed {
                owner,
                node,
                seed: project.graph_mut(owner)?.set_seed(node, seed)?,
            },
            Edit::SetNodeEditor { owner, nodes } => {
                let graph = project.graph_mut(owner)?;
                // Every Node must exist before any is changed.
                for (node, _) in &nodes {
                    graph
                        .node(*node)
                        .ok_or(Error::NodeNotFound { node: *node })?;
                }
                let mut before = Vec::with_capacity(nodes.len());
                for (node, editor) in nodes {
                    before.push((node, graph.set_editor(node, editor)?));
                }
                Edit::SetNodeEditor {
                    owner,
                    nodes: before,
                }
            }
            Edit::InsertTrack { track, index } => {
                let id = track.id;
                timeline.insert_track(track, index)?;
                Edit::RemoveTrack { track: id }
            }
            Edit::RemoveTrack { track } => {
                let (track, index) = timeline.remove_track(track)?;
                Edit::InsertTrack {
                    track,
                    index: Some(index),
                }
            }
            Edit::InsertClip { track, clip } => {
                let id = clip.id;
                let kind = timeline.track(track)?.kind;
                clip.check_source(kind, project)?;
                project.timeline.insert_clip(track, clip)?;
                Edit::RemoveClip { clip: id }
            }
            Edit::RemoveClip { clip } => {
                let (track, clip) = timeline.remove_clip(clip)?;
                Edit::InsertClip { track, clip }
            }
            Edit::ReplaceClip { track, clip } => {
                let kind = timeline.track(track)?.kind;
                clip.check_source(kind, project)?;
                let (track, clip) = project.timeline.replace_clip(track, clip)?;
                Edit::ReplaceClip { track, clip }
            }
            Edit::SetTrackSound { track, sound } => {
                let sound = timeline.set_track_sound(track, sound)?;
                Edit::SetTrackSound { track, sound }
            }
            Edit::InsertAsset { asset } => {
                let id = asset.id;
                insert_asset(&mut project.assets, asset)?;
                Edit::RemoveAsset { asset: id }
            }
            Edit::RemoveAsset { asset } => Edit::InsertAsset {
                asset: remove_asset(&mut project.assets, asset)?,
            },
            Edit::SetCorrection { asset, correction } => {
                let found = project.assets.iter_mut().find(|found| found.id == asset);
                let found = found.ok_or(Error::AssetNotFound { asset })?;
                let correction = std::mem::replace(&mut found.correction, correction);
                Edit::SetCorrection { asset, correction }
            }
            Edit::SelectTake { owner, take } => {
                let target = project.owned_mut(owner)?;
                if let Some(take) = take
                    && find_take(target.takes, take).is_none()
                {
                    return Err(Error::TakeNotFound { owner, take });
                }
                Edit::SelectTake {
                    owner,
                    take: std::mem::replace(target.selected_take, take),
                }
            }
            Edit::InsertTake {
                owner,
                take,
                assets,
                select,
            } => {
                let id = take.id;
                // Check everything first, so a failure changes nothing.
                for asset in &assets {
                    if project.assets.iter().any(|a| a.id == asset.id) {
                        return Err(Error::Internal {
                            message: format!("Asset {} already exists", asset.id),
                        });
                    }
                }
                let target = project.owned_mut(owner)?;
                if target.takes.iter().any(|t| t.id == id) {
                    return Err(Error::Internal {
                        message: format!("Take {id} already exists"),
                    });
                }
                target.takes.push(take);
                let previous = std::mem::replace(target.selected_take, select);
                for asset in assets {
                    insert_asset(&mut project.assets, asset)?;
                }
                Edit::RemoveTake {
                    owner,
                    take: id,
                    select: previous,
                }
            }
            Edit::RemoveTake {
                owner,
                take,
                select,
            } => {
                let target = project.owned_mut(owner)?;
                if target.takes.last().map(|t| t.id) != Some(take) {
                    return Err(Error::Internal {
                        message: format!("Take {take} is not {owner}'s newest"),
                    });
                }
                let take = target.takes.pop().expect("checked above");
                let previous = std::mem::replace(target.selected_take, select);
                let mut assets = Vec::new();
                for output in &take.outputs {
                    assets.push(remove_asset(&mut project.assets, output.asset)?);
                }
                Edit::InsertTake {
                    owner,
                    take,
                    assets,
                    select: previous,
                }
            }
        })
    }
}

/// Inserts `asset` in id order, refusing an id already in use.
fn insert_asset(assets: &mut Vec<Asset>, asset: Asset) -> Result<(), Error> {
    let index = assets.partition_point(|a| a.id < asset.id);
    if assets.get(index).is_some_and(|a| a.id == asset.id) {
        return Err(Error::Internal {
            message: format!("Asset {} already exists", asset.id),
        });
    }
    assets.insert(index, asset);
    Ok(())
}

fn remove_asset(assets: &mut Vec<Asset>, asset: AssetId) -> Result<Asset, Error> {
    let index = assets
        .iter()
        .position(|a| a.id == asset)
        .ok_or(Error::Internal {
            message: format!("Asset {asset} does not exist"),
        })?;
    Ok(assets.remove(index))
}
