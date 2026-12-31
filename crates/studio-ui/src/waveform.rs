//! The waveform of a sound, as the engine tells it. A view asks for the
//! stretch and the number of points it has room for, and keeps showing the last
//! one it had of that sound until the answer is there.

use egui::{Color32, Mesh, Rect, Shape, Ui, pos2};
use studio_core::api::{Command, Event, Reply};
use studio_core::{AssetId, Error, ProjectId, TimeRange, Waveform};

use crate::client::Ticket;
use crate::legible;
use crate::words::sentence;

/// Points are asked for in steps of this many, so that a panel that is being
/// made wider doesn't ask all the time.
const STEP: u32 = 64;

/// What a view wants to see.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Wanted {
    asset: AssetId,
    range: TimeRange,
    points: u32,
}

/// One place where a waveform shows.
#[derive(Debug, Default)]
pub(crate) struct WaveformView {
    wanted: Option<Wanted>,
    answer: Answer,
    /// The last one the engine told, and what it is of.
    last: Option<(Wanted, Waveform)>,
}

#[derive(Debug, Default)]
enum Answer {
    /// To be asked for.
    #[default]
    Due,
    Asked {
        ticket: Ticket,
        /// Whether the engine said since then that there is one now.
        is_ready: bool,
    },
    /// The engine makes it, and says when it is there.
    Pending,
    Told,
    Failed(String),
}

impl WaveformView {
    /// Asks the engine, through `ask`, for what was last shown, if it isn't
    /// there.
    pub(crate) fn sync(&mut self, project: ProjectId, ask: &mut dyn FnMut(Command) -> Ticket) {
        if let Some(wanted) = self.wanted
            && matches!(self.answer, Answer::Due)
        {
            let ticket = ask(Command::GetWaveform {
                project,
                asset: wanted.asset,
                range: wanted.range,
                points: wanted.points,
            });
            self.answer = Answer::Asked {
                ticket,
                is_ready: false,
            };
        }
    }

    /// Takes in the answer to `ticket`, and says whether that was its own.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        let is_ready = match self.answer {
            Answer::Asked {
                ticket: own,
                is_ready,
            } if own == ticket => is_ready,
            _ => return false,
        };
        self.answer = match result {
            Ok(Reply::Waveform { waveform, .. }) => {
                self.last = self.wanted.map(|wanted| (wanted, waveform.clone()));
                Answer::Told
            }
            Ok(_) if is_ready => Answer::Due,
            Ok(_) => Answer::Pending,
            Err(error) => Answer::Failed(sentence(&error.to_string())),
        };
        true
    }

    pub(crate) fn event(&mut self, event: &Event) {
        let Event::WaveformReady { asset, .. } = event else {
            return;
        };
        if self.wanted.is_none_or(|wanted| wanted.asset != *asset) {
            return;
        }
        match &mut self.answer {
            Answer::Asked { is_ready, .. } => *is_ready = true,
            Answer::Pending => self.answer = Answer::Due,
            Answer::Due | Answer::Told | Answer::Failed(_) => {}
        }
    }

    /// Draws what the sound of `asset` looks like over `range` across `area`,
    /// or says why it doesn't.
    pub(crate) fn show(&mut self, ui: &mut Ui, area: Rect, asset: AssetId, range: TimeRange) {
        let pixels = (area.width() * ui.pixels_per_point()).max(1.0) as u32;
        let wanted = Wanted {
            asset,
            range,
            points: pixels.next_multiple_of(STEP),
        };
        if self.wanted != Some(wanted) {
            self.wanted = Some(wanted);
            self.answer = Answer::Due;
        }
        let of_it = |(of, _): &&(Wanted, Waveform)| of.asset == asset && of.range == range;
        if let Some((_, waveform)) = self.last.as_ref().filter(of_it) {
            let colour = ui.visuals().widgets.inactive.fg_stroke.color;
            ui.painter().add(drawn(waveform, area, colour));
            return;
        }
        let (text, colour) = match &self.answer {
            Answer::Failed(why) => (why.as_str(), legible::warning(ui.visuals())),
            _ => ("Making the waveform…", ui.visuals().weak_text_color()),
        };
        let text = egui::RichText::new(text).color(colour);
        ui.put(area, egui::Label::new(text).selectable(false));
    }
}

/// `waveform` across `area`, each channel in a row of its own.
fn drawn(waveform: &Waveform, area: Rect, colour: Color32) -> Shape {
    let mut mesh = Mesh::default();
    let height = area.height() / waveform.channels.len().max(1) as f32;
    for (row, points) in waveform.channels.iter().enumerate() {
        let middle = area.top() + height * (row as f32 + 0.5);
        let width = area.width() / points.len().max(1) as f32;
        for (index, &[lowest, highest]) in points.iter().enumerate() {
            let left = area.left() + width * index as f32;
            let y = |value: f32| middle - value.clamp(-1.0, 1.0) * height * 0.48;
            // Silence is a line.
            let (top, bottom) = (y(highest) - 0.5, y(lowest) + 0.5);
            let bar = Rect::from_min_max(pos2(left, top), pos2(left + width, bottom));
            mesh.add_colored_rect(bar, colour);
        }
    }
    Shape::mesh(mesh)
}

#[cfg(test)]
mod tests {
    use studio_core::Rational;

    use super::*;

    const PROJECT: ProjectId = ProjectId(1);
    const ASSET: AssetId = AssetId(2);

    fn view() -> WaveformView {
        let end = Rational::whole(1);
        WaveformView {
            wanted: Some(Wanted {
                asset: ASSET,
                range: TimeRange {
                    start: Rational::ZERO,
                    end,
                },
                points: 64,
            }),
            ..WaveformView::default()
        }
    }

    /// Whether it asks, and with which ticket.
    fn asks(view: &mut WaveformView, ticket: u64) -> bool {
        let mut asked = false;
        view.sync(PROJECT, &mut |_| {
            asked = true;
            Ticket(ticket)
        });
        asked
    }

    const READY: Event = Event::WaveformReady {
        project: PROJECT,
        asset: ASSET,
    };
    const PENDING: Result<Reply, Error> = Ok(Reply::WaveformPending { asset: ASSET });

    #[test]
    fn one_that_is_being_made_is_asked_for_again_once_it_is_there() {
        let mut view = view();
        assert!(asks(&mut view, 1));
        assert!(!asks(&mut view, 2));

        assert!(!view.answered(Ticket(7), &PENDING));
        assert!(view.answered(Ticket(1), &PENDING));
        assert!(!asks(&mut view, 2));
        view.event(&READY);

        assert!(asks(&mut view, 2));
    }

    /// The answer comes on another way than the event.
    #[test]
    fn one_that_is_there_before_the_answer_came_is_asked_for_again_too() {
        let mut view = view();
        assert!(asks(&mut view, 1));

        view.event(&READY);
        view.answered(Ticket(1), &PENDING);

        assert!(asks(&mut view, 2));
    }

    #[test]
    fn each_channel_has_a_row_of_bars_from_its_lowest_to_its_highest_value() {
        let waveform = Waveform {
            channels: vec![vec![[-1.0, 1.0], [0.0, 0.0]], vec![[0.0, 0.5], [0.0, 0.0]]],
        };
        let area = Rect::from_min_max(pos2(10.0, 0.0), pos2(20.0, 100.0));

        let Shape::Mesh(mesh) = drawn(&waveform, area, Color32::RED) else {
            panic!("expected one mesh");
        };

        let bars = mesh.vertices.chunks(4).map(|bar| (bar[0].pos, bar[3].pos));
        let expected = [
            (pos2(10.0, 0.5), pos2(15.0, 49.5)),
            (pos2(15.0, 24.5), pos2(20.0, 25.5)),
            (pos2(10.0, 62.5), pos2(15.0, 75.5)),
            (pos2(15.0, 74.5), pos2(20.0, 75.5)),
        ];
        assert_eq!(Vec::from_iter(bars), expected);
    }
}
