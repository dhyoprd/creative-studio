//! The disk a store is on, as far as it can run out.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

/// What a store asks of its disk. A test's can be full at will.
pub trait Disk: Send + Sync {
    /// How many bytes this user can still write where `dir` is.
    fn available(&self, dir: &Path) -> io::Result<u64>;
    /// Writes `bytes` at the end of `file`.
    fn append(&self, file: &mut File, bytes: &[u8]) -> io::Result<()>;
}

/// This machine's.
pub(super) struct ThisDisk;

impl Disk for ThisDisk {
    fn available(&self, dir: &Path) -> io::Result<u64> {
        fs4::available_space(dir)
    }

    fn append(&self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        file.write_all(bytes)
    }
}
