//! Audio through libav: what a file of sound alone holds. It is measured, not
//! yet played (ADR-0015's mixer comes with audio Tracks).

use std::path::Path;

use studio_core::{AudioSpec, MediaError, Rational};

use crate::Decoding;
use crate::libav::{Decoder, Input, Packet, RawFrame, Received, Sound};

/// What the sound in `file` is, or `None` if the file has a picture besides
/// cover art, or no sound. All of it is decoded, because only that says how
/// long it plays: containers round, guess, and count their encoder's padding.
/// Packets that don't decode are left out, as a player leaves them out.
pub(crate) fn probe(file: &Path, decoding: Decoding) -> Result<Option<AudioSpec>, MediaError> {
    let Some(mut input) = Input::open_audio(file)? else {
        return Ok(None);
    };
    let mut decoder = Decoder::open(&input, decoding)?;
    let mut packet = Packet::new();
    let mut raw = RawFrame::new();
    let mut first: Option<Sound> = None;
    let mut duration = Rational::ZERO;
    let mut draining = false;
    loop {
        match decoder.receive(&mut raw) {
            Ok(Received::Frame) => {
                let sound = raw.sound();
                first.get_or_insert(sound);
                duration = seconds(sound)
                    .and_then(|played| duration.checked_add(played))
                    .ok_or_else(|| unsupported("its length can't be held in exact time"))?;
            }
            Ok(Received::Ended) => break,
            // Nothing more can come of a decoder that is already draining.
            Ok(Received::NeedsInput) | Err(_) if draining => break,
            Ok(Received::NeedsInput) | Err(_) => {
                if input.read(&mut packet)? {
                    // A damaged packet, which gives no sound.
                    let _ = decoder.send(Some(&packet));
                } else {
                    decoder.send(None)?;
                    draining = true;
                }
            }
        }
    }
    match first {
        Some(sound) if duration > Rational::ZERO => Ok(Some(AudioSpec {
            codec: input.codec_name(),
            sample_rate: sound.sample_rate,
            channels: sound.channels,
            duration,
        })),
        _ => Err(unsupported("none of its sound decodes")),
    }
}

/// How long `sound` plays.
fn seconds(sound: Sound) -> Option<Rational> {
    Rational::new(i64::from(sound.samples), sound.sample_rate).ok()
}

fn unsupported(reason: &str) -> MediaError {
    MediaError::Unsupported {
        reason: reason.to_owned(),
    }
}
