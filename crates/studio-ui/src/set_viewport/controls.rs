//! The row under the strip: a menu that adds Camera Moves, one that resets
//! the camera or copies another Shot's, and what can't be done to a key.

use egui::containers::menu::{MenuButton, MenuConfig};
use egui::{Button, DragValue, PopupCloseBehavior, ScrollArea, Ui};
use studio_core::{
    CameraMove, CameraPath, EditRate, Millionths, MoveDirection, Project, Rational, ShotId,
};

use super::edit::{Change, Edit};
use super::strip::deleted;
use crate::legible;
use crate::snap::{frame, seconds};

/// One of the seven Moves, either way.
struct Kind {
    name: &'static str,
    ways: [(&'static str, MoveDirection); 2],
    /// How far it goes until the user says otherwise, and what that is in.
    amount: f64,
    unit: &'static str,
    /// The least and the most it goes.
    reach: (f64, f64),
}

const DEGREES: (f64, f64) = (0.1, 3_600.0);
const METRES: (f64, f64) = (0.01, 1_000.0);
const TIMES: (f64, f64) = (1.01, 100.0);

const KINDS: [Kind; 7] = {
    use MoveDirection::*;
    [
        Kind {
            name: "Pan",
            ways: [("Left", PanLeft), ("Right", PanRight)],
            amount: 45.0,
            unit: "°",
            reach: DEGREES,
        },
        Kind {
            name: "Tilt",
            ways: [("Up", TiltUp), ("Down", TiltDown)],
            amount: 15.0,
            unit: "°",
            reach: DEGREES,
        },
        Kind {
            name: "Roll",
            ways: [
                ("Clockwise", RollClockwise),
                ("Counterclockwise", RollCounterclockwise),
            ],
            amount: 10.0,
            unit: "°",
            reach: DEGREES,
        },
        Kind {
            name: "Dolly",
            ways: [("In", DollyIn), ("Out", DollyOut)],
            amount: 1.0,
            unit: " m",
            reach: METRES,
        },
        Kind {
            name: "Truck",
            ways: [("Left", TruckLeft), ("Right", TruckRight)],
            amount: 1.0,
            unit: " m",
            reach: METRES,
        },
        Kind {
            name: "Pedestal",
            ways: [("Up", PedestalUp), ("Down", PedestalDown)],
            amount: 0.5,
            unit: " m",
            reach: METRES,
        },
        Kind {
            name: "Zoom",
            ways: [("In", ZoomIn), ("Out", ZoomOut)],
            amount: 1.5,
            unit: "×",
            reach: TIMES,
        },
    ]
};

/// How long a Move takes until the user says otherwise, in seconds.
const LASTS: i64 = 3;

/// The Move that the menu would add.
#[derive(Debug, Clone, Copy)]
pub(super) struct MoveForm {
    kind: usize,
    way: usize,
    amount: f64,
    /// The playhead's when the menu opened, until the user says otherwise.
    start: Option<Rational>,
    lasts: Rational,
}

impl Default for MoveForm {
    fn default() -> MoveForm {
        MoveForm {
            kind: 0,
            way: 0,
            amount: KINDS[0].amount,
            start: None,
            lasts: Rational::whole(LASTS),
        }
    }
}

impl MoveForm {
    /// Shows the menu, and returns the Move that the user adds to `path`.
    fn show(
        &mut self,
        ui: &mut Ui,
        path: &CameraPath,
        playhead: Rational,
        rate: EditRate,
    ) -> Option<(CameraMove, CameraPath)> {
        let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        let menu = MenuButton::new("Add Move").config(config);
        let (_, inner) = menu.ui(ui, |ui| self.fields(ui, path, playhead, rate));
        let Some(inner) = inner else {
            self.start = None;
            return None;
        };
        inner.inner
    }

    fn fields(
        &mut self,
        ui: &mut Ui,
        path: &CameraPath,
        playhead: Rational,
        rate: EditRate,
    ) -> Option<(CameraMove, CameraPath)> {
        ui.horizontal(|ui| {
            for (index, kind) in KINDS.iter().enumerate() {
                if ui.selectable_label(self.kind == index, kind.name).clicked() {
                    self.kind = index;
                    self.way = 0;
                    self.amount = kind.amount;
                }
            }
        });
        let kind = &KINDS[self.kind];
        ui.horizontal(|ui| {
            for (index, (name, _)) in kind.ways.iter().enumerate() {
                if ui.selectable_label(self.way == index, *name).clicked() {
                    self.way = index;
                }
            }
            let label = ui.label("by");
            let (least, most) = kind.reach;
            let field = DragValue::new(&mut self.amount)
                .range(least..=most)
                .speed(kind.amount / 100.0)
                .max_decimals(2)
                .suffix(kind.unit);
            ui.add(field).labelled_by(label.id);
        });
        let start = self.start.get_or_insert(playhead);
        ui.horizontal(|ui| {
            time(ui, "from", start, Rational::ZERO, rate);
            time(ui, "for", &mut self.lasts, one_frame(rate), rate);
        });
        let end = start.checked_add(self.lasts);
        let made = Millionths::new(self.amount).zip(end).map(|(amount, end)| {
            let change = CameraMove {
                direction: kind.ways[self.way].1,
                amount,
                start: *start,
                end,
            };
            path.with_moves(&[change]).map(|path| (change, path))
        });
        if let Some(Err(problem)) = &made {
            ui.colored_label(legible::error(ui.visuals()), problem.to_string());
        }
        let made = made.and_then(Result::ok);
        let add = ui.add_enabled(made.is_some(), Button::new("Add"));
        if !add.clicked() {
            return None;
        }
        ui.close();
        made
    }
}

fn one_frame(rate: EditRate) -> Rational {
    frame(f64::from(rate.den()) / f64::from(rate.num()), rate).unwrap_or(Rational::whole(1))
}

/// A field for `value`, in seconds, which lands on Frames.
fn time(ui: &mut Ui, name: &str, value: &mut Rational, least: Rational, rate: EditRate) {
    let label = ui.label(name);
    let mut shown = seconds(*value);
    let field = DragValue::new(&mut shown)
        .range(seconds(least)..=86_400.0)
        .speed(0.02)
        .max_decimals(2)
        .suffix(" s");
    if ui.add(field).labelled_by(label.id).changed()
        && let Some(time) = frame(shown, rate)
    {
        *value = time.max(least);
    }
}

/// What the row did.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub(super) change: Option<Change>,
    /// Where it puts the playhead.
    pub(super) playhead: Option<Rational>,
}

/// Draws the row for the camera of `shot`, which is on `path`. `notice` says
/// why what the user tried last was refused.
pub(super) fn show(
    ui: &mut Ui,
    form: &mut MoveForm,
    (project, shot): (&Project, ShotId),
    path: &CameraPath,
    playhead: Rational,
    notice: Option<&str>,
) -> Outcome {
    let mut out = Outcome::default();
    ui.horizontal(|ui| {
        if let Some((change, path)) = form.show(ui, path, playhead, project.edit_rate) {
            // The next one starts where this one ends.
            out.playhead = Some(change.end);
            out.change = Some(Change {
                path,
                edit: Some(Edit::Moves(vec![change])),
            });
        }
        let is_key = path.keys().iter().any(|key| key.time == playhead);
        let (without, why) = match (is_key, deleted(path, playhead)) {
            (true, Ok(path)) => (Some(path), String::new()),
            (true, Err(why)) => (None, why),
            (false, _) => (None, "There is no key at the playhead".to_owned()),
        };
        let delete = ui.add_enabled(without.is_some(), Button::new("Delete Key"));
        if delete.on_disabled_hover_text(why).clicked() {
            out.change = without.map(Change::set);
        }
        ui.menu_button("Camera", |ui| {
            if ui.button("Reset").clicked() {
                out.change = Some(Change {
                    path: CameraPath::default(),
                    edit: Some(Edit::Reset),
                });
            }
            let others = || project.storyboard.shots().filter(|other| other.id != shot);
            ui.add_enabled_ui(others().next().is_some(), |ui| {
                ui.menu_button("Copy From", |ui| {
                    ScrollArea::vertical().show(ui, |ui| {
                        for other in others() {
                            if ui.button(&other.name).clicked() {
                                out.change = Some(Change::set(other.set.camera.clone()));
                            }
                        }
                    });
                });
            });
        });
        if let Some(notice) = notice {
            ui.colored_label(legible::warning(ui.visuals()), notice);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_has_every_direction_once() {
        let ways = KINDS.iter().flat_map(|kind| kind.ways);
        let mut found: Vec<_> = ways.map(|(_, direction)| direction).collect();
        found.sort();
        let mut all = MoveDirection::ALL.to_vec();
        all.sort();
        assert_eq!(found, all);
    }
}
