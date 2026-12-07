//! The licence a linked libavutil reports.

use std::fmt;

/// What a libavutil licence string means for shipping it with our
/// `MIT OR Apache-2.0` code (ADR-0013).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseKind {
    /// LGPL: fine to link dynamically.
    Lgpl,
    /// GPL: built with `--enable-gpl`.
    Gpl,
    /// Nonfree: built with `--enable-nonfree`; may not be redistributed.
    Nonfree,
    /// A string FFmpeg's configure never produces.
    Unknown,
}

/// The licence string as `avutil_license()` returns it, such as
/// `LGPL version 2.1 or later`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct License(String);

impl License {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn kind(&self) -> LicenseKind {
        // configure writes exactly one of: "LGPL version 2.1 or later",
        // "LGPL version 3 or later", "GPL version 2 or later",
        // "GPL version 3 or later", "nonfree and unredistributable".
        let text = self.0.as_str();
        if text.starts_with("LGPL") {
            LicenseKind::Lgpl
        } else if text.starts_with("GPL") {
            LicenseKind::Gpl
        } else if text.starts_with("nonfree") {
            LicenseKind::Nonfree
        } else {
            LicenseKind::Unknown
        }
    }
}

impl fmt::Display for License {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The strings FFmpeg's configure writes into FFMPEG_LICENSE.
    #[test]
    fn lgpl_builds_are_lgpl() {
        assert_eq!(
            License::new("LGPL version 2.1 or later").kind(),
            LicenseKind::Lgpl
        );
        assert_eq!(
            License::new("LGPL version 3 or later").kind(),
            LicenseKind::Lgpl
        );
    }

    #[test]
    fn gpl_builds_are_gpl() {
        assert_eq!(
            License::new("GPL version 2 or later").kind(),
            LicenseKind::Gpl
        );
        assert_eq!(
            License::new("GPL version 3 or later").kind(),
            LicenseKind::Gpl
        );
    }

    #[test]
    fn nonfree_builds_are_nonfree() {
        assert_eq!(
            License::new("nonfree and unredistributable").kind(),
            LicenseKind::Nonfree
        );
    }

    #[test]
    fn anything_else_is_unknown() {
        assert_eq!(License::new("").kind(), LicenseKind::Unknown);
        assert_eq!(License::new("BSD").kind(), LicenseKind::Unknown);
    }
}
