//! Presentation: the desktop workspace.

mod assets;
mod client;
mod compiled;
mod dialogs;
mod drafts;
mod export;
pub mod fonts;
mod inspector;
mod jobs;
mod layout;
mod legible;
mod new_project;
mod node_graph;
mod outside;
mod panel;
mod playback;
mod project_settings;
mod projection;
mod recent;
mod runs;
mod selection;
mod settings;
mod storyboard;
mod summoned;
mod timecode;
mod timeline;
mod viewport;
mod words;
mod workspace;

pub use client::{Answer, Client, Incoming, Ticket};
pub use dialogs::{Dialogs, NativeDialogs};
pub use layout::Preset;
pub use panel::Panel;
pub use projection::Projection;
pub use selection::Selection;
pub use workspace::Workspace;
