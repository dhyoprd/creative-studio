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
    /// Generating: the Node Graph and the Set Viewport have the room.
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

/// How the presets Shot and Edit share out their width.
const SHOT: [f32; 3] = [1.75, 2.45, 1.8];
const EDIT: [f32; 3] = [1.2, 1.6, 1.2];
/// How they did before there were Cues, and do now.
const WIDENED: [([f32; 3], [f32; 3]); 2] = [([1.4, 2.8, 1.8], SHOT), ([1.0, 1.8, 1.2], EDIT)];

impl Layout {
    pub(crate) fn of(preset: Preset) -> Layout {
        use Panel::{
            Assets, Characters, Cues, Inspector, Jobs, NodeGraph, PreviewViewport, SetViewport,
            Storyboard, Timeline,
        };

        let mut tiles = Tiles::default();
        let t = &mut tiles;
        let root = match preset {
            Preset::Story => {
                let storyboard = tabs(t, &[Storyboard, Cues]);
                let viewport = pane(t, PreviewViewport);
                let below = tabs(t, &[NodeGraph, SetViewport, Timeline]);
                let middle = split(t, LinearDir::Vertical, &[(viewport, 1.0), (below, 1.0)]);
                let inspector = tabs(t, &[Inspector, Characters]);
                let below = tabs(t, &[Assets, Jobs]);
                let right = split(t, LinearDir::Vertical, &[(inspector, 1.0), (below, 1.0)]);
                let columns = [(storyboard, 1.75), (middle, 2.0), (right, 1.35)];
                split(t, LinearDir::Horizontal, &columns)
            }
            Preset::Shot => {
                let left = tabs(t, &[Storyboard, Cues, Assets]);
                let graph = tabs(t, &[NodeGraph, SetViewport]);
                let below = tabs(t, &[Timeline, Jobs]);
                let middle = split(t, LinearDir::Vertical, &[(graph, 3.0), (below, 1.0)]);
                let viewport = pane(t, PreviewViewport);
                let inspector = tabs(t, &[Inspector, Characters]);
                let right = split(t, LinearDir::Vertical, &[(viewport, 1.0), (inspector, 1.0)]);
                let columns = [(left, SHOT[0]), (middle, SHOT[1]), (right, SHOT[2])];
                split(t, LinearDir::Horizontal, &columns)
            }
            Preset::Edit => {
                let left = tabs(t, &[Assets, Storyboard, Cues]);
                let viewport = pane(t, PreviewViewport);
                let inspector = tabs(t, &[Inspector, Characters]);
                let columns = [(left, EDIT[0]), (viewport, EDIT[1]), (inspector, EDIT[2])];
                let above = split(t, LinearDir::Horizontal, &columns);
                let below = tabs(t, &[Timeline, NodeGraph, SetViewport, Jobs]);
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
        if self.tree.tiles.find_pane(&Panel::Cues).is_none() {
            self.widen();
        }
        for panel in Panel::ALL {
            if self.tree.tiles.find_pane(&panel).is_none() {
                self.take_in(panel, panel.beside()?)?;
            }
        }
        self.is_whole().then_some(self)
    }

    /// Gives columns that are as wide as a preset had them before the Cues came
    /// the widths they have now, so that every title still fits. Others are as
    /// the user made them.
    fn widen(&mut self) {
        for tile in self.tree.tiles.tiles_mut() {
            let Tile::Container(Container::Linear(columns)) = tile else {
                continue;
            };
            let shares = columns.children.iter().map(|&child| columns.shares[child]);
            let shares: Vec<f32> = shares.collect();
            let wider = WIDENED.iter().find(|(before, _)| shares == before);
            let Some((_, wider)) = wider else { continue };
            for (&child, &share) in columns.children.iter().zip(wider) {
                columns.shares.set_share(child, share);
            }
        }
    }

    /// Brings `panel` to the front of its tabs.
    pub(crate) fn show(&mut self, panel: Panel) {
        (self.tree).make_active(|_, tile| matches!(tile, Tile::Pane(pane) if *pane == panel));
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
            let place = tabs.children.iter().position(|&child| child == beside)?;
            tabs.children.insert(place + 1, added);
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

    /// The panels that some stored layout lacks.
    fn added() -> impl Iterator<Item = (Panel, Panel)> {
        let panels = Panel::ALL.into_iter();
        panels.filter_map(|panel| Some((panel, panel.beside()?)))
    }

    /// `layout` as a build that had no `panel` would have it.
    fn without(mut layout: Layout, panel: Panel) -> Layout {
        let tiles = &mut layout.tree.tiles;
        let pane = tiles.find_pane(&panel).unwrap();
        let parent = tiles.parent_of(pane).unwrap();
        let Some(Tile::Container(parent)) = tiles.get_mut(parent) else {
            panic!("a parent is a container");
        };
        parent.remove_child(pane);
        tiles.remove(pane);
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

    /// Each alone, and all of them, as a layout of the first build lacks.
    #[test]
    fn a_layout_from_before_a_panel_takes_it_in_behind_its_neighbour() {
        let all: Vec<_> = added().collect();
        let mut lacking: Vec<_> = added().map(|one| vec![one]).collect();
        lacking.push(all);
        for (preset, lacking) in (Preset::ALL.into_iter())
            .flat_map(|preset| lacking.iter().map(move |lacking| (preset, lacking)))
        {
            let panels = lacking.iter().map(|&(panel, _)| panel);
            let old = panels.fold(Layout::of(preset), without);
            assert!(!old.is_whole());
            let active = old.tree.active_tiles();

            let new = old.completed().unwrap();

            for &(panel, beside) in lacking {
                let tabs = tabbed_with(&new, panel);
                assert!(tabs.contains(&beside), "{preset:?}: {tabs:?}");
            }
            assert_eq!(new.preset, preset);
            let still = new.tree.active_tiles();
            for tile in active {
                assert!(still.contains(&tile), "{preset:?} hid a panel");
            }
        }
    }

    /// Where a user of a stored layout finds a panel is where a new user does.
    #[test]
    fn every_preset_has_an_added_panel_where_a_stored_layout_gets_it() {
        for (preset, (panel, beside)) in (Preset::ALL.into_iter())
            .flat_map(|preset| added().map(move |added| (preset, added)))
            .filter(|(_, (panel, _))| *panel != Panel::Jobs)
        {
            let tabs = tabbed_with(&Layout::of(preset), panel);
            assert!(tabs.contains(&beside), "{preset:?}: {tabs:?}");
        }
    }

    #[test]
    fn a_stored_preset_gets_the_width_that_the_cues_need_and_a_column_of_the_users_stays() {
        let columns = |layout: &Layout| -> Vec<f32> {
            let tiles = layout.tree.tiles.tiles();
            let linear = tiles.filter_map(|tile| match tile {
                Tile::Container(Container::Linear(linear)) => Some(linear),
                _ => None,
            });
            let mut columns = linear.filter(|linear| linear.children.len() == 3);
            let columns = columns.next().unwrap();
            let shares = columns.children.iter().map(|&child| columns.shares[child]);
            shares.collect()
        };
        let stored = |preset, shares: [f32; 3]| {
            let mut old = without(Layout::of(preset), Panel::Cues);
            for tile in old.tree.tiles.tiles_mut() {
                if let Tile::Container(Container::Linear(linear)) = tile
                    && linear.children.len() == 3
                {
                    for (child, share) in linear.children.clone().into_iter().zip(shares) {
                        linear.shares.set_share(child, share);
                    }
                }
            }
            old.completed().unwrap()
        };

        assert_eq!(columns(&stored(Preset::Shot, [1.4, 2.8, 1.8])), SHOT);
        assert_eq!(columns(&stored(Preset::Edit, [1.0, 1.8, 1.2])), EDIT);
        let own = [1.3, 2.9, 1.8];
        assert_eq!(columns(&stored(Preset::Shot, own)), own);
        let tabs = tabbed_with(&stored(Preset::Shot, own), Panel::Cues);
        assert_eq!(tabs, [Panel::Storyboard, Panel::Cues, Panel::Assets]);
    }

    #[test]
    fn a_neighbour_with_no_tab_bar_gets_one_for_the_two() {
        // All directly in a split, as a preset nobody has drawn yet has them.
        for (added, beside) in added() {
            let mut tiles = Tiles::default();
            let children: Vec<_> = (Panel::ALL.into_iter())
                .filter(|&panel| panel != added)
                .map(|panel| (pane(&mut tiles, panel), 1.0))
                .collect();
            let root = split(&mut tiles, LinearDir::Horizontal, &children);
            let old = Layout {
                preset: Preset::Edit,
                tree: Tree::new(egui::Id::unique("test"), root, tiles),
            };

            let new = old.completed().unwrap();

            assert_eq!(tabbed_with(&new, added), [beside, added]);
        }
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
