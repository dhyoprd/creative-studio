//! The native dialogs the workspace asks the user things with. They are a
//! trait so the headless tests can answer without a window system.

use std::path::{Path, PathBuf};

/// Asks the user to pick a folder.
pub trait Dialogs {
    /// The folder the user picked, or `None` if they cancelled. `start` is
    /// where the dialog opens.
    fn pick_folder(&self, title: &str, start: Option<&Path>) -> Option<PathBuf>;
}

/// The operating system's own dialogs.
#[derive(Debug, Default, Clone, Copy)]
pub struct NativeDialogs;

impl Dialogs for NativeDialogs {
    fn pick_folder(&self, title: &str, start: Option<&Path>) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new().set_title(title);
        if let Some(start) = start {
            dialog = dialog.set_directory(start);
        }
        dialog.pick_folder()
    }
}
