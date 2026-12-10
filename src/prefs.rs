//! A small JSON file the app remembers things in (theme, window choices, recent entries).
//! Missing or garbled means defaults, but a garbled file is never written over: the first write
//! keeps it aside as `prefs.json.broken` (replacing an older copy, as in VibeBackup), and the
//! window says so. A file that is there but cannot be read right now is never overwritten. The
//! window's changes are kept as changes, not as a merged value: every write reads the file afresh
//! and puts the unwritten changes onto what it read, each exactly once, so another instance's
//! prefs stay, even when this window started on defaults because the file could not be read
//! then (the family's design). Writes happen off the UI thread, whole or
//! not at all.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// One change of this window's to the prefs (set a field), applied onto the newest prefs right
/// before each write. An absolute setter, never a toggle: it is put onto every fresh read until
/// it is written.
pub type Change<T> = Arc<dyn Fn(&mut T) + Send + Sync>;

/// The app's wake-up, called when a write kept a damaged file aside.
type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct Store<T> {
    path: PathBuf,
    /// This window's changes that are not in the file yet, oldest first.
    changes: Arc<Mutex<Vec<Change<T>>>>,
    /// This window's prefs as last loaded or written: what the changes go onto when the file is
    /// missing or garbled.
    own: Arc<Mutex<T>>,
    write: Arc<Mutex<()>>,
    /// `load` found the file garbled.
    broken: Arc<AtomicBool>,
    /// The garbled file `load` found (told at start); cleared once a good file is written.
    noted: Arc<AtomicBool>,
    /// A garbled file was kept aside and the good one not written yet.
    aside: Arc<AtomicBool>,
    /// A garbled file was kept aside and replaced that nobody has told the user about yet
    /// (`take_went_bad`).
    went_bad: Arc<AtomicBool>,
    /// Called (on the saving thread) when `went_bad` is set: the app takes it in.
    waker: Arc<Mutex<Option<Waker>>>,
    /// Stopped (`stop`, at exit when `finish` gave up): nothing more is written but a write
    /// already inside `write_atomic` (whole or not at all).
    stopped: Arc<AtomicBool>,
    /// Reads the file and never writes it (a portable copy whose folder cannot be written): the
    /// changes go onto the prefs in memory.
    memory_only: bool,
    /// A memory-only store's changes were put on: `load` hands back those, not the file.
    applied: Arc<AtomicBool>,
}

/// How long the window waits at exit for the last prefs save (`finish`), as the family's apps.
pub const EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

impl<T> Clone for Store<T> {
    fn clone(&self) -> Self {
        Store {
            path: self.path.clone(),
            changes: self.changes.clone(),
            own: self.own.clone(),
            write: self.write.clone(),
            broken: self.broken.clone(),
            noted: self.noted.clone(),
            aside: self.aside.clone(),
            went_bad: self.went_bad.clone(),
            waker: self.waker.clone(),
            stopped: self.stopped.clone(),
            memory_only: self.memory_only,
            applied: self.applied.clone(),
        }
    }
}

/// A lock that a panic elsewhere does not turn into a second one (the test rigs flush in Drop).
fn lock<X>(m: &Mutex<X>) -> MutexGuard<'_, X> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where a garbled file is kept: `prefs.json.broken`.
pub fn broken_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".broken");
    path.with_file_name(name)
}

/// Defaults when the file is missing or garbled; an error when it is there but unreadable now.
pub fn read<T: DeserializeOwned + Default>(path: &Path) -> std::io::Result<T> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(serde_json::from_str(&t).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.kind() == std::io::ErrorKind::InvalidData => Ok(T::default()),
        Err(e) => Err(e),
    }
}

/// Whole or not at all: a crash or a power cut mid-write leaves the old file. The temp file sits
/// beside the target and is this process's own (named by its id, and made create-new), so
/// neither a second instance writing at the same moment nor a file of the user's that happens to
/// have its name is ever written into or removed: a name already taken moves on to the next.
/// It is on the disk (`sync_all`, FlushFileBuffers) before it takes the name, so a power cut
/// right after cannot leave the name on zeros, and it is removed on every error. std's
/// rename replaces with POSIX semantics on NTFS: a reader holding the file open (another
/// instance, a scanner) does not block it, where MoveFileExW is refused. The new file takes the
/// folder's attributes and ACL, as before.
pub fn write_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let pid = std::process::id();
    let mut n = 0;
    let (tmp, mut file) = loop {
        let tmp = path.with_extension(if n == 0 { format!("{pid}.tmp") } else { format!("{pid}-{n}.tmp") });
        // FILE_FLAG_OPEN_REPARSE_POINT: a link at the temporary name (even one leading nowhere)
        // is a name taken, never a way to make or write its target.
        match std::os::windows::fs::OpenOptionsExt::custom_flags(std::fs::OpenOptions::new().write(true).create_new(true), 0x0020_0000).open(&tmp) {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 20 => n += 1,
            Err(e) => return Err(e),
        }
    };
    let r = file.write_all(body).and_then(|_| file.sync_all());
    drop(file);
    let r = r.and_then(|_| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

impl<T: Serialize + DeserializeOwned + Default + Clone + PartialEq + Send + 'static> Store<T> {
    pub fn new(path: PathBuf) -> Store<T> {
        Store {
            path,
            changes: Default::default(),
            own: Default::default(),
            write: Default::default(),
            broken: Default::default(),
            noted: Default::default(),
            aside: Default::default(),
            went_bad: Default::default(),
            waker: Default::default(),
            stopped: Default::default(),
            memory_only: false,
            applied: Default::default(),
        }
    }

    /// A store that reads `path` and never writes it (nor sets a garbled one aside): a portable
    /// copy in a folder it cannot write to. Changes last until the app closes.
    pub fn memory_only(path: PathBuf) -> Store<T> {
        Store { memory_only: true, ..Store::new(path) }
    }

    pub fn is_memory_only(&self) -> bool {
        self.memory_only
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The prefs, defaults when missing, garbled or unreadable now. Reads only; a garbled file
    /// is noted (`broken`) and kept aside by the first write.
    pub fn load(&self) -> T {
        if self.memory_only && self.applied.load(Ordering::SeqCst) {
            return lock(&self.own).clone();
        }
        let v = match std::fs::read(&self.path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|_| {
                // Memory only: a garbled file is never set aside, so nothing is said of it.
                if self.memory_only {
                    return T::default();
                }
                self.broken.store(true, Ordering::Relaxed);
                self.noted.store(true, Ordering::SeqCst);
                T::default()
            }),
            Err(_) => T::default(),
        };
        *lock(&self.own) = v.clone();
        v
    }

    /// `load` found the file garbled (the window tells the user).
    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    /// One change of this window's: kept until it is in the file, and written on a short-lived
    /// thread (`flush`): the caller's thread never reads the file (on a profile that hangs, a
    /// read froze the window). Changes keep their order; `flush` at exit writes what is left.
    pub fn change(&self, f: impl Fn(&mut T) + Send + Sync + 'static) {
        self.push(f);
        let me = self.clone();
        std::thread::spawn(move || me.flush());
    }

    /// Queue a change without writing it (`change` then writes it on a thread of its own).
    fn push(&self, f: impl Fn(&mut T) + Send + Sync + 'static) {
        lock(&self.changes).push(Arc::new(f));
    }

    /// A garbled file that went bad while the window was open (the one found at start was told
    /// then) was kept aside and this window's prefs written in its place: the window says so,
    /// once.
    pub fn take_went_bad(&self) -> bool {
        self.went_bad.swap(false, Ordering::SeqCst)
    }

    /// Who hears that a write kept a damaged file aside (the app's wake-up).
    pub fn set_waker(&self, f: Waker) {
        *lock(&self.waker) = Some(f);
    }

    /// From now on nothing is written: `flush` checks it after taking the store's write, before
    /// a garbled file is moved aside and again right before writing, so only a write already
    /// inside `write_atomic` can still land (whole or not at all). Changes still waiting are
    /// lost, as when the process ends.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// Whether `stop` was called.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// At exit: what is still unwritten goes onto the file as it is now (`flush`), on a thread of
    /// its own, waited for at most `limit`: a prefs file on a share that stopped answering never
    /// holds the window's exit for good (its read, or a change's save stuck in one and holding
    /// the store's write, would). True when the save ended in time; on a give-up the store is
    /// stopped (`stop`), so nothing is written after it, and the changes not written are lost,
    /// unsaid, as when the process ends.
    pub fn finish(&self, limit: std::time::Duration) -> bool {
        let me = self.clone();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            me.flush();
            let _ = tx.send(());
        });
        if rx.recv_timeout(limit).is_err() {
            self.stop();
            return false;
        }
        true
    }

    /// Write the unwritten changes: read the file afresh, put every change onto it in order,
    /// write the result, and only then forget the changes. While the file cannot be read nothing
    /// is written and the changes wait for the next write (one still waiting at exit is lost:
    /// never this window's defaults over a file it could not read). A garbled file is kept aside
    /// first (never written over), and a garbled or missing one is replaced by this window's
    /// own prefs with the changes.
    pub fn flush(&self) {
        let _w = lock(&self.write);
        // Stopped while this waited for the write: nothing more lands.
        if self.stopped() {
            return;
        }
        let n = lock(&self.changes).len();
        if n == 0 {
            return;
        }
        // Memory only: the changes go onto the prefs in memory, nothing is read or written.
        if self.memory_only {
            let todo: Vec<Change<T>> = lock(&self.changes).drain(..n).collect();
            let mut own = lock(&self.own);
            for f in &todo {
                f(&mut own);
            }
            self.applied.store(true, Ordering::SeqCst);
            return;
        }
        let base = match std::fs::read(&self.path) {
            Ok(b) => match serde_json::from_slice::<T>(&b) {
                Ok(v) => Some(v),
                // Stopped while it was read: the person's file is not moved aside either.
                Err(_) if self.stopped() => None,
                // Garbled: kept aside (replacing an older copy), never written over.
                Err(_) if std::fs::rename(&self.path, broken_path(&self.path)).is_ok() => {
                    self.aside.store(true, Ordering::SeqCst);
                    Some(lock(&self.own).clone())
                }
                Err(_) => None,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(lock(&self.own).clone()),
            Err(_) => None,
        };
        let Some(mut v) = base else { return };
        let todo: Vec<Change<T>> = lock(&self.changes)[..n].to_vec();
        for f in &todo {
            f(&mut v);
        }
        // Stopped while the changes were read and applied: nothing lands (the changes wait, as
        // for a file that cannot be written).
        if self.stopped() {
            return;
        }
        let ok = serde_json::to_vec_pretty(&v).map(|b| write_atomic(&self.path, &b).is_ok()).unwrap_or(false);
        if ok {
            lock(&self.changes).drain(..n);
            *lock(&self.own) = v;
            // Kept aside and replaced: now it is true to say so (unless it is the one told at start).
            if self.aside.swap(false, Ordering::SeqCst) && !self.noted.load(Ordering::SeqCst) {
                self.went_bad.store(true, Ordering::SeqCst);
                let w = lock(&self.waker).clone();
                if let Some(w) = w {
                    w();
                }
            }
            self.noted.store(false, Ordering::SeqCst);
        }
    }
}
