//! A wait for tests that share the engine thread with other tests.

use std::time::{Duration, Instant};

/// Asks the engine something small. True if it had to wait, because the engine was busy
/// with someone else's work.
pub(crate) fn engine_was_busy() -> bool {
    let asked = Instant::now();
    linecon_engine::stall_for_test(Duration::ZERO);
    asked.elapsed() >= Duration::from_millis(150)
}

/// Waits for `done`. The engine runs every session in the process on one thread, so while
/// this waits it asks the engine something small now and then. If that has to wait, the
/// engine is busy with someone else's work, and `patience` starts again from the moment
/// it answered. It only gives up once the engine has been idle for `patience` and what was
/// waited for has still not come.
pub(crate) fn wait_for(patience: Duration, what: &dyn Fn() -> String, done: &dyn Fn() -> bool) {
    let mut idle_since = Instant::now();
    let mut probed = Instant::now();
    while !done() {
        if probed.elapsed() >= Duration::from_millis(100) {
            linecon_engine::stall_for_test(Duration::ZERO);
            if probed.elapsed() >= Duration::from_millis(250) {
                idle_since = Instant::now();
            }
            probed = Instant::now();
        }
        assert!(idle_since.elapsed() < patience, "{}", what());
        std::thread::sleep(Duration::from_millis(5));
    }
}
