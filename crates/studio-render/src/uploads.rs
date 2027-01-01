//! What is on the GPU of Assets, by the bytes of each. It is read and put there
//! on threads of its own, so nobody who draws waits for it, and what was used
//! longest ago makes room for more.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use studio_core::{BlobHash, MediaError};

/// How many are read at once.
const READERS: usize = 2;

/// Called when something that was waited for is there, or never will be.
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

/// Something on the GPU, and how many bytes it takes there.
pub(crate) type Taking<T> = (T, u64);

type Read<T> = dyn Fn(&Path) -> Result<Taking<T>, MediaError> + Send + Sync;

pub(crate) struct Uploads<T> {
    shelf: Mutex<Shelf<T>>,
    read: Box<Read<T>>,
    /// How many bytes all of them may take, as long as they aren't needed at
    /// once.
    limit: u64,
}

struct Shelf<T> {
    uploads: HashMap<BlobHash, Upload<T>>,
    /// What is still to be read, in the order in which it was asked for.
    queue: VecDeque<(BlobHash, PathBuf)>,
    readers: usize,
    /// How often anything was asked for.
    clock: u64,
}

struct Upload<T> {
    state: State<T>,
    bytes: u64,
    /// When it was last asked for.
    used: u64,
    /// Whom to tell once it is there.
    wakes: Vec<Wake>,
}

pub(crate) enum State<T> {
    Waiting,
    Ready(Arc<T>),
    Refused(MediaError),
}

impl<T> Clone for State<T> {
    fn clone(&self) -> State<T> {
        match self {
            State::Waiting => State::Waiting,
            State::Ready(upload) => State::Ready(upload.clone()),
            State::Refused(why) => State::Refused(why.clone()),
        }
    }
}

impl<T: Send + Sync + 'static> Uploads<T> {
    pub(crate) fn new(
        limit: u64,
        read: impl Fn(&Path) -> Result<Taking<T>, MediaError> + Send + Sync + 'static,
    ) -> Arc<Uploads<T>> {
        Arc::new(Uploads {
            shelf: Mutex::new(Shelf {
                uploads: HashMap::new(),
                queue: VecDeque::new(),
                readers: 0,
                clock: 0,
            }),
            read: Box::new(read),
            limit,
        })
    }

    /// What there is of `blob`, whose bytes are in `file`. If it has to be read
    /// first, `wake` is called once that is done. It stays for as long as it is
    /// held.
    pub(crate) fn look(self: &Arc<Self>, blob: BlobHash, file: &Path, wake: &Wake) -> State<T> {
        let mut shelf = self.shelf();
        shelf.clock += 1;
        let used = shelf.clock;
        if !shelf.uploads.contains_key(&blob) {
            shelf.queue.push_back((blob, file.to_owned()));
        }
        let upload = shelf.uploads.entry(blob).or_insert(Upload {
            state: State::Waiting,
            bytes: 0,
            used,
            wakes: Vec::new(),
        });
        upload.used = used;
        let is_told = |known: &Wake| Arc::ptr_eq(known, wake);
        if matches!(upload.state, State::Waiting) && !upload.wakes.iter().any(is_told) {
            upload.wakes.push(wake.clone());
        }
        let state = upload.state.clone();
        if !shelf.queue.is_empty() && shelf.readers < READERS {
            let uploads = self.clone();
            let thread = std::thread::Builder::new().name("3D Assets".to_owned());
            // Without one now, whoever asks next tries again.
            if thread.spawn(move || uploads.work()).is_ok() {
                shelf.readers += 1;
            }
        }
        state
    }

    /// Reads whatever is asked for, until nothing is.
    fn work(&self) {
        loop {
            let mut shelf = self.shelf();
            let Some((blob, file)) = shelf.queue.pop_front() else {
                shelf.readers -= 1;
                return;
            };
            drop(shelf);
            let read = catch_unwind(AssertUnwindSafe(|| (self.read)(&file)));
            let read = read.unwrap_or_else(|_| {
                let reason = "the GPU can't hold it".to_owned();
                Err(MediaError::Unsupported { reason })
            });
            let (state, bytes) = match read {
                Ok((upload, bytes)) => (State::Ready(Arc::new(upload)), bytes),
                Err(why) => (State::Refused(why), 0),
            };
            let mut shelf = self.shelf();
            let mut wakes = Vec::new();
            if let Some(upload) = shelf.uploads.get_mut(&blob) {
                (upload.state, upload.bytes) = (state, bytes);
                wakes = std::mem::take(&mut upload.wakes);
            }
            shelf.make_room(self.limit, blob);
            drop(shelf);
            for wake in wakes {
                wake();
            }
        }
    }

    fn shelf(&self) -> MutexGuard<'_, Shelf<T>> {
        // Nothing in between can panic and leave it half done.
        self.shelf.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<T> Shelf<T> {
    /// Lets go of what was used longest ago until all take no more than `limit`.
    /// What anybody holds stays, and so does `newest`, which nobody has yet.
    fn make_room(&mut self, limit: u64, newest: BlobHash) {
        let mut taken: u64 = self.uploads.values().map(|upload| upload.bytes).sum();
        while taken > limit {
            let free = self.uploads.iter().filter(|(blob, upload)| {
                let is_free =
                    matches!(&upload.state, State::Ready(it) if Arc::strong_count(it) == 1);
                is_free && **blob != newest
            });
            let Some((&oldest, _)) = free.min_by_key(|(_, upload)| upload.used) else {
                return;
            };
            taken -= self
                .uploads
                .remove(&oldest)
                .map_or(0, |upload| upload.bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use super::*;

    /// Files that say how many bytes they take, and how often one was read.
    struct Files {
        uploads: Arc<Uploads<String>>,
        wake: Wake,
        woken: Receiver<()>,
        read: Arc<AtomicUsize>,
    }

    impl Files {
        fn new(limit: u64) -> Files {
            let (wakes, woken) = channel();
            let read = Arc::new(AtomicUsize::new(0));
            let counted = read.clone();
            let uploads = Uploads::new(limit, move |file| {
                counted.fetch_add(1, Ordering::SeqCst);
                let name = file.to_string_lossy().into_owned();
                let bytes = name.parse().map_err(|_| MediaError::Decode {
                    reason: format!("{name} is no number"),
                })?;
                Ok((name, bytes))
            });
            Files {
                uploads,
                wake: Arc::new(move || wakes.send(()).unwrap()),
                woken,
                read,
            }
        }

        fn look(&self, file: &str) -> State<String> {
            let blob = BlobHash::of(file.as_bytes());
            self.uploads.look(blob, Path::new(file), &self.wake)
        }

        /// Waits for it.
        fn hold(&self, file: &str) -> Arc<String> {
            loop {
                match self.look(file) {
                    State::Ready(upload) => return upload,
                    State::Waiting => self.woken.recv_timeout(Duration::from_secs(20)).unwrap(),
                    State::Refused(why) => panic!("{file}: {why}"),
                }
            }
        }

        fn reads(&self) -> usize {
            self.read.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn what_was_read_once_is_there() {
        let files = Files::new(100);
        assert!(matches!(files.look("40"), State::Waiting));
        assert_eq!(*files.hold("40"), "40");
        assert_eq!(*files.hold("40"), "40");
        assert_eq!(files.reads(), 1);
    }

    #[test]
    fn what_was_used_longest_ago_makes_room() {
        let files = Files::new(100);
        files.hold("40");
        files.hold("41");
        files.hold("40");
        files.hold("42");
        assert_eq!(files.reads(), 3);
        files.hold("40");
        assert_eq!(files.reads(), 3, "it was used after the other");
        files.hold("41");
        assert_eq!(files.reads(), 4);
    }

    #[test]
    fn what_is_held_stays_however_much_it_is() {
        let files = Files::new(100);
        let held = [files.hold("70"), files.hold("80"), files.hold("90")];
        assert_eq!(files.reads(), 3);
        for file in ["70", "80", "90"] {
            files.hold(file);
        }
        assert_eq!(files.reads(), 3);
        drop(held);
        files.hold("10");
        files.hold("70");
        assert_eq!(files.reads(), 5);
    }

    #[test]
    fn what_cannot_be_read_says_why_each_time_and_is_read_once() {
        let files = Files::new(100);
        assert!(matches!(files.look("crate"), State::Waiting));
        files.woken.recv_timeout(Duration::from_secs(20)).unwrap();
        for _ in 0..2 {
            let State::Refused(why) = files.look("crate") else {
                panic!("it is no number");
            };
            assert!(why.to_string().contains("crate is no number"), "{why}");
        }
        assert_eq!(files.reads(), 1);
    }
}
