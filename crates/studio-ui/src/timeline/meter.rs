//! How loud the Timeline is on each master channel while it plays. A channel
//! that went over full scale stays marked, in a word, until the user clears it.

use egui::{Rect, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use studio_core::api::Event;
use studio_core::{FrameStreamId, SoundLevel, SoundLevels};

use crate::{decibels, legible};

/// The size of both bars together, in points.
const SIZE: egui::Vec2 = vec2(120.0, 14.0);
/// The lowest level that shows, in decibels under full scale.
const FLOOR: f32 = 60.0;

#[derive(Debug, Default)]
pub(crate) struct Meter {
    /// What was last told. `None` while nothing plays, or nothing is heard.
    levels: Option<SoundLevels>,
    was_over: Sides,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Sides {
    left: bool,
    right: bool,
}

impl Sides {
    /// Which they are, in words.
    fn name(self) -> Option<&'static str> {
        match (self.left, self.right) {
            (true, true) => Some("left and right"),
            (true, false) => Some("left"),
            (false, true) => Some("right"),
            (false, false) => None,
        }
    }
}

impl Meter {
    /// Takes in what an event says of the playback of the Timeline, which is on
    /// `timeline`.
    pub(crate) fn event(&mut self, event: &Event, timeline: Option<FrameStreamId>) {
        match event {
            Event::PlaybackPosition { stream, levels, .. } if timeline == Some(*stream) => {
                self.heard(*levels);
            }
            Event::PlaybackPaused { stream, .. } | Event::PlaybackStopped { stream, .. }
                if timeline == Some(*stream) =>
            {
                self.rest();
            }
            _ => {}
        }
    }

    /// Nothing plays any more.
    pub(crate) fn rest(&mut self) {
        self.levels = None;
    }

    /// Takes in the levels since the last time.
    fn heard(&mut self, levels: Option<SoundLevels>) {
        self.levels = levels;
        if let Some(SoundLevels { left, right }) = levels {
            self.was_over.left |= left.is_over;
            self.was_over.right |= right.is_over;
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui) {
        let (area, response) = ui.allocate_exact_size(SIZE, Sense::hover());
        let channels = self.levels.map(|levels| [levels.left, levels.right]);
        for row in 0..2 {
            let top = area.top() + row as f32 * (SIZE.y / 2.0);
            let bar = Rect::from_min_size(pos2(area.left(), top), vec2(SIZE.x, SIZE.y / 2.0 - 1.0));
            ui.painter()
                .rect_filled(bar, 1.0, ui.visuals().extreme_bg_color);
            let reach = channels.map_or(0.0, |channels| reach(channels[row]));
            let filled = bar.with_max_x(bar.left() + reach * bar.width());
            ui.painter()
                .rect_filled(filled, 1.0, ui.visuals().widgets.inactive.fg_stroke.color);
        }
        let name = match channels {
            Some([left, right]) => format!("Level: left {}, right {}", level(left), level(right)),
            None => "Level: nothing is heard".to_owned(),
        };
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &name));
        response.on_hover_text(&name);
        if let Some(sides) = self.was_over.name() {
            let colour = legible::warning(ui.visuals());
            let text = egui::RichText::new(format!("Over: {sides}")).color(colour);
            let clear = ui.button(text).on_hover_text(
                "The sound went over full scale, where it is cut off. Click to clear this",
            );
            let name = format!("Clear over full scale: {sides}");
            clear.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
            if clear.clicked() {
                self.was_over = Sides::default();
            }
        }
    }
}

/// How much of its bar `level` fills, from 0 to 1.
fn reach(level: SoundLevel) -> f32 {
    decibels::of_peak(level.peak).map_or(0.0, |level| (1.0 + level / FLOOR).clamp(0.0, 1.0))
}

/// `level` in words.
fn level(level: SoundLevel) -> String {
    match decibels::of_peak(level.peak) {
        Some(level) => format!("{level:.1} dB"),
        None => "silent".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(left: f32, right: f32) -> Option<SoundLevels> {
        Some(SoundLevels {
            left: SoundLevel::of(left),
            right: SoundLevel::of(right),
        })
    }

    #[test]
    fn a_channel_that_went_over_stays_marked() {
        let mut meter = Meter::default();
        meter.heard(levels(1.0, 0.5));
        assert_eq!(meter.was_over.name(), None);

        meter.heard(levels(0.5, 1.01));
        meter.heard(levels(0.5, 0.5));
        meter.heard(None);
        assert_eq!(meter.was_over.name(), Some("right"));
        meter.heard(levels(2.0, 0.0));
        assert_eq!(meter.was_over.name(), Some("left and right"));
    }

    #[test]
    fn a_bar_is_full_at_full_scale_and_empty_60_db_under_it() {
        let reaches = [0.0, 0.001, 0.1, 1.0, 4.0].map(|peak| reach(SoundLevel::of(peak)));
        for (reach, expected) in reaches.into_iter().zip([0.0, 0.0, 2.0 / 3.0, 1.0, 1.0]) {
            assert!((reach - expected).abs() < 1e-5, "{reach} for {expected}");
        }
    }
}
