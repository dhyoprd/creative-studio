//! The eframe app: one window of docked panels, with a bar for the presets.

use egui::{RichText, TextStyle};
use egui_tiles::{Behavior, SimplificationOptions, TileId, UiResponse};

use crate::Panel;
use crate::fonts;
use crate::layout::{Layout, Preset};

/// Where eframe keeps the layout among the user's UI state.
const LAYOUT: &str = "workspace_layout";

/// The desktop workspace.
pub struct Workspace {
    layout: Layout,
}

impl Workspace {
    /// The workspace as this user last left it.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Workspace {
        fonts::install(&cc.egui_ctx);
        let layout = cc
            .storage
            .and_then(|storage| eframe::get_value::<Layout>(storage, LAYOUT))
            .filter(Layout::is_whole)
            .unwrap_or_default();
        Workspace { layout }
    }

    /// The title and the preset buttons.
    fn bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Creative Studio").text_style(fonts::title()));
            ui.separator();
            for preset in Preset::ALL {
                let picked = self.layout.preset == preset;
                if ui.selectable_label(picked, preset.name()).clicked() {
                    self.layout = Layout::of(preset);
                }
            }
        });
    }
}

impl eframe::App for Workspace {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("bar").show(ui, |ui| self.bar(ui));
        egui::CentralPanel::default().show(ui, |ui| self.layout.tree.ui(&mut Panels, ui));
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, LAYOUT, &self.layout);
    }
}

/// How the dock draws each panel.
struct Panels;

impl Behavior<Panel> for Panels {
    fn pane_ui(&mut self, ui: &mut egui::Ui, _tile: TileId, panel: &mut Panel) -> UiResponse {
        ui.centered_and_justified(|ui| ui.heading(panel.empty_heading()));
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
