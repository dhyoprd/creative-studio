//! The eframe app: one window of docked panels, with a bar for the menus and
//! the presets. It is a client of the engine (ADR-0002): every change to a
//! project is a request to it, and what the panels show is the projection of
//! the project the engine last reported.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Key, KeyboardShortcut, Modifiers, RichText, TextStyle};
use egui_tiles::{Behavior, SimplificationOptions, TileId, UiResponse};
use studio_core::api::{Command, EngineEvent, Event, Reply, Request};
use studio_core::{
    Capability, ClipId, DriftSource, EndpointId, Engine, Error, FrameStreamId, MediaReader,
    ModelState, NodeId, NodeTypeDescriptor, Owner, PlaybackSource, Project, ProjectId, Rational,
    Revision, RoutingPolicy, RunAcceptance, ShotId, SimpleShape, Timestamp,
};
use studio_render::TextureRegistry;

use crate::Panel;
use crate::assets;
use crate::characters::{self, CharactersPanel};
use crate::client::{Client, Incoming, Ticket};
use crate::compiled::Compiled;
use crate::confirmation::{self, Answer, Confirmation, StandIns, Waiting};
use crate::cues::{self, CuesPanel};
use crate::dialogs::Dialogs;
use crate::drift::{self, Scores};
use crate::errands::{Answered, Errand, Errands, Refusal};
use crate::fonts;
use crate::inspector::{self, Choices, Endpoints, InspectorPanel};
use crate::jobs::{self, JobsPanel};
use crate::layout::{Layout, Preset};
use crate::legible;
use crate::listening::Listening;
use crate::new_project::{Filled, NewProject};
use crate::node_graph::{self, NodeGraphPanel, RunAction, Shown};
use crate::pictures::{self, Pictures};
use crate::playback::{PlaybackKey, PlaybackUi};
use crate::preview_panel;
use crate::project_settings::ProjectSettings;
use crate::projection::Projection;
use crate::recent::RecentProjects;
use crate::runs::Runs;
use crate::selection::Selection;
use crate::set_viewport::{self, Screen, SetViewport};
use crate::settings::Settings;
use crate::storyboard::{Edit, StoryboardPanel};
use crate::timeline::{self, Seeded, TimelinePanel};
use crate::transport;
use crate::viewport::{Previews, Viewport};
use crate::waveform::WaveformView;
use crate::words::full_name;

/// How long closing the window waits for the engine to say it is done.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(10);

/// Where eframe keeps the layout among the user's UI state.
const LAYOUT: &str = "workspace_layout";
/// The room beside a notice for Dismiss, and around both, in points.
const DISMISS_ROOM: f32 = 120.0;
/// Where eframe keeps how loud the user listens.
const LISTENING: &str = "listening";
/// Where eframe keeps the recent projects.
const RECENT: &str = "recent_projects";

/// What opens the settings on macOS, and in many apps elsewhere.
const SETTINGS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma);
const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
const REDO: KeyboardShortcut = KeyboardShortcut::new(
    Modifiers {
        shift: true,
        ..Modifiers::COMMAND
    },
    Key::Z,
);
/// The other way redo is spelled, on the platforms that have one.
const REDO_ALSO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);

/// The project that is open, as the UI holds it.
struct Open {
    projection: Projection,
    storyboard: StoryboardPanel,
    cues: CuesPanel,
    node_graph: NodeGraphPanel,
    inspector: InspectorPanel,
    characters: CharactersPanel,
    timeline: TimelinePanel,
    /// What compile last said of the selected graph.
    compiled: Option<Compiled>,
    /// The graph's owner and the revision compile was last asked about, so that it is
    /// asked once for each state of the graph.
    compile_asked: Option<(Owner, Revision)>,
    /// Compile has yet to answer, and is asked nothing more until it has.
    compiling: bool,
    /// How many times compile answered: what a Node may be pinned to is asked
    /// again after each.
    compiles: u64,
    /// What the selected Node may be pinned to.
    choices: Option<Choices>,
    /// The Node that was last asked for, and after which compile.
    choices_asked: Option<(Owner, NodeId, u64)>,
    /// What the Runs of this project have previewed.
    previews: Previews,
    /// How the latest Run of the project went.
    runs: Runs,
    /// What the user has Providers do apart from Runs.
    errands: Errands,
    /// The Run or errand that waits for the user to agree to what it needs.
    confirmation: Option<Confirmation>,
    /// What had the keyboard when that was asked for, and gets it back if the
    /// user declines.
    asked_from: Option<egui::Id>,
    /// How the selected Shot's Set is looked at.
    set_viewport: SetViewport,
    /// Every Job of the project, and what they cost.
    jobs: JobsPanel,
    /// Playback of the selected Take in the Preview Viewport.
    playback: PlaybackUi,
    /// The waveform of what plays there, if it has no picture.
    waveform: WaveformView,
    /// The Export dialog and the Export it follows.
    export: crate::export::ExportDialog,
    /// The project's own settings.
    settings: ProjectSettings,
    /// How well Takes and Assets kept their Characters.
    scores: Scores,
}

impl Open {
    /// Takes in the answers to what this window asks to show the project's
    /// Routing. Ids repeat from one project to the next, so an answer
    /// about another project is not taken.
    fn answered(&mut self, request: &Request, result: &Result<Reply, Error>) {
        let id = self.projection.project_id();
        match &request.command {
            Command::Compile { project, .. } if *project == id => {
                self.compiling = false;
                self.compiles += 1;
            }
            &Command::ListNodeEndpoints {
                project,
                owner,
                node,
            } if project == id => {
                if let Ok(Reply::NodeEndpoints { endpoints, models }) = result {
                    self.choices = Some(Choices {
                        owner,
                        node,
                        endpoints: endpoints.clone(),
                        models: models.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    /// The Endpoints that could take over in a Run of `targets` of `owner`, or
    /// of all of it, if the last one failed for want of the user's agreement.
    fn stand_ins(&self, owner: Owner, targets: Option<&[NodeId]>) -> Option<StandIns> {
        let project = self.projection.project()?;
        let graph = project.owned(owner).ok()?.graph;
        let compiled = self.compiled.as_ref().and_then(|c| c.of(owner));
        // Compile knows it for the whole graph alone.
        let cost = compiled.filter(|_| targets.is_none());
        let cost = cost.and_then(Compiled::new_cost);
        StandIns::after(self.runs.of(owner)?, graph, targets, cost)
    }
}

/// What the user asked the workspace to do this frame.
enum Intent {
    NewProject,
    OpenProject,
    OpenRecent(PathBuf),
    CloseProject,
    /// Show the open project's own settings.
    OpenProjectSettings,
    /// Show the user's settings.
    OpenSettings,
    /// Show the user's Models, to download some.
    OpenModels,
    Undo,
    Redo,
    /// Pick media files to import.
    ImportFromDialog,
    /// Import these media files.
    Import(Vec<PathBuf>),
    AddShape(SimpleShape),
    Edit(Edit),
    /// A change of the Cues.
    Cues(cues::Edit),
    /// A change of a Character.
    Characters(Vec<characters::Edit>),
    /// Something a Provider is to do for a Voice.
    Errand(Errand),
    /// A change of a Shot's virtual camera.
    Camera(ShotId, set_viewport::Edit),
    /// A change of what is in a Location or in a Shot's own Set.
    Arrange(Command),
    /// Changes to a Node Graph, made by one gesture.
    Graph(Owner, Vec<node_graph::Edit>),
    /// Changes made in the Inspector to a Node, or to which Take is selected.
    Inspect(Owner, Vec<inspector::Edit>),
    /// A Run of a Shot or a Cue, or of some of its Nodes, or the cancel of the
    /// one under way.
    Run(Owner, RunAction),
    /// The project's Routing Policy after each edit of it.
    RoutingPolicy(Vec<RoutingPolicy>),
    /// The cancel of a Job, or that the user has seen an `unknown` one.
    Job(jobs::Ask),
    /// List the Jobs again, after that failed.
    ListJobs,
    /// Changes to the Timeline, made by one gesture.
    Timeline(Vec<timeline::Edit>),
    /// The Timeline playhead moved, to this time.
    Scrub(Rational),
    /// The user clicked or dragged in the Timeline, so it has focus.
    TimelineFocus,
    /// A playback control from the Preview Viewport's keyboard.
    Playback(PlaybackKey),
    /// Something the user did in the Preview Viewport itself.
    Viewport(preview_panel::Ask),
    /// Play a Take or Asset in the Preview Viewport from its start.
    Play(PlaybackSource),
    Select(Selection),
    /// Show a Take or Asset at a time in the Preview Viewport.
    Look(DriftSource, Rational),
    /// Bring a panel to the front of its tabs.
    ShowPanel(Panel),
    /// Something the user tried that never needed to reach the engine.
    Refused(String),
}

/// The desktop workspace.
pub struct Workspace {
    layout: Layout,
    client: Client,
    dialogs: Box<dyn Dialogs>,
    recent: RecentProjects,
    listening: Listening,
    open: Option<Open>,
    /// Every Node type the engine has registered, which the Node Graph's
    /// add-Node menu lists.
    node_types: Vec<NodeTypeDescriptor>,
    /// The Endpoints that serve each Capability a Node type asks for, whose
    /// Providers a project's Routing Policy may allow.
    endpoints: Endpoints,
    /// Whether each Model the engine told of is downloaded.
    downloaded: BTreeMap<EndpointId, bool>,
    selection: Selection,
    /// Whether the Timeline has focus, which plays it in the viewport.
    timeline_focused: bool,
    viewport: Viewport,
    /// What the Set Viewport's picture is drawn on.
    screen: Screen,
    /// The pictures of 3D Assets.
    pictures: pictures::Drawn,
    /// The last thing that went wrong, until the user dismisses it.
    notice: Option<String>,
    new_project: Option<NewProject>,
    /// The user's own settings, which no project has a part in.
    settings: Settings,
}

impl Workspace {
    /// The workspace as this user last left it, a client of `engine`, whose
    /// previews are shown from `previews` (ADR-0011). `media` reads the pictures
    /// that this window draws with by itself.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        engine: Engine,
        previews: Arc<TextureRegistry>,
        media: Arc<dyn MediaReader>,
        dialogs: Box<dyn Dialogs>,
    ) -> Workspace {
        fonts::install(&cc.egui_ctx);
        legible::install(&cc.egui_ctx);
        let layout = cc
            .storage
            .and_then(|storage| eframe::get_value::<Layout>(storage, LAYOUT))
            .and_then(Layout::completed)
            .unwrap_or_default();
        let recent = cc
            .storage
            .and_then(|storage| eframe::get_value::<RecentProjects>(storage, RECENT))
            .unwrap_or_default();
        let client = Client::new(engine, cc.egui_ctx.clone());
        client.send(Request::new(Command::ListNodeTypes));
        let listening = cc
            .storage
            .and_then(|storage| eframe::get_value::<Listening>(storage, LISTENING))
            .unwrap_or_default();
        let volume = listening.heard_at();
        client.send(Request::new(Command::SetListeningVolume { volume }));
        Workspace {
            layout,
            client,
            dialogs,
            recent,
            listening,
            open: None,
            node_types: Vec::new(),
            endpoints: Endpoints::new(),
            downloaded: BTreeMap::new(),
            selection: Selection::Nothing,
            timeline_focused: false,
            viewport: Viewport::new(previews, cc.wgpu_render_state.clone(), &cc.egui_ctx),
            screen: Screen::new(cc.wgpu_render_state.clone(), media),
            pictures: pictures::Drawn::default(),
            notice: None,
            new_project: None,
            settings: Settings::new(),
        }
    }

    /// The stream whose latest Frame the Preview Viewport shows: the latest
    /// Preview of the Run of the selected Shot or Cue, if there is one.
    pub fn previewed_stream(&self) -> Option<FrameStreamId> {
        let open = self.open.as_ref()?;
        let stream = open.previews.of(self.selection.owner()?)?;
        self.viewport.is_showing(stream).then_some(stream)
    }

    /// The stream playing the selected Take of the selected Shot or Cue, if playback is
    /// running.
    pub fn playback_stream(&self) -> Option<FrameStreamId> {
        self.open.as_ref()?.playback.stream()
    }

    /// How many textures the viewport has registered with egui, ever: three
    /// for each stream it showed, however many Frames each held.
    pub fn texture_registrations(&self) -> usize {
        self.viewport.registrations()
    }

    /// What is selected, across every panel.
    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// The revision of the open project this window shows.
    pub fn revision(&self) -> Option<Revision> {
        self.open
            .as_ref()
            .and_then(|open| open.projection.revision())
    }

    /// Whether the workspace is waiting on nothing: no request is out, and
    /// what it shows is as new as what it knows.
    pub fn is_settled(&self) -> bool {
        !self.client.is_busy()
            && self
                .open
                .as_ref()
                .is_none_or(|open| open.projection.is_current() && !open.runs.is_starting())
    }

    /// Closes the open project through the API and returns once the engine
    /// has applied everything sent. A Script still being typed is saved
    /// first, and a project whose opening is still under way is closed as
    /// soon as it opens. A Provider Key being saved or cleared is waited for
    /// too, but a check of one is not.
    pub fn shutdown(&mut self) {
        let draft = self.open.as_mut().and_then(|open| {
            let typed = open.storyboard.take_script_draft()?;
            let saved = open.projection.project().map(|project| &project.script);
            (saved != Some(&typed)).then_some(typed)
        });
        if let Some(script) = draft {
            self.edit(|project| Edit::SetScript(script).command(project));
        }
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        loop {
            self.close_project();
            for incoming in self.client.poll() {
                match incoming {
                    Incoming::Replied(answer) => self.replied(answer.request, answer.result),
                    Incoming::Aside { ticket, result } => self.answered_aside(ticket, *result),
                    Incoming::Event(_) | Incoming::Engine(_) => {}
                }
            }
            let done =
                !self.client.is_busy() && self.open.is_none() && !self.settings.is_changing();
            if done || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.client.finish();
    }

    // ---- what comes back from the engine ----

    fn pump(&mut self) {
        for incoming in self.client.poll() {
            match incoming {
                Incoming::Replied(answer) => self.replied(answer.request, answer.result),
                Incoming::Aside { ticket, result } => self.answered_aside(ticket, *result),
                Incoming::Event(event) => self.event(&event),
                Incoming::Engine(event) => {
                    self.settings.event(&event);
                    self.engine_event(&event);
                }
            }
        }
        if let Some(open) = &mut self.open
            && open.projection.should_fetch()
        {
            self.client.send(Request::new(Command::Snapshot {
                project: open.projection.project_id(),
            }));
        }
        self.compile_selected();
        self.ask_choices();
        self.sync_playback();
        let showing: Vec<_> = self
            .open
            .iter()
            .flat_map(|open| {
                (open.previews.streams())
                    .chain(open.playback.stream())
                    .chain(open.playback.ended_stream())
                    .chain(open.characters.picture.held())
                    .chain(open.inspector.passes.held())
            })
            .collect();
        self.viewport.keep_only(showing.into_iter());
    }

    /// Starts, replaces or stops the Preview Viewport's playback so that it
    /// plays the Timeline when a Clip is selected or the Timeline has focus
    /// and has Clips, otherwise the selected Take of the selected Shot or Cue,
    /// or nothing.
    fn sync_playback(&mut self) {
        let selection = self.selection;
        let timeline_focused = self.timeline_focused;
        let commands = match &mut self.open {
            Some(open) => {
                let Open {
                    projection,
                    timeline,
                    playback,
                    ..
                } = open;
                playback.sync(
                    projection
                        .project()
                        .map(|project| (projection.project_id(), project)),
                    selection,
                    timeline_focused,
                    timeline.playhead(),
                )
            }
            None => Vec::new(),
        };
        for command in commands {
            self.client.send(Request::new(command));
        }
    }

    /// Asks what compile makes of the selected graph, once for each
    /// state the graph is in, so that what is drawn on it is never older
    /// than the project the window shows. It waits for the answer before it
    /// asks again.
    fn compile_selected(&mut self) {
        let Some(open) = &mut self.open else { return };
        let (Some(project), Some(revision), Some(owner)) = (
            open.projection.project(),
            open.projection.revision(),
            self.selection.owner(),
        ) else {
            return;
        };
        let asked = Some((owner, revision));
        if open.compiling
            || !open.projection.is_current()
            || project.owned(owner).is_err()
            || open.compile_asked == asked
        {
            return;
        }
        open.compile_asked = asked;
        open.compiling = true;
        self.client.send(Request::new(Command::Compile {
            project: open.projection.project_id(),
            owner,
        }));
    }

    /// Asks what the selected Node may be pinned to, once after each compile
    /// of its graph. A Node that asks for no Capability is not asked about.
    fn ask_choices(&mut self) {
        let Some(open) = &mut self.open else { return };
        let (Some(project), Some(owner), Some(node)) = (
            open.projection.project(),
            self.selection.owner(),
            self.selection.node(),
        ) else {
            return;
        };
        let compiled = open.compiled.as_ref().and_then(|c| c.of(owner));
        let asked = Some((owner, node, open.compiles));
        if open.compiling || compiled.is_none() || open.choices_asked == asked {
            return;
        }
        let graph = project.owned(owner).ok().map(|owned| owned.graph);
        let routed = graph
            .and_then(|graph| graph.node(node))
            .and_then(|node| self.node_types.iter().find(|t| t.id == node.node_type))
            .is_some_and(|node_type| node_type.capability.is_some());
        if !routed {
            return;
        }
        open.choices_asked = asked;
        self.client.send(Request::new(Command::ListNodeEndpoints {
            project: open.projection.project_id(),
            owner,
            node,
        }));
    }

    /// Takes in what the engine says of itself, where that changes how a
    /// graph is routed although no project changed.
    fn engine_event(&mut self, event: &EngineEvent) {
        let changed = match event {
            EngineEvent::ProviderUpdated { .. } => true,
            EngineEvent::ModelUpdated { status } => {
                let now = matches!(status.state, ModelState::Downloaded);
                let endpoint = status.manifest.endpoint.clone();
                self.downloaded.insert(endpoint, now) != Some(now)
            }
        };
        if changed && let Some(open) = &mut self.open {
            open.compile_asked = None;
            open.characters.at_providers().engine_event(event);
            if let EngineEvent::ModelUpdated { .. } = event {
                open.characters.suggestions.models_changed();
                open.scores.models_changed();
            }
        }
    }

    fn event(&mut self, event: &Event) {
        let Some(open) = &mut self.open else { return };
        if event.project() != open.projection.project_id() {
            return;
        }
        if let Some(revision) = event.revision() {
            open.projection.changed(revision);
        }
        open.export.event(event);
        open.previews.event(event);
        open.runs.apply(event);
        // What is cached, and where a Node last ran, changed with no new
        // revision. The Jobs of a Run that goes on are heard of as its Nodes
        // finish.
        let news = match event {
            Event::RunStarted { .. } | Event::NodeFinished { .. } | Event::RunFinished { .. } => {
                true
            }
            Event::JobUpdated { job, .. } => !job.state.is_going() && open.runs.active().is_none(),
            _ => false,
        };
        if news {
            open.compile_asked = None;
        }
        open.jobs.event(event);
        open.errands.event(event);
        open.characters.suggestions.event(event);
        open.characters.at_providers().event(event);
        open.scores.event(event);
        open.timeline
            .meter
            .event(event, open.playback.timeline_stream());
        open.playback.event(event);
        open.waveform.event(event);
        open.timeline.waveforms.event(event);
        if let Some(pts) = open.playback.timeline_position() {
            open.timeline.set_playhead(pts);
        }
    }

    /// Takes in the answer to a request sent aside: about the Characters, or
    /// else one of the user's settings.
    fn answered_aside(&mut self, ticket: Ticket, result: Result<Reply, Error>) {
        let errand = (self.open.as_mut()).and_then(|open| open.errands.answered(ticket, &result));
        if let Some(answered) = errand {
            return self.errand_answered(answered);
        }
        let is_theirs = self.open.as_mut().is_some_and(|open| {
            if open.characters.at_providers().answered(ticket, &result) {
                return true;
            }
            let CharactersPanel {
                picture,
                suggestions,
                ..
            } = &mut open.characters;
            open.waveform.answered(ticket, &result)
                || open.timeline.waveforms.answered(ticket, &result)
                || picture.answered(ticket, &result)
                || suggestions.answered(ticket, &result)
                || open.scores.answered(ticket, &result)
                || open.set_viewport.files.answered(ticket, &result)
                || open.inspector.passes.answered(ticket, &result)
        });
        if !is_theirs {
            self.settings.answered(ticket, result);
        }
    }

    /// Asks for the waveforms that the Preview Viewport and the Timeline show.
    fn sync_waveforms(&mut self) {
        let Some(open) = &mut self.open else { return };
        let (client, project) = (&self.client, open.projection.project_id());
        let ask = &mut |command| client.send_aside(Request::new(command));
        open.waveform.sync(project, ask);
        open.timeline.waveforms.sync(project, ask);
    }

    /// Asks where the Assets are that the Set Viewport shows, and goes on with what
    /// is being placed there.
    fn sync_set_viewport(&mut self) {
        let Some(open) = &mut self.open else { return };
        let (client, id) = (&self.client, open.projection.project_id());
        let ask = &mut |command| client.send_aside(Request::new(command));
        open.set_viewport.files.sync(id, ask);
        let shown = open.projection.project().zip(open.projection.revision());
        let Some((project, at)) = shown else { return };
        open.set_viewport.went_to(project, self.selection.shot());
        if let Some(next) = open.set_viewport.next(project, at, self.selection) {
            self.selection = next;
        }
    }

    /// Plays the picture that the Characters panel shows, and no other, and
    /// asks about images that were added and Takes that were made.
    fn sync_characters(&mut self) {
        let Some(open) = &mut self.open else { return };
        let (client, viewport) = (&self.client, &self.viewport);
        (open.characters.picture).sync(
            open.projection.project_id(),
            |stream| viewport.is_showing(stream),
            &mut |command| client.send_aside(Request::new(command)),
        );
        (open.inspector.passes).sync(
            open.projection.project_id(),
            |stream| viewport.is_showing(stream),
            &mut |command| client.send_aside(Request::new(command)),
        );
        if let Some(project) = open.projection.project() {
            (open.characters.suggestions).sync(
                open.projection.project_id(),
                &project.characters,
                &mut |command| client.send_aside(Request::new(command)),
            );
            open.characters.at_providers().sync(
                open.projection.project_id(),
                project,
                &mut |command| client.send_aside(Request::new(command)),
            );
            (open.scores).sync(open.projection.project_id(), project, &mut |command| {
                client.send_aside(Request::new(command))
            });
        }
    }

    fn replied(&mut self, request: Request, result: Result<Reply, Error>) {
        if let Command::Export { project, .. } = &request.command {
            let Some(open) = self
                .open
                .as_mut()
                .filter(|open| open.projection.project_id() == *project)
            else {
                return;
            };
            match result {
                Ok(Reply::ExportStarted { export }) => open.export.started(export),
                Ok(_) => {}
                Err(error) => open.export.start_refused(&error),
            }
            return;
        }
        if let Command::CancelExport { project, export } = &request.command {
            let Some(open) = self
                .open
                .as_mut()
                .filter(|open| open.projection.project_id() == *project)
            else {
                return;
            };
            match result {
                Ok(Reply::ExportCancelRequested { export }) => open.export.cancel_requested(export),
                Ok(_) => {}
                Err(error) => open.export.cancel_refused(*export, &error),
            }
            return;
        }
        if let Some(open) = &mut self.open {
            open.answered(&request, &result);
            if open.set_viewport.answered(&result) {
                return;
            }
        }
        if let Command::ListJobs { project } = request.command
            && let Some(open) = open_as(&mut self.open, project)
            && let Some(confirmation) = &mut open.confirmation
        {
            confirmation.told_spend(&result);
            // The dialog says that it couldn't be looked up. The Jobs panel
            // has its list, which the engine's events keep right.
            if result.is_err() && open.jobs.spend().is_some() {
                return;
            }
        }
        if playback_of(&request.command).is_some() {
            match &result {
                Ok(reply) => self.playback_replied(&request, reply),
                Err(error) => self.refused(&request, error),
            }
            return;
        }
        if let Some((project, ask)) = jobs::Ask::of(&request.command)
            && let Some(open) = open_as(&mut self.open, project)
        {
            open.jobs.answered(ask);
        }
        match result {
            Ok(Reply::Opened {
                project,
                bundle,
                revision,
            }) => {
                // Only one project is open: a second open that was already
                // under way replaces the first, which is closed.
                self.close_project();
                self.recent.opened(&bundle);
                self.selection = Selection::Nothing;
                self.timeline_focused = false;
                self.open = Some(Open {
                    projection: Projection::opened(project, revision),
                    storyboard: StoryboardPanel::default(),
                    cues: CuesPanel::default(),
                    node_graph: NodeGraphPanel::default(),
                    inspector: InspectorPanel::default(),
                    characters: CharactersPanel::default(),
                    timeline: TimelinePanel::default(),
                    compiled: None,
                    compile_asked: None,
                    compiling: false,
                    compiles: 0,
                    choices: None,
                    choices_asked: None,
                    previews: Previews::default(),
                    runs: Runs::default(),
                    errands: Errands::default(),
                    confirmation: None,
                    asked_from: None,
                    set_viewport: SetViewport::default(),
                    jobs: JobsPanel::default(),
                    playback: PlaybackUi::new(),
                    waveform: WaveformView::default(),
                    export: crate::export::ExportDialog::new(),
                    settings: ProjectSettings::new(),
                    scores: Scores::default(),
                });
                // Once: from here on the engine's events say what changes.
                self.client
                    .send(Request::new(Command::ListJobs { project }));
            }
            Ok(Reply::Jobs { jobs, .. }) => {
                if let Command::ListJobs { project } = request.command
                    && let Some(open) = open_as(&mut self.open, project)
                {
                    open.jobs.listed(jobs);
                }
            }
            Ok(Reply::Snapshot { snapshot }) => {
                if let Some(open) = &mut self.open
                    && snapshot_is_of(&request, open.projection.project_id())
                {
                    open.projection.fetched(snapshot);
                    if let Some(project) = open.projection.project() {
                        self.selection = self.selection.within(project);
                    }
                }
            }
            Ok(Reply::NodeTypes { node_types }) => {
                let mut capabilities: BTreeSet<Capability> =
                    node_types.iter().filter_map(|t| t.capability).collect();
                // No Node asks for it, but the Characters panel does.
                capabilities.insert(Capability::VoiceClone);
                for capability in capabilities {
                    self.client.send(Request::new(Command::ListEndpoints {
                        capability,
                        project: None,
                    }));
                }
                self.node_types = node_types;
            }
            Ok(Reply::Endpoints { endpoints, .. }) => {
                if let Command::ListEndpoints { capability, .. } = request.command {
                    self.endpoints.insert(capability, endpoints);
                }
            }
            Ok(Reply::TimelineSeeded {
                placed,
                unmeasured,
                skipped,
                audio_only,
                cues,
                unplaced_cues,
                ..
            }) => {
                if let Some(open) = &self.open
                    && let Command::SeedTimeline { project, .. } = request.command
                    && project == open.projection.project_id()
                {
                    let seeded = Seeded {
                        shot_clips: &placed,
                        cue_clips: &cues,
                        unmeasured: &unmeasured,
                        skipped: &skipped,
                        audio_only: &audio_only,
                        unplaced_cues: &unplaced_cues,
                    };
                    self.notice = seeded.notice(open.projection.project());
                }
            }
            Ok(Reply::ClipPlaced {
                clip,
                unmeasured: true,
                ..
            }) => {
                if let Command::PlaceClip { project, .. } = request.command
                    && open_as(&mut self.open, project).is_some()
                {
                    self.notice = Some(format!(
                        "Placed Clip {clip} without sound, as it isn't known yet whether there \
                         is any. “Add its sound”, in its menu, can place it in a moment."
                    ));
                }
            }
            Ok(Reply::AssetKept {
                asset,
                already: true,
                ..
            }) => {
                if let Command::KeepAsAsset { project, .. }
                | Command::AddSimpleShape { project, .. } = request.command
                    && let Some(open) = open_as(&mut self.open, project)
                    && let Some(known) = open.projection.project()
                    && let Ok(known) = known.asset(asset)
                {
                    self.notice = Some(format!("It is an Asset already: “{}”.", known.name));
                }
            }
            Ok(Reply::Compiled { dag, reuse }) => {
                if let Some(open) = open_for(&mut self.open, &request) {
                    open.compiled = Some(Compiled::routed(dag, reuse));
                }
            }
            Ok(Reply::RunStarted { .. }) => {
                if let Command::Run {
                    project,
                    owner,
                    targets,
                    ..
                } = request.command
                    && let Some(open) = open_as(&mut self.open, project)
                {
                    let run = Waiting::Run { owner, targets };
                    (open.confirmation).take_if(|asked| asked.waiting == run);
                    if open.confirmation.is_none() {
                        open.asked_from = None;
                    }
                }
            }
            Ok(_) => {}
            // A graph that doesn't compile is an answer, not a failure: the
            // panel shows every reason on the Node it is about.
            Err(Error::GraphInvalid { owner, errors })
                if matches!(request.command, Command::Compile { .. }) =>
            {
                if let Some(open) = open_for(&mut self.open, &request) {
                    open.compiled = Some(Compiled::invalid(owner, errors));
                }
            }
            Err(error) => self.refused(&request, &error),
        }
    }

    /// Takes in a reply to a playback command, sending any follow-up command
    /// it calls for, such as the seek a frame step paused for.
    fn playback_replied(&mut self, request: &Request, reply: &Reply) {
        let commands = {
            let Some(open) = &mut self.open else { return };
            let of = playback_of(&request.command).map(|(project, _)| project);
            if of != Some(open.projection.project_id()) {
                return;
            }
            let Open {
                projection,
                timeline,
                playback,
                ..
            } = open;
            let Some(project) = projection.project() else {
                return;
            };
            let commands = playback.replied(reply, project);
            if let Some(pts) = playback.timeline_position() {
                timeline.set_playhead(pts);
            }
            commands
        };
        for command in commands {
            self.client.send(Request::new(command));
        }
    }

    /// A request failed: say why, and catch up if the cause was being behind.
    fn refused(&mut self, request: &Request, error: &Error) {
        if let Command::Snapshot { .. } = request.command {
            if let Some(open) = &mut self.open {
                open.projection.fetch_failed();
            }
        } else if let Command::Run {
            project,
            owner,
            targets,
            ..
        } = &request.command
        {
            if let Some(open) = &mut self.open
                && open.projection.project_id() == *project
            {
                open.runs.start_refused();
                let run = Waiting::Run {
                    owner: *owner,
                    targets: targets.clone(),
                };
                if self.asks_for_acceptance(run, error) {
                    return;
                }
            }
        } else if let Command::CancelRun { .. } = request.command {
            if let Some(open) = &mut self.open {
                open.runs.cancel_refused();
            }
            // A Run that ended before the cancel arrived needs no telling.
            if matches!(error, Error::RunNotRunning { .. }) {
                return;
            }
        } else if let Command::ListNodeEndpoints { .. } = request.command
            && matches!(
                error,
                Error::ShotNotFound { .. } | Error::CueNotFound { .. } | Error::NodeNotFound { .. }
            )
        {
            // The Node was deleted before the question arrived, which the
            // user never asked and needs no telling of.
            return;
        } else if let Command::ListJobs { project } = request.command {
            // An answer about a project that was closed meanwhile is about
            // nothing the window shows.
            let Some(open) = open_as(&mut self.open, project) else {
                return;
            };
            open.jobs.list_refused();
        } else if let Command::CancelJob { .. } = request.command {
            // Nor does a Job that ended before the cancel arrived: its row
            // says how.
            if matches!(error, Error::JobIsOver { .. }) {
                return;
            }
        } else if let Command::CancelAnalysis { .. } = request.command {
            // The same goes for an analysis.
            if matches!(error, Error::AnalysisNotRunning { .. }) {
                return;
            }
        } else if let Command::CancelCloning { .. } = request.command {
            // And for a cloning.
            if matches!(error, Error::CloningNotRunning { .. }) {
                return;
            }
        } else if let Command::StartPlayback {
            project, source, ..
        } = &request.command
        {
            if let Some(open) = &mut self.open
                && open.projection.project_id() == *project
            {
                open.playback.start_refused(*project, source.clone());
            }
        } else if let Some((project, Some(stream))) = playback_of(&request.command) {
            // A playback that ended before the command arrived needs no telling.
            if matches!(error, Error::PlaybackNotRunning { .. }) {
                if let Some(open) = &mut self.open
                    && open.projection.project_id() == project
                {
                    open.playback.not_running(stream);
                }
                return;
            }
        } else if let Command::OpenProject { path } = &request.command
            && matches!(error, Error::NotAProject { .. })
        {
            self.recent.forget(path);
        }
        if let Error::StaleRevision { current, .. } = error
            && let Some(open) = &mut self.open
        {
            open.projection.stale(*current);
        }
        self.notice = Some(self.describe(&request.command, error));
    }

    /// Asks the user for what `waiting` needs, if `error` is that it was
    /// refused for that. Otherwise it waits no longer.
    fn asks_for_acceptance(&mut self, waiting: Waiting, error: &Error) -> bool {
        let Some(open) = &mut self.open else {
            return false;
        };
        let refusal = (open.errands).refused(&mut open.confirmation, waiting, error);
        if refusal == Refusal::Asked {
            self.look_up_spend();
        }
        refusal != Refusal::Final
    }

    /// The engine has answered one of the [`Errands`].
    fn errand_answered(&mut self, answered: Answered) {
        match answered {
            Answered::Done(errand) => {
                let waiting = Waiting::Errand(errand);
                if let Some(open) = &mut self.open {
                    open.confirmation.take_if(|asked| asked.waiting == waiting);
                }
            }
            Answered::Refused(errand, why) => {
                let of = self.open.as_ref().map(|open| open.projection.project_id());
                let command = of.map(|project| errand.command(project, None));
                if !self.asks_for_acceptance(Waiting::Errand(errand), &why) {
                    self.notice = command.map(|command| self.describe(&command, &why));
                }
            }
        }
    }

    /// What went wrong, in words that name the cause.
    fn describe(&self, command: &Command, error: &Error) -> String {
        let what = action_name(command);
        match error {
            Error::StaleRevision { .. } => format!(
                "{what} was not made: the project changed since this window last showed it. \
                 It has been reloaded; try again."
            ),
            Error::ShotInUse { shot, clip } => self.in_use(what, (*shot).into(), *clip),
            Error::CueInUse { cue, clip } => self.in_use(what, (*cue).into(), *clip),
            Error::ClipOverlap { clip } => {
                let project = self
                    .open
                    .as_ref()
                    .and_then(|open| open.projection.project());
                let overlap =
                    project.and_then(|project| timeline::overlap(project, command, *clip));
                format!(
                    "{what} failed: {}.",
                    overlap.unwrap_or_else(|| error.to_string())
                )
            }
            Error::AssetIsAudio { .. } | Error::TakeIsAudioOnly { .. }
                if matches!(command, Command::PlaceClip { .. }) =>
            {
                format!("{what} failed: {error}. Its sound goes on an audio Track.")
            }
            // Nothing to agree to: only the budget itself allows it.
            Error::OverBudget { .. } => format!(
                "{what} was not started and nothing was spent: {error}. \
                 Only a higher budget allows it: set it in File > Project Settings…"
            ),
            Error::JobInUse { .. } => {
                format!("{what} was refused: a Run in progress needs it. Cancel that Run instead.")
            }
            error => format!("{what} failed: {error}."),
        }
    }

    /// Why `what` can't be done to `owner`, which `clip` places.
    fn in_use(&self, what: &str, owner: Owner, clip: ClipId) -> String {
        let open = self.open.as_ref();
        let project = open.and_then(|open| open.projection.project());
        let name = project.and_then(|project| full_name(project, owner));
        let name = name.unwrap_or_else(|| owner.to_string());
        format!("{what} was refused: Clip {clip} on the Timeline uses {name}.")
    }

    // ---- what the user asks for ----

    fn apply(&mut self, ctx: &egui::Context, intent: Intent) {
        match intent {
            Intent::NewProject => {
                let folder = self
                    .recent
                    .iter()
                    .next()
                    .and_then(Path::parent)
                    .map(Path::to_owned);
                self.new_project = Some(NewProject::new(folder));
            }
            Intent::OpenProject => {
                let start = self.recent.last_folder();
                if let Some(path) = self.dialogs.pick_folder("Open a .studio project", start) {
                    self.open_bundle(path);
                }
            }
            Intent::OpenRecent(path) => self.open_bundle(path),
            Intent::CloseProject => self.close_project(),
            Intent::OpenProjectSettings => {
                if let Some(open) = &mut self.open {
                    open.settings.summon();
                }
            }
            Intent::OpenModels => (self.settings)
                .summon_models(&mut |command| self.client.send_aside(Request::new(command))),
            Intent::OpenSettings => {
                (self.settings).summon(&mut |command| self.client.send_aside(Request::new(command)))
            }
            Intent::Undo => self.edit(|project| Command::Undo { project }),
            Intent::Redo => self.edit(|project| Command::Redo { project }),
            Intent::ImportFromDialog => {
                let start = self.recent.last_folder();
                let files = self.dialogs.pick_files("Import media", start);
                self.import(files);
            }
            Intent::Import(files) => self.import(files),
            Intent::AddShape(shape) => {
                self.edit(|project| Command::AddSimpleShape { project, shape });
            }
            Intent::Edit(edit) => self.edit(|project| edit.command(project)),
            Intent::Cues(edit) => self.edit(|project| edit.command(project)),
            Intent::Characters(edits) => {
                let commands = edits.into_iter();
                self.edits(commands.map(|edit| move |project| edit.command(project)));
            }
            Intent::Errand(errand) => self.errand(ctx, errand),
            Intent::Camera(shot, edit) => self.edit(|project| edit.command(project, shot)),
            Intent::Arrange(command) => self.edit(|_| command),
            Intent::Graph(owner, edits) => self.edits(
                edits
                    .into_iter()
                    .map(|edit| move |project| edit.command(project, owner)),
            ),
            Intent::Inspect(owner, edits) => self.edits(
                edits
                    .into_iter()
                    .map(|edit| move |project| edit.command(project, owner)),
            ),
            Intent::RoutingPolicy(policies) => self.edits(
                policies
                    .into_iter()
                    .map(|policy| move |project| Command::SetRoutingPolicy { project, policy }),
            ),
            Intent::Run(owner, action) => self.run(ctx, owner, action),
            Intent::Job(ask) => self.job(ask),
            Intent::ListJobs => {
                if let Some(open) = &mut self.open {
                    open.jobs.listing();
                    let project = open.projection.project_id();
                    self.client
                        .send(Request::new(Command::ListJobs { project }));
                }
            }
            Intent::Timeline(edits) => self.edits(
                edits
                    .into_iter()
                    .map(|edit| move |project| edit.command(project)),
            ),
            Intent::Scrub(time) => {
                self.focus_timeline();
                self.ask_playback(|playback, _, project| playback.scrub_timeline(project, time));
            }
            Intent::TimelineFocus => {
                self.focus_timeline();
                self.restart_timeline();
            }
            Intent::Playback(key) => self.playback_key(key),
            Intent::Viewport(ask) => self.viewport_asked(ask),
            Intent::Play(source) => {
                self.layout.show(Panel::PreviewViewport);
                self.ask_playback(|playback, id, project| playback.play(id, project, source));
            }
            Intent::Select(selection) => {
                if !selection.is_on_timeline() {
                    self.timeline_focused = false;
                }
                self.selection = selection;
                if let Some(open) = &mut self.open {
                    open.playback.end_visit();
                }
            }
            Intent::Look(source, time) => self.look(source, time),
            Intent::ShowPanel(panel) => self.layout.show(panel),
            Intent::Refused(reason) => self.notice = Some(reason),
        }
        ctx.request_repaint();
    }

    /// Starts a Run of `owner`, or asks for the one under way to be cancelled.
    /// Neither changes the project, so neither expects a revision. Every Run
    /// starts here, so that every one is asked about that needs it.
    fn run(&mut self, ctx: &egui::Context, owner: Owner, action: RunAction) {
        let Some(open) = &mut self.open else { return };
        let project = open.projection.project_id();
        let targets = match action {
            RunAction::Whole => None,
            RunAction::Targets(nodes) => Some(nodes),
            RunAction::Cancel => {
                let Some(run) = open.runs.active() else {
                    return;
                };
                self.notice = None;
                open.runs.cancelling();
                self.client
                    .send(Request::new(Command::CancelRun { project, run }));
                return;
            }
        };
        // One Run is asked about at a time.
        if open.confirmation.is_some() {
            return;
        }
        self.notice = None;
        open.asked_from = ctx.memory(|memory| memory.focused());
        match open.stand_ins(owner, targets.as_deref()) {
            Some(stand_ins) => {
                open.confirmation = Some(Confirmation::for_stand_ins(owner, targets, stand_ins));
                self.look_up_spend();
            }
            None => self.start(owner, targets, None),
        }
    }

    /// Sends a Run of `owner` with what the user agreed to.
    fn start(
        &mut self,
        owner: Owner,
        targets: Option<Vec<NodeId>>,
        acceptance: Option<RunAcceptance>,
    ) {
        let Some(open) = &mut self.open else { return };
        open.runs.starting();
        self.client.send(Request::new(Command::Run {
            project: open.projection.project_id(),
            owner,
            targets,
            acceptance,
        }));
    }

    /// Has a Provider do what the Characters panel asks for.
    fn errand(&mut self, ctx: &egui::Context, errand: Errand) {
        let Some(open) = &mut self.open else { return };
        // One thing is asked about at a time.
        if open.confirmation.is_some() {
            return;
        }
        if let Errand::Clone { voice, .. } = errand {
            open.characters.at_providers().cloning(voice);
        }
        self.notice = None;
        open.asked_from = ctx.memory(|memory| memory.focused());
        open.errands.add(errand, None);
    }

    /// Sends what Providers are to do, once the engine has every edit that was
    /// made before.
    fn sync_errands(&mut self) {
        if !self.is_settled() {
            return;
        }
        let Some(open) = &mut self.open else { return };
        let (client, is_asked) = (&self.client, open.confirmation.is_some());
        (open.errands).sync(open.projection.project_id(), is_asked, &mut |command| {
            client.send_aside(Request::new(command))
        });
    }

    /// Looks up what the project has left to spend, if what the user is asked
    /// about may cost anything.
    fn look_up_spend(&mut self) {
        let Some(open) = &self.open else { return };
        if !(open.confirmation.as_ref()).is_some_and(Confirmation::may_cost) {
            return;
        }
        self.client.send(Request::new(Command::ListJobs {
            project: open.projection.project_id(),
        }));
    }

    /// Draws what the user is asked about, if anything, and does as they say.
    fn confirmation(&mut self, ctx: &egui::Context, escaped: bool) {
        let Some(open) = &mut self.open else { return };
        let Some(confirmation) = &mut open.confirmation else {
            // Not while the engine has yet to say what that needs.
            if open.runs.is_idle() && open.errands.is_empty() {
                confirmation::give_back(ctx, &mut open.asked_from);
            }
            return;
        };
        let Some(project) = open.projection.project() else {
            return;
        };
        let Some(answer) = confirmation.show(ctx, project, &self.endpoints, escaped) else {
            return;
        };
        let waiting = confirmation.waiting.clone();
        let acceptance = match answer {
            Answer::Decline => {
                open.confirmation = None;
                ctx.request_repaint();
                return;
            }
            // It stays until the engine says that it is done, or under way.
            Answer::Accept(acceptance) => Some(acceptance),
            Answer::WithoutStandIns => {
                open.confirmation = None;
                None
            }
        };
        match waiting {
            Waiting::Run { owner, targets } => self.start(owner, targets, acceptance),
            Waiting::Errand(errand) => open.errands.add(errand, acceptance),
        }
        ctx.request_repaint();
    }

    /// Asks for what the Jobs panel wants done with a Job. It changes nothing
    /// of the project, so it expects no revision.
    fn job(&mut self, ask: jobs::Ask) {
        let Some(open) = &mut self.open else { return };
        if open.jobs.asking(ask) {
            self.notice = None;
            let command = ask.command(open.projection.project_id());
            self.client.send(Request::new(command));
        }
    }

    /// The Timeline is what the user works on now, and plays instead of what
    /// they went to look at.
    fn focus_timeline(&mut self) {
        self.timeline_focused = true;
        if let Some(open) = &mut self.open {
            open.playback.back_to_timeline();
        }
    }

    /// Shows `source` at `time` in the Preview Viewport.
    fn look(&mut self, source: DriftSource, time: Rational) {
        self.layout.show(Panel::PreviewViewport);
        self.ask_playback(|playback, id, project| playback.look(id, project, source.into(), time));
    }

    /// Restarts the Timeline playing from its playhead when the user focuses
    /// it and its playback had stopped.
    fn restart_timeline(&mut self) {
        let Some(open) = &self.open else { return };
        let playhead = open.timeline.playhead();
        self.ask_playback(|playback, _, project| playback.restart_timeline(project, playhead));
    }

    fn playback_key(&mut self, key: PlaybackKey) {
        self.ask_playback(|playback, _, project| playback.key(project, key));
    }

    /// Does what the user asked for in the Preview Viewport.
    fn viewport_asked(&mut self, ask: preview_panel::Ask) {
        use preview_panel::Ask;
        match ask {
            Ask::Transport(transport::Ask::Toggle) => self.playback_key(PlaybackKey::Toggle),
            Ask::Transport(transport::Ask::Loop(looping)) => {
                self.ask_playback(|playback, _, _| Vec::from_iter(playback.set_looping(looping)))
            }
            Ask::Seek(time) => {
                self.ask_playback(|playback, _, project| playback.seek(project, time));
            }
            Ask::Scrub(time) => {
                self.ask_playback(|playback, _, project| playback.scrub(project, time));
            }
            Ask::Transport(transport::Ask::Listen(listening)) => {
                self.listening = listening;
                let volume = listening.heard_at();
                (self.client).send(Request::new(Command::SetListeningVolume { volume }));
            }
        }
    }

    /// Sends what `asks` wants of the playback in the Preview Viewport. It
    /// changes nothing of the project, so it expects no revision.
    fn ask_playback(
        &mut self,
        asks: impl FnOnce(&mut PlaybackUi, ProjectId, &Project) -> Vec<Command>,
    ) {
        let Some(open) = &mut self.open else { return };
        let Some(project) = open.projection.project() else {
            return;
        };
        let commands = asks(&mut open.playback, open.projection.project_id(), project);
        if let Some(pts) = open.playback.timeline_position() {
            open.timeline.set_playhead(pts);
        }
        for command in commands {
            self.client.send(Request::new(command));
        }
    }

    /// Imports each file as an Asset, one request each so that a file that
    /// can't be imported leaves the others alone.
    fn import(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        if self.open.is_none() {
            self.notice = Some("Open a project to import media into.".to_owned());
            return;
        }
        if self.revision().is_none() {
            // Nothing has been shown yet, so `edits` would drop them unsaid.
            self.notice = Some("The project is still loading; import the media again.".to_owned());
            return;
        }
        self.edits(
            files
                .into_iter()
                .map(|path| move |project| Command::ImportMedia { project, path }),
        );
    }

    fn open_bundle(&mut self, path: PathBuf) {
        self.close_project();
        self.notice = None;
        self.client
            .send(Request::new(Command::OpenProject { path }));
    }

    fn close_project(&mut self) {
        if let Some(mut open) = self.open.take() {
            if let Some(command) = open.playback.stop() {
                self.client.send(Request::new(command));
            }
            self.client.send(Request::new(Command::CloseProject {
                project: open.projection.project_id(),
            }));
        }
        self.selection = Selection::Nothing;
        self.timeline_focused = false;
    }

    /// Sends a mutation of the open project, expecting the revision this
    /// window is showing.
    fn edit(&mut self, command: impl FnOnce(ProjectId) -> Command) {
        self.edits([command]);
    }

    /// Sends the mutations of one gesture, in order. The first expects the
    /// revision this window is showing; each of the rest follows the one
    /// before it, so it can't expect a revision this window has yet to see.
    fn edits<C: FnOnce(ProjectId) -> Command>(&mut self, commands: impl IntoIterator<Item = C>) {
        let Some(open) = &self.open else { return };
        let (project, Some(revision)) = (open.projection.project_id(), open.projection.revision())
        else {
            // Nothing has been shown yet, so there is nothing to edit.
            return;
        };
        self.notice = None;
        for (n, command) in commands.into_iter().enumerate() {
            let request = Request::new(command(project));
            self.client.send(if n == 0 {
                request.expecting(revision)
            } else {
                request
            });
        }
    }

    // ---- drawing ----

    /// The title, the menus and the preset buttons.
    fn bar(&mut self, ui: &mut egui::Ui, intents: &mut Vec<Intent>) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.label(RichText::new("Creative Studio").text_style(fonts::title()));
            ui.separator();
            let is_open = self.open.is_some();
            ui.menu_button("File", |ui| {
                if ui.button("New Project…").clicked() {
                    intents.push(Intent::NewProject);
                    ui.close();
                }
                if ui.button("Open Project…").clicked() {
                    intents.push(Intent::OpenProject);
                    ui.close();
                }
                ui.add_enabled_ui(!self.recent.is_empty(), |ui| {
                    ui.menu_button("Open Recent", |ui| {
                        for path in self.recent.iter() {
                            let name = path.file_name().unwrap_or(path.as_os_str());
                            if ui
                                .button(name.to_string_lossy())
                                .on_hover_text(path.display().to_string())
                                .clicked()
                            {
                                intents.push(Intent::OpenRecent(path.to_owned()));
                                ui.close();
                            }
                        }
                    });
                });
                ui.separator();
                if ui
                    .add_enabled(is_open, egui::Button::new("Project Settings…"))
                    .clicked()
                {
                    intents.push(Intent::OpenProjectSettings);
                    ui.close();
                }
                if ui
                    .add_enabled(is_open, egui::Button::new("Close Project"))
                    .clicked()
                {
                    intents.push(Intent::CloseProject);
                    ui.close();
                }
                ui.separator();
                let shortcut = ui.ctx().format_shortcut(&SETTINGS);
                let settings = ui
                    .add(egui::Button::new("Settings…").shortcut_text(shortcut))
                    // Named without its shortcut, as a screen reader should say it.
                    .accessible_name("Settings…");
                if settings.clicked() {
                    intents.push(Intent::OpenSettings);
                    ui.close();
                }
            });
            // Not "Edit", which is already a preset.
            ui.menu_button("History", |ui| {
                let ctx = ui.ctx().clone();
                let shortcut = |shortcut: &KeyboardShortcut| ctx.format_shortcut(shortcut);
                for (name, keys, intent) in
                    [("Undo", &UNDO, Intent::Undo), ("Redo", &REDO, Intent::Redo)]
                {
                    let item = egui::Button::new(name).shortcut_text(shortcut(keys));
                    let response = ui.add_enabled(is_open, item);
                    // Named without its shortcut, as a screen reader should say it.
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, is_open, name)
                    });
                    if response.clicked() {
                        intents.push(intent);
                        ui.close();
                    }
                }
            });
            ui.separator();
            for preset in Preset::ALL {
                let picked = self.layout.preset == preset;
                if ui.selectable_label(picked, preset.name()).clicked() {
                    self.layout = Layout::of(preset);
                }
            }
        });
    }

    /// The settings from the keyboard; undo and redo, unless a text box is
    /// taking keys; and delete and playback, unless any widget is.
    fn shortcuts(&self, ctx: &egui::Context, intents: &mut Vec<Intent>) {
        if ctx.input_mut(|input| input.consume_shortcut(&SETTINGS)) {
            intents.push(Intent::OpenSettings);
        }
        if ctx.text_edit_focused() {
            return;
        }
        let taken = ctx.egui_wants_keyboard_input();
        let playback = self
            .open
            .as_ref()
            .is_some_and(|open| open.playback.has_target());
        ctx.input_mut(|input| {
            if input.consume_shortcut(&REDO) || input.consume_shortcut(&REDO_ALSO) {
                intents.push(Intent::Redo);
            } else if input.consume_shortcut(&UNDO) {
                intents.push(Intent::Undo);
            }
            if taken {
                return;
            }
            // Deleting Nodes is the Node Graph's own, over its canvas.
            if let Selection::Clip(clip) = self.selection
                && (input.consume_key(Modifiers::NONE, Key::Delete)
                    || input.consume_key(Modifiers::NONE, Key::Backspace))
            {
                intents.push(Intent::Timeline(vec![timeline::Edit::Remove(clip)]));
            }
            if playback {
                if input.consume_key(Modifiers::NONE, Key::Space) {
                    intents.push(Intent::Playback(PlaybackKey::Toggle));
                }
                if input.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                    intents.push(Intent::Playback(PlaybackKey::Step(-1)));
                }
                if input.consume_key(Modifiers::NONE, Key::ArrowRight) {
                    intents.push(Intent::Playback(PlaybackKey::Step(1)));
                }
                if input.consume_key(Modifiers::NONE, Key::Home) {
                    intents.push(Intent::Playback(PlaybackKey::Home));
                }
                if input.consume_key(Modifiers::NONE, Key::End) {
                    intents.push(Intent::Playback(PlaybackKey::End));
                }
            }
        });
    }

    /// The last thing that went wrong, floating over the workspace so that
    /// it moves nothing.
    fn status(&mut self, ui: &mut egui::Ui) {
        let Some(notice) = self.notice.clone() else {
            return;
        };
        let id = ui.make_persistent_id("notice");
        egui::Area::new(id)
            .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(8.0, -8.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let text = RichText::new(notice).color(legible::warning(ui.visuals()));
                        // A long one takes several lines, and leaves Dismiss in the
                        // window.
                        let widest = ui.ctx().content_rect().width() - DISMISS_ROOM;
                        ui.scope(|ui| {
                            ui.set_max_width(widest);
                            ui.add(egui::Label::new(text).wrap());
                        });
                        if ui.button("Dismiss").clicked() {
                            self.notice = None;
                        }
                    });
                });
            });
    }
}

impl eframe::App for Workspace {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.pump();

        let asking = (self.open.as_ref()).is_some_and(|open| open.confirmation.is_some());
        let escaped = asking && confirmation::take_keys(&ctx);
        let mut intents = Vec::new();
        self.shortcuts(&ctx, &mut intents);
        egui::Panel::top("bar").show(ui, |ui| self.bar(ui, &mut intents));
        self.status(ui);
        // Files let go anywhere over the window are media to import.
        let dropped: Vec<PathBuf> = ctx.input(|input| {
            (input.raw.dropped_files.iter())
                .map(|file| file.path().to_owned())
                .collect()
        });
        if !dropped.is_empty() {
            intents.push(Intent::Import(dropped));
        }

        if let Some(form) = &mut self.new_project {
            match form.show(&ctx, &*self.dialogs) {
                Filled::Open => {}
                Filled::Cancelled => self.new_project = None,
                Filled::Create(command) => {
                    self.new_project = None;
                    self.close_project();
                    self.notice = None;
                    self.client.send(Request::new(command));
                }
            }
        }

        let settled = self.is_settled();
        egui::CentralPanel::default().show(ui, |ui| {
            let mut panels = Panels {
                open: self.open.as_mut(),
                selection: self.selection,
                recent: &self.recent,
                node_types: &self.node_types,
                endpoints: &self.endpoints,
                viewport: &mut self.viewport,
                listening: self.listening,
                screen: &mut self.screen,
                pictures: &mut self.pictures,
                settled,
                intents: &mut intents,
            };
            self.layout.tree.ui(&mut panels, ui);
        });

        let export_commands = {
            let dialogs = &*self.dialogs;
            match self.open.as_mut() {
                Some(Open {
                    projection, export, ..
                }) => match projection.project() {
                    Some(project) => export.show(&ctx, projection.project_id(), project, dialogs),
                    None => Vec::new(),
                },
                None => Vec::new(),
            }
        };
        for command in export_commands {
            self.client.send(Request::new(command));
        }

        if let Some(open) = &mut self.open
            && let Some(project) = open.projection.project()
        {
            let outcome = open
                .settings
                .show(&ctx, project, &self.endpoints, open.jobs.spend());
            if !outcome.policies.is_empty() {
                intents.push(Intent::RoutingPolicy(outcome.policies));
            }
            intents.extend(outcome.refused.map(Intent::Refused));
        }
        (self.settings).show(&ctx, &mut |command| {
            self.client.send_aside(Request::new(command))
        });
        self.confirmation(&ctx, escaped);

        // Whatever arrives from here on is taken, and drawn, by the next
        // frame: the client wakes the UI for it.
        for intent in intents {
            self.apply(&ctx, intent);
        }
        self.sync_playback();
        self.sync_characters();
        self.sync_errands();
        self.sync_waveforms();
        self.sync_set_viewport();
        self.screen.end_frame();
        self.pictures.end_frame(&self.screen);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, LAYOUT, &self.layout);
        eframe::set_value(storage, RECENT, &self.recent);
        eframe::set_value(storage, LISTENING, &self.listening);
    }

    fn on_exit(&mut self) {
        self.shutdown();
    }
}

/// The open project `request` was about, if it is still the one open: an
/// answer that arrives after another project was opened is about nothing the
/// window shows, and Shot ids repeat from one project to the next.
fn open_for<'a>(open: &'a mut Option<Open>, request: &Request) -> Option<&'a mut Open> {
    let Command::Compile { project, .. } = request.command else {
        return None;
    };
    open_as(open, project)
}

/// The open project, if it is still `project`.
fn open_as(open: &mut Option<Open>, project: ProjectId) -> Option<&mut Open> {
    open.as_mut()
        .filter(|open| open.projection.project_id() == project)
}

/// This machine's clock.
fn now() -> Timestamp {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    Timestamp(since.map_or(0, |since| since.as_millis() as u64))
}

/// Whether `request` was a snapshot of `project`.
fn snapshot_is_of(request: &Request, project: ProjectId) -> bool {
    matches!(&request.command, Command::Snapshot { project: of } if *of == project)
}

/// What a command does, for saying that it didn't.
fn action_name(command: &Command) -> &'static str {
    match command {
        Command::CreateProject { .. } => "Creating the project",
        Command::OpenProject { .. } => "Opening the project",
        Command::CloseProject { .. } => "Closing the project",
        Command::SetScript { .. } => "Saving the Script",
        Command::SetRoutingPolicy { .. } => "Setting the Routing Policy",
        Command::CreateScene { .. } => "Adding the Scene",
        Command::RenameScene { .. } => "Renaming the Scene",
        Command::ReorderScene { .. } => "Moving the Scene",
        Command::DeleteScene { .. } => "Deleting the Scene",
        Command::CreateShot { .. } => "Adding the Shot",
        Command::RenameShot { .. } => "Renaming the Shot",
        Command::MoveShot { .. } => "Moving the Shot",
        Command::DeleteShot { .. } => "Deleting the Shot",
        Command::CreateCue { .. } => "Adding the Cue",
        Command::RenameCue { .. } => "Renaming the Cue",
        Command::ReorderCue { .. } => "Moving the Cue",
        Command::DeleteCue { .. } => "Deleting the Cue",
        Command::SetAnchoredShots { .. } => "Anchoring the Cue",
        Command::SetCamera { .. } => "Setting the camera",
        Command::ApplyCameraMoves { .. } => "Adding the Camera Moves",
        Command::SampleCamera { .. } | Command::ReadCameraMoves { .. } => "Reading the camera",
        Command::CreateCharacter { .. } => "Adding the Character",
        Command::RenameCharacter { .. } => "Renaming the Character",
        Command::DeleteCharacter { .. } => "Deleting the Character",
        Command::SetCharacterReferences { .. } => "Setting the Character's references",
        Command::SetCharacterVoice { .. } => "Setting the Character's Voice",
        Command::CreateVoice { .. } => "Adding the Voice",
        Command::RenameVoice { .. } => "Renaming the Voice",
        Command::DeleteVoice { .. } => "Deleting the Voice",
        Command::SetVoiceDescription { .. } => "Describing the Voice",
        Command::SetVoiceReferences { .. } => "Setting the Voice's references",
        Command::AddVoiceBinding { .. } => "Choosing the Provider's voice",
        Command::RemoveVoiceBinding { .. } => "Removing the Provider's voice",
        Command::ListVoices { .. } => "Listing the Voices",
        Command::CloneVoice { .. } => "Cloning the Voice",
        Command::RemoveClone { .. } => "Removing the clone",
        Command::AddNode { .. } => "Adding the Node",
        Command::RemoveNode { .. } => "Deleting the Node",
        Command::Connect { .. } => "Connecting the ports",
        Command::Disconnect { .. } => "Disconnecting the ports",
        Command::SetParam { .. } => "Setting the param",
        Command::SetOutputNode { .. } => "Marking the Output Node",
        Command::PinEndpoint { .. } => "Pinning the Endpoint",
        Command::SetNodeRouting { .. } => "Setting the Node's Routing",
        Command::Reroll { .. } => "Re-rolling the Node",
        Command::SetNodeEditor { .. } => "Saving the Node layout",
        Command::ListNodeTypes => "Listing the Node types",
        Command::ListEndpoints { .. } => "Listing the Endpoints",
        Command::ListNodeEndpoints { .. } => "Listing what the Node can be pinned to",
        Command::Compile { .. } => "Compiling the Node Graph",
        Command::Run { owner, .. } => match owner {
            Owner::Shot(_) => "Running the Shot",
            Owner::Cue(_) => "Running the Cue",
        },
        Command::CancelRun { .. } => "Cancelling the Run",
        Command::CancelJob { .. } => "Cancelling the Job",
        Command::AnalyzeReferences { .. } => "Looking at the references",
        Command::ScoreDrift { .. } => "Looking for the Characters",
        Command::CancelAnalysis { .. } => "Cancelling the analysis",
        Command::CancelCloning { .. } => "Cancelling the cloning",
        Command::DismissJob { .. } => "Dismissing the Job",
        Command::ListJobs { .. } => "Listing the Jobs",
        Command::ImportMedia { .. } => "Importing the media",
        Command::AddSimpleShape { .. } => "Adding the shape",
        Command::SetCorrection { .. } => "Correcting the 3D Asset",
        Command::PlaceSimpleShape { .. } => "Placing the shape",
        Command::PlaceSetPiece { .. } => "Placing the Set Piece",
        Command::UpdateSetPiece { .. } | Command::UpdateSetPieceInShot { .. } => {
            "Changing the Set Piece"
        }
        Command::PlaceLight { .. } => "Placing the light",
        Command::UpdateLight { .. } | Command::UpdateLightInShot { .. } => "Changing the light",
        Command::SetEnvironment { .. } => "Changing the environment",
        Command::HideEnvironment { .. } => "Hiding the environment in the Shot",
        Command::ShowEnvironment { .. } => "Showing the environment in the Shot",
        Command::RemoveSetItem { .. } => "Removing the Set Item",
        Command::HideSetItem { .. } => "Hiding the Set Item in the Shot",
        Command::ShowSetItem { .. } => "Showing the Set Item in the Shot",
        Command::KeepAsAsset { .. } => "Keeping the result as an Asset",
        Command::Undo { .. } => "Undo",
        Command::Redo { .. } => "Redo",
        Command::Snapshot { .. } => "Loading the project",
        Command::AddTrack { .. } => "Adding the Track",
        Command::PlaceClip { .. } => "Placing the Clip",
        Command::AddClipSound { .. } => "Placing the Clip's sound",
        Command::LinkClips { .. } => "Linking the Clips",
        Command::UnlinkClip { .. } => "Unlinking the Clip",
        Command::MoveClip { .. } => "Moving the Clip",
        Command::TrimClip { .. } => "Trimming the Clip",
        Command::RemoveClip { .. } => "Removing the Clip",
        Command::PinClip { .. } => "Pinning the Clip",
        Command::SetClipOutput { .. } => "Choosing the Clip's sound",
        Command::SetClipSound { .. } => "Changing the Clip's sound",
        Command::SetTrackSound { .. } => "Changing the Track's sound",
        Command::SeedTimeline { .. } => "Seeding the Timeline",
        Command::StartPlayback { .. } => "Starting the playback",
        Command::PausePlayback { .. } => "Pausing the playback",
        Command::ResumePlayback { .. } => "Resuming the playback",
        Command::SeekPlayback { .. } => "Seeking the playback",
        Command::SetPlaybackLoop { .. } => "Looping the playback",
        Command::SetListeningVolume { .. } => "Changing the listening volume",
        Command::StopPlayback { .. } => "Stopping the playback",
        _ => "The request",
    }
}

/// The project whose playback `command` drives, if it does, which bumps no
/// revision, and the stream of the session, unless it is to start one.
fn playback_of(command: &Command) -> Option<(ProjectId, Option<FrameStreamId>)> {
    match *command {
        Command::StartPlayback { project, .. } => Some((project, None)),
        Command::PausePlayback { project, stream }
        | Command::ResumePlayback { project, stream }
        | Command::SeekPlayback {
            project, stream, ..
        }
        | Command::SetPlaybackLoop {
            project, stream, ..
        }
        | Command::StopPlayback { project, stream } => Some((project, Some(stream))),
        _ => None,
    }
}

/// How the dock draws each panel.
struct Panels<'a> {
    open: Option<&'a mut Open>,
    selection: Selection,
    recent: &'a RecentProjects,
    node_types: &'a [NodeTypeDescriptor],
    endpoints: &'a Endpoints,
    viewport: &'a mut Viewport,
    listening: Listening,
    screen: &'a mut Screen,
    pictures: &'a mut pictures::Drawn,
    /// Nothing is in flight, and what is shown is as new as what is known.
    settled: bool,
    intents: &'a mut Vec<Intent>,
}

impl Behavior<Panel> for Panels<'_> {
    fn pane_ui(&mut self, ui: &mut egui::Ui, _tile: TileId, panel: &mut Panel) -> UiResponse {
        match (*panel, self.open.as_deref_mut()) {
            (Panel::Storyboard, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let outcome = open.storyboard.show(ui, project, self.selection);
                    self.intents
                        .extend(outcome.edits.into_iter().map(Intent::Edit));
                    self.intents.extend(outcome.select.map(Intent::Select));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::Storyboard, None) => self.no_project(ui),
            (Panel::Cues, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let fits = open.projection.cue_fits();
                    let outcome = open.cues.show(ui, project, fits, self.selection);
                    self.intents
                        .extend(outcome.edits.into_iter().map(Intent::Cues));
                    self.intents.extend(outcome.select.map(Intent::Select));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::NodeGraph, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let shown = Shown {
                        types: self.node_types,
                        compiled: open.compiled.as_ref(),
                        runs: &open.runs,
                        confirming: open.confirmation.is_some(),
                        settled: self.settled,
                    };
                    let outcome = open.node_graph.show(ui, project, self.selection, shown);
                    if let Some(owner) = self.selection.owner() {
                        if !outcome.edits.is_empty() {
                            self.intents.push(Intent::Graph(owner, outcome.edits));
                        }
                        self.intents
                            .extend(outcome.run.map(|action| Intent::Run(owner, action)));
                    }
                    self.intents.extend(outcome.select.map(Intent::Select));
                    self.intents.extend(outcome.refused.map(Intent::Refused));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::Assets, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let pictures = &mut Pictures {
                        files: &mut open.set_viewport.files,
                        screen: self.screen,
                        drawn: self.pictures,
                    };
                    let scores = &mut open.scores;
                    let outcome = assets::show(ui, project, self.selection, scores, pictures);
                    self.intents.extend(outcome.select.map(Intent::Select));
                    self.intents.extend(looks(&outcome.scores));
                    let play = outcome.play.map(|asset| PlaybackSource::Asset { asset });
                    self.intents.extend(play.map(Intent::Play));
                    if outcome.import {
                        self.intents.push(Intent::ImportFromDialog);
                    }
                    self.intents.extend(outcome.shape.map(Intent::AddShape));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::Inspector, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let owner = self.selection.owner();
                    let shot = self.selection.shot();
                    let compiled = open.compiled.as_ref();
                    let shown = inspector::Shown {
                        types: self.node_types,
                        compiled: compiled.and_then(|compiled| compiled.of(owner?)),
                        choices: (open.choices.as_ref()).filter(|c| Some(c.owner) == owner),
                        playhead: (shot.map(|shot| open.set_viewport.playhead(shot)))
                            .unwrap_or(Rational::ZERO),
                        project: open.projection.project_id(),
                        scope: shot.map(|shot| open.set_viewport.scope(project, shot)),
                    };
                    let pictures = &mut Pictures {
                        files: &mut open.set_viewport.files,
                        screen: self.screen,
                        drawn: self.pictures,
                    };
                    let scores = &mut open.scores;
                    let outcome = (open.inspector).show(
                        ui,
                        project,
                        self.selection,
                        shown,
                        scores,
                        (pictures, self.viewport),
                    );
                    self.intents.extend(looks(&outcome.scores));
                    let play = owner.zip(outcome.play);
                    let play = play.map(|(owner, take)| PlaybackSource::take_of(owner, Some(take)));
                    self.intents.extend(play.map(Intent::Play));
                    if let Some(target) = outcome.characters {
                        open.characters.lead_to(target);
                        self.intents.push(Intent::ShowPanel(Panel::Characters));
                    }
                    if outcome.project_settings {
                        self.intents.push(Intent::OpenProjectSettings);
                    }
                    if let Some(owner) = owner
                        && !outcome.edits.is_empty()
                    {
                        self.intents.push(Intent::Inspect(owner, outcome.edits));
                    }
                    let camera = shot.zip(outcome.camera);
                    self.intents
                        .extend(camera.map(|(shot, edit)| Intent::Camera(shot, edit)));
                    self.intents.extend(outcome.arrange.map(Intent::Arrange));
                    if !outcome.timeline.is_empty() {
                        self.intents.push(Intent::Timeline(outcome.timeline));
                    }
                    self.intents.extend(outcome.refused.map(Intent::Refused));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::Timeline, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    if open.playback.timeline_stream().is_none() {
                        open.timeline.meter.rest();
                    }
                    let fits = open.projection.cue_fits();
                    let outcome = open.timeline.show(ui, project, fits, self.selection);
                    self.intents.extend(outcome.refused.map(Intent::Refused));
                    if outcome.export {
                        open.export.open();
                    }
                    if let Some(time) = outcome.scrub {
                        self.intents.push(Intent::Scrub(time));
                    }
                    if outcome.focused {
                        self.intents.push(Intent::TimelineFocus);
                    }
                    if !outcome.edits.is_empty() {
                        self.intents.push(Intent::Timeline(outcome.edits));
                    }
                    self.intents.extend(outcome.select.map(Intent::Select));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::Jobs, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let outcome = open.jobs.show(ui, project, now());
                    self.intents.extend(outcome.ask.map(Intent::Job));
                    self.intents.extend(outcome.select.map(Intent::Select));
                    self.intents
                        .extend(outcome.list.then_some(Intent::ListJobs));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::Characters, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let shown = characters::Shown {
                        endpoints: self.endpoints,
                        going: open.jobs.clonings(open.errands.begun()),
                        asked: open.errands.clonings().collect(),
                    };
                    let mut outcome = (open.characters).show(ui, project, &shown, self.viewport);
                    self.intents
                        .extend(outcome.errand.take().map(Intent::Errand));
                    self.intents.extend(outcome.cancel.map(Intent::Job));
                    self.intents
                        .extend(outcome.settings.then_some(Intent::OpenSettings));
                    self.intents
                        .extend(outcome.models.then_some(Intent::OpenModels));
                    self.intents.extend(outcome.select.map(Intent::Select));
                    let edits = outcome.edits();
                    if !edits.is_empty() {
                        self.intents.push(Intent::Characters(edits));
                    }
                    self.intents.extend(outcome.refused.map(Intent::Refused));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::SetViewport, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let shot = self.selection.shot();
                    let viewport = &mut open.set_viewport;
                    let clip =
                        (shot.and_then(|shot| project.storyboard.shot(shot))).and_then(|shot| {
                            let compiled = open.compiled.as_ref();
                            let compiled =
                                compiled.and_then(|compiled| compiled.of(shot.id.into()));
                            set_viewport::longest_fed(shot, self.node_types, compiled)
                        });
                    let settled = self.settled;
                    let of = (open.projection.project_id(), project);
                    let outcome = viewport.show(ui, of, self.selection, clip, settled, self.screen);
                    let camera = shot.zip(outcome.camera);
                    self.intents
                        .extend(camera.map(|(shot, edit)| Intent::Camera(shot, edit)));
                    self.intents.extend(outcome.arrange.map(Intent::Arrange));
                    self.intents.extend(outcome.select.map(Intent::Select));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (Panel::PreviewViewport, Some(open)) => {
                if let Some(project) = open.projection.project() {
                    let shown = preview_panel::Shown {
                        project,
                        owner: self.selection.owner(),
                        playback: &open.playback,
                        previews: &open.previews,
                        listening: self.listening,
                    };
                    let ask = preview_panel::show(ui, &shown, self.viewport, &mut open.waveform);
                    self.intents.extend(ask.map(Intent::Viewport));
                } else {
                    ui.centered_and_justified(|ui| ui.weak("Loading the project…"));
                }
            }
            (panel, _) => {
                ui.centered_and_justified(|ui| ui.heading(panel.empty_heading()));
            }
        }
        UiResponse::None
    }

    fn tab_title_for_pane(&mut self, panel: &Panel) -> egui::WidgetText {
        RichText::new(panel.title())
            .text_style(TextStyle::Heading)
            .into()
    }

    fn simplification_options(&self) -> SimplificationOptions {
        // Every panel keeps a tab bar, which is its header.
        SimplificationOptions {
            all_panes_must_have_tabs: true,
            ..SimplificationOptions::default()
        }
    }
}

/// What the user wants after looking at the scores of Takes or Assets.
fn looks(scores: &drift::Outcome) -> impl Iterator<Item = Intent> + use<> {
    let look = scores.look.map(|(source, time)| Intent::Look(source, time));
    let models = scores.models.then_some(Intent::OpenModels);
    look.into_iter().chain(models)
}

impl Panels<'_> {
    /// The Storyboard before a project is open: how to get one.
    fn no_project(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() / 4.0);
            ui.heading(Panel::Storyboard.empty_heading());
            ui.add_space(8.0);
            if ui.button("Create a project…").clicked() {
                self.intents.push(Intent::NewProject);
            }
            if ui.button("Open a project…").clicked() {
                self.intents.push(Intent::OpenProject);
            }
            if !self.recent.is_empty() {
                ui.add_space(12.0);
                ui.weak("Recent");
                for path in self.recent.iter() {
                    let name = path.file_name().unwrap_or(path.as_os_str());
                    let button = ui.button(name.to_string_lossy());
                    let label = format!("Reopen {}", name.to_string_lossy());
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, label.clone())
                    });
                    if button.on_hover_text(path.display().to_string()).clicked() {
                        self.intents.push(Intent::OpenRecent(path.to_owned()));
                    }
                }
            }
        });
    }
}
