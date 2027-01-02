//! The studio engine's in-process entry to the Command/Event API (ADR-0002).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::SystemTime;

use crate::acceptance::{RunAcceptance, RunNeed, Terms};
use crate::accounts::{AccountHash, AccountWatch, KeyAccount, account_of};
use crate::analysis::{self, AnalysisId, Experts, Inquiry, NothingRepeated};
use crate::api::{Command, EngineEvent, Event, OpenProject, Reply, Request};
use crate::asset::AssetId;
use crate::blobs::BlobHash;
use crate::bundle::Bundle;
use crate::camera::CameraPath;
use crate::cloning::{CloneRefusal, Plan};
use crate::compile::{DagNode, ExecutionDag};
use crate::consents::{Consent, Consents};
use crate::date::Date;
use crate::drift::DriftOf;
use crate::edit::Change;
use crate::error::Error;
use crate::events::EventBus;
use crate::export::{ExportId, ExportSettings, LiveExports};
use crate::fallback::{Asks, Host, Standby};
use crate::fitting::Wishes;
use crate::frame_subscriptions::FrameSubscriptions;
use crate::frames::{FrameOptions, FrameSubscription};
use crate::graph::{Connection, NodeId};
use crate::job_layer::JobLayer;
use crate::job_slots::JobSlots;
use crate::jobs::JobFailure;
use crate::keep::Keep;
use crate::ledger::{JobChange, JobRecordId};
use crate::model::{EditRate, Format, Project, ProjectId, Revision, State};
use crate::models::Models;
use crate::owner::Owner;
use crate::playback::{
    PlaybackError, PlaybackPlan, PlaybackRequest, PlaybackSource, PlaybackStopReason,
};
use crate::playbacks::Playbacks;
use crate::preview::FrameStreamId;
use crate::price_watch::PriceWatch;
use crate::pricing::Estimate;
use crate::provider_keys::ProviderKeys;
use crate::providers::{Provider, ProviderId};
use crate::references::References;
use crate::reuse::Reuse;
use crate::routing::weights_for;
use crate::routing::{Circumstances, KeyGap, Reach, Router, RoutingError, RoutingPolicy};
use crate::run::{RunId, Runner, Surroundings, node_cache, reuse};
use crate::services::Services;
use crate::sets::{NewSetItem, SetItemChange};
use crate::simple_shape::PlacedShape;
use crate::sounds::{Measuring, unmeasured};
use crate::storyboard::{Slot, Storyboard};
use crate::time::Rational;
use crate::timeline::Timeline;
use crate::voice::{ProviderVoice, VoiceBinding, VoiceId, VoiceMade};
use crate::waveforms::{Stretch, Waveforms};
use crate::writer::{Compiled, OwnerLedger, ProjectOp, WriterClient, WriterHandle};

/// The studio engine: the open projects of one session and their writers.
/// The in-process client of the Command/Event API; clones share one engine.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    services: Services,
    events: EventBus,
    /// The events that belong to no project.
    engine_events: EventBus<EngineEvent>,
    /// Serialises session commands, so opening and closing (which touch the
    /// disk) never interleave, while `projects` is held only for map lookups
    /// and project requests never wait on another project's disk work.
    session: Mutex<()>,
    projects: Mutex<BTreeMap<ProjectId, OpenBundle>>,
    next_project: AtomicU64,
    /// What the user agreed to for good.
    consents: Consents,
    /// How many Jobs run at each Provider at once.
    slots: Arc<JobSlots>,
    /// The Run machinery, made by the first Run.
    runner: Mutex<Option<Arc<Runner>>>,
    /// The Exports that can be cancelled, even once their project is closed.
    exports: Arc<LiveExports>,
    /// The playback sessions in progress, which stop with their project.
    playbacks: Arc<Playbacks>,
    /// The frame subscriptions in progress, which end with their playback.
    frames: Arc<FrameSubscriptions>,
    provider_keys: Arc<ProviderKeys>,
    price_watch: PriceWatch,
    account_watch: AccountWatch,
    models: Models,
    /// What sounds look like, which stop being worked out with their project.
    waveforms: Waveforms,
}

struct OpenBundle {
    bundle: PathBuf,
    /// The bundle's canonical path, which identifies it however it was named.
    identity: PathBuf,
    writer: WriterHandle,
    /// What measures its videos from before M5, if it opened with any.
    measuring: Option<Measuring>,
}

impl Inner {
    /// What Routing goes by at this moment.
    fn circumstances(&self) -> Circumstances {
        // In this order: it forgets the accounts of keys that were changed.
        let without_key = self.provider_keys.gaps();
        Circumstances {
            today: Date::of(SystemTime::now()),
            machine: self.services.machine.clone(),
            without_key,
            accounts: self.provider_keys.accounts(),
            weights: self.models.presence(),
            downloads_weights: self.services.weights.lets_jobs_download(),
        }
    }
}

/// The engine as its Runs see it, which must not keep it.
impl Host for Weak<Inner> {
    fn circumstances(&self) -> Option<Circumstances> {
        self.upgrade().map(|inner| inner.circumstances())
    }

    fn remember(&self, given: &Consent) {
        if let Some(inner) = self.upgrade() {
            inner.consents.add(given);
        }
    }
}

impl Engine {
    pub fn new(services: Services) -> Engine {
        let events = EventBus::default();
        let frames = FrameSubscriptions::new(services.frame_streams.clone());
        let playbacks = Playbacks::new(events.clone(), frames.clone());
        let engine_events = EventBus::default();
        let slots = Arc::new(JobSlots::new(
            services.job_limits_file.clone(),
            services.providers.providers(),
        ));
        let provider_keys = Arc::new(ProviderKeys::new(
            services.providers.clone(),
            services.secrets.clone(),
            services.key_checker.clone(),
            slots.clone(),
            engine_events.clone(),
        ));
        let price_watch = PriceWatch::new(services.providers.clone(), provider_keys.clone());
        let account_watch = AccountWatch::new(services.providers.clone(), provider_keys.clone());
        let models = Models::new(services.weights.clone(), engine_events.clone());
        let reader = services.media_reader.clone();
        let waveforms = Waveforms::new(&services.cache_dir, reader, events.clone());
        Engine {
            inner: Arc::new(Inner {
                consents: Consents::new(services.consents_file.clone()),
                services,
                events,
                engine_events,
                session: Mutex::new(()),
                projects: Mutex::new(BTreeMap::new()),
                next_project: AtomicU64::new(1),
                slots,
                runner: Mutex::new(None),
                exports: Arc::default(),
                playbacks,
                frames,
                provider_keys,
                price_watch,
                account_watch,
                models,
                waveforms,
            }),
        }
    }

    /// What the composition root injected, for the engine's executors.
    pub fn services(&self) -> &Services {
        &self.inner.services
    }

    /// Every event from now on, for every project, in the order each
    /// project's writer applied them. A reply is sent only after its events.
    pub fn subscribe(&self) -> Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Subscribes to the latest frames of `stream` with `options`.
    pub fn subscribe_frames(
        &self,
        stream: FrameStreamId,
        options: FrameOptions,
    ) -> Result<FrameSubscription, Error> {
        self.inner.frames.subscribe(stream, options)
    }

    /// Takes the subscription last stashed by a SubscribeFrames command on
    /// `stream`, if one is waiting.
    pub fn take_frame_subscription(&self, stream: FrameStreamId) -> Option<FrameSubscription> {
        self.inner.frames.take_local(stream)
    }

    /// Closes every subscription stashed by SubscribeFrames on `stream`.
    pub fn unsubscribe_frames(&self, stream: FrameStreamId) {
        self.inner.frames.unsubscribe_local(stream);
    }

    /// Calls `subscriber` with every event from now on, for every project,
    /// until it returns `false`. It runs on the writer that applied the
    /// event, before that writer replies, so it must return quickly and
    /// never send a request to this engine.
    pub fn subscribe_with(&self, subscriber: impl FnMut(&Event) -> bool + Send + 'static) {
        self.inner.events.subscribe_with(subscriber);
    }

    /// Every event about the engine itself from now on, such as a Provider
    /// Key being set. A reply is sent only after its events.
    pub fn subscribe_engine(&self) -> Receiver<EngineEvent> {
        self.inner.engine_events.subscribe()
    }

    /// Calls `subscriber` with every event about the engine itself from now
    /// on, until it returns `false`. As with [`Engine::subscribe_with`], it
    /// must return quickly and never send a request to this engine.
    pub fn subscribe_engine_with(
        &self,
        subscriber: impl FnMut(&EngineEvent) -> bool + Send + 'static,
    ) {
        self.inner.engine_events.subscribe_with(subscriber);
    }

    /// Applies one request and returns its reply.
    pub fn request(&self, request: Request) -> Result<Reply, Error> {
        let Request {
            expect_revision: expect,
            command,
        } = request;
        match command {
            Command::CreateProject {
                path,
                name,
                script,
                edit_rate,
                primary_format,
            } => self.session(expect, |inner| {
                inner.create(&path, name, script, edit_rate, primary_format)
            }),
            Command::OpenProject { path } => self.session(expect, |inner| inner.open(path)),
            Command::CloseProject { project } => self.session(expect, |inner| inner.close(project)),
            Command::ListOpenProjects => self.session(expect, |inner| Ok(inner.list())),
            Command::SetScript { project, script } => {
                self.change(project, expect, Change::SetScript(script))
            }
            Command::SetRoutingPolicy { project, policy } => {
                self.change(project, expect, Change::SetRoutingPolicy(policy))
            }
            Command::CreateScene {
                project,
                name,
                index,
            } => {
                let index = index.map(position);
                self.change(project, expect, Change::CreateScene { name, index })
            }
            Command::RenameScene {
                project,
                scene,
                name,
            } => self.change(project, expect, Change::RenameScene { scene, name }),
            Command::ReorderScene {
                project,
                scene,
                index,
            } => {
                let index = position(index);
                self.change(project, expect, Change::ReorderScene { scene, index })
            }
            Command::DeleteScene { project, scene } => {
                self.change(project, expect, Change::DeleteScene { scene })
            }
            Command::CreateShot {
                project,
                name,
                scene,
                index,
            } => {
                let slot = Slot {
                    scene,
                    index: index.map(position),
                };
                self.change(project, expect, Change::CreateShot { name, slot })
            }
            Command::RenameShot {
                project,
                shot,
                name,
            } => self.change(project, expect, Change::RenameShot { shot, name }),
            Command::MoveShot {
                project,
                shot,
                scene,
                index,
            } => {
                let to = Slot {
                    scene,
                    index: index.map(position),
                };
                self.change(project, expect, Change::MoveShot { shot, to })
            }
            Command::DeleteShot { project, shot } => {
                self.change(project, expect, Change::DeleteShot { shot })
            }
            Command::CreateCue {
                project,
                name,
                index,
            } => {
                let index = index.map(position);
                self.change(project, expect, Change::CreateCue { name, index })
            }
            Command::RenameCue { project, cue, name } => {
                self.change(project, expect, Change::RenameCue { cue, name })
            }
            Command::ReorderCue {
                project,
                cue,
                index,
            } => {
                let index = position(index);
                self.change(project, expect, Change::ReorderCue { cue, index })
            }
            Command::DeleteCue { project, cue } => {
                self.change(project, expect, Change::DeleteCue { cue })
            }
            Command::SetAnchoredShots {
                project,
                cue,
                shots,
            } => self.change(project, expect, Change::SetAnchoredShots { cue, shots }),
            Command::SetCamera {
                project,
                shot,
                keys,
            } => {
                let camera = keys.map(CameraPath::new).transpose()?.unwrap_or_default();
                self.change(project, expect, Change::SetCamera { shot, camera })
            }
            Command::ApplyCameraMoves {
                project,
                shot,
                moves,
            } => self.change(project, expect, Change::ApplyCameraMoves { shot, moves }),
            Command::CreateCharacter { project, name } => {
                self.change(project, expect, Change::CreateCharacter { name })
            }
            Command::RenameCharacter {
                project,
                character,
                name,
            } => self.change(project, expect, Change::RenameCharacter { character, name }),
            Command::DeleteCharacter { project, character } => {
                self.change(project, expect, Change::DeleteCharacter { character })
            }
            Command::SetCharacterReferences {
                project,
                character,
                references,
            } => {
                let change = Change::SetCharacterReferences {
                    character,
                    references,
                };
                self.change(project, expect, change)
            }
            Command::SetCharacterVoice {
                project,
                character,
                voice,
            } => self.change(
                project,
                expect,
                Change::SetCharacterVoice { character, voice },
            ),
            Command::CreateVoice { project, name } => {
                self.change(project, expect, Change::CreateVoice { name })
            }
            Command::RenameVoice {
                project,
                voice,
                name,
            } => self.change(project, expect, Change::RenameVoice { voice, name }),
            Command::DeleteVoice { project, voice } => {
                self.change(project, expect, Change::DeleteVoice { voice })
            }
            Command::SetVoiceDescription {
                project,
                voice,
                description,
            } => {
                let change = Change::SetVoiceDescription { voice, description };
                self.change(project, expect, change)
            }
            Command::SetVoiceReferences {
                project,
                voice,
                references,
            } => {
                let change = Change::SetVoiceReferences { voice, references };
                self.change(project, expect, change)
            }
            Command::AddVoiceBinding { project, voice, of } => {
                self.change(project, expect, Change::AddVoiceBinding { voice, of })
            }
            Command::RemoveVoiceBinding { project, voice, of } => {
                self.change(project, expect, Change::RemoveVoiceBinding { voice, of })
            }
            Command::AddNode {
                project,
                owner,
                node_type,
                params,
            } => self.change(
                project,
                expect,
                Change::AddNode {
                    owner,
                    node_type,
                    params,
                },
            ),
            Command::RemoveNode {
                project,
                owner,
                node,
            } => self.change(project, expect, Change::RemoveNode { owner, node }),
            Command::Connect {
                project,
                owner,
                from,
                to,
            } => {
                let connection = Connection { from, to };
                self.change(project, expect, Change::Connect { owner, connection })
            }
            Command::Disconnect {
                project,
                owner,
                from,
                to,
            } => {
                let connection = Connection { from, to };
                self.change(project, expect, Change::Disconnect { owner, connection })
            }
            Command::SetParam {
                project,
                owner,
                node,
                name,
                value,
            } => self.change(
                project,
                expect,
                Change::SetParam {
                    owner,
                    node,
                    name,
                    value,
                },
            ),
            Command::SetOutputNode {
                project,
                owner,
                node,
                output,
            } => self.change(
                project,
                expect,
                Change::SetOutputNode {
                    owner,
                    node,
                    output,
                },
            ),
            Command::PinEndpoint {
                project,
                owner,
                node,
                endpoint,
            } => self.change(
                project,
                expect,
                Change::PinEndpoint {
                    owner,
                    node,
                    endpoint,
                },
            ),
            Command::SetNodeRouting {
                project,
                owner,
                node,
                model,
                allow_other_models,
            } => self.change(
                project,
                expect,
                Change::SetNodeRouting {
                    owner,
                    node,
                    model,
                    allow_other_models,
                },
            ),
            Command::Compile { project, owner } => {
                let writer = self.writer(project)?;
                let Compiled { dag, asks, .. } = self.compile(&writer, expect, owner)?;
                let reuse = self.reuse(&dag, &asks, &writer);
                Ok(Reply::Compiled { dag, reuse })
            }
            Command::Reroll {
                project,
                owner,
                node,
            } => self.change(project, expect, Change::Reroll { owner, node }),
            Command::SetNodeEditor {
                project,
                owner,
                nodes,
            } => {
                let nodes = nodes
                    .into_iter()
                    .map(|update| (update.node, update.editor))
                    .collect();
                self.change(project, expect, Change::SetNodeEditor { owner, nodes })
            }
            Command::ListNodeTypes => {
                expects_no_revision(expect, "list_node_types")?;
                let node_types = self.inner.services.node_types.descriptors().cloned();
                Ok(Reply::NodeTypes {
                    node_types: node_types.collect(),
                })
            }
            Command::ListEndpoints {
                capability,
                project: Some(project),
            } => {
                let op = ProjectOp::ListEndpoints {
                    capability,
                    providers: self.inner.services.providers.clone(),
                    circumstances: self.inner.circumstances(),
                };
                self.to_writer(project, expect, op)
            }
            Command::ListEndpoints {
                capability,
                project: None,
            } => {
                expects_no_revision(expect, "list_endpoints")?;
                let endpoints = self.inner.services.providers.endpoints();
                Ok(Reply::Endpoints {
                    weights: weights_for(&self.inner.models.presence(), capability, &endpoints),
                    endpoints: endpoints
                        .iter()
                        .filter(|e| e.offers(capability))
                        .cloned()
                        .collect(),
                    rejected: None,
                })
            }
            Command::ListNodeEndpoints {
                project,
                owner,
                node,
            } => {
                let writer = self.writer(project)?;
                let op = ProjectOp::ListNodeEndpoints {
                    owner,
                    node,
                    surroundings: self.surroundings(&writer),
                };
                writer.request(expect, op)
            }
            Command::ImportMedia { project, path } => {
                self.to_writer(project, expect, ProjectOp::ImportMedia(path))
            }
            Command::PlaceSetPiece {
                project,
                holder,
                asset,
                name,
                transform,
            } => {
                let new = NewSetItem::SetPiece {
                    asset,
                    name,
                    transform,
                };
                self.change(project, expect, Change::PlaceSetItem { holder, new })
            }
            Command::PlaceSimpleShape {
                project,
                holder,
                shape,
                name,
                transform,
            } => {
                let place = PlacedShape {
                    holder,
                    name,
                    transform,
                };
                self.to_writer(project, expect, ProjectOp::PlaceSimpleShape(shape, place))
            }
            Command::PlaceLight {
                project,
                holder,
                name,
                settings,
            } => {
                let new = NewSetItem::Light { name, settings };
                self.change(project, expect, Change::PlaceSetItem { holder, new })
            }
            Command::UpdateSetPiece {
                project,
                item,
                change,
            } => {
                let change = SetItemChange::SetPiece(change);
                self.change(project, expect, Change::UpdateSetItem { item, change })
            }
            Command::UpdateLight {
                project,
                item,
                change,
            } => {
                let change = SetItemChange::Light(change);
                self.change(project, expect, Change::UpdateSetItem { item, change })
            }
            Command::UpdateSetPieceInShot {
                project,
                shot,
                item,
                change,
            } => {
                let change = SetItemChange::SetPiece(change);
                let change = Change::UpdateSetItemInShot { shot, item, change };
                self.change(project, expect, change)
            }
            Command::UpdateLightInShot {
                project,
                shot,
                item,
                change,
            } => {
                let change = SetItemChange::Light(change);
                let change = Change::UpdateSetItemInShot { shot, item, change };
                self.change(project, expect, change)
            }
            Command::SetEnvironment {
                project,
                scene,
                environment,
            } => {
                let change = Change::SetEnvironment { scene, environment };
                self.change(project, expect, change)
            }
            Command::HideEnvironment { project, shot } => {
                self.change(project, expect, Change::HideEnvironment { shot })
            }
            Command::ShowEnvironment { project, shot } => {
                self.change(project, expect, Change::ShowEnvironment { shot })
            }
            Command::RemoveSetItem { project, item } => {
                self.change(project, expect, Change::RemoveSetItem { item })
            }
            Command::HideSetItem {
                project,
                shot,
                item,
            } => self.change(project, expect, Change::HideSetItem { shot, item }),
            Command::ShowSetItem {
                project,
                shot,
                item,
            } => self.change(project, expect, Change::ShowSetItem { shot, item }),
            Command::SetCorrection {
                project,
                asset,
                correction,
            } => {
                let change = Change::SetCorrection { asset, correction };
                self.change(project, expect, change)
            }
            Command::AddSimpleShape { project, shape } => {
                self.to_writer(project, expect, ProjectOp::AddSimpleShape(shape))
            }
            Command::KeepAsAsset {
                project,
                owner,
                output,
                name,
            } => {
                let keep = Keep {
                    owner,
                    output,
                    name,
                };
                self.keep_as_asset(project, expect, keep)
            }
            Command::AddTrack { project, kind } => {
                self.change(project, expect, Change::AddTrack { kind })
            }
            Command::PlaceClip {
                project,
                track,
                source,
                start,
                in_point,
                out_point,
                with_sound,
            } => self.change(
                project,
                expect,
                Change::PlaceClip {
                    track,
                    source,
                    start,
                    in_point,
                    out_point,
                    with_sound,
                },
            ),
            Command::AddClipSound { project, clip } => {
                self.change(project, expect, Change::AddClipSound { clip })
            }
            Command::LinkClips {
                project,
                picture,
                sound,
            } => self.change(project, expect, Change::LinkClips { picture, sound }),
            Command::UnlinkClip { project, clip } => {
                self.change(project, expect, Change::UnlinkClip { clip })
            }
            Command::MoveClip {
                project,
                clip,
                track,
                start,
            } => self.change(project, expect, Change::MoveClip { clip, track, start }),
            Command::TrimClip {
                project,
                clip,
                in_point,
                out_point,
            } => self.change(
                project,
                expect,
                Change::TrimClip {
                    clip,
                    in_point,
                    out_point,
                },
            ),
            Command::RemoveClip { project, clip } => {
                self.change(project, expect, Change::RemoveClip { clip })
            }
            Command::PinClip {
                project,
                clip,
                take,
            } => self.change(project, expect, Change::PinClip { clip, take }),
            Command::SetClipOutput {
                project,
                clip,
                output,
            } => self.change(project, expect, Change::SetClipOutput { clip, output }),
            Command::SetClipSound {
                project,
                clip,
                change,
            } => self.change(project, expect, Change::SetClipSound { clip, change }),
            Command::SetTrackSound {
                project,
                track,
                gain,
                pan,
                muted,
            } => self.change(
                project,
                expect,
                Change::SetTrackSound {
                    track,
                    gain,
                    pan,
                    muted,
                },
            ),
            Command::SeedTimeline { project, track } => {
                self.change(project, expect, Change::SeedTimeline { track })
            }
            Command::Undo { project } => self.to_writer(project, expect, ProjectOp::Undo),
            Command::Redo { project } => self.to_writer(project, expect, ProjectOp::Redo),
            Command::Snapshot { project } => self.to_writer(project, expect, ProjectOp::Snapshot),
            Command::SelectTake {
                project,
                owner,
                take,
            } => self.change(project, expect, Change::SelectTake { owner, take }),
            Command::ResolveSet { project, shot } => {
                self.to_writer(project, expect, ProjectOp::ResolveSet(shot))
            }
            Command::SampleCamera {
                project,
                shot,
                times,
            } => self.to_writer(project, expect, ProjectOp::SampleCamera { shot, times }),
            Command::ReadCameraMoves { project, shot } => {
                self.to_writer(project, expect, ProjectOp::ReadCameraMoves(shot))
            }
            Command::CueFit { project, cue } => {
                self.to_writer(project, expect, ProjectOp::CueFit(cue))
            }
            Command::ListVoices { project } => self.list_voices(project, expect),
            Command::ListTakes { project, owner } => {
                self.to_writer(project, expect, ProjectOp::ListTakes(owner))
            }
            Command::Run {
                project,
                owner,
                targets,
                acceptance,
            } => {
                let acceptance = acceptance.unwrap_or_default();
                self.run(project, expect, owner, targets.as_deref(), acceptance)
            }
            Command::CancelRun { project, run } => self.cancel_run(project, expect, run),
            Command::CancelJob { project, job } => self.cancel_job(project, expect, job),
            Command::DismissJob { project, job } => {
                expects_no_revision(expect, "dismiss_job")?;
                self.to_writer(project, None, ProjectOp::DismissJob(job))
            }
            Command::Export {
                project,
                codec,
                path,
                range,
            } => {
                let settings = ExportSettings { codec, path, range };
                self.export(project, expect, settings)
            }
            Command::CancelExport { project, export } => {
                self.cancel_export(project, expect, export)
            }
            Command::ListExports { project } => {
                self.to_writer(project, expect, ProjectOp::ListExports)
            }
            Command::ListJobs { project } => self.to_writer(project, expect, ProjectOp::ListJobs),
            Command::StartPlayback {
                project,
                source,
                start,
                range,
                looping,
                paused,
            } => {
                let request = PlaybackRequest {
                    source,
                    start,
                    range,
                    looping,
                    paused,
                };
                self.start_playback(project, expect, request)
            }
            Command::PausePlayback { project, stream } => {
                self.pause_playback(project, expect, stream)
            }
            Command::ResumePlayback { project, stream } => {
                self.resume_playback(project, expect, stream)
            }
            Command::SeekPlayback {
                project,
                stream,
                time,
            } => self.seek_playback(project, expect, stream, time),
            Command::SetPlaybackLoop {
                project,
                stream,
                looping,
            } => {
                expects_no_revision(expect, "set_playback_loop")?;
                (self.inner.playbacks)
                    .set_looping(project, stream, looping)
                    .map_err(|error| playback_error(error, stream))?;
                Ok(Reply::PlaybackLoopSet { stream, looping })
            }
            Command::StopPlayback { project, stream } => {
                self.stop_playback(project, expect, stream)
            }
            Command::SetListeningVolume { volume } => {
                expects_no_revision(expect, "set_listening_volume")?;
                let host = &self.inner.services.session_host;
                host.set_listening_volume(volume);
                Ok(Reply::ListeningVolumeSet { volume })
            }
            Command::SubscribeFrames {
                stream,
                max_size,
                quality,
            } => {
                expects_no_revision(expect, "subscribe_frames")?;
                let subscription = self
                    .inner
                    .frames
                    .subscribe(stream, FrameOptions { max_size, quality })?;
                self.inner.frames.stash_local(stream, subscription);
                Ok(Reply::FramesSubscribed { stream })
            }
            Command::UnsubscribeFrames { stream } => {
                expects_no_revision(expect, "unsubscribe_frames")?;
                self.inner.frames.unsubscribe_local(stream);
                Ok(Reply::FramesUnsubscribed { stream })
            }
            Command::GetWaveform {
                project,
                asset,
                range,
                points,
            } => {
                let stretch = Stretch::new(range, points)?;
                self.waveform(project, expect, asset, stretch)
            }
            Command::LocateAsset { project, asset } => {
                let writer = self.writer(project)?;
                let blob = writer.project(expect)?.asset(asset)?.blob;
                let file = writer.blobs().path(&blob);
                Ok(Reply::AssetLocated { asset, file })
            }
            Command::AnalyzeReferences {
                project,
                character,
                acceptance,
            } => {
                let ask = |project: &Project| -> Result<Box<dyn Inquiry>, Error> {
                    Ok(Box::new(References::of(project, character)?))
                };
                self.analyze(project, expect, ask, acceptance.unwrap_or_default())
            }
            Command::ScoreDrift {
                project,
                source,
                characters,
                acceptance,
            } => {
                let ask = |project: &Project| -> Result<Box<dyn Inquiry>, Error> {
                    Ok(Box::new(DriftOf::new(project, source, &characters)?))
                };
                self.analyze(project, expect, ask, acceptance.unwrap_or_default())
            }
            Command::CancelCloning { project, voice } => {
                self.cancel_cloning(project, expect, voice)
            }
            Command::CancelAnalysis { project, analysis } => {
                self.cancel_analysis(project, expect, analysis)
            }
            Command::CloneVoice {
                project,
                voice,
                provider,
                acceptance,
            } => {
                let acceptance = acceptance.unwrap_or_default();
                self.clone_voice(project, expect, (voice, provider), acceptance)
            }
            Command::RemoveClone {
                project,
                clone,
                acceptance,
            } => self.remove_clone(project, expect, &clone, &acceptance.unwrap_or_default()),
            Command::ListProviders => {
                expects_no_revision(expect, "list_providers")?;
                let providers = self.inner.provider_keys.list();
                Ok(Reply::Providers { providers })
            }
            Command::SetProviderKey { provider, key } => {
                expects_no_revision(expect, "set_provider_key")?;
                let status = self.inner.provider_keys.set(&provider, &key)?;
                Ok(Reply::ProviderUpdated { status })
            }
            Command::ClearProviderKey { provider } => {
                expects_no_revision(expect, "clear_provider_key")?;
                let status = self.inner.provider_keys.clear(&provider)?;
                Ok(Reply::ProviderUpdated { status })
            }
            Command::CheckProviderKey { provider } => {
                expects_no_revision(expect, "check_provider_key")?;
                let runner = self.inner.runner().map_err(|error| Error::Internal {
                    message: format!("cannot start the check: {error}"),
                })?;
                let status = self.inner.provider_keys.check(&provider, runner.jobs())?;
                Ok(Reply::ProviderUpdated { status })
            }
            Command::ListProviderVoices { provider } => {
                expects_no_revision(expect, "list_provider_voices")?;
                self.list_provider_voices(provider)
            }
            Command::SetProviderJobLimit { provider, max } => {
                expects_no_revision(expect, "set_provider_job_limit")?;
                let status = self.inner.provider_keys.limit_jobs(&provider, max)?;
                Ok(Reply::ProviderUpdated { status })
            }
            Command::ListModels => {
                expects_no_revision(expect, "list_models")?;
                let models = self.inner.models.list();
                Ok(Reply::Models { models })
            }
            Command::DownloadModel {
                endpoint,
                accept_licences,
            } => {
                expects_no_revision(expect, "download_model")?;
                let status = self.inner.models.download(&endpoint, accept_licences)?;
                Ok(Reply::ModelUpdated { status })
            }
            Command::CancelModelDownload { endpoint } => {
                expects_no_revision(expect, "cancel_model_download")?;
                self.inner.models.cancel_download(&endpoint)?;
                Ok(Reply::ModelDownloadCancelRequested { endpoint })
            }
            Command::VerifyModel { endpoint } => {
                expects_no_revision(expect, "verify_model")?;
                let status = self.inner.models.verify(&endpoint)?;
                Ok(Reply::ModelUpdated { status })
            }
            Command::DeleteModel { endpoint } => {
                expects_no_revision(expect, "delete_model")?;
                let status = self.inner.models.delete(&endpoint)?;
                Ok(Reply::ModelUpdated { status })
            }
        }
    }

    /// What a graph of `writer`'s project is compiled in now.
    fn surroundings(&self, writer: &WriterClient) -> Surroundings {
        let services = &self.inner.services;
        Surroundings {
            node_types: services.node_types.clone(),
            providers: services.providers.clone(),
            circumstances: self.inner.circumstances(),
            cache: node_cache(services, writer),
        }
    }

    /// Compiles the Node Graph of `shot` on its project's `writer`.
    fn compile(
        &self,
        writer: &WriterClient,
        expect: Option<Revision>,
        owner: Owner,
    ) -> Result<Compiled, Error> {
        let surroundings = self.surroundings(writer);
        let circumstances = surroundings.circumstances.clone();
        let compiled = writer.compile(expect, owner, surroundings)?;
        if compiled.policy.reach == Reach::Any {
            self.inner.price_watch.look(&circumstances);
        }
        let (clones, policy) = (&compiled.clones, &compiled.policy);
        (self.inner.account_watch).look(clones, policy, &circumstances, writer);
        Ok(compiled)
    }

    /// The project's Voices, who speaks in each, and how its clones stand.
    fn list_voices(&self, project: ProjectId, expect: Option<Revision>) -> Result<Reply, Error> {
        let writer = self.writer(project)?;
        let current = writer.project(expect)?;
        let circumstances = self.inner.circumstances();
        let (clones, policy) = (&current.clones, &current.routing_policy);
        (self.inner.account_watch).look(clones, policy, &circumstances, &writer);
        let clones = clones.iter().map(|c| c.standing(&circumstances.accounts));
        Ok(Reply::Voices {
            clones: clones.collect(),
            voices: current.spoken_voices(),
        })
    }

    /// Has a Provider, the one given or whichever Routing chooses, clone
    /// `voice`, unless it would pass the project's budget or needs more than
    /// its `acceptance` covers.
    fn clone_voice(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        (voice, provider): (VoiceId, Option<ProviderId>),
        acceptance: RunAcceptance,
    ) -> Result<Reply, Error> {
        let writer = self.writer(project)?;
        let (services, consents) = (&self.inner.services, &self.inner.consents);
        self.inner.provider_keys.ask_again();
        let current = writer.project(expect)?;
        let circumstances = self.inner.circumstances();
        let endpoints = services.providers.endpoints().to_vec();
        let provider = provider.as_ref();
        if current.routing_policy.reach == Reach::Any {
            self.inner.price_watch.look(&circumstances);
        }
        let plan = Plan::new(&current, voice, provider, endpoints, &circumstances)?;
        let runner = self.inner.runner().map_err(|error| Error::Internal {
            message: format!("cannot start cloning the Voice: {error}"),
        })?;
        // In this order: it is in the one until it is in the other.
        if runner.is_submitting_clone(project, voice) || writer.cloning(voice)?.is_some() {
            return Err(CloneRefusal::UnderWay.into());
        }
        let endpoint = plan.endpoint.id.clone();
        // Without it nobody could tell later whether the clone is there.
        self.account(&plan.endpoint.provider, &circumstances, runner.jobs())?;
        let policy = &current.routing_policy;
        if let Some(budget) = policy.budget {
            writer.spend()?.hold_to(budget, plan.cost())?;
        }
        let terms = Terms::new(
            policy.confirm_threshold,
            acceptance,
            consents.given(),
            services.weights.clone(),
        );
        let ledger = OwnerLedger {
            writer: writer.clone(),
            owner: None,
        };
        let clearance = terms.admit_jobs(&[&plan.node], plan.cost(), &ledger)?;
        let agreed = clearance.new_consents().clone();
        for manifest in clearance.agreed_weights() {
            self.inner.models.agree_to(manifest)?;
        }
        let warnings = plan.warnings().to_vec();
        let events = self.inner.events.clone();
        runner.clone_voice(project, plan, clearance, &writer, events)?;
        consents.add(&agreed);
        Ok(Reply::VoiceCloningStarted {
            voice,
            endpoint,
            warnings,
        })
    }

    /// Stops cloning `voice`, whether its Job is in the ledger by now or not.
    fn cancel_cloning(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        voice: VoiceId,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "cancel_cloning")?;
        let writer = self.writer(project)?;
        let runner = lock(&self.inner.runner).clone();
        let was_submitting =
            runner.is_some_and(|runner| runner.stop_submitting_clone(project, voice));
        // The Job may have got there first.
        match writer.cloning(voice)? {
            Some(job) => {
                self.cancel_job(project, None, job)?;
            }
            None if was_submitting => {}
            None => return Err(Error::CloningNotRunning { voice }),
        }
        Ok(Reply::CloningCancelRequested { voice })
    }

    /// The account that the key of `provider` is for, asking it through `jobs`
    /// if the `circumstances` don't say.
    fn account(
        &self,
        provider: &ProviderId,
        circumstances: &Circumstances,
        jobs: &JobLayer,
    ) -> Result<AccountHash, Error> {
        if let Some(KeyAccount::As { account, .. }) = circumstances.accounts.get(provider) {
            return Ok(*account);
        }
        // What the key may do can have been changed at the Provider since.
        let learned = self.inner.provider_keys.learn_account(provider, |asked| {
            jobs.call(async move { account_of(&*asked).await })
        });
        let provider = provider.clone();
        match learned {
            Ok(KeyAccount::As { account, .. }) => Ok(account),
            Ok(KeyAccount::NotAllowed { permission }) => Err(CloneRefusal::AccountNotAllowed {
                provider,
                permission,
            }
            .into()),
            Err(reason) => Err(CloneRefusal::AccountUnknown { provider, reason }.into()),
        }
    }

    /// Learns whose accounts the clones are in that speak for `owner`, as far as
    /// nobody knows yet, which is so right after the engine started. Otherwise a
    /// Run would pay for lines again in another voice. Where the Provider
    /// doesn't say, the clone stays absent.
    fn learn_accounts(&self, writer: &WriterClient, owner: Owner) -> Result<(), Error> {
        let current = writer.project(None)?;
        let circumstances = self.inner.circumstances();
        let unknown = current.cloners_of(owner)?.into_iter().filter(|provider| {
            !circumstances.accounts.contains_key(provider)
                && !circumstances.without_key.contains_key(provider)
        });
        if current.routing_policy.reach != Reach::Any {
            return Ok(());
        }
        for provider in unknown {
            let runner = self.inner.runner().map_err(|error| Error::Internal {
                message: format!("cannot ask the Provider: {error}"),
            })?;
            let _ = self.account(&provider, &circumstances, runner.jobs());
        }
        Ok(())
    }

    /// Has the Provider of `clone`, one of the project's, delete it, unless the
    /// `acceptance` lacks that.
    fn remove_clone(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        clone: &ProviderVoice,
        acceptance: &RunAcceptance,
    ) -> Result<Reply, Error> {
        let writer = self.writer(project)?;
        let current = writer.project(expect)?;
        let found = current.clones.iter().find(|known| known.voice == *clone);
        let Some(found) = found else {
            let is_it = |binding: &VoiceBinding| {
                binding.voice == *clone && binding.made != VoiceMade::ReadyMade
            };
            let mut voices = current.voices.iter();
            // It turned out to be gone already.
            return match voices.any(|voice| voice.bindings.iter().any(is_it)) {
                true => writer.forget_clone(clone.clone()),
                false => Err(Error::CloneNotFound {
                    clone: clone.clone(),
                }),
            };
        };
        let need = RunNeed::RemoveClone {
            clone: clone.clone(),
            name: found.name.clone(),
        };
        if !acceptance.items.contains(&need) {
            return Err(Error::AcceptanceRequired {
                new_cost: Estimate::default(),
                needs: vec![need],
            });
        }
        if current.routing_policy.reach != Reach::Any {
            return Err(CloneRefusal::Offline.into());
        }
        self.inner.provider_keys.ask_again();
        let circumstances = self.inner.circumstances();
        let runner = self.inner.runner().map_err(|error| Error::Internal {
            message: format!("cannot ask the Provider: {error}"),
        })?;
        let account = self.account(&clone.provider, &circumstances, runner.jobs())?;
        if account != found.account {
            return Err(CloneRefusal::OtherAccount.into());
        }
        let provider = self.inner.services.providers.provider(&clone.provider);
        let asked = clone.clone();
        let removed = runner.jobs().call(async move {
            let nobody = || JobFailure::other("the Provider keeps no clones");
            let provider = provider.ok_or_else(nobody)?;
            let cloner = provider.cloner().ok_or_else(nobody)?;
            cloner.remove(&asked, account).await
        });
        let stopped = || Err(JobFailure::other("it stopped without an answer"));
        let removed = removed.unwrap_or_else(stopped);
        removed.map_err(|failure| CloneRefusal::NotRemoved {
            reason: failure.to_string(),
        })?;
        writer.forget_clone(clone.clone())
    }

    /// What a Run of `dag`, a Shot of `writer`'s project, needn't make again,
    /// and what it would newly cost: what compile replies with, and what a
    /// Run is held to.
    fn reuse(&self, dag: &ExecutionDag, asks: &Asks, writer: &WriterClient) -> Reuse {
        let runner = lock(&self.inner.runner).clone();
        reuse(dag, asks, &self.inner.services, writer, runner.as_deref())
    }

    /// Keeps the result that `keep` names as an Asset of the project.
    fn keep_as_asset(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        keep: Keep,
    ) -> Result<Reply, Error> {
        let writer = self.writer(project)?;
        keep.check(&writer.project(expect)?, &self.inner.services.node_types)?;
        // As before a Run, which the same Endpoints have to be chosen for.
        self.inner.provider_keys.ask_again();
        self.learn_accounts(&writer, keep.owner)?;
        let known = self.surroundings(&writer);
        let compiled = self.compile(&writer, expect, keep.owner)?;
        let reader = &*self.inner.services.media_reader;
        let kept = keep.result(&compiled, &known, reader)?;
        writer.request(expect, ProjectOp::Change(Change::KeepAsAsset(kept)))
    }

    /// Compiles the owner's Node Graph on its writer and starts a Run of it,
    /// or with `targets` of them and what feeds them, unless it would pass
    /// the project's budget or needs more than its `acceptance` covers.
    fn run(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        owner: Owner,
        targets: Option<&[NodeId]>,
        acceptance: RunAcceptance,
    ) -> Result<Reply, Error> {
        let writer = self.writer(project)?;
        self.inner.provider_keys.ask_again();
        self.learn_accounts(&writer, owner)?;
        let Compiled {
            dag, asks, policy, ..
        } = self.compile(&writer, expect, owner)?;
        let plan = dag.plan(targets)?;
        // Read first: a Job submitted in between is then left out, and not
        // counted twice. Each of the Run's Jobs is held to the budget again.
        let spent = policy.budget.map(|_| writer.spend()).transpose()?;
        let reuse = self.reuse(&plan.dag, &asks, &writer);
        if let (Some(budget), Some(spent)) = (policy.budget, spent) {
            spent.hold_to(budget, reuse.new_cost)?;
        }
        let ledger = OwnerLedger {
            writer: writer.clone(),
            owner: Some(owner),
        };
        let consented = self.inner.consents.given();
        let weights = self.inner.services.weights.clone();
        let terms = Terms::new(policy.confirm_threshold, acceptance, consented, weights);
        let clearance = terms.admit(&plan.dag, &reuse, &ledger)?;
        let new_consents = clearance.new_consents().clone();
        let cannot_run = |error: std::io::Error| Error::Internal {
            message: format!("cannot start the Run: {error}"),
        };
        let runner = self.inner.runner().map_err(cannot_run)?;
        // Before it starts, as its Jobs download only what the store knows was
        // agreed to.
        for manifest in clearance.agreed_weights() {
            self.inner.models.agree_to(manifest)?;
        }
        let standby = Standby {
            asks,
            providers: self.inner.services.providers.clone(),
            writer: writer.clone(),
            host: Arc::new(Arc::downgrade(&self.inner)),
        };
        let events = self.inner.events.clone();
        let run = runner
            .start(project, plan, clearance, standby, writer, events)
            .map_err(cannot_run)?;
        // Only now: a Run that never started was no use of the consent.
        self.inner.consents.add(&new_consents);
        Ok(Reply::RunStarted { run })
    }

    /// Starts the analysis that `ask` wants of the project as it stands,
    /// unless it needs more than its `acceptance` covers. It asks only
    /// Endpoints on this machine.
    fn analyze(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        ask: impl FnOnce(&Project) -> Result<Box<dyn Inquiry>, Error>,
        acceptance: RunAcceptance,
    ) -> Result<Reply, Error> {
        let writer = self.writer(project)?;
        let current = writer.project(expect)?;
        let inquiry = ask(&current)?;
        let services = &self.inner.services;
        let (endpoints, circumstances) =
            (services.providers.endpoints(), self.inner.circumstances());
        let policy = analysis::policy(&current.routing_policy);
        let router = Router {
            policy: &policy,
            endpoints: &endpoints,
            circumstances: &circumstances,
        };
        let experts = inquiry.capabilities().iter().map(|&capability| {
            let routed = router.route(capability, None, false, &Wishes::default());
            let routed = routed.map_err(|error| Error::NoLocalEndpoint {
                capability,
                rejected: match error {
                    RoutingError::NoEligibleEndpoint(rejected) => rejected,
                    _ => Vec::new(),
                },
            })?;
            Ok((capability, routed.endpoint))
        });
        let experts = experts.collect::<Result<Experts, Error>>()?;
        let cache = node_cache(services, &writer);
        let jobs = match analysis::is_known(&*inquiry, &experts, &cache) {
            true => Vec::new(),
            false => analysis::nodes(&experts),
        };
        let terms = Terms::new(
            policy.confirm_threshold,
            acceptance,
            Consent::default(),
            services.weights.clone(),
        );
        let jobs: Vec<&DagNode> = jobs.iter().collect();
        let clearance = terms.admit_jobs(&jobs, Estimate::default(), &NothingRepeated)?;
        let runner = self.inner.runner().map_err(|error| Error::Internal {
            message: format!("cannot start the analysis: {error}"),
        })?;
        // Before it starts, as its Jobs download only what the store knows was
        // agreed to.
        for manifest in clearance.agreed_weights() {
            self.inner.models.agree_to(manifest)?;
        }
        let events = self.inner.events.clone();
        let analysis = runner.analyze(project, (inquiry, experts), clearance, &writer, events)?;
        Ok(Reply::AnalysisStarted { analysis })
    }

    /// What the sound of `asset` looks like over a `stretch`, if that is known.
    fn waveform(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        asset: AssetId,
        stretch: Stretch,
    ) -> Result<Reply, Error> {
        let writer = self.writer(project)?;
        let current = writer.project(expect)?;
        let sound = current.asset(asset)?;
        let waveforms = &self.inner.waveforms;
        let found = waveforms.look_up(project, sound, writer.blobs(), stretch)?;
        Ok(match found {
            Some(waveform) => Reply::Waveform { asset, waveform },
            None => Reply::WaveformPending { asset },
        })
    }

    /// Cancels an analysis in progress.
    fn cancel_analysis(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        analysis: AnalysisId,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "cancel_analysis")?;
        let runner = lock(&self.inner.runner).clone();
        runner
            .ok_or(Error::AnalysisNotRunning { analysis })?
            .cancel_analysis(project, analysis)?;
        Ok(Reply::AnalysisCancelRequested { analysis })
    }

    /// Plans an Export on the project's writer and starts rendering it.
    fn export(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        settings: ExportSettings,
    ) -> Result<Reply, Error> {
        let writer = self.writer(project)?;
        let export = writer.plan_export(expect, settings)?;
        let id = export.record.export;
        let host = self.inner.services.session_host.clone();
        export
            .start(
                host,
                writer,
                self.inner.events.clone(),
                self.inner.exports.clone(),
            )
            .map_err(|error| Error::Internal {
                message: format!("cannot start the Export: {error}"),
            })?;
        Ok(Reply::ExportStarted { export: id })
    }

    /// Cancels a Run in progress. It outlives a closed project, so this asks
    /// only the Run machinery.
    fn cancel_run(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        run: RunId,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "cancel_run")?;
        let runner = lock(&self.inner.runner).clone();
        runner
            .ok_or(Error::RunNotRunning { run })?
            .cancel(project, run)?;
        Ok(Reply::CancelRequested { run })
    }

    /// Has a Job's Provider asked to cancel it, unless a Run needs the Job.
    fn cancel_job(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        job: JobRecordId,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "cancel_job")?;
        let writer = self.writer(project)?;
        let record = writer.job(job)?;
        let runner = lock(&self.inner.runner).clone();
        let is_given_up = match runner {
            // One that has just ended is over for clients, even if whoever
            // drives it is yet to finish.
            Some(runner) if record.state.is_going() => runner.cancel_job(project, &record)?,
            _ => false,
        };
        if is_given_up {
            // Whoever drives the Job writes this too. Here, it is in the
            // ledger before the reply, unless the Job is over by now.
            let _ = writer.change_job(job, JobChange::CancelRequested);
            return Ok(Reply::JobCancelRequested { job });
        }
        // It is over, or this engine lacks its Provider: then the ledger keeps
        // the request for one that has it.
        writer.request(None, ProjectOp::CancelJob(job))
    }

    /// Lists the ready-made voices offered by `provider`, at no cost.
    fn list_provider_voices(&self, provider: ProviderId) -> Result<Reply, Error> {
        let unavailable = |failure: JobFailure| Error::VoicesUnavailable {
            provider: provider.clone(),
            kind: failure.kind,
            reason: failure.reason,
        };
        let asked = self.with_voices(&provider).map_err(unavailable)?;
        self.inner.provider_keys.ask_again();
        match self.inner.provider_keys.gaps().get(&provider) {
            Some(KeyGap::Missing) => return Err(Error::ProviderKeyMissing { provider }),
            Some(KeyGap::Unavailable { reason }) => {
                return Err(Error::SecretStoreUnavailable {
                    reason: reason.clone(),
                });
            }
            Some(KeyGap::Rejected) | None => {}
        }
        let runner = self.inner.runner().map_err(|error| Error::Internal {
            message: format!("cannot ask the Provider: {error}"),
        })?;
        let listed = runner.jobs().call(async move {
            let directory = asked.voice_directory().ok_or_else(no_ready_made)?;
            directory.list_voices().await
        });
        let stopped = || Err(JobFailure::other("it stopped without an answer"));
        let voices = listed.unwrap_or_else(stopped).map_err(unavailable)?;
        Ok(Reply::ProviderVoices { provider, voices })
    }

    /// The Provider `id`, which offers ready-made voices.
    fn with_voices(&self, id: &ProviderId) -> Result<Arc<dyn Provider>, JobFailure> {
        let found = self.inner.services.providers.provider(id);
        let found = found.ok_or_else(|| JobFailure::other("this engine doesn't have it"))?;
        match found.voice_directory() {
            Some(_) => Ok(found),
            None => Err(no_ready_made()),
        }
    }

    /// Plans a playback of `request`'s source on the project's writer, starts
    /// it on the session host, announces it and then seeks or resumes it.
    fn start_playback(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        request: PlaybackRequest,
    ) -> Result<Reply, Error> {
        if let PlaybackSource::VoiceSample { ref voice } = request.source {
            let plan = self.plan_sample_playback(project, expect, voice, &request)?;
            let _session = lock(&self.inner.session);
            let writer = self.writer(project)?;
            return self.launch_playback(project, request, plan, writer);
        }
        if let PlaybackSource::NodeOutput { owner, ref output } = request.source {
            let writer = self.writer(project)?;
            let compiled = self.compile(&writer, expect, owner)?;
            let node = compiled
                .dag
                .nodes
                .iter()
                .find(|n| n.id == output.node)
                .ok_or(Error::NodeNotFound { node: output.node })?;
            let known = self.surroundings(&writer);
            let taken = known
                .taken_port(node, &output.port, &compiled.asks)
                .map_err(Error::storage)?;
            let media = taken
                .and_then(|mut outputs| outputs.values.remove(&output.port)?.into_media())
                .ok_or_else(|| Error::PlaybackFailed {
                    reason: format!(
                        "output {} of Node {} in {owner} has no cached result yet",
                        output.port, output.node
                    ),
                })?;
            let file = known.cache.blobs().path(&media.blob);
            let current = writer.project(None)?;
            let plan =
                PlaybackPlan::of_node_output(&current, file, media.blob, &media.spec, &request)?;
            let _session = lock(&self.inner.session);
            return self.launch_playback(project, request, plan, writer);
        }
        let _session = lock(&self.inner.session);
        let writer = self.writer(project)?;
        let plan = writer.plan_playback(expect, request.clone())?;
        self.launch_playback(project, request, plan, writer)
    }

    /// Fetches a Provider's preview sample for `voice` into the engine cache
    /// (never as a project Asset) and plans its playback.
    fn plan_sample_playback(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        voice: &ProviderVoice,
        request: &PlaybackRequest,
    ) -> Result<PlaybackPlan, Error> {
        let writer = self.writer(project)?;
        let current = writer.project(expect)?;
        let failed = |reason: String| Error::PlaybackFailed {
            reason: format!("the voice's sample can't be played: {reason}"),
        };
        if current.routing_policy.reach != Reach::Any {
            return Err(failed(
                "the project's Routing Policy keeps everything on this machine".to_owned(),
            ));
        }
        let provider = self.with_voices(&voice.provider);
        let provider = provider.map_err(|failure| failed(failure.reason))?;
        let runner = self.inner.runner().map_err(|error| Error::Internal {
            message: format!("cannot fetch the voice sample: {error}"),
        })?;
        let dir = self.inner.services.cache_dir.join("voice-samples");
        let asked = voice.clone();
        let fetched = runner.jobs().call(async move {
            let directory = provider.voice_directory().ok_or_else(no_ready_made)?;
            directory.fetch_sample(&asked, &dir).await
        });
        let stopped = || Err(JobFailure::other("it stopped without an answer"));
        let file = fetched.unwrap_or_else(stopped);
        let file = file.map_err(|failure| failed(failure.to_string()))?;
        let read = || {
            let spec = self.inner.services.media_reader.probe(&file);
            let spec = spec.map_err(|error| error.to_string())?;
            let sound = spec.sound().ok_or("it has no sound")?;
            let blob = BlobHash::of_file(&file).map_err(|error| error.to_string())?;
            Ok::<_, String>((blob, sound.duration))
        };
        let (blob, duration) = read().map_err(|why| {
            // Else it would be what is played next time too.
            let _ = std::fs::remove_file(&file);
            failed(why)
        })?;
        PlaybackPlan::of_sample(&current, file, blob, duration, request)
    }

    fn launch_playback(
        &self,
        project: ProjectId,
        request: PlaybackRequest,
        plan: PlaybackPlan,
        writer: WriterClient,
    ) -> Result<Reply, Error> {
        let playbacks = self.inner.playbacks.clone();
        let session = self
            .inner
            .services
            .session_host
            .start_playback(plan.clone(), playbacks.observer(project))
            .map_err(|error| Error::PlaybackFailed {
                reason: error.to_string(),
            })?;
        let stream = session.stream();
        playbacks.insert(project, request, session.clone(), writer);
        self.inner
            .events
            .publish(&Event::PlaybackStarted { project, stream });
        if plan.paused {
            session
                .seek(plan.start)
                .map_err(|error| playback_error(error, stream))?;
        } else {
            session
                .resume()
                .map_err(|error| playback_error(error, stream))?;
        }
        Ok(Reply::PlaybackStarted { stream })
    }

    /// Pauses the playback on `stream`, publishing and replying where it
    /// paused.
    fn pause_playback(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        stream: FrameStreamId,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "pause_playback")?;
        let session = self.inner.playbacks.session(project, stream)?;
        let pts = session
            .pause()
            .map_err(|error| playback_error(error, stream))?;
        self.inner.events.publish(&Event::PlaybackPaused {
            project,
            stream,
            pts,
        });
        Ok(Reply::PlaybackPaused { stream, pts })
    }

    /// Resumes the playback on `stream`.
    fn resume_playback(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        stream: FrameStreamId,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "resume_playback")?;
        let session = self.inner.playbacks.session(project, stream)?;
        session
            .resume()
            .map_err(|error| playback_error(error, stream))?;
        Ok(Reply::PlaybackResumed { stream })
    }

    /// Seeks the playback on `stream` to `time`.
    fn seek_playback(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        stream: FrameStreamId,
        time: Rational,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "seek_playback")?;
        if time < Rational::ZERO {
            return Err(Error::InvalidArgument {
                reason: format!("a playback can't seek before 0, got {time}"),
            });
        }
        let session = self.inner.playbacks.session(project, stream)?;
        session
            .seek(time)
            .map_err(|error| playback_error(error, stream))?;
        Ok(Reply::PlaybackSeeked { stream })
    }

    /// Stops the playback on `stream`. Its observer publishes the stop
    /// before this returns.
    fn stop_playback(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        stream: FrameStreamId,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "stop_playback")?;
        let session = self.inner.playbacks.session(project, stream)?;
        session
            .stop(PlaybackStopReason::Stopped)
            .map_err(|error| playback_error(error, stream))?;
        Ok(Reply::PlaybackStopped { stream })
    }

    /// Cancels an Export in progress. Like a Run, it outlives a closed
    /// project.
    fn cancel_export(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        export: ExportId,
    ) -> Result<Reply, Error> {
        expects_no_revision(expect, "cancel_export")?;
        self.inner.exports.cancel(project, export)?;
        Ok(Reply::ExportCancelRequested { export })
    }

    /// Runs a session command under the session lock.
    fn session(
        &self,
        expect: Option<Revision>,
        command: impl FnOnce(&Inner) -> Result<Reply, Error>,
    ) -> Result<Reply, Error> {
        if expect.is_some() {
            return Err(Error::InvalidRequest {
                reason: "session commands bump no revision, so they can't expect one".to_owned(),
            });
        }
        let _session = lock(&self.inner.session);
        command(&self.inner)
    }

    /// Hands a project mutation to that project's single writer.
    fn change(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        change: Change,
    ) -> Result<Reply, Error> {
        self.to_writer(project, expect, ProjectOp::Change(change))
    }

    /// Hands a project request to that project's single writer.
    fn to_writer(
        &self,
        project: ProjectId,
        expect: Option<Revision>,
        op: ProjectOp,
    ) -> Result<Reply, Error> {
        self.writer(project)?.request(expect, op)
    }

    fn writer(&self, project: ProjectId) -> Result<WriterClient, Error> {
        self.inner
            .projects()
            .get(&project)
            .map(|open| open.writer.client())
            .ok_or(Error::ProjectNotOpen { project })
    }

    /// Closes every open project, applying the requests already sent to each,
    /// and stops the downloads of weights, which keep what they have.
    pub fn shutdown(&self) {
        self.inner.models.stop();
        let _session = lock(&self.inner.session);
        self.inner.close_all();
    }
}

/// A position on the wire as an index. One too large for this platform is
/// past any real position, so the Storyboard refuses it as out of range.
fn position(index: u32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

/// Locks a mutex whose data no panic can leave half-changed: every update to
/// the guarded map is a single insert, remove or take.
/// Refuses a `command` that changes no project but expects a revision.
fn expects_no_revision(expect: Option<Revision>, command: &str) -> Result<(), Error> {
    match expect {
        None => Ok(()),
        Some(_) => Err(Error::InvalidRequest {
            reason: format!("{command} bumps no revision, so it can't expect one"),
        }),
    }
}

fn no_ready_made() -> JobFailure {
    JobFailure::other("it has no ready-made voices")
}

/// How a playback failure is reported: the session's own failure, or a
/// session that had already stopped.
fn playback_error(error: PlaybackError, stream: FrameStreamId) -> Error {
    match error {
        PlaybackError::Failed { reason } => Error::PlaybackFailed { reason },
        PlaybackError::NotRunning => Error::PlaybackNotRunning { stream },
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// Session commands. Each runs holding the session lock.
impl Inner {
    fn projects(&self) -> MutexGuard<'_, BTreeMap<ProjectId, OpenBundle>> {
        lock(&self.projects)
    }

    /// The Run machinery, made on first use.
    fn runner(&self) -> std::io::Result<Arc<Runner>> {
        let mut runner = lock(&self.runner);
        if let Some(runner) = &*runner {
            return Ok(runner.clone());
        }
        let made = Arc::new(Runner::new(
            &self.services,
            self.slots.clone(),
            self.models.news(),
        )?);
        *runner = Some(made.clone());
        Ok(made)
    }

    fn create(
        &self,
        dir: &Path,
        name: String,
        script: String,
        edit_rate: EditRate,
        primary_format: Format,
    ) -> Result<Reply, Error> {
        let project = Project {
            clones: Vec::new(),
            voices: Vec::new(),
            cues: Vec::new(),
            characters: Vec::new(),
            name,
            script,
            edit_rate,
            primary_format,
            storyboard: Storyboard::default(),
            assets: Vec::new(),
            timeline: Timeline::default(),
            routing_policy: RoutingPolicy::default(),
        };
        let bundle = Bundle::create(dir, &project)?;
        let identity = identity(bundle.path())?;
        self.register(identity, bundle, State::new(project), Revision::INITIAL)
    }

    fn open(&self, path: PathBuf) -> Result<Reply, Error> {
        let identity = identity(&path)?;
        let already_open = self
            .projects()
            .iter()
            .find(|(_, open)| open.identity == identity)
            .map(|(id, _)| *id);
        if let Some(project) = already_open {
            return Err(Error::ProjectAlreadyOpen { path, project });
        }
        let (bundle, state, revision) = Bundle::open(&path)?;
        self.register(identity, bundle, state, revision)
    }

    /// Stops what the project is doing, then its writer.
    fn wind_up(&self, project: ProjectId, open: OpenBundle) {
        self.playbacks
            .stop_project(project, PlaybackStopReason::ProjectClosed);
        let runner = lock(&self.runner).clone();
        if let Some(runner) = runner {
            runner.close_project(project, &open.writer.client());
        }
        if let Some(measuring) = open.measuring {
            measuring.stop();
        }
        self.waveforms.close_project(project);
        open.writer.close();
    }

    /// Returns once the writer has applied every earlier request and the
    /// bundle is closed on disk, so the bundle can be reopened at once.
    fn close(&self, project: ProjectId) -> Result<Reply, Error> {
        let open = self
            .projects()
            .remove(&project)
            .ok_or(Error::ProjectNotOpen { project })?;
        self.wind_up(project, open);
        Ok(Reply::Closed { project })
    }

    fn list(&self) -> Reply {
        Reply::OpenProjects {
            projects: self
                .projects()
                .iter()
                .map(|(id, open)| OpenProject {
                    project: *id,
                    name: open.writer.name().to_owned(),
                    bundle: open.bundle.clone(),
                })
                .collect(),
        }
    }

    fn register(
        &self,
        identity: PathBuf,
        bundle: Bundle,
        state: State,
        revision: Revision,
    ) -> Result<Reply, Error> {
        let id = ProjectId(self.next_project.fetch_add(1, Ordering::Relaxed));
        let path = bundle.path().to_owned();
        let unfinished = bundle.unfinished_jobs()?;
        let media = self.services.media_reader.clone();
        let videos = unmeasured(&state.project);
        let events = self.events.clone();
        let readers = self.services.readers();
        let writer =
            WriterHandle::spawn(id, bundle, state, revision, events, readers).map_err(|error| {
                Error::Internal {
                    message: format!("cannot start the project's writer: {error}"),
                }
            })?;
        if !unfinished.is_empty() {
            // Before the project is known, so that no Run misses a Job.
            match self.runner() {
                Ok(runner) => runner.resume(id, &writer.client(), unfinished),
                // Without one nothing can Run either.
                Err(error) => tracing::warn!(%error, "cannot pick up the project's Jobs"),
            }
        }
        let measuring = if videos.is_empty() {
            None
        } else {
            let started = Measuring::start(videos, media, writer.client());
            let why = |error| tracing::warn!(%error, "cannot measure the project's videos");
            started.map_err(why).ok()
        };
        self.projects().insert(
            id,
            OpenBundle {
                bundle: path.clone(),
                identity,
                writer,
                measuring,
            },
        );
        Ok(Reply::Opened {
            project: id,
            bundle: path,
            revision,
        })
    }

    fn close_all(&self) {
        let open = std::mem::take(&mut *self.projects());
        for (project, open) in open {
            self.wind_up(project, open);
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// The canonical form of a bundle path, or why it can't be a bundle.
fn identity(path: &Path) -> Result<PathBuf, Error> {
    std::fs::canonicalize(path).map_err(|error| Error::NotAProject {
        path: path.to_owned(),
        reason: error.to_string(),
    })
}
