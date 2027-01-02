//! What is on the GPU of Assets, by the bytes of each. It is read and put there
//! on threads of its own, so nobody who draws waits for it, and what was used
//! longest ago makes room for more.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use studio_core::{BlobHash, MediaError};

use crate::view::Matrix;

/// How many are read at once.
const READERS: usize = 2;

/// How long after something was refused for a reason that may pass it is tried
/// again, if anybody still asks.
pub(crate) const RETRY: Duration = Duration::from_secs(5);
/// How often whoever waits is asked whether they still do.
pub(crate) const ASK_AGAIN: Duration = Duration::from_millis(50);
/// How many bytes are on their way to the GPU at once.
const STRIP: usize = 8 << 20;
/// The longest that is waited for those.
const PATIENCE: Duration = Duration::from_secs(10);

/// Called when something that was waited for is there, or never will be.
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

/// Something on the GPU, and how many bytes it takes there.
pub(crate) type Taking<T> = (T, u64);

/// Something on the GPU where it stands.
pub(crate) struct Placed<T> {
    pub upload: Arc<T>,
    /// From the Asset's own space to the world.
    pub place: Matrix,
}

/// Why there is nothing of an Asset on the GPU, or nothing is drawn of it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum UploadError {
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error("it isn't what it was imported as")]
    IsOther,
    #[error("a part of it is larger than the GPU takes at once")]
    TooLarge,
    #[error("the GPU draws no more than {most} Gaussians at once")]
    TooMany { most: u64 },
    #[error("the GPU has no memory left for it")]
    NoRoom,
    #[error("reading it went wrong inside the app")]
    Broken,
}

impl UploadError {
    /// Whether that is so because of its bytes, and so each time.
    fn is_final(&self) -> bool {
        match self {
            UploadError::Media(MediaError::Unreadable { .. }) | UploadError::NoRoom => false,
            UploadError::Media(_)
            | UploadError::IsOther
            | UploadError::TooLarge
            | UploadError::TooMany { .. }
            | UploadError::Broken => true,
        }
    }
}

type Read<T> = dyn Fn(&Path) -> Result<Taking<T>, UploadError> + Send + Sync;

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
    /// Whether anybody was given it yet.
    is_seen: bool,
    /// What it was last read from and when, or is being.
    file: PathBuf,
    tried: Instant,
    is_read: bool,
    /// Whom to tell once it is there.
    wakes: Vec<Wake>,
}

pub(crate) enum State<T> {
    Waiting,
    Ready(Arc<T>),
    Refused(UploadError),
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
        read: impl Fn(&Path) -> Result<Taking<T>, UploadError> + Send + Sync + 'static,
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
        self.look_with_status(blob, file, wake).0
    }

    /// [`Uploads::look`], together with whether a read or retry is still in flight
    /// under the same shelf lock.
    fn look_with_status(
        self: &Arc<Self>,
        blob: BlobHash,
        file: &Path,
        wake: &Wake,
    ) -> (State<T>, bool) {
        let mut guard = self.shelf();
        let shelf = &mut *guard;
        shelf.clock += 1;
        let upload = shelf.uploads.entry(blob).or_insert_with(|| Upload {
            state: State::Waiting,
            bytes: 0,
            used: 0,
            is_seen: false,
            file: file.to_owned(),
            tried: Instant::now(),
            is_read: false,
            wakes: Vec::new(),
        });
        upload.used = shelf.clock;
        let is_due = match &upload.state {
            State::Waiting => true,
            State::Ready(_) => false,
            State::Refused(why) => {
                !why.is_final() && (upload.file != file || upload.tried.elapsed() > RETRY)
            }
        };
        if is_due && !upload.is_read {
            upload.is_read = true;
            upload.file = file.to_owned();
            shelf.queue.push_back((blob, file.to_owned()));
        }
        let is_told = |known: &Wake| Arc::ptr_eq(known, wake);
        if upload.is_read && !upload.wakes.iter().any(is_told) {
            upload.wakes.push(wake.clone());
        }
        let state = upload.state.clone();
        let reading = upload.is_read;
        upload.is_seen |= matches!(state, State::Ready(_));
        if !shelf.queue.is_empty() && shelf.readers < READERS {
            let uploads = self.clone();
            let thread = std::thread::Builder::new().name("3D Assets".to_owned());
            // Without one now, whoever asks next tries again.
            if thread.spawn(move || uploads.work()).is_ok() {
                shelf.readers += 1;
            }
        }
        (state, reading)
    }

    /// What there is of `blob`, whose bytes are in `file`, once it is read. `None` as
    /// soon as nobody waits for it any more, as `goes_on` says.
    pub(crate) fn wait(
        self: &Arc<Self>,
        blob: BlobHash,
        file: &Path,
        goes_on: impl Fn() -> bool,
    ) -> Option<Result<Arc<T>, UploadError>> {
        let (wakes, woken) = mpsc::channel();
        let wake: Wake = Arc::new(move || {
            let _ = wakes.send(());
        });
        while goes_on() {
            match self.look_with_status(blob, file, &wake) {
                (State::Ready(upload), _) => return Some(Ok(upload)),
                (State::Refused(why), false) => return Some(Err(why)),
                // That was before, and it is tried again.
                (State::Refused(_), true) | (State::Waiting, _) => {}
            }
            let _ = woken.recv_timeout(ASK_AGAIN);
        }
        None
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
            // Whoever waits for it would wait forever, as would all that is asked
            // for later, if this thread ended.
            let read = catch_unwind(AssertUnwindSafe(|| (self.read)(&file)));
            let read = read.unwrap_or(Err(UploadError::Broken));
            let (state, bytes) = match read {
                Ok((upload, bytes)) => (State::Ready(Arc::new(upload)), bytes),
                Err(why) => (State::Refused(why), 0),
            };
            let mut shelf = self.shelf();
            let mut wakes = Vec::new();
            if let Some(upload) = shelf.uploads.get_mut(&blob) {
                (upload.state, upload.bytes) = (state, bytes);
                (upload.is_read, upload.tried) = (false, Instant::now());
                wakes = std::mem::take(&mut upload.wakes);
            }
            drop(shelf);
            self.make_room_beside_what_is_awaited();
            for wake in wakes {
                wake();
            }
        }
    }

    /// Lets go of what is too much, now that something may not be held any more.
    pub(crate) fn make_room(&self) {
        self.shelf().make_room(self.limit, |_| true);
    }

    /// The same, but for what somebody still waits for.
    pub(crate) fn make_room_beside_what_is_awaited(&self) {
        self.shelf().make_room(self.limit, |upload| upload.is_seen);
    }

    fn shelf(&self) -> MutexGuard<'_, Shelf<T>> {
        // Nothing in between can panic and leave it half done.
        self.shelf.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<T> Shelf<T> {
    /// Lets go of what was used longest ago until all take no more than `limit`.
    /// What anybody holds stays, and so does what isn't `spare`.
    fn make_room(&mut self, limit: u64, spare: impl Fn(&Upload<T>) -> bool) {
        let mut taken: u64 = self.uploads.values().map(|upload| upload.bytes).sum();
        while taken > limit {
            let free = self.uploads.iter().filter(|(_, upload)| {
                let is_free =
                    matches!(&upload.state, State::Ready(it) if Arc::strong_count(it) == 1);
                is_free && spare(upload)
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

/// What `make` makes on the GPU, if that has room for it.
pub(crate) fn made<T>(device: &wgpu::Device, make: impl FnOnce() -> T) -> Result<T, UploadError> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let made = make();
    match pollster::block_on(scope.pop()) {
        Some(_) => Err(UploadError::NoRoom),
        None => Ok(made),
    }
}

/// Takes bytes to the GPU a strip at a time, and waits for each to be there. All
/// at once they would take the same room twice over, and hold up whoever
/// draws meanwhile: without room for what is on its way `wgpu` gives up the
/// whole device.
pub(crate) struct Strips<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    /// How many bytes were sent since it last waited.
    sent: usize,
}

impl Strips<'_> {
    pub(crate) fn new<'a>(device: &'a wgpu::Device, queue: &'a wgpu::Queue) -> Strips<'a> {
        Strips {
            device,
            queue,
            sent: 0,
        }
    }

    /// Fills `buffer` with `pieces`, from its start on. The size of one is a multiple
    /// of four bytes.
    pub(crate) fn fill<const N: usize>(
        &mut self,
        buffer: &wgpu::Buffer,
        pieces: impl Iterator<Item = [u8; N]>,
    ) {
        let mut strip: Vec<u8> = Vec::new();
        let mut at = 0;
        for piece in pieces {
            strip.extend(piece);
            if strip.len() >= STRIP {
                self.queue.write_buffer(buffer, at, &strip);
                at += strip.len() as u64;
                self.sent(strip.len());
                strip.clear();
            }
        }
        if !strip.is_empty() {
            self.queue.write_buffer(buffer, at, &strip);
            self.sent(strip.len());
        }
    }

    /// Fills the `level` of `texture`, which is `size` large, with `pixels`.
    pub(crate) fn paint(
        &mut self,
        texture: &wgpu::Texture,
        level: u32,
        size: wgpu::Extent3d,
        pixels: &[u8],
    ) {
        let row = pixels.len() / size.height as usize;
        let rows = (STRIP / row).max(1);
        for (strip, pixels) in (0..).zip(pixels.chunks(rows * row)) {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: level,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: strip * rows as u32,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row as u32),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    height: (pixels.len() / row) as u32,
                    ..size
                },
            );
            self.sent(pixels.len());
        }
    }

    fn sent(&mut self, bytes: usize) {
        self.sent += bytes;
        if self.sent >= STRIP {
            self.arrive();
        }
    }

    /// Waits for what was sent, without keeping anybody else from the GPU.
    fn arrive(&mut self) {
        self.sent = 0;
        self.queue.submit([]);
        let (arrived, arrives) = mpsc::channel();
        self.queue.on_submitted_work_done(move || {
            let _ = arrived.send(());
        });
        let since = Instant::now();
        while self.device.poll(wgpu::PollType::Poll).is_ok()
            && arrives.recv_timeout(Duration::from_millis(1)).is_err()
            && since.elapsed() < PATIENCE
        {}
    }

    /// Sends what is left.
    pub(crate) fn end(mut self) {
        if self.sent > 0 {
            self.arrive();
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
                if name == "crash" {
                    panic!("as it should");
                }
                let reason = format!("{name} is no number");
                match name.strip_prefix("gone ") {
                    Some(_) => Err(MediaError::Unreadable { reason }.into()),
                    None => match name.parse() {
                        Ok(bytes) => Ok((name, bytes)),
                        Err(_) => Err(MediaError::Decode { reason }.into()),
                    },
                }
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

    /// Its bytes are the same wherever they are, but one file may be gone.
    #[test]
    fn what_was_missing_is_read_from_another_file() {
        let files = Files::new(100);
        let blob = BlobHash::of(b"40");
        let look = |file| files.uploads.look(blob, Path::new(file), &files.wake);
        assert!(matches!(look("gone 40"), State::Waiting));
        files.woken.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(look("gone 40"), State::Refused(_)));
        assert_eq!(files.reads(), 1, "not again at once");
        // Until then it is as it was.
        assert!(matches!(look("40"), State::Refused(_)));
        files.woken.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(look("40"), State::Ready(_)));
    }

    #[test]
    fn a_crash_refuses_one_and_no_other() {
        let files = Files::new(100);
        files.look("crash");
        files.woken.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(
            files.look("crash"),
            State::Refused(UploadError::Broken)
        ));
        files.hold("40");
    }

    /// Two that are wanted in one picture are there together, and go once nobody
    /// has them.
    #[test]
    fn what_nobody_was_given_yet_stays() {
        let files = Files::new(100);
        files.look("70");
        files.look("80");
        for _ in 0..2 {
            files.woken.recv_timeout(Duration::from_secs(20)).unwrap();
        }
        let held = ["70", "80"].map(|file| match files.look(file) {
            State::Ready(upload) => upload,
            _ => panic!("{file} made room for the other"),
        });
        files.uploads.make_room();
        assert!(matches!(files.look("70"), State::Ready(_)));
        drop(held);
        files.look("80");
        files.uploads.make_room();
        assert!(matches!(files.look("70"), State::Waiting));
        assert!(matches!(files.look("80"), State::Ready(_)));
    }
}
