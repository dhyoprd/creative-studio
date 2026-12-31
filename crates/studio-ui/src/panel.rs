//! The panels of the workspace. Later milestones add theirs; none is shown as
//! a placeholder before then.

use serde::{Deserialize, Serialize};

/// One panel of the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Panel {
    Storyboard,
    NodeGraph,
    PreviewViewport,
    Timeline,
    Assets,
    Inspector,
    Jobs,
    SetViewport,
    Characters,
    Cues,
}

impl Panel {
    pub const ALL: [Panel; 10] = [
        Panel::Storyboard,
        Panel::NodeGraph,
        Panel::PreviewViewport,
        Panel::Timeline,
        Panel::Assets,
        Panel::Inspector,
        Panel::Jobs,
        Panel::SetViewport,
        Panel::Characters,
        Panel::Cues,
    ];

    /// What its header reads.
    pub fn title(self) -> &'static str {
        match self {
            Panel::Storyboard => "Storyboard",
            Panel::NodeGraph => "Node Graph",
            Panel::PreviewViewport => "Preview Viewport",
            Panel::Timeline => "Timeline",
            Panel::Assets => "Assets",
            Panel::Inspector => "Inspector",
            Panel::Jobs => "Jobs",
            Panel::SetViewport => "Set Viewport",
            Panel::Characters => "Characters",
            Panel::Cues => "Cues",
        }
    }

    /// The panel to put it behind in a layout stored before it was added, or
    /// `None` for one that every stored layout has.
    pub(crate) fn beside(self) -> Option<Panel> {
        match self {
            Panel::Jobs => Some(Panel::Assets),
            Panel::SetViewport => Some(Panel::NodeGraph),
            // Not in one tab bar with the Assets, which are dragged to it.
            Panel::Characters => Some(Panel::Inspector),
            Panel::Cues => Some(Panel::Storyboard),
            Panel::Storyboard
            | Panel::NodeGraph
            | Panel::PreviewViewport
            | Panel::Timeline
            | Panel::Assets
            | Panel::Inspector => None,
        }
    }

    /// The heading it shows while it has nothing to show.
    pub(crate) fn empty_heading(self) -> &'static str {
        match self {
            Panel::Storyboard => "No project open",
            Panel::NodeGraph => "No Shot or Cue selected",
            Panel::PreviewViewport => "Nothing to play",
            Panel::Timeline => "No Clips yet",
            Panel::Assets => "No Assets yet",
            Panel::Inspector => "Nothing selected",
            Panel::Jobs => "No Jobs yet",
            Panel::SetViewport => "No Shot selected",
            Panel::Characters => "No Characters yet",
            Panel::Cues => "No Cues yet",
        }
    }
}
