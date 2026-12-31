//! How a Node reads sound and writes it, one block at a time, so that it never
//! has to fit in memory.

use crate::asset;
use crate::blobs::BlobStore;
use crate::exec::{ExecError, MediaRef, Supervisor};
use crate::map_frames::failed;
use crate::media::{MediaError, MediaReader, MediaWriter, SampleDepth, SampleStream, SoundFormat};

/// The samples of each channel in one block.
const BLOCK: usize = 8192;

/// Where a Node's sound comes from and goes.
pub(crate) struct SoundIo<'a> {
    /// The project's bundle, which holds what is read, and which what is made
    /// is ingested into.
    pub(crate) blobs: &'a BlobStore,
    pub(crate) reader: &'a dyn MediaReader,
    pub(crate) writer: &'a dyn MediaWriter,
}

impl SoundIo<'_> {
    pub(crate) fn open(
        &self,
        input: &MediaRef,
        format: SoundFormat,
    ) -> Result<Box<dyn SampleStream>, ExecError> {
        let opened = (self.reader).open_sound(&self.blobs.path(&input.blob), format);
        opened.map_err(|error| match error {
            MediaError::NoSound => ExecError::silent(&input.spec),
            error => failed("open the sound")(error),
        })
    }

    /// Writes what `fill` gives, and ingests it. Stops between blocks, or
    /// before it keeps the output, once the `supervisor` is cancelled.
    pub(crate) fn make(
        &self,
        supervisor: &dyn Supervisor,
        format: SoundFormat,
        depth: SampleDepth,
        mut fill: impl FnMut(&mut [f32]) -> Result<usize, ExecError>,
    ) -> Result<MediaRef, ExecError> {
        // Dropped with everything in it, however this ends.
        let workspace = self.blobs.workspace().map_err(failed("make a workspace"))?;
        let file = workspace.path().join("made.wav");
        let sink = self.writer.create_sound(&file, format, depth);
        let mut sink = sink.map_err(failed("write the output"))?;
        let channels = format.layout.channels();
        let mut block = vec![0.0; BLOCK * channels];
        let mut is_empty = true;
        loop {
            if supervisor.is_cancelled() {
                return Err(ExecError::Cancelled);
            }
            let count = fill(&mut block)?;
            if count == 0 {
                break;
            }
            is_empty = false;
            sink.write(&block[..count * channels])
                .map_err(failed("write the output"))?;
        }
        if is_empty {
            return Err(ExecError::failed("the sound it makes is empty"));
        }
        sink.finish().map_err(failed("write the output"))?;
        if supervisor.is_cancelled() {
            return Err(ExecError::Cancelled);
        }
        let ingested =
            asset::ingest(self.blobs, self.reader, &file).map_err(failed("ingest the output"))?;
        Ok(MediaRef {
            blob: ingested.blob,
            spec: ingested.spec,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::media::{
        Frame, FrameRequest, FrameStream, MediaSink, MediaSpec, SampleSink, VideoEncoding,
    };
    use crate::time::Rational;

    /// Writes no more than the files themselves, and reads nothing.
    struct Files;

    impl MediaReader for Files {
        fn probe(&self, _: &Path) -> Result<MediaSpec, MediaError> {
            unimplemented!("a cancelled output is not ingested")
        }

        fn open(&self, _: &Path, _: FrameRequest) -> Result<Box<dyn FrameStream>, MediaError> {
            unimplemented!("a sound has no frames")
        }
    }

    impl MediaWriter for Files {
        fn create(&self, _: &Path, _: &VideoEncoding) -> Result<Box<dyn MediaSink>, MediaError> {
            unimplemented!("a sound has no frames")
        }

        fn create_timed(
            &self,
            _: &Path,
            _: &VideoEncoding,
            _: Rational,
        ) -> Result<Box<dyn MediaSink>, MediaError> {
            unimplemented!("a sound has no frames")
        }

        fn write_still(&self, _: &Path, _: &Frame) -> Result<(), MediaError> {
            unimplemented!("a sound has no frames")
        }

        fn create_sound(
            &self,
            file: &Path,
            _: SoundFormat,
            _: SampleDepth,
        ) -> Result<Box<dyn SampleSink>, MediaError> {
            std::fs::write(file, b"a sound").unwrap();
            Ok(Box::new(Files))
        }
    }

    impl SampleSink for Files {
        fn write(&mut self, _: &[f32]) -> Result<(), MediaError> {
            Ok(())
        }

        fn finish(self: Box<Self>) -> Result<(), MediaError> {
            Ok(())
        }
    }

    /// Makes a sound of two blocks, and cancels once `after` of them are asked
    /// for. Says how many were.
    fn cancelled(after: usize) -> usize {
        let dir = tempfile::tempdir().unwrap();
        let blobs = BlobStore::new(dir.path().to_owned());
        let io = SoundIo {
            blobs: &blobs,
            reader: &Files,
            writer: &Files,
        };
        let cancel = AtomicBool::new(false);
        let mut asked = 0;

        let result = io.make(
            &cancel,
            SoundFormat::PROJECT,
            SampleDepth::Float32,
            |block| {
                asked += 1;
                cancel.store(asked == after, Ordering::Relaxed);
                Ok(if asked > 2 { 0 } else { block.len() / 2 })
            },
        );

        assert_eq!(result, Err(ExecError::Cancelled));
        let staging = dir.path().join(".staging");
        assert_eq!(std::fs::read_dir(staging).unwrap().count(), 0);
        asked
    }

    #[test]
    fn a_cancel_stops_between_blocks_and_leaves_nothing() {
        assert_eq!(cancelled(1), 1);
    }

    #[test]
    fn a_cancel_at_the_end_of_the_sound_leaves_nothing() {
        assert_eq!(cancelled(3), 3);
    }
}
