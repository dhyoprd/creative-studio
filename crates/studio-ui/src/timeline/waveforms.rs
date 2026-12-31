//! The waveforms of the Clips on the audio Tracks. A sound is asked for in
//! tiles, each a stretch of it at one level of detail, and only the tiles that
//! are in sight. Scrolling, moving and trimming therefore ask for nothing that
//! was seen already, and Clips of one sound share what is known of it.

use std::collections::HashMap;

use egui::{Rangef, Rect, Ui, pos2};
use studio_core::api::{Command, Event, Reply};
use studio_core::{AssetId, Error, ProjectId, Rational, TimeRange};

use crate::client::Ticket;
use crate::ruler::Scale;
use crate::waveform::{Fetch, Wanted, drawn};

/// How many points a tile has.
const POINTS: u32 = 512;
/// How many tiles are kept, or more if more are in sight.
const KEPT: usize = 512;
/// How many levels of detail away another tile can stand in for one that isn't
/// there yet.
const STAND_INS: u32 = 3;

/// The stretch of a sound that is `index` tiles from its start, at `detail`
/// points per second. That is a power of two, so that each tile covers two of
/// the next level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Tile {
    asset: AssetId,
    detail: u32,
    index: u32,
}

impl Tile {
    fn wanted(self) -> Option<Wanted> {
        let edge = |index: u32| {
            let points = i64::from(index) * i64::from(POINTS);
            Rational::new(points, self.detail).ok()
        };
        Some(Wanted {
            asset: self.asset,
            range: TimeRange {
                start: edge(self.index)?,
                end: edge(self.index.checked_add(1)?)?,
            },
            points: POINTS,
        })
    }

    /// The tiles that show this one's stretch, or some of it, `levels` of
    /// detail away: the coarser one, then the finer ones.
    fn stand_ins(self, levels: u32) -> impl Iterator<Item = Tile> {
        let coarser = Tile {
            detail: self.detail >> levels,
            index: self.index >> levels,
            ..self
        };
        let finer = (0..1 << levels).filter_map(move |nth| {
            Some(Tile {
                detail: self.detail.checked_mul(1 << levels)?,
                index: self.index.checked_mul(1 << levels)?.checked_add(nth)?,
                ..self
            })
        });
        (coarser.detail > 0)
            .then_some(coarser)
            .into_iter()
            .chain(finer)
    }
}

/// A tile that was in sight.
#[derive(Debug)]
struct Held {
    fetch: Fetch,
    /// The frame that last drew it.
    seen: u64,
}

/// What is known of the sounds on the Timeline.
#[derive(Debug, Default)]
pub(crate) struct Waveforms {
    tiles: HashMap<Tile, Held>,
    /// The frame being drawn.
    frame: u64,
}

/// Where a sound lies on screen.
#[derive(Debug, Clone, Copy)]
pub(super) struct Placed {
    pub(super) asset: AssetId,
    /// Where its times are, though a Clip may start later in it.
    pub(super) scale: Scale,
}

impl Waveforms {
    /// Begins a frame: what isn't drawn in it is not in sight.
    pub(super) fn begin(&mut self) {
        self.frame += 1;
    }

    /// Draws the part of `sound` that is in `area`, which is all in sight.
    /// Returns why it can't, if so.
    pub(super) fn show(&mut self, ui: &Ui, area: Rect, sound: Placed) -> Option<&str> {
        if !area.is_positive() {
            return None;
        }
        let points = sound.scale.pixels_per_second * ui.pixels_per_point();
        let detail = (points.ceil().max(1.0) as u32).next_power_of_two();
        let tile_of =
            |x: f32| (sound.scale.at(x) * f64::from(detail) / f64::from(POINTS)).max(0.0) as u32;
        let tile = |index| Tile {
            asset: sound.asset,
            detail,
            index,
        };
        // The line of the gain is on it, and stands out.
        let colour = ui.visuals().widgets.inactive.fg_stroke.color;
        let colour = colour.gamma_multiply(0.45);
        let tiles = tile_of(area.left())..=tile_of(area.right());
        for tile in tiles.clone().map(tile) {
            let frame = self.frame;
            let Some(wanted) = tile.wanted() else {
                continue;
            };
            let held = self.tiles.entry(tile).or_insert_with(|| Held {
                fetch: Fetch::new(wanted),
                seen: frame,
            });
            // One that failed is tried again when it comes back into sight.
            if held.fetch.failed().is_some() && held.seen + 1 < frame {
                held.fetch = Fetch::new(wanted);
            }
            held.seen = frame;
            let within = across(sound, tile).intersection(area.x_range());
            if held.fetch.told().is_some() {
                self.draw(ui, area, sound, tile, within, colour);
                continue;
            }
            let stand_in = (1..=STAND_INS).find_map(|levels| {
                let mut known = tile.stand_ins(levels).filter(|tile| self.is_told(*tile));
                let first = known.next()?;
                Some(std::iter::once(first).chain(known).collect::<Vec<_>>())
            });
            for stand_in in stand_in.into_iter().flatten() {
                self.draw(ui, area, sound, stand_in, within, colour);
            }
        }
        tiles
            .map(tile)
            .find_map(|tile| self.tiles.get(&tile)?.fetch.failed())
    }

    fn is_told(&self, tile: Tile) -> bool {
        (self.tiles.get(&tile)).is_some_and(|held| held.fetch.told().is_some())
    }

    /// Draws what `tile` has `within` that much of `area`.
    fn draw(
        &mut self,
        ui: &Ui,
        area: Rect,
        sound: Placed,
        tile: Tile,
        within: Rangef,
        colour: egui::Color32,
    ) {
        let Some(held) = self.tiles.get_mut(&tile) else {
            return;
        };
        held.seen = self.frame;
        let across = across(sound, tile);
        let within = across.intersection(within);
        if let Some(waveform) = held.fetch.told()
            && within.span() > 0.0
        {
            let whole = Rect::from_min_max(
                pos2(across.min, area.top()),
                pos2(across.max, area.bottom()),
            );
            ui.painter().add(drawn(waveform, whole, within, colour));
        }
    }

    /// Asks the engine, through `ask`, for what is in sight and isn't there,
    /// and forgets what has long been out of it.
    pub(crate) fn sync(&mut self, project: ProjectId, ask: &mut dyn FnMut(Command) -> Ticket) {
        for held in self.tiles.values_mut() {
            if held.seen == self.frame {
                held.fetch.sync(project, ask);
            }
        }
        if self.tiles.len() > KEPT {
            let mut seen: Vec<_> = self.tiles.values().map(|held| held.seen).collect();
            seen.sort_unstable_by(|a, b| b.cmp(a));
            let oldest = seen[KEPT];
            self.tiles
                .retain(|_, held| held.seen > oldest || held.seen == self.frame);
        }
    }

    /// Takes in the answer to `ticket`, and says whether that was its own.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        (self.tiles.values_mut()).any(|held| held.fetch.answered(ticket, result))
    }

    pub(crate) fn event(&mut self, event: &Event) {
        for held in self.tiles.values_mut() {
            held.fetch.event(event);
        }
    }
}

/// Where `tile` lies on screen.
fn across(sound: Placed, tile: Tile) -> Rangef {
    let x = |index: f64| {
        let seconds = index * f64::from(POINTS) / f64::from(tile.detail);
        sound.scale.x_of(seconds)
    };
    let index = f64::from(tile.index);
    Rangef::new(x(index), x(index + 1.0))
}

#[cfg(test)]
mod tests {
    use studio_core::Waveform;

    use super::*;
    use crate::snap::seconds;

    const PROJECT: ProjectId = ProjectId(1);
    const SOUND: AssetId = AssetId(2);

    /// The sound, from 0 on.
    fn placed(pixels_per_second: f32) -> Placed {
        Placed {
            asset: SOUND,
            scale: Scale {
                left: 0.0,
                pixels_per_second,
            },
        }
    }

    /// Draws a sound that starts at 0 where `x` says, and returns the stretches
    /// that are then asked for, in seconds, with their tickets.
    fn seen(
        waveforms: &mut Waveforms,
        ui: &Ui,
        x: std::ops::Range<f32>,
        zoom: f32,
    ) -> Vec<(f64, f64, Ticket)> {
        let area = Rect::from_min_max(pos2(x.start, 0.0), pos2(x.end, 40.0));
        let sound = placed(zoom);
        waveforms.begin();
        assert_eq!(waveforms.show(ui, area, sound), None);
        let first = waveforms.frame * 100;
        let mut asked = Vec::new();
        waveforms.sync(PROJECT, &mut |command| {
            let Command::GetWaveform { range, .. } = command else {
                panic!("asked for {command:?}");
            };
            let ticket = Ticket(first + asked.len() as u64);
            asked.push((seconds(range.start), seconds(range.end), ticket));
            ticket
        });
        asked.sort_by(|a, b| a.0.total_cmp(&b.0));
        asked
    }

    fn tell(waveforms: &mut Waveforms, asked: &[(f64, f64, Ticket)]) {
        for &(_, _, ticket) in asked {
            let reply = Reply::Waveform {
                asset: SOUND,
                waveform: Waveform {
                    channels: vec![vec![[-0.5, 0.5]; POINTS as usize]],
                },
            };
            assert!(waveforms.answered(ticket, &Ok(reply)));
        }
    }

    fn stretches(asked: &[(f64, f64, Ticket)]) -> Vec<(f64, f64)> {
        asked.iter().map(|&(start, end, _)| (start, end)).collect()
    }

    /// How many meshes `ui` was told to paint since the last time.
    fn painted(ui: &Ui) -> usize {
        let mut count = 0;
        ui.ctx().graphics_mut(|graphics| {
            let layer = graphics.entry(ui.layer_id());
            count = layer
                .all_entries()
                .filter(|clipped| matches!(clipped.shape, egui::Shape::Mesh(_)))
                .count();
            *layer = egui::layers::PaintList::default();
        });
        count
    }

    #[test]
    fn only_what_comes_into_sight_is_asked_for_and_only_once() {
        egui::__run_test_ui(|ui| {
            let mut waveforms = Waveforms::default();

            // 128 points a second: 4 s a tile.
            let first = seen(&mut waveforms, ui, 1000.0..1500.0, 128.0);
            assert_eq!(stretches(&first), [(4.0, 8.0), (8.0, 12.0)]);
            tell(&mut waveforms, &first);

            assert_eq!(seen(&mut waveforms, ui, 1000.0..1500.0, 128.0), []);
            let next = seen(&mut waveforms, ui, 1100.0..1600.0, 128.0);
            assert_eq!(stretches(&next), [(12.0, 16.0)]);
            assert_eq!(seen(&mut waveforms, ui, 600.0..900.0, 128.0), []);
        });
    }

    #[test]
    fn zooming_in_keeps_showing_what_is_there_until_the_finer_one_is() {
        egui::__run_test_ui(|ui| {
            let mut waveforms = Waveforms::default();
            let coarse = seen(&mut waveforms, ui, 0.0..500.0, 128.0);
            tell(&mut waveforms, &coarse);
            painted(ui);

            let fine = seen(&mut waveforms, ui, 0.0..500.0, 256.0);

            assert_eq!(stretches(&fine), [(0.0, 2.0)]);
            assert_eq!(painted(ui), 1);

            let coarser = seen(&mut waveforms, ui, 0.0..250.0, 64.0);
            assert_eq!(stretches(&coarser), [(0.0, 8.0)]);
            assert_eq!(painted(ui), 1);
        });
    }

    #[test]
    fn what_has_long_been_out_of_sight_is_forgotten() {
        egui::__run_test_ui(|ui| {
            let mut waveforms = Waveforms::default();
            for step in 0..KEPT + 10 {
                let x = step as f32 * POINTS as f32 + 1.0;
                let asked = seen(&mut waveforms, ui, x..x + 100.0, 128.0);
                assert_eq!(asked.len(), 1);
                tell(&mut waveforms, &asked);
            }

            assert!(waveforms.tiles.len() <= KEPT);
            assert_eq!(seen(&mut waveforms, ui, 1.0..101.0, 128.0).len(), 1);
        });
    }

    #[test]
    fn why_a_sound_cannot_be_drawn_is_told() {
        egui::__run_test_ui(|ui| {
            let mut waveforms = Waveforms::default();
            let asked = seen(&mut waveforms, ui, 0.0..100.0, 128.0);
            let silent = Error::AssetIsSilent { asset: SOUND };
            waveforms.answered(asked[0].2, &Err(silent));

            let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 40.0));
            waveforms.begin();
            assert!(waveforms.show(ui, area, placed(128.0)).is_some());

            // Out of sight for a frame, and back.
            waveforms.begin();
            assert_eq!(seen(&mut waveforms, ui, 0.0..100.0, 128.0).len(), 1);
        });
    }
}
