//! How the panels are arranged: a preset, then whatever the user has dragged,
//! split, tabbed and resized since. It is per-user UI state, never part of a
//! project.

use egui_tiles::{Linear, LinearDir, Tile, TileId, Tiles, Tree};
use serde::{Deserialize, Serialize};

use crate::Panel;

/// A named arrangement of the panels. Every preset shows all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Preset {
    /// Planning: the Storyboard has the room.
    #[default]
    Story,
    /// Generating: the Node Graph has the room.
    Shot,
    /// Editing: the Timeline spans the window under the Preview Viewport.
    Edit,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Story, Preset::Shot, Preset::Edit];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Story => "Story",
            Preset::Shot => "Shot",
            Preset::Edit => "Edit",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Layout {
    /// The preset last picked.
    pub(crate) preset: Preset,
    pub(crate) tree: Tree<Panel>,
}

impl Default for Layout {
    fn default() -> Layout {
        Layout::of(Preset::default())
    }
}

impl Layout {
    pub(crate) fn of(preset: Preset) -> Layout {
        use Panel::{Assets, Inspector, NodeGraph, PreviewViewport, Storyboard, Timeline};

        let mut tiles = Tiles::default();
        let t = &mut tiles;
        let root = match preset {
            Preset::Story => {
                let storyboard = pane(t, Storyboard);
                let viewport = pane(t, PreviewViewport);
                let below = tabs(t, &[NodeGraph, Timeline]);
                let middle = split(t, LinearDir::Vertical, &[(viewport, 1.0), (below, 1.0)]);
                let inspector = pane(t, Inspector);
                let assets = pane(t, Assets);
                let right = split(t, LinearDir::Vertical, &[(inspector, 1.0), (assets, 1.0)]);
                let columns = [(storyboard, 2.0), (middle, 2.0), (right, 1.0)];
                split(t, LinearDir::Horizontal, &columns)
            }
            Preset::Shot => {
                let left = tabs(t, &[Storyboard, Assets]);
                let graph = pane(t, NodeGraph);
                let timeline = pane(t, Timeline);
                let middle = split(t, LinearDir::Vertical, &[(graph, 3.0), (timeline, 1.0)]);
                let viewport = pane(t, PreviewViewport);
                let inspector = pane(t, Inspector);
                let right = split(t, LinearDir::Vertical, &[(viewport, 1.0), (inspector, 1.0)]);
                let columns = [(left, 1.5), (middle, 3.0), (right, 1.5)];
                split(t, LinearDir::Horizontal, &columns)
            }
            Preset::Edit => {
                let left = tabs(t, &[Assets, Storyboard]);
                let viewport = pane(t, PreviewViewport);
                let inspector = pane(t, Inspector);
                let columns = [(left, 1.0), (viewport, 2.0), (inspector, 1.0)];
                let above = split(t, LinearDir::Horizontal, &columns);
                let below = tabs(t, &[Timeline, NodeGraph]);
                split(t, LinearDir::Vertical, &[(above, 3.0), (below, 2.0)])
            }
        };
        Layout {
            preset,
            tree: Tree::new(egui::Id::unique("workspace"), root, tiles),
        }
    }

    /// Whether it shows each panel exactly once. A stored layout from another
    /// build may not.
    pub(crate) fn is_whole(&self) -> bool {
        let mut panels: Vec<Panel> = self
            .tree
            .tiles
            .iter()
            .filter_map(|(_, tile)| match tile {
                Tile::Pane(panel) => Some(*panel),
                Tile::Container(_) => None,
            })
            .collect();
        panels.sort();
        panels == Panel::ALL && self.tree.root.is_some()
    }
}

fn pane(tiles: &mut Tiles<Panel>, panel: Panel) -> TileId {
    tiles.insert_pane(panel)
}

fn tabs(tiles: &mut Tiles<Panel>, panels: &[Panel]) -> TileId {
    let children = panels.iter().map(|&panel| pane(tiles, panel)).collect();
    tiles.insert_tab_tile(children)
}

/// Tiles side by side or stacked, each with its share of the room.
fn split(tiles: &mut Tiles<Panel>, dir: LinearDir, children: &[(TileId, f32)]) -> TileId {
    let mut linear = Linear::new(dir, children.iter().map(|&(id, _)| id).collect());
    for &(id, share) in children {
        linear.shares.set_share(id, share);
    }
    tiles.insert_container(linear)
}
