//! How the panels are arranged: a preset, then whatever the user has dragged,
//! split, tabbed and resized since. It is per-user UI state, never part of a
//! project.

use egui_tiles::{Container, Linear, LinearDir, Tile, TileId, Tiles, Tree};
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
        use Panel::{Assets, Inspector, Jobs, NodeGraph, PreviewViewport, Storyboard, Timeline};

        let mut tiles = Tiles::default();
        let t = &mut tiles;
        let root = match preset {
            Preset::Story => {
                let storyboard = pane(t, Storyboard);
                let viewport = pane(t, PreviewViewport);
                let below = tabs(t, &[NodeGraph, Timeline]);
                let middle = split(t, LinearDir::Vertical, &[(viewport, 1.0), (below, 1.0)]);
                let inspector = pane(t, Inspector);
                let below = tabs(t, &[Assets, Jobs]);
                let right = split(t, LinearDir::Vertical, &[(inspector, 1.0), (below, 1.0)]);
                let columns = [(storyboard, 2.0), (middle, 2.0), (right, 1.0)];
                split(t, LinearDir::Horizontal, &columns)
            }
            Preset::Shot => {
                let left = tabs(t, &[Storyboard, Assets]);
                let graph = pane(t, NodeGraph);
                let below = tabs(t, &[Timeline, Jobs]);
                let middle = split(t, LinearDir::Vertical, &[(graph, 3.0), (below, 1.0)]);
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
                let below = tabs(t, &[Timeline, NodeGraph, Jobs]);
                split(t, LinearDir::Vertical, &[(above, 3.0), (below, 2.0)])
            }
        };
        Layout {
            preset,
            tree: Tree::new(egui::Id::unique("workspace"), root, tiles),
        }
    }

    /// This layout, as an earlier build may have stored it, with each panel
    /// added since put where [`Panel::beside`] says. `None` if it is no
    /// arrangement of the panels: one is in it twice, or it is broken.
    pub(crate) fn completed(mut self) -> Option<Layout> {
        for panel in Panel::ALL {
            if self.tree.tiles.find_pane(&panel).is_none() {
                self.take_in(panel, panel.beside()?)?;
            }
        }
        self.is_whole().then_some(self)
    }

    /// Adds `panel` as a tab behind `beside`, which leaves everything else
    /// where the user put it.
    fn take_in(&mut self, panel: Panel, beside: Panel) -> Option<()> {
        let tiles = &mut self.tree.tiles;
        let beside = tiles.find_pane(&beside)?;
        let parent = tiles.parent_of(beside);
        let added = tiles.insert_pane(panel);
        if let Some(Tile::Container(Container::Tabs(tabs))) =
            parent.and_then(|parent| tiles.get_mut(parent))
        {
            tabs.add_child(added);
            return Some(());
        }
        let both = tiles.insert_tab_tile(vec![beside, added]);
        match parent {
            Some(parent) => {
                let Some(Tile::Container(container)) = tiles.get_mut(parent) else {
                    return None;
                };
                container.replace_child(beside, both)?;
            }
            None => self.tree.root = Some(both),
        }
        Some(())
    }

    /// Whether it shows each panel exactly once.
    fn is_whole(&self) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// `layout` as a build that had no Jobs panel would have it.
    fn without_jobs(mut layout: Layout) -> Layout {
        let tiles = &mut layout.tree.tiles;
        let jobs = tiles.find_pane(&Panel::Jobs).unwrap();
        let parent = tiles.parent_of(jobs).unwrap();
        let Some(Tile::Container(parent)) = tiles.get_mut(parent) else {
            panic!("a parent is a container");
        };
        parent.remove_child(jobs);
        tiles.remove(jobs);
        layout
    }

    /// The panels that share a tab bar with `panel`, itself included.
    fn tabbed_with(layout: &Layout, panel: Panel) -> Vec<Panel> {
        let tiles = &layout.tree.tiles;
        let parent = tiles.parent_of(tiles.find_pane(&panel).unwrap()).unwrap();
        let Some(Container::Tabs(tabs)) = tiles.get_container(parent) else {
            panic!("{panel:?} is in no tab bar");
        };
        let panes = tabs.children.iter();
        panes.map(|pane| *tiles.get_pane(pane).unwrap()).collect()
    }

    #[test]
    fn a_layout_from_before_a_panel_takes_it_in_behind_its_neighbour() {
        for preset in Preset::ALL {
            let old = without_jobs(Layout::of(preset));
            assert!(!old.is_whole());
            let active = old.tree.active_tiles();

            let new = old.completed().unwrap();

            let tabs = tabbed_with(&new, Panel::Jobs);
            assert!(tabs.contains(&Panel::Assets), "{preset:?}: {tabs:?}");
            assert_eq!(new.preset, preset);
            let still = new.tree.active_tiles();
            for tile in active {
                assert!(still.contains(&tile), "{preset:?} hid a panel");
            }
        }
    }

    #[test]
    fn a_neighbour_with_no_tab_bar_gets_one_for_the_two() {
        // Assets directly in a split, as a preset nobody has drawn yet has it.
        let mut tiles = Tiles::default();
        let children: Vec<_> = (Panel::ALL.into_iter())
            .filter(|&panel| panel != Panel::Jobs)
            .map(|panel| (pane(&mut tiles, panel), 1.0))
            .collect();
        let root = split(&mut tiles, LinearDir::Horizontal, &children);
        let old = Layout {
            preset: Preset::Edit,
            tree: Tree::new(egui::Id::unique("test"), root, tiles),
        };

        let new = old.completed().unwrap();

        assert_eq!(tabbed_with(&new, Panel::Jobs), [Panel::Assets, Panel::Jobs]);
    }

    #[test]
    fn a_layout_that_shows_a_panel_twice_or_lacks_an_old_one_is_no_layout() {
        let mut twice = Layout::default();
        let root = twice.tree.root.unwrap();
        let again = pane(&mut twice.tree.tiles, Panel::Jobs);
        if let Some(Tile::Container(root)) = twice.tree.tiles.get_mut(root) {
            root.add_child(again);
        }
        assert!(twice.completed().is_none());

        let mut lacking = Layout::default();
        let assets = lacking.tree.tiles.find_pane(&Panel::Assets).unwrap();
        lacking.tree.tiles.remove(assets);
        assert!(lacking.completed().is_none());
    }
}
