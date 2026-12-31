//! Sounds that tests write, and what the engine makes of them, read back.

use std::path::Path;

use studio_core::{MediaReader, MediaWriter, SoundFormat, SoundLayout};
use studio_media::{Decoding, Reader, Writer};

pub const RATE: u32 = SoundFormat::PROJECT.sample_rate;

/// Writes `samples`, interleaved, to `file` as 48 kHz float.
pub fn write(file: &Path, layout: SoundLayout, samples: &[f32]) {
    let format = SoundFormat {
        sample_rate: RATE,
        layout,
    };
    let mut sink = Writer::new().create_sound(file, format).unwrap();
    sink.write(samples).unwrap();
    sink.finish().unwrap();
}

/// All of the sound of `file` at 48 kHz, interleaved.
pub fn read(file: &Path, layout: SoundLayout) -> Vec<f32> {
    let format = SoundFormat {
        sample_rate: RATE,
        layout,
    };
    let reader = Reader::new(Decoding::Software);
    let mut stream = reader.open_sound(file, format).unwrap();
    let mut samples = Vec::new();
    let mut block = vec![0.0; 4096 * layout.channels()];
    loop {
        let count = stream.read(&mut block).unwrap();
        if count == 0 {
            return samples;
        }
        samples.extend_from_slice(&block[..count * layout.channels()]);
    }
}
