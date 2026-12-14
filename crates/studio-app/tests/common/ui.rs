//! The headless UI harness: the real workspace, composed as the desktop
//! composes it, on `studio-render`'s device (a software adapter in CI).

use std::collections::BTreeMap;

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use egui_kittest::wgpu::WgpuTestRenderer;
use studio_app::desktop;
use studio_render::shared_device;
use studio_ui::Workspace;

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

pub struct UiHarness<'a> {
    /// The test composition root the harness is built in. The workspace
    /// becomes its engine's client with the Storyboard panel.
    pub root: TestRoot,
    pub harness: Harness<'a, Workspace>,
}

impl<'a> UiHarness<'a> {
    /// The workspace of a user who has never opened it.
    pub fn open() -> UiHarness<'a> {
        Self::restored(None)
    }

    /// The workspace of a user whose UI state is `storage`.
    pub fn restored(storage: Option<&'a MemoryStorage>) -> UiHarness<'a> {
        let root = TestRoot::new();
        let gpu = shared_device().expect("a GPU device; CI has a software one");
        let renderer = WgpuTestRenderer::from_setup(desktop::wgpu_setup(gpu.clone()));
        let mut harness = Harness::builder()
            .with_size(WINDOW)
            .renderer(renderer)
            .build_eframe(|cc| {
                let state = cc.wgpu_render_state.as_ref().expect("a wgpu renderer");
                assert_eq!(state.device, gpu.device, "egui made its own device");
                cc.storage = storage.map(|storage| storage as &dyn eframe::Storage);
                Workspace::new(cc)
            });
        harness.run();
        UiHarness { root, harness }
    }

    /// Clicks the widget labelled `label` and lets the UI settle.
    pub fn click(&mut self, label: &str) {
        self.harness.get_by_label(label).click();
        self.harness.run();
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

    /// Whether `text` is painted, and nowhere cut off by what holds it.
    pub fn shows_whole(&self, text: &str) -> bool {
        let painted = self.painted(text);
        !painted.is_empty()
            && painted.iter().all(|(clip, painted)| {
                let ink = egui::Rect::from_min_size(painted.pos, painted.galley.size());
                clip.contains_rect(ink)
            })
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

/// The panels of M2's workspace, by their header.
pub const PANELS: [&str; 6] = [
    "Storyboard",
    "Node Graph",
    "Preview Viewport",
    "Timeline",
    "Assets",
    "Inspector",
];
