//! How a Node reads sound and writes it, one block at a time, so that it never
//! has to fit in memory.

use crate::asset;
use crate::blobs::BlobStore;
use crate::exec::{ExecError, MediaRef, Supervisor};
use crate::map_frames::failed;
use crate::media::{MediaError, MediaReader, MediaWriter, SampleStream, SoundFormat};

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
            MediaError::NoSound => ExecError::failed("the video it is given has no sound"),
            error => failed("open the sound")(error),
        })
    }

    /// Writes what `fill` gives, and ingests it. Stops between blocks, or
    /// before it keeps the output, once the `supervisor` is cancelled.
    pub(crate) fn make(
        &self,
        supervisor: &dyn Supervisor,
        format: SoundFormat,
        mut fill: impl FnMut(&mut [f32]) -> Result<usize, ExecError>,
    ) -> Result<MediaRef, ExecError> {
        // Dropped with everything in it, however this ends.
        let workspace = self.blobs.workspace().map_err(failed("make a workspace"))?;
        let file = workspace.path().join("made.wav");
        let sink = self.writer.create_sound(&file, format);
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
        let ingested =
            asset::ingest(self.blobs, self.reader, &file).map_err(failed("ingest the output"))?;
        Ok(MediaRef {
            blob: ingested.blob,
            spec: ingested.spec,
        })
    }
}
