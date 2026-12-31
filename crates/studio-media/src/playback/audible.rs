//! Whether a playback is heard: the output that is open for it, and the ones
//! that are being opened or tried again.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use studio_core::{MediaError, MediaReader, PlaybackSound, SilentReason};

use super::line::Loudness;
use super::sound::{Sound, Trouble};
use crate::device::{DeviceError, SoundDevice};

/// How long after there was no output it is tried again.
const RETRY: Duration = Duration::from_secs(1);
/// An output that lasts no longer than this would only fail again.
const LASTING: Duration = Duration::from_millis(200);
/// How long the picture waits for an output that is being opened. A computer that
/// is busy with a Run may need more than a second.
const PATIENCE: Duration = Duration::from_secs(3);

pub(super) struct Audible {
    /// `None` if nothing is ever heard.
    device: Option<Arc<dyn SoundDevice>>,
    reader: Arc<dyn MediaReader>,
    loudness: Arc<Loudness>,
    output: Output,
    /// Whether it is heard, as far as anybody knows.
    is_heard: Option<PlaybackSound>,
    /// What the observer was told last.
    told: Option<PlaybackSound>,
}

enum Output {
    /// Nothing is to be heard now.
    Closed,
    /// One is being opened, on a thread of its own, as that can take longer
    /// than a frame shows.
    Opening {
        opened: Receiver<Result<Sound, DeviceError>>,
        since: Instant,
        /// Whether the picture waits for it, so that nothing is missed.
        is_awaited: bool,
    },
    Open {
        sound: Sound,
        since: Instant,
    },
    /// There was none, and it is tried again at this time.
    Missing {
        retry: Instant,
    },
}

/// What happened to the output. The time that playback goes by changes with
/// it.
pub(super) enum Change {
    Opened(Sound),
    /// There is none, or none any more.
    Gone(DeviceError),
    /// It takes so long to open that the picture goes on without it.
    Late,
}

impl Audible {
    pub(super) fn new(
        device: Option<Arc<dyn SoundDevice>>,
        reader: Arc<dyn MediaReader>,
        loudness: Arc<Loudness>,
    ) -> Audible {
        Audible {
            device,
            reader,
            loudness,
            output: Output::Closed,
            is_heard: None,
            told: None,
        }
    }

    /// The open output.
    pub(super) fn sound(&self) -> Option<&Sound> {
        match &self.output {
            Output::Open { sound, .. } => Some(sound),
            _ => None,
        }
    }

    pub(super) fn sound_mut(&mut self) -> Option<&mut Sound> {
        match &mut self.output {
            Output::Open { sound, .. } => Some(sound),
            _ => None,
        }
    }

    /// Whether the picture waits for an output.
    pub(super) fn is_awaited(&self) -> bool {
        matches!(
            self.output,
            Output::Opening {
                is_awaited: true,
                ..
            }
        )
    }

    pub(super) fn is_closed(&self) -> bool {
        matches!(self.output, Output::Closed)
    }

    pub(super) fn close(&mut self) {
        self.output = Output::Closed;
    }

    /// Starts to open an output, unless there is one or it was tried just now.
    pub(super) fn open(&mut self) {
        if self.device.is_none() {
            let reason = SilentReason::Headless;
            self.is_heard = Some(PlaybackSound::Silent { reason });
        } else if self.is_closed() {
            self.start_to_open(true);
        }
    }

    fn start_to_open(&mut self, is_awaited: bool) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let (reader, loudness) = (self.reader.clone(), self.loudness.clone());
        let (sender, opened) = mpsc::channel();
        let open = move || {
            // Nobody may want it any more, which closes it.
            let _ = sender.send(Sound::open(&*device, reader, loudness));
        };
        let thread = std::thread::Builder::new().name("studio-playback-output".to_owned());
        // Without a thread the channel closes, and that is noticed.
        let _ = thread.spawn(open);
        self.output = Output::Opening {
            opened,
            since: Instant::now(),
            is_awaited,
        };
    }

    /// What has happened to the output since this was last asked, if anything,
    /// for [`Audible::accept`]. An error says that the media can't be read.
    pub(super) fn change(&mut self) -> Result<Option<Change>, MediaError> {
        let now = Instant::now();
        Ok(match &mut self.output {
            Output::Closed => None,
            Output::Missing { retry } => {
                if *retry <= now {
                    self.start_to_open(false);
                }
                None
            }
            Output::Opening {
                opened,
                since,
                is_awaited,
            } => match opened.try_recv() {
                Ok(Ok(sound)) => Some(Change::Opened(sound)),
                Ok(Err(error)) => Some(Change::Gone(error)),
                Err(TryRecvError::Disconnected) => Some(Change::Gone(DeviceError::Refused {
                    reason: "opening it failed unexpectedly".to_owned(),
                })),
                Err(TryRecvError::Empty) => {
                    let is_late = *is_awaited && *since + PATIENCE <= now;
                    is_late.then_some(Change::Late)
                }
            },
            Output::Open { sound, .. } => match sound.trouble() {
                None => None,
                Some(Trouble::Media(error)) => return Err(error),
                Some(Trouble::Output(error)) => Some(Change::Gone(error)),
            },
        })
    }

    pub(super) fn accept(&mut self, change: Change) {
        let now = Instant::now();
        let reason = match change {
            Change::Opened(sound) => {
                self.output = Output::Open { sound, since: now };
                self.is_heard = Some(PlaybackSound::Heard);
                return;
            }
            Change::Gone(error) => {
                if let Output::Open { since, .. } = self.output
                    && since + LASTING <= now
                {
                    // Another one may have taken its place.
                    self.start_to_open(true);
                    return;
                }
                self.output = Output::Missing { retry: now + RETRY };
                error.to_string()
            }
            Change::Late => {
                if let Output::Opening { is_awaited, .. } = &mut self.output {
                    *is_awaited = false;
                }
                "the sound output takes long to open".to_owned()
            }
        };
        let reason = SilentReason::NoOutput { reason };
        self.is_heard = Some(PlaybackSound::Silent { reason });
    }

    /// Whether it is heard, if that is news for the observer.
    pub(super) fn news(&mut self) -> Option<PlaybackSound> {
        if self.told == self.is_heard {
            return None;
        }
        self.told = self.is_heard.clone();
        self.told.clone()
    }
}
