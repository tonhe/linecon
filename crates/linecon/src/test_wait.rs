//! A wait for tests that share the engine thread with other tests.

use std::time::{Duration, Instant};

/// Asks the engine something small. True if it had to wait, because the engine was busy
/// with someone else's work.
pub(crate) fn engine_was_busy() -> bool {
    let asked = Instant::now();
    linecon_engine::stall_for_test(Duration::ZERO);
    asked.elapsed() >= Duration::from_millis(150)
}

/// A deadline for a test that waits on engine work. The engine runs every session in the
/// process on one thread, and other tests hold it. While this is asked whether there is
/// patience left, it asks the engine something small now and then. If that has to wait,
/// the engine was busy with someone else's work, and `patience` starts again from the
/// moment it answered. So it runs out only once the engine has been idle for `patience`.
pub(crate) struct Patience {
    patience: Duration,
    idle_since: Instant,
    probed: Instant,
}

impl Patience {
    pub(crate) fn new(patience: Duration) -> Self {
        Self {
            patience,
            idle_since: Instant::now(),
            probed: Instant::now(),
        }
    }

    /// True while there is patience left.
    pub(crate) fn left(&mut self) -> bool {
        if self.probed.elapsed() >= Duration::from_millis(100) {
            linecon_engine::stall_for_test(Duration::ZERO);
            if self.probed.elapsed() >= Duration::from_millis(250) {
                self.idle_since = Instant::now();
            }
            self.probed = Instant::now();
        }
        self.idle_since.elapsed() < self.patience
    }
}

/// Waits for `done`, with [`Patience`]: it gives up only once the engine has been idle for
/// `patience` and what was waited for has still not come.
pub(crate) fn wait_for(patience: Duration, what: &dyn Fn() -> String, done: &dyn Fn() -> bool) {
    let mut patience = Patience::new(patience);
    while !done() {
        assert!(patience.left(), "{}", what());
        std::thread::sleep(Duration::from_millis(5));
    }
}
