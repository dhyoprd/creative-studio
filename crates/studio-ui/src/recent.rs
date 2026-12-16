//! The projects the user opened last. Per-user UI state, kept with the
//! layout and never in a project.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How many are kept.
const KEPT: usize = 8;

/// Bundles opened or created, newest first.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProjects(Vec<PathBuf>);

impl RecentProjects {
    /// Notes that `bundle` was just opened.
    pub fn opened(&mut self, bundle: &Path) {
        self.0.retain(|recent| recent != bundle);
        self.0.insert(0, bundle.to_owned());
        self.0.truncate(KEPT);
    }

    /// Forgets `bundle`, such as when it can no longer be opened.
    pub fn forget(&mut self, bundle: &Path) {
        self.0.retain(|recent| recent != bundle);
    }

    pub fn iter(&self) -> impl Iterator<Item = &Path> {
        self.0.iter().map(PathBuf::as_path)
    }

    /// The folder the newest one is in, where a dialog should start.
    pub fn last_folder(&self) -> Option<&Path> {
        self.0.first().and_then(|newest| newest.parent())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_comes_first_and_a_reopened_one_moves_up_without_repeating() {
        let mut recent = RecentProjects::default();

        recent.opened(Path::new("/a.studio"));
        recent.opened(Path::new("/b.studio"));
        recent.opened(Path::new("/a.studio"));

        let order: Vec<_> = recent.iter().collect();
        assert_eq!(order, [Path::new("/a.studio"), Path::new("/b.studio")]);
    }

    #[test]
    fn only_the_latest_few_are_kept() {
        let mut recent = RecentProjects::default();

        for n in 0..KEPT + 3 {
            recent.opened(Path::new(&format!("/{n}.studio")));
        }

        assert_eq!(recent.iter().count(), KEPT);
        assert_eq!(recent.iter().next(), Some(Path::new("/10.studio")));
    }

    #[test]
    fn a_forgotten_one_is_gone() {
        let mut recent = RecentProjects::default();
        recent.opened(Path::new("/a.studio"));

        recent.forget(Path::new("/a.studio"));

        assert!(recent.is_empty());
    }
}
