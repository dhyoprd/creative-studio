//! Small pictures of each rendered pass of a Render Set Node in the Inspector,
//! played paused through `PlaybackSource::NodeOutput` while that Node is selected.

use std::collections::BTreeMap;

use egui::{Color32, Rect, RichText, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use studio_core::api::{Command, Reply};
use studio_core::{
    CacheKey, Error, FrameStreamId, NodeId, Owner, PlaybackSource, PortRef, ProjectId, Rational,
};

use crate::client::Ticket;
use crate::viewport::Viewport;

/// Width and height of each pass thumbnail in points.
const THUMB_WIDTH: f32 = 112.0;
const THUMB_HEIGHT: f32 = 64.0;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PassKey {
    owner: Owner,
    node: NodeId,
    key: CacheKey,
    port: String,
}

#[derive(Debug)]
enum State {
    Asked { ticket: Ticket },
    Playing { stream: FrameStreamId, shown: bool },
    Failed { why: String },
}

/// Manages paused playback streams for whichever Render Set passes the Inspector
/// showed in the current frame.
#[derive(Debug, Default)]
pub(crate) struct PassPictures {
    wanted: Vec<PassKey>,
    streams: BTreeMap<PassKey, State>,
}

impl PassPictures {
    /// Draws a small picture for every cached pass of `node` (in `ports` order)
    /// and records them as wanted for this frame.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        owner: Owner,
        node: NodeId,
        key: CacheKey,
        ports: &[String],
        viewport: &mut Viewport,
    ) {
        if ports.is_empty() {
            return;
        }
        ui.separator();
        ui.label(RichText::new("Rendered passes").strong());
        ui.horizontal_wrapped(|ui| {
            for port in ports {
                let pass_key = PassKey {
                    owner,
                    node,
                    key,
                    port: port.clone(),
                };
                self.wanted.push(pass_key.clone());
                let title = pass_title(port);
                ui.vertical(|ui| {
                    let size = vec2(THUMB_WIDTH, THUMB_HEIGHT);
                    let (area, response) = ui.allocate_exact_size(size, Sense::hover());
                    let label = format!("{title} pass thumbnail");
                    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, label.clone()));
                    let frame = match self.streams.get(&pass_key) {
                        Some(State::Playing { stream, .. }) => viewport.latest(*stream),
                        _ => None,
                    };
                    ui.painter().rect_filled(area, 2.0, Color32::BLACK);
                    if let Some((texture, frame_size)) = frame {
                        let fitted = fit_in(area, frame_size);
                        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        ui.painter_at(area)
                            .image(texture, fitted, whole, Color32::WHITE);
                    }
                    if let Some(State::Failed { why }) = self.streams.get(&pass_key) {
                        response.on_hover_text(why);
                    }
                    ui.small(title);
                });
            }
        });
    }

    /// Streams currently held open, so the viewport texture registry keeps them.
    pub(crate) fn held(&self) -> impl Iterator<Item = FrameStreamId> + '_ {
        self.streams.values().filter_map(|state| match state {
            State::Playing { stream, .. } => Some(*stream),
            _ => None,
        })
    }

    /// Syncs playback streams with the passes shown in the last frame.
    pub(crate) fn sync(
        &mut self,
        project: ProjectId,
        is_showing: impl Fn(FrameStreamId) -> bool,
        ask: &mut dyn FnMut(Command) -> Ticket,
    ) {
        let wanted = std::mem::take(&mut self.wanted);
        let mut to_stop = Vec::new();
        self.streams.retain(|key, state| {
            let still_wanted = wanted.contains(key);
            match state {
                State::Asked { .. } => true,
                State::Playing { stream, shown } => {
                    let is_there = is_showing(*stream);
                    let is_lost = *shown && !is_there;
                    *shown |= is_there;
                    if still_wanted && !is_lost {
                        return true;
                    }
                    to_stop.push(*stream);
                    false
                }
                State::Failed { .. } => still_wanted,
            }
        });
        for stream in to_stop {
            ask(Command::StopPlayback { project, stream });
        }
        for key in wanted {
            if self.streams.contains_key(&key) {
                continue;
            }
            let ticket = ask(Command::StartPlayback {
                project,
                source: PlaybackSource::NodeOutput {
                    owner: key.owner,
                    output: PortRef::new(key.node, &key.port),
                },
                start: Rational::ZERO,
                range: None,
                looping: false,
                paused: true,
            });
            self.streams.insert(key, State::Asked { ticket });
        }
    }

    /// Handles a reply to an aside request if it belongs to a pass thumbnail.
    pub(crate) fn answered(&mut self, ticket: Ticket, result: &Result<Reply, Error>) -> bool {
        let found = self.streams.iter().find_map(|(key, state)| match state {
            State::Asked { ticket: own } if *own == ticket => Some(key.clone()),
            _ => None,
        });
        let Some(key) = found else {
            return false;
        };
        match result {
            Ok(Reply::PlaybackStarted { stream }) => {
                self.streams.insert(
                    key,
                    State::Playing {
                        stream: *stream,
                        shown: false,
                    },
                );
            }
            Ok(_) => {
                self.streams.remove(&key);
            }
            Err(error) => {
                self.streams.insert(
                    key,
                    State::Failed {
                        why: error.to_string(),
                    },
                );
            }
        }
        true
    }
}

fn fit_in(room: Rect, frame_size: egui::Vec2) -> Rect {
    if frame_size.x <= 0.0 || frame_size.y <= 0.0 {
        return room;
    }
    let aspect = frame_size.x / frame_size.y;
    let size = if room.width() / room.height() > aspect {
        vec2(room.height() * aspect, room.height())
    } else {
        vec2(room.width(), room.width() / aspect)
    };
    Rect::from_center_size(room.center(), size)
}

fn pass_title(port: &str) -> String {
    match port {
        "ids" => "IDs".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        }
    }
}
