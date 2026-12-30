//! Saves accepted host keys away from the engine thread. A save waits for a lock that other
//! copies of linecon share, and the engine thread runs every session.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};

/// A host key question as it was shown, so that what is saved is the key that was accepted.
pub(crate) struct Question {
    pub number: i32,
    pub host: String,
    pub port: i32,
    pub key_type: String,
    pub key: String,
    /// Rejected, or its session was closed: a save that has not begun is dropped.
    pub withdrawn: AtomicBool,
}

struct Job {
    question: Arc<Question>,
    done: Box<dyn FnOnce() + Send>,
}

impl Job {
    fn run(self) {
        let q = &self.question;
        if q.withdrawn.load(Ordering::SeqCst) {
            return;
        }
        // A store that panics counts as a save that failed: the user did accept the key.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            crate::engine::current_hostkey_store().store(&q.host, q.port, &q.key_type, &q.key)
        }));
        (self.done)();
    }
}

/// Saves the key in `question`, then calls `done`. There is one thread, so keys are saved in
/// the order they were accepted, and saves that wait cannot pile up threads.
pub(crate) fn save(question: Arc<Question>, done: impl FnOnce() + Send + 'static) {
    static WORKER: OnceLock<Option<Sender<Job>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("host-key-save".into())
            .spawn(move || rx.into_iter().for_each(Job::run))
            .ok()
            .map(|_| tx)
    });
    let job = Job {
        question,
        done: Box::new(done),
    };
    match worker {
        Some(worker) => {
            if let Err(mpsc::SendError(job)) = worker.send(job) {
                job.run();
            }
        }
        // No thread to be had: saving here is slow at worst, not saving loses the key.
        None => job.run(),
    }
}
