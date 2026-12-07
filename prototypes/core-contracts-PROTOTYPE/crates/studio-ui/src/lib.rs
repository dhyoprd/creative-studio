//! PROTOTYPE studio-ui: drives the engine only through commands/events (ADR-0002),
//! resolves frame-stream handles through studio-render's texture registry (ADR-0011),
//! and calls studio-agent directly only for non-mutating drafts (ADR-0003).
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use studio_core::api::{Command, EngineClient, Event};
use studio_core::ids::Revision;
use studio_core::Result;
use studio_render::TextureRegistry;

pub struct Workspace {
    pub client: EngineClient,
    pub events: Receiver<Event>,
    pub textures: Arc<TextureRegistry>,
    pub revision: Revision,
}

impl Workspace {
    pub fn send(&mut self, c: Command) -> Result<Revision> {
        self.client.call(c)
    }

    /// One egui frame's worth of event handling. Returns lines for the demo log.
    pub fn pump(&mut self) -> Vec<String> {
        let mut lines = vec![];
        while let Ok(e) = self.events.try_recv() {
            match &e {
                Event::Changed { revision, .. } => {
                    if revision.0 != self.revision.0 + 1 {
                        lines.push(format!("  ui: gap at {revision:?}, refetch snapshot"));
                    }
                    self.revision = *revision;
                }
                Event::Preview { node, stream, .. } => {
                    let tex = self.textures.resolve(*stream);
                    lines.push(format!("  ui: preview {node} stream {stream:?} -> egui TextureId {:?}", tex.map(|t| t.0)));
                    continue;
                }
                Event::PlaybackStarted { stream } => {
                    let tex = self.textures.resolve(*stream);
                    lines.push(format!("  ui: viewport shows playback stream {stream:?} -> texture {tex:?}"));
                    continue;
                }
                _ => {}
            }
            lines.push(format!("  event: {}", serde_like(&e)));
        }
        lines
    }

    /// Local, non-mutating drafting via studio-agent; applying it is commands.
    pub fn draft_and_apply(&mut self, shot: &str, line: &str) -> Result<()> {
        for c in studio_agent::draft_shot(shot, line) {
            self.send(c)?;
        }
        Ok(())
    }
}

fn serde_like(e: &Event) -> String {
    let s = format!("{e:?}");
    if s.len() > 150 { format!("{}…", &s[..150]) } else { s }
}
