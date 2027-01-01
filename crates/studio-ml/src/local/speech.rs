//! A text said aloud like somebody in a recording: from that recording to a
//! sound in a file.
//!
//! The Model says a few sentences at most in one go, so a longer text is said
//! piece by piece. Each piece ends in silence, and the next begins with some.
//! One that it can't say to its end is said in two.

use std::cell::Cell;
use std::collections::VecDeque;

use ebur128::{EbuR128, Mode};
use studio_core::{
    JobFailure, JobOutput, JobPhase, MediaError, MediaRef, SampleDepth, SoundFormat, SoundLayout,
    VoiceSource,
};

use super::chatterbox::{
    self, HEARD, Kind, LOUDNESS, RATE, SHORTEST, TOKENS_PER_LETTER, Talker, length,
};
use super::{NoResult, Task, invalid, unreadable};
use crate::weights::Lease;

/// How much of a Job's progress listening to the voice counts for.
const HEARING_SHARE: f32 = 0.05;
/// How much of a piece's progress its tokens count for. Making sound of them
/// takes the rest.
const TOKENS_SHARE: f32 = 0.7;
/// How often it tries to say what is too short to be halved.
const TRIES: u32 = 3;
/// How long the end of a piece fades out, in samples: a fiftieth of a second,
/// as long as its beginning is silent for.
const FADE: usize = RATE as usize / 50;

const FORMAT: SoundFormat = SoundFormat {
    sample_rate: RATE,
    layout: SoundLayout::Mono,
};

/// What is to be said, and how.
pub(super) struct Line<'a> {
    pub text: &'a str,
    /// As a tag, if it is known.
    pub language: Option<&'a str>,
    pub voice: &'a VoiceSource,
    /// What the chance that it is said by comes from.
    pub seed: u64,
}

/// Says `line` with a Model of this `kind`. Speaking takes `working` bytes of the
/// device's memory beside the Model.
pub(super) fn speak(
    task: &Task,
    (kind, working): (Kind, u64),
    weights: &Lease,
    line: &Line,
) -> Result<Vec<JobOutput>, NoResult> {
    let recording = match line.voice {
        VoiceSource::References(sounds) if sounds.len() == 1 => &sounds[0],
        _ => return Err(invalid("it speaks like somebody in one recording").into()),
    };
    let pieces = chatterbox::pieces(line.text);
    if pieces.is_empty() {
        return Err(invalid("there is nothing to say").into());
    }
    let recording = listened_to(task, recording)?;
    let heard = chatterbox::listen(task, weights, &recording)?;
    task.model_progress(HEARING_SHARE);

    let talker = Talker::open(task, kind, working, weights)?;
    let mut talker = talker.lock().unwrap_or_else(|broken| broken.into_inner());
    let output = task.output.with_extension("wav");
    let writer = &task.workspace.media_writer;
    let mut sink = (writer.create_sound(&output, FORMAT, SampleDepth::Float32))
        .map_err(|error| not_written(&error))?;
    let mut progress = Progress::new(task, &pieces);
    let (mut pieces, mut nth, mut in_vain) = (VecDeque::from(pieces), 0, 0);
    while let Some(piece) = pieces.pop_front() {
        let mut chance = chatterbox::chance(line.seed, nth);
        nth += 1;
        let step = |tokens| progress.step(&piece, tokens);
        let said = (&*piece, line.language);
        if let Some(mut sound) = talker.say(task, &heard, said, &mut chance, step)? {
            fade_out(&mut sound);
            sink.write(&sound).map_err(|error| not_written(&error))?;
            progress.said(&piece);
            in_vain = 0;
        } else if let Some([first, second]) = chatterbox::halves(&piece) {
            pieces.push_front(second);
            pieces.push_front(first);
        } else {
            in_vain += 1;
            if in_vain == TRIES {
                let reason = format!("the Model found no way to say {piece:?}");
                return Err(JobFailure::other(reason).into());
            }
            pieces.push_front(piece);
        }
    }
    task.go_on()?;
    task.workspace.phases.enter(JobPhase::Saving);
    sink.finish().map_err(|error| not_written(&error))?;
    Ok(vec![JobOutput::File(output)])
}

/// What the Model hears of `media`, one of `task`'s inputs: how it begins, as
/// loud as the recordings that the Model learnt from are as a whole.
fn listened_to(task: &Task, media: &MediaRef) -> Result<Vec<f32>, NoResult> {
    let input = task.input(media)?;
    let broken = |error: MediaError| unreadable(media, &error);
    let opened = task.workspace.media_reader.open_sound(&input.file, FORMAT);
    let mut stream = opened.map_err(broken)?;
    let unmeasured = |error: ebur128::Error| {
        JobFailure::other(format!(
            "the recording of the voice can't be measured: {error}"
        ))
    };
    let mut meter = EbuR128::new(1, RATE, Mode::I).map_err(unmeasured)?;
    let (mut heard, mut second) = (Vec::new(), vec![0.0; RATE as usize]);
    loop {
        task.go_on()?;
        let read = stream.read(&mut second).map_err(broken)?;
        if read == 0 {
            break;
        }
        let read = &second[..read];
        meter.add_frames_f32(read).map_err(unmeasured)?;
        let more = (HEARD * RATE) as usize - heard.len();
        heard.extend_from_slice(&read[..read.len().min(more)]);
    }
    if heard.len() <= (SHORTEST * RATE) as usize {
        let reason = format!("the recording of the voice must last longer than {SHORTEST} s");
        return Err(invalid(reason).into());
    }
    let factor = gain(meter.loudness_global().map_err(unmeasured)?);
    heard.iter_mut().for_each(|sample| *sample *= factor);
    Ok(heard)
}

/// What makes a recording as loud as those that the Model learnt from, if it is
/// `measured` LUFS loud. One too quiet to measure stays as it is.
fn gain(measured: f64) -> f32 {
    match measured.is_finite() {
        true => 10_f64.powf((LOUDNESS - measured) / 20.0) as f32,
        false => 1.0,
    }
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

/// How far a Job is, by the letters of its text.
struct Progress<'a> {
    task: &'a Task,
    all: f32,
    said: f32,
    /// As far as it ever was. A piece that has to be said anew takes nothing
    /// back.
    most: Cell<f32>,
}

impl Progress<'_> {
    fn new<'a>(task: &'a Task, pieces: &[String]) -> Progress<'a> {
        Progress {
            task,
            all: pieces.iter().map(|piece| letters(piece)).sum(),
            said: 0.0,
            most: Cell::new(0.0),
        }
    }

    /// `tokens` of `piece` are there. Fails once nobody wants the rest.
    fn step(&self, piece: &str, tokens: usize) -> Result<(), NoResult> {
        self.task.go_on()?;
        let letters = letters(piece);
        // It may say it more slowly than most.
        let share = (tokens as f32 / (letters * TOKENS_PER_LETTER)).min(1.0);
        self.tell(self.said + letters * share * TOKENS_SHARE);
        Ok(())
    }

    /// `piece` is there.
    fn said(&mut self, piece: &str) {
        self.said += letters(piece);
        self.tell(self.said);
    }

    fn tell(&self, letters: f32) {
        let done = HEARING_SHARE + (1.0 - HEARING_SHARE) * letters / self.all;
        self.most.set(done.min(1.0).max(self.most.get()));
        self.task.model_progress(self.most.get());
    }
}

/// How many letters `piece` has. Never none, as it is a sentence.
fn letters(piece: &str) -> f32 {
    length(piece) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_is_made_as_loud_as_the_model_knows_them() {
        assert_eq!(gain(LOUDNESS), 1.0);
        assert!((gain(LOUDNESS + 20.0) - 0.1).abs() < 1e-6);
        assert!((gain(LOUDNESS - 20.0) - 10.0).abs() < 1e-5);
        assert_eq!(gain(f64::NEG_INFINITY), 1.0, "silence has no loudness");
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
