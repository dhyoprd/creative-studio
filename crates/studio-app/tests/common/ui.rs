//! The headless UI harness: the real workspace, composed as the desktop
//! composes it, on `studio-render`'s device (a software adapter in CI).

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::wgpu::WgpuTestRenderer;
use studio_app::desktop;
use studio_core::ProjectId;
use studio_core::api::{Command, Reply, Snapshot};
use studio_render::shared_device;
use studio_ui::{Dialogs, Workspace};

use super::TestRoot;

/// The window the workspace opens in, in points.
pub const WINDOW: egui::Vec2 = egui::vec2(1280.0, 800.0);

/// What eframe persists per user, held in memory so no test touches the
/// real one.
#[derive(Debug, Default, Clone)]
pub struct MemoryStorage(pub BTreeMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }

    fn flush(&mut self) {}
}

/// The native dialogs, answered from a script: each ask takes the next
/// answer, and a dialog nobody scripted is cancelled.
#[derive(Debug, Default, Clone)]
pub struct ScriptedDialogs {
    answers: Arc<Mutex<VecDeque<Option<PathBuf>>>>,
    asked: Arc<Mutex<Vec<String>>>,
    files: Arc<Mutex<VecDeque<Vec<PathBuf>>>>,
    saves: Arc<Mutex<VecDeque<Option<PathBuf>>>>,
}

impl ScriptedDialogs {
    /// Answers the next dialog with `folder`.
    pub fn answer(&self, folder: &Path) {
        self.answers
            .lock()
            .unwrap()
            .push_back(Some(folder.to_owned()));
    }

    /// Answers the next file dialog with `files`.
    pub fn answer_files(&self, files: &[PathBuf]) {
        self.files.lock().unwrap().push_back(files.to_vec());
    }

    /// Answers the next save dialog with `path`.
    pub fn answer_save(&self, path: &Path) {
        self.saves.lock().unwrap().push_back(Some(path.to_owned()));
    }

    /// The titles of the dialogs shown so far.
    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Dialogs for ScriptedDialogs {
    fn pick_folder(&self, title: &str, _start: Option<&Path>) -> Option<PathBuf> {
        self.asked.lock().unwrap().push(title.to_owned());
        self.answers.lock().unwrap().pop_front().flatten()
    }

    fn pick_files(&self, title: &str, _start: Option<&Path>) -> Vec<PathBuf> {
        self.asked.lock().unwrap().push(title.to_owned());
        self.files.lock().unwrap().pop_front().unwrap_or_default()
    }

    fn save_file(&self, title: &str, _file_name: &str, _start: Option<&Path>) -> Option<PathBuf> {
        self.asked.lock().unwrap().push(title.to_owned());
        self.saves.lock().unwrap().pop_front().flatten()
    }
}

pub struct UiHarness<'a> {
    /// The test composition root the harness is built in; the workspace is
    /// a client of its engine.
    pub root: TestRoot,
    pub dialogs: ScriptedDialogs,
    pub harness: Harness<'a, Workspace>,
}

impl<'a> UiHarness<'a> {
    /// The workspace of a user who has never opened it.
    pub fn open() -> UiHarness<'a> {
        Self::restored(None)
    }

    /// The workspace of a user whose UI state is `storage`.
    pub fn restored(storage: Option<&'a MemoryStorage>) -> UiHarness<'a> {
        Self::restored_in(TestRoot::new(), storage)
    }

    /// The workspace of a user whose UI state is `storage`, a client of
    /// `root`'s engine.
    pub fn restored_in(root: TestRoot, storage: Option<&'a MemoryStorage>) -> UiHarness<'a> {
        let dialogs = ScriptedDialogs::default();
        let engine = root.engine.clone();
        let previews = root.previews.clone();
        let gpu = shared_device().expect("a GPU device; CI has a software one");
        let renderer = WgpuTestRenderer::from_setup(desktop::wgpu_setup(gpu.clone()));
        let harness = Harness::builder()
            .with_size(WINDOW)
            .renderer(renderer)
            .build_eframe(|cc| {
                let state = cc.wgpu_render_state.as_ref().expect("a wgpu renderer");
                assert_eq!(state.device, gpu.device, "egui made its own device");
                cc.storage = storage.map(|storage| storage as &dyn eframe::Storage);
                Workspace::new(
                    cc,
                    engine,
                    previews,
                    desktop::media_reader(),
                    Box::new(dialogs.clone()),
                )
            });
        let mut ui = UiHarness {
            root,
            dialogs,
            harness,
        };
        ui.settle();
        ui
    }

    /// Runs frames until the workspace is waiting on nothing: every request
    /// it sent has been answered and shown.
    pub fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            // A burst of replies may take more frames than `run` allows for.
            self.harness.run_ok();
            if self.harness.state().is_settled() {
                // What the last of them brought may not be drawn yet: egui
                // shows nothing of a new area in its first frame.
                self.harness.run_ok();
                if self.harness.state().is_settled() {
                    return;
                }
            }
            assert!(Instant::now() < deadline, "the workspace never settled");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Runs frames until `done` says what the test waits for has happened,
    /// for work that goes on after the workspace has settled, such as a Run.
    pub fn wait_until(&mut self, what: &str, mut done: impl FnMut(&mut UiHarness) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.harness.run_ok();
            if done(self) {
                self.settle();
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Clicks the widget labelled `label` and lets the UI settle.
    pub fn click(&mut self, label: &str) {
        self.harness.get_by_label(label).click();
        self.settle();
    }

    /// Picks `item` in the File or Edit menu.
    pub fn menu(&mut self, menu: &str, item: &str) {
        self.click(menu);
        self.click(item);
    }

    /// Types `text` into the text box that has focus, or is the only one of
    /// its kind, and lets the UI settle.
    pub fn type_text(&mut self, role: egui::Role, text: &str) {
        let node = self.harness.get_by_role(role);
        node.focus();
        node.type_text(text);
        self.settle();
    }

    /// Moves the pointer onto the widget labelled `label`.
    pub fn hover(&mut self, label: &str) {
        let at = self.rect(label).center();
        self.harness.hover_at(at);
        self.harness.run_ok();
    }

    /// Presses and releases the primary button where the pointer is, within
    /// one frame, so the click is handled before anything else is looked at.
    pub fn click_in_one_frame(&mut self) {
        self.click_button_in_one_frame(egui::PointerButton::Primary);
    }

    /// [`UiHarness::click_in_one_frame`] with any button.
    fn click_button_in_one_frame(&mut self, button: egui::PointerButton) {
        let pos = self.harness.ctx.input(|i| i.pointer.latest_pos()).unwrap();
        // Straight into the frame's input; queued events get a frame each.
        for pressed in [true, false] {
            self.harness
                .input_mut()
                .events
                .push(egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
        }
        self.harness.step();
        self.settle();
    }

    /// Clicks the primary button at `at`, wherever that is on screen.
    pub fn click_at(&mut self, at: egui::Pos2) {
        self.harness.hover_at(at);
        self.harness.run_ok();
        self.click_in_one_frame();
    }

    /// Clicks the secondary button at `at`.
    pub fn secondary_click_at(&mut self, at: egui::Pos2) {
        self.harness.hover_at(at);
        self.harness.run_ok();
        self.click_button_in_one_frame(egui::PointerButton::Secondary);
    }

    /// Presses `key` with the platform's command key held.
    pub fn command(&mut self, key: egui::Key) {
        self.harness
            .key_press_modifiers(egui::Modifiers::COMMAND, key);
        self.settle();
    }

    /// Presses `key` with command and shift held.
    pub fn command_shift(&mut self, key: egui::Key) {
        self.harness
            .key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, key);
        self.settle();
    }

    /// Whether anything is painted or labelled exactly `label`.
    pub fn has(&self, label: &str) -> bool {
        self.harness.query_by_label(label).is_some()
    }

    /// Whether anything is painted or labelled with `part` in it.
    pub fn mentions(&self, part: &str) -> bool {
        self.harness.query_by_label_contains(part).is_some()
    }

    /// Whether a widget labelled exactly `label` takes clicks.
    pub fn is_enabled(&self, label: &str) -> bool {
        !self
            .harness
            .get_by_label(label)
            .accesskit_node()
            .is_disabled()
    }

    /// The open project's handle and what the engine holds of it.
    pub fn engine_project(&self) -> (ProjectId, Snapshot) {
        let Ok(Reply::OpenProjects { projects }) = self.root.send(Command::ListOpenProjects) else {
            panic!("expected OpenProjects");
        };
        let [open] = projects.as_slice() else {
            panic!("expected one open project, found {projects:?}");
        };
        (open.project, self.root.snapshot(open.project))
    }

    /// The names of the projects the engine has open.
    pub fn open_projects(&self) -> Vec<String> {
        let Ok(Reply::OpenProjects { projects }) = self.root.send(Command::ListOpenProjects) else {
            panic!("expected OpenProjects");
        };
        projects.into_iter().map(|open| open.name).collect()
    }

    /// Moves the pointer onto the widget labelled `label`, presses, drags
    /// to `to` and lets go there.
    pub fn drag_to(&mut self, label: &str, to: egui::Pos2) {
        let from = self.rect(label).center();
        self.drag_between(from, to);
    }

    /// Presses at `from`, drags to `to` and lets go there.
    pub fn drag_between(&mut self, from: egui::Pos2, to: egui::Pos2) {
        let h = &mut self.harness;
        h.hover_at(from);
        h.run_ok();
        h.drag_at(from);
        h.run_ok();
        h.hover_at(from + egui::vec2(0.0, if to.y < from.y { -12.0 } else { 12.0 }));
        h.run_ok();
        h.hover_at(to);
        h.run_ok();
        h.event(egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_ok();
        h.remove_cursor();
        self.settle();
    }

    /// Where the widget labelled `label` is.
    pub fn rect(&self, label: &str) -> egui::Rect {
        self.harness.get_by_label(label).rect()
    }

    /// Where every panel's header is, in [`PANELS`]' order.
    pub fn headers(&self) -> Vec<egui::Rect> {
        PANELS.iter().map(|panel| self.rect(panel)).collect()
    }

    /// The UI state as closing the app would leave it.
    pub fn save(&mut self) -> MemoryStorage {
        let mut storage = MemoryStorage::default();
        eframe::App::save(self.harness.state_mut(), &mut storage);
        storage
    }

    /// The font family each painted run of exactly `text` is laid out in.
    pub fn families_of(&self, text: &str) -> Vec<egui::FontFamily> {
        self.painted(text)
            .into_iter()
            .flat_map(|(_, painted)| painted.galley.job.sections.clone())
            .map(|section| section.format.font_id.family)
            .collect()
    }

    /// What has the keyboard: its name for a screen reader, and where it is.
    pub fn focused(&self) -> Option<(String, egui::Rect)> {
        let mut all = self.harness.query_all_by_label_contains("");
        let focused = all.find(|node| node.accesskit_node().is_focused())?;
        let name = focused.accesskit_node().label().unwrap_or_default();
        Some((name, focused.rect()))
    }

    /// Asserts that Tab, and then Shift+Tab, `times` each, get to `last` in
    /// the window over the panels, and that whatever they get to in there is
    /// on the screen.
    pub fn assert_keyboard_stays_in_sight(&mut self, times: usize, last: &str) {
        for modifiers in [egui::Modifiers::NONE, egui::Modifiers::SHIFT] {
            let mut reached = Vec::new();
            for _ in 0..times {
                self.harness.key_press_modifiers(modifiers, egui::Key::Tab);
                self.settle();
                // It moves there.
                self.harness.run_steps(8);
                let ctx = &self.harness.ctx;
                let widget = ctx.memory(|memory| memory.focused());
                let widget = widget.and_then(|widget| ctx.read_response(widget));
                if widget.is_none_or(|widget| widget.layer_id.order == egui::Order::Background) {
                    continue;
                }
                // The bar with the window's title has no name.
                let Some((name, at)) = self.focused() else {
                    continue;
                };
                let screen = ctx.content_rect();
                assert!(screen.contains_rect(at), "{modifiers:?}: {name} at {at:?}");
                reached.push(name);
            }
            let there = reached.iter().any(|name| name == last);
            assert!(there, "{modifiers:?}: {reached:?}");
        }
    }

    /// Whether `text` is painted, and nowhere cut off by what holds it.
    pub fn shows_whole(&self, text: &str) -> bool {
        let painted = self.painted(text);
        !painted.is_empty()
            && painted.iter().all(|(clip, painted)| {
                let ink = egui::Rect::from_min_size(painted.pos, painted.galley.size());
                clip.contains_rect(ink)
            })
    }

    /// Where each painted run of exactly `text` is on screen. Unlike a
    /// widget's accessibility rect, this follows a layer that is panned or
    /// zoomed, as a node canvas is.
    pub fn painted_at(&self, text: &str) -> Vec<egui::Rect> {
        self.painted(text)
            .into_iter()
            .map(|(clip, painted)| {
                (
                    clip,
                    egui::Rect::from_min_size(painted.pos, painted.galley.size()),
                )
            })
            // Text a layer is clipped away from is not painted anywhere.
            .filter(|(clip, rect)| clip.intersect(*rect).is_positive())
            .map(|(_, rect)| rect)
            .collect()
    }

    /// Each painted run of exactly `text`, with the rect it is clipped to.
    fn painted(&self, text: &str) -> Vec<(egui::Rect, egui::epaint::TextShape)> {
        fn collect(
            clip: egui::Rect,
            shape: &egui::Shape,
            text: &str,
            out: &mut Vec<(egui::Rect, egui::epaint::TextShape)>,
        ) {
            match shape {
                egui::Shape::Vec(shapes) => shapes
                    .iter()
                    .for_each(|shape| collect(clip, shape, text, out)),
                egui::Shape::Text(painted) if painted.galley.text() == text => {
                    out.push((clip, painted.clone()));
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in &self.harness.output().shapes {
            collect(clipped.clip_rect, &clipped.shape, text, &mut found);
        }
        found
    }
}

/// The panels of the workspace, by their header.
pub const PANELS: [&str; 10] = [
    "Storyboard",
    "Cues",
    "Node Graph",
    "Preview Viewport",
    "Timeline",
    "Assets",
    "Inspector",
    "Jobs",
    "Set Viewport",
    "Characters",
];
