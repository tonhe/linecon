//! Reads key files and certificates away from the engine thread and the caller's.
//!
//! A file can sit on a drive that never answers, and nothing can interrupt a read of it. So the
//! number of threads is fixed, and one file or folder can only ever hold up some of them. A
//! drive that is gone can still take them all through files in several folders. Nobody waits
//! for a thread: whoever asked gives up after a while, and what the read still brings is wiped.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use linecon_putty_sys as sys;

const THREADS: usize = 16;
/// How many of them can be busy with one file.
const PER_FILE: usize = 4;
/// How many of them can be busy with the files of one folder, which is most likely one drive.
const PER_FOLDER: usize = 8;
/// The same as for a login, in `key_load.c`.
const LIMIT: Duration = Duration::from_secs(30);

/// In milliseconds, for tests. 0 for `LIMIT`.
static TEST_LIMIT: AtomicU64 = AtomicU64::new(0);

/// A file's contents, wiped when dropped.
pub(crate) struct KeyRead(*mut sys::lc_key_read);

// One thread at a time has it, and nothing in it belongs to a thread.
unsafe impl Send for KeyRead {}

impl KeyRead {
    /// For the C functions that look at it, on the engine thread.
    pub(crate) fn as_ptr(&self) -> *mut sys::lc_key_read {
        self.0
    }

    fn run(&self) {
        unsafe { sys::lc_key_read_run(self.0) }
    }

    /// Hands it to the login that asked. Engine thread only.
    fn deliver(self, id: u64) {
        let read = self.0;
        std::mem::forget(self);
        unsafe { sys::lc_key_read_done(id, read) }
    }
}

impl Drop for KeyRead {
    fn drop(&mut self) {
        unsafe { sys::lc_key_read_free(self.0) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asker {
    /// The shim's number for it.
    Login(u64),
    Call(u64),
}

struct Job {
    asker: Asker,
    path: CString,
    read: KeyRead,
    /// Where a `Call` waits.
    answer: Option<Sender<KeyRead>>,
}

struct Pool {
    /// Never above `THREADS`.
    running: usize,
    /// The files being read, once for each thread.
    busy: Vec<CString>,
    queue: VecDeque<Job>,
}

impl Pool {
    /// The first job whose file and folder do not already have their share of the threads.
    fn next(&mut self) -> Option<Job> {
        let busy = &self.busy;
        let free = |job: &Job| {
            let folder = folder(&job.path);
            busy.iter().filter(|p| **p == job.path).count() < PER_FILE
                && busy.iter().filter(|p| self::folder(p) == folder).count() < PER_FOLDER
        };
        let at = self.queue.iter().position(free)?;
        self.queue.remove(at)
    }
}

/// The folder as the path spells it. Asking the drive about it could take as long as the read.
fn folder(path: &CStr) -> Option<PathBuf> {
    let path = Path::new(path.to_str().ok()?);
    path.parent().map(Path::to_path_buf)
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    running: 0,
    busy: Vec::new(),
    queue: VecDeque::new(),
});

fn pool() -> MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

fn start(job: Job) {
    let mut pool = pool();
    pool.queue.push_back(job);
    if pool.running == THREADS {
        return;
    }
    // Nobody waits for these threads, so quitting does not wait for a file either.
    let started = std::thread::Builder::new()
        .name("key-file".into())
        .spawn(work);
    if started.is_ok() {
        pool.running += 1;
    }
    // Otherwise it stays queued for the next thread, or until whoever asked gives up.
}

fn cancel(asker: Asker) {
    let mut pool = pool();
    let at = pool.queue.iter().position(|job| job.asker == asker);
    let dropped = at.and_then(|at| pool.queue.remove(at));
    drop(pool);
    drop(dropped);
}

/// Ends once there is nothing it may read. A job left waiting for its file's or folder's
/// share is picked up by one of the threads that hold it.
fn work() {
    loop {
        let job = {
            let mut pool = pool();
            let Some(job) = pool.next() else {
                pool.running -= 1;
                return;
            };
            pool.busy.push(job.path.clone());
            job
        };
        job.read.run();
        {
            let mut pool = pool();
            if let Some(at) = pool.busy.iter().position(|path| *path == job.path) {
                pool.busy.swap_remove(at);
            }
        }
        let Job {
            asker,
            read,
            answer,
            ..
        } = job;
        match (asker, answer) {
            (Asker::Login(id), _) => crate::engine::run_on_engine(move || read.deliver(id)),
            // Comes back, and is wiped, if the caller has given up.
            (Asker::Call(_), Some(answer)) => drop(answer.send(read)),
            (Asker::Call(_), None) => {}
        }
    }
}

/// Starts reading a login's file. The answer goes to `lc_key_read_done`.
///
/// # Safety
/// `read` must come from the shim, which gives it away here.
pub(crate) unsafe fn start_for_login(id: u64, path: &CStr, read: *mut sys::lc_key_read) {
    start(Job {
        asker: Asker::Login(id),
        path: path.to_owned(),
        read: KeyRead(read),
        answer: None,
    });
}

/// Drops a login's read that has not started. One that has finishes, and is then wiped.
pub(crate) fn cancel_for_login(id: u64) {
    cancel(Asker::Login(id));
}

/// Reads a file and waits for it. None if that takes too long. A file that cannot be read is
/// one with an error in it.
pub(crate) fn read(path: CString) -> Option<KeyRead> {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let asker = Asker::Call(LAST.fetch_add(1, Ordering::Relaxed));
    let (answer, read) = channel();
    start(Job {
        asker,
        read: KeyRead(unsafe { sys::lc_key_read_new(path.as_ptr()) }),
        path,
        answer: Some(answer),
    });
    let limit = match TEST_LIMIT.load(Ordering::Relaxed) {
        0 => LIMIT,
        ms => Duration::from_millis(ms),
    };
    let read = read.recv_timeout(limit).ok();
    if read.is_none() {
        cancel(asker);
    }
    read
}

pub(crate) fn set_test_limit(limit: Option<Duration>) {
    let ms = limit.map_or(0, |limit| limit.as_millis() as u64);
    TEST_LIMIT.store(ms, Ordering::Relaxed);
}
