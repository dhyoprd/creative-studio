//! The waveform of a sound, as the engine tells it. A [`Fetch`] gets one
//! stretch of one; a [`WaveformView`] asks for the stretch and the number of
//! points it has room for, and keeps showing the last one it had of that sound
//! until the answer is there.

use egui::{Color32, Mesh, Rangef, Rect, Shape, Ui, pos2};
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
pub(crate) struct Wanted {
    pub(crate) asset: AssetId,
    pub(crate) range: TimeRange,
    pub(crate) points: u32,
}

/// One waveform, asked for until the engine tells it.
#[derive(Debug)]
pub(crate) struct Fetch {
    wanted: Wanted,
    answer: Answer,
    /// It was asked for once more after it failed.
    is_retried: bool,
}

#[derive(Debug)]
enum Answer {
    /// To be asked for.
    Due,
    Asked {
        ticket: Ticket,
        /// Whether the engine said since then that there is one now.
        is_ready: bool,
    },
    /// The engine makes it, and says when it is there.
    Pending,
    Told(Waveform),
    Failed(String),
}

impl Fetch {
    pub(crate) fn new(wanted: Wanted) -> Fetch {
        Fetch {
            wanted,
            answer: Answer::Due,
            is_retried: false,
        }
    }

    /// The waveform, once the engine has told it.
    pub(crate) fn told(&self) -> Option<&Waveform> {
        match &self.answer {
            Answer::Told(waveform) => Some(waveform),
            _ => None,
        }
    }

    /// Why there is none.
    pub(crate) fn failed(&self) -> Option<&str> {
        match &self.answer {
            Answer::Failed(why) => Some(why),
            _ => None,
        }
    }

    /// Asks the engine for it, through `ask`, if that is due.
    pub(crate) fn sync(&mut self, project: ProjectId, ask: &mut dyn FnMut(Command) -> Ticket) {
        if matches!(self.answer, Answer::Due) {
            let ticket = ask(Command::GetWaveform {
                project,
                asset: self.wanted.asset,
                range: self.wanted.range,
                points: self.wanted.points,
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
            Ok(Reply::Waveform { waveform, .. }) => Answer::Told(waveform.clone()),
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
        if self.wanted.asset != *asset {
            return;
        }
        match &mut self.answer {
            Answer::Asked { is_ready, .. } => *is_ready = true,
            Answer::Pending => self.answer = Answer::Due,
            // Another request for the same sound made the engine try again.
            Answer::Failed(_) if !self.is_retried => {
                self.is_retried = true;
                self.answer = Answer::Due;
            }
            Answer::Due | Answer::Told(_) | Answer::Failed(_) => {}
        }
    }
}

/// One place where a waveform shows.
#[derive(Debug, Default)]
pub(crate) struct WaveformView {
    fetch: Option<Fetch>,
    /// The one it had before that, and what it is of.
    last: Option<(Wanted, Waveform)>,
}

impl WaveformView {
    /// Asks the engine, through `ask`, for what was last shown, if it isn't
    /// there.
    pub(crate) fn sync(&mut self, project: ProjectId, ask: &mut dyn FnMut(Command) -> Ticket) {
        if let Some(fetch) = &mut self.fetch {
            fetch.sync(project, ask);
        }
    }

    /// Takes in the answer to `ticket`, and says whether that was its own.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        (self.fetch.as_mut()).is_some_and(|fetch| fetch.answered(ticket, result))
    }

    pub(crate) fn event(&mut self, event: &Event) {
        if let Some(fetch) = &mut self.fetch {
            fetch.event(event);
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
        if let Some(old) = self.fetch.take_if(|fetch| fetch.wanted != wanted)
            && let Answer::Told(waveform) = old.answer
        {
            self.last = Some((old.wanted, waveform));
        }
        let fetch = self.fetch.get_or_insert_with(|| Fetch::new(wanted));
        let last = || {
            let (of, waveform) = self.last.as_ref()?;
            (of.asset == asset && of.range == range).then_some(waveform)
        };
        if let Some(waveform) = fetch.told().or_else(last) {
            let colour = ui.visuals().widgets.inactive.fg_stroke.color;
            ui.painter()
                .add(drawn(waveform, area, area.x_range(), colour));
            return;
        }
        let (text, colour) = match fetch.failed() {
            Some(why) => (why, legible::warning(ui.visuals())),
            None => ("Making the waveform…", ui.visuals().weak_text_color()),
        };
        let text = egui::RichText::new(text).color(colour);
        ui.put(area, egui::Label::new(text).selectable(false));
    }
}

/// The part `within` of `waveform` across `area`, each channel in a row of its
/// own.
pub(crate) fn drawn(waveform: &Waveform, area: Rect, within: Rangef, colour: Color32) -> Shape {
    let mut mesh = Mesh::default();
    let height = area.height() / waveform.channels.len().max(1) as f32;
    for (row, points) in waveform.channels.iter().enumerate() {
        let middle = area.top() + height * (row as f32 + 0.5);
        let width = area.width() / points.len().max(1) as f32;
        // Those before and after it are not looked at.
        let before = ((within.min - area.left()) / width).floor().max(0.0) as usize;
        let until = ((within.max - area.left()) / width).ceil().max(0.0) as usize;
        let shown = points.iter().enumerate().take(until).skip(before);
        for (index, &[lowest, highest]) in shown {
            let left = area.left() + width * index as f32;
            let y = |value: f32| middle - value.clamp(-1.0, 1.0) * height * 0.48;
            // Silence is a line.
            let (top, bottom) = (y(highest) - 0.5, y(lowest) + 0.5);
            let bar = Rect::from_min_max(
                pos2(within.clamp(left), top),
                pos2(within.clamp(left + width), bottom),
            );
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

    fn fetch() -> Fetch {
        Fetch::new(Wanted {
            asset: ASSET,
            range: TimeRange {
                start: Rational::ZERO,
                end: Rational::whole(1),
            },
            points: 64,
        })
    }

    /// Whether it asks, and with which ticket.
    fn asks(fetch: &mut Fetch, ticket: u64) -> bool {
        let mut asked = false;
        fetch.sync(PROJECT, &mut |_| {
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
        let mut fetch = fetch();
        assert!(asks(&mut fetch, 1));
        assert!(!asks(&mut fetch, 2));

        assert!(!fetch.answered(Ticket(7), &PENDING));
        assert!(fetch.answered(Ticket(1), &PENDING));
        assert!(!asks(&mut fetch, 2));
        fetch.event(&READY);

        assert!(asks(&mut fetch, 2));
    }

    /// One of several requests for a sound is told that it failed, and the next
    /// one makes the engine try again.
    #[test]
    fn one_that_failed_is_asked_for_once_more_when_the_sound_is_there() {
        let mut fetch = fetch();
        let failed = Err(Error::AssetIsSilent { asset: ASSET });
        for ticket in [1, 2] {
            assert!(asks(&mut fetch, ticket));
            fetch.answered(Ticket(ticket), &failed);
            assert!(!asks(&mut fetch, 7));
            fetch.event(&READY);
        }

        assert!(!asks(&mut fetch, 3));
        assert!(fetch.failed().is_some());
    }

    /// The answer comes on another way than the event.
    #[test]
    fn one_that_is_there_before_the_answer_came_is_asked_for_again_too() {
        let mut fetch = fetch();
        assert!(asks(&mut fetch, 1));

        fetch.event(&READY);
        fetch.answered(Ticket(1), &PENDING);

        assert!(asks(&mut fetch, 2));
    }

    #[test]
    fn each_channel_has_a_row_of_bars_from_its_lowest_to_its_highest_value() {
        let waveform = Waveform {
            channels: vec![vec![[-1.0, 1.0], [0.0, 0.0]], vec![[0.0, 0.5], [0.0, 0.0]]],
        };
        let area = Rect::from_min_max(pos2(10.0, 0.0), pos2(20.0, 100.0));

        let Shape::Mesh(mesh) = drawn(&waveform, area, area.x_range(), Color32::RED) else {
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

    #[test]
    fn only_the_part_that_is_seen_is_drawn() {
        let waveform = Waveform {
            channels: vec![vec![[0.0, 0.0]; 10]],
        };
        let area = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 10.0));

        let Shape::Mesh(mesh) = drawn(&waveform, area, Rangef::new(25.0, 50.0), Color32::RED)
        else {
            panic!("expected one mesh");
        };

        let bars = mesh
            .vertices
            .chunks(4)
            .map(|bar| (bar[0].pos.x, bar[3].pos.x));
        let expected = [(25.0, 30.0), (30.0, 40.0), (40.0, 50.0)];
        assert_eq!(Vec::from_iter(bars), expected);
    }
}
