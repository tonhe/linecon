//! Host name lookups for remote port forwards, away from the engine thread.
//!
//! The server decides how many forwarded connections open, so there is a fixed number of
//! threads for all sessions together, and a limit on how many lookups can wait for one.

use std::collections::VecDeque;
use std::ffi::{c_int, CString};
use std::sync::{Mutex, MutexGuard};

use linecon_putty_sys as sys;

const THREADS: usize = 4;
const QUEUE: usize = 64;

struct Job {
    id: u64,
    host: CString,
    family: c_int,
}

struct Pool {
    /// Never above `THREADS`. A thread only ends once `queue` is empty.
    running: usize,
    /// How many of them are in the middle of a lookup.
    busy: usize,
    queue: VecDeque<Job>,
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    running: 0,
    busy: 0,
    queue: VecDeque::new(),
});

fn pool() -> MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Hands over a finished lookup. Nothing but the engine thread looks inside.
struct Answer(*mut sys::lc_lookup);

unsafe impl Send for Answer {}

impl Answer {
    fn deliver(self, id: u64) {
        unsafe { sys::lc_lookup_done(id, self.0) }
    }
}

/// Starts a lookup, or queues it. False when the queue is full.
pub(crate) fn start(id: u64, host: CString, family: c_int) -> bool {
    let mut pool = pool();
    // Not the queue alone: a thread just started may not have taken its lookup off it yet.
    if pool.busy + pool.queue.len() >= THREADS + QUEUE {
        return false;
    }
    pool.queue.push_back(Job { id, host, family });
    if pool.running == THREADS {
        return true;
    }
    // Nobody waits for these threads, so quitting does not wait for a lookup either.
    let started = std::thread::Builder::new()
        .name("host-lookup".into())
        .spawn(work);
    if started.is_ok() {
        pool.running += 1;
    } else if pool.running == 0 {
        pool.queue.pop_back();
        return false;
    }
    true
}

/// Drops a lookup that has not started. One that has finishes, and its answer is thrown away.
pub(crate) fn cancel(id: u64) {
    pool().queue.retain(|job| job.id != id);
}

fn work() {
    loop {
        let job = {
            let mut pool = pool();
            let Some(job) = pool.queue.pop_front() else {
                pool.running -= 1;
                return;
            };
            pool.busy += 1;
            job
        };
        let answer = Answer(unsafe { sys::lc_lookup_run(job.host.as_ptr(), job.family) });
        pool().busy -= 1;
        crate::engine::run_on_engine(move || answer.deliver(job.id));
    }
}
