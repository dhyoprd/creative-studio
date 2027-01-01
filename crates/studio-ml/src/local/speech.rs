//! A text said aloud like somebody in a recording: from that recording to a
//! sound in a file.
//!
//! The Model says a few sentences at most in one go, so a longer text is said
//! piece by piece. Each piece ends in silence, and the next begins with some.

use ebur128::{EbuR128, Mode};
use studio_core::{
    JobFailure, JobOutput, JobPhase, MediaError, MediaRef, SampleDepth, SoundFormat, SoundLayout,
    VoiceSource,
};

use super::chatterbox::{self, Heard, RATE, Speaker};
use super::{NoResult, Task, invalid, unreadable};
use crate::weights::Lease;

/// The shortest recording that says enough of a voice, in seconds. The
/// publisher's code refuses any that isn't longer.
const SHORTEST: u32 = 5;
/// How much of it the Model listens to, in seconds. The publisher's decoder
/// goes by as much. Given more, the Model sounds less like the voice (#274).
const HEARD: u32 = 10;
/// How loud the publisher's code makes a recording first, in LUFS.
const LOUDNESS: f64 = -27.0;

/// How much of a Job's progress listening to the voice counts for.
const HEARING_SHARE: f32 = 0.05;
/// How much of a piece's progress its tokens count for. Making sound of them
/// takes the rest.
const TOKENS_SHARE: f32 = 0.7;
/// About how many tokens it says a character with.
const TOKENS_PER_CHARACTER: f32 = 1.7;
/// How long the end of a piece fades out, in samples: a fiftieth of a second,
/// as long as its beginning is silent for.
const FADE: usize = RATE as usize / 50;

const FORMAT: SoundFormat = SoundFormat {
    sample_rate: RATE,
    layout: SoundLayout::Mono,
};

/// Says `text` in `voice`, by the chance that `seed` stands for. Speaking takes
/// `working` bytes of the device's memory beside the Model.
pub(super) fn speak(
    task: &Task,
    working: u64,
    weights: &Lease,
    (text, voice, seed): (&str, &VoiceSource, u64),
) -> Result<Vec<JobOutput>, NoResult> {
    let recording = match voice {
        VoiceSource::References(sounds) if sounds.len() == 1 => &sounds[0],
        _ => return Err(invalid("it speaks like somebody in one recording").into()),
    };
    let pieces = chatterbox::pieces(text);
    if pieces.is_empty() {
        return Err(invalid("there is nothing to say").into());
    }
    let recording = listened_to(task, recording)?;
    let heard = chatterbox::listen(task, weights, &recording)?;
    task.model_progress(HEARING_SHARE);

    let speaker = Speaker::open(task, working, weights)?;
    let mut speaker = speaker.lock().unwrap_or_else(|broken| broken.into_inner());
    let output = task.output.with_extension("wav");
    let writer = &task.workspace.media_writer;
    let mut sink = (writer.create_sound(&output, FORMAT, SampleDepth::Float32))
        .map_err(|error| not_written(&error))?;
    let mut progress = Progress::new(task, &pieces);
    for (nth, piece) in pieces.iter().enumerate() {
        let sound = say(
            &mut speaker,
            &heard,
            piece,
            (seed, nth as u64),
            &mut progress,
        )?;
        sink.write(&sound).map_err(|error| not_written(&error))?;
        progress.said(piece);
    }
    task.go_on()?;
    task.workspace.phases.enter(JobPhase::Saving);
    sink.finish().map_err(|error| not_written(&error))?;
    Ok(vec![JobOutput::File(output)])
}

/// The sound of one piece, which ends in silence.
fn say(
    speaker: &mut Speaker,
    heard: &Heard,
    piece: &str,
    (seed, nth): (u64, u64),
    progress: &mut Progress<'_>,
) -> Result<Vec<f32>, NoResult> {
    let mut chance = chatterbox::chance(seed, nth);
    let step = |tokens| progress.step(piece, tokens);
    let mut sound = speaker.say(heard, piece, &mut chance, step)?;
    fade_out(&mut sound);
    Ok(sound)
}

/// What the Model hears of `media`, one of `task`'s inputs.
fn listened_to(task: &Task, media: &MediaRef) -> Result<Vec<f32>, NoResult> {
    let input = task.input(media)?;
    let broken = |error: MediaError| unreadable(media, &error);
    let opened = task.workspace.media_reader.open_sound(&input.file, FORMAT);
    let mut stream = opened.map_err(broken)?;
    let mut sound = vec![0.0; (HEARD * RATE) as usize];
    let mut there = 0;
    while there < sound.len() {
        task.go_on()?;
        match stream.read(&mut sound[there..]).map_err(broken)? {
            0 => break,
            read => there += read,
        }
    }
    sound.truncate(there);
    if there <= (SHORTEST * RATE) as usize {
        let reason = format!("the recording of the voice must last longer than {SHORTEST} s");
        return Err(invalid(reason).into());
    }
    level(&mut sound)?;
    Ok(sound)
}

/// Makes `sound` as loud as the recordings that the Model learnt from. One too
/// quiet to measure stays as it is.
fn level(sound: &mut [f32]) -> Result<(), NoResult> {
    let measured = EbuR128::new(1, RATE, Mode::I).and_then(|mut meter| {
        meter.add_frames_f32(sound)?;
        meter.loudness_global()
    });
    let measured = measured.map_err(|error| {
        JobFailure::other(format!(
            "the recording of the voice can't be measured: {error}"
        ))
    })?;
    if measured.is_finite() {
        let factor = 10_f64.powf((LOUDNESS - measured) / 20.0) as f32;
        sound.iter_mut().for_each(|sample| *sample *= factor);
    }
    Ok(())
}

/// Brings the end of `sound` down to silence, for the next to join without a
/// click.
fn fade_out(sound: &mut [f32]) {
    let from = sound.len().saturating_sub(FADE);
    let length = (sound.len() - from) as f32;
    for (at, sample) in sound[from..].iter_mut().enumerate() {
        *sample *= 1.0 - (at + 1) as f32 / length;
    }
}

fn not_written(error: &MediaError) -> JobFailure {
    JobFailure::other(format!("the speech could not be written: {error}"))
}

/// How far a Job is, by the characters of its text.
struct Progress<'a> {
    task: &'a Task,
    all: f32,
    said: f32,
}

impl Progress<'_> {
    fn new<'a>(task: &'a Task, pieces: &[String]) -> Progress<'a> {
        Progress {
            task,
            all: pieces.iter().map(|piece| characters(piece)).sum(),
            said: 0.0,
        }
    }

    /// `tokens` of `piece` are there. Fails once nobody wants the rest.
    fn step(&self, piece: &str, tokens: usize) -> Result<(), NoResult> {
        self.task.go_on()?;
        let characters = characters(piece);
        // It may say it more slowly than most.
        let share = (tokens as f32 / (characters * TOKENS_PER_CHARACTER)).min(1.0);
        self.tell(self.said + characters * share * TOKENS_SHARE);
        Ok(())
    }

    /// `piece` is there.
    fn said(&mut self, piece: &str) {
        self.said += characters(piece);
        self.tell(self.said);
    }

    fn tell(&self, characters: f32) {
        let done = HEARING_SHARE + (1.0 - HEARING_SHARE) * characters / self.all;
        self.task.model_progress(done.min(1.0));
    }
}

/// How many characters `piece` has. Never none, as it is a sentence.
fn characters(piece: &str) -> f32 {
    piece.chars().count() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_is_made_as_loud_as_the_model_knows_them() {
        let loudness = |sound: &[f32]| {
            let mut meter = EbuR128::new(1, RATE, Mode::I).unwrap();
            meter.add_frames_f32(sound).unwrap();
            meter.loudness_global().unwrap()
        };
        let mut hum: Vec<f32> = (0..6 * RATE)
            .map(|at| (at as f32 * 0.1).sin() * 0.9)
            .collect();
        level(&mut hum).unwrap();
        assert!((loudness(&hum) - LOUDNESS).abs() < 0.01);

        let mut silence = vec![0.0; 6 * RATE as usize];
        level(&mut silence).unwrap();
        assert!(silence.iter().all(|&sample| sample == 0.0));
    }

    #[test]
    fn a_piece_ends_in_silence() {
        let mut sound = vec![1.0; 2 * FADE];
        fade_out(&mut sound);
        assert!(sound[..FADE].iter().all(|&sample| sample == 1.0));
        assert!(sound[FADE..].is_sorted_by(|a, b| a > b));
        assert_eq!(sound.last(), Some(&0.0));
        let mut short = [1.0, 1.0];
        fade_out(&mut short);
        assert_eq!(short, [0.5, 0.0]);
        fade_out(&mut []);
    }
}
