//! What the window is waiting for a disk to do, said once the wait is long enough to notice. A
//! disk that answers at once is never mentioned, since the notice would only flicker.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// A wait shorter than this is not worth a message.
pub(super) const SHOW_AFTER: Duration = Duration::from_millis(500);

/// Kept by the thread that does the work. The wait is over once it is dropped, however the
/// thread ends.
pub(super) type Waited = Arc<()>;

struct Wait {
    says: String,
    since: Instant,
    going: Weak<()>,
}

#[derive(Default)]
pub(super) struct Waits(Vec<Wait>);

impl Waits {
    /// Starts a wait that `says` describes.
    pub(super) fn begin(&mut self, says: String) -> Waited {
        let waited = Arc::new(());
        self.0.push(Wait {
            says,
            since: Instant::now(),
            going: Arc::downgrade(&waited),
        });
        waited
    }

    /// Forgets the waits that are over. Gives how long until the next of the others is worth
    /// a message, if it isn't yet.
    pub(super) fn tidy(&mut self) -> Option<Duration> {
        self.0.retain(|wait| wait.going.strong_count() > 0);
        self.0
            .iter()
            .filter_map(|wait| SHOW_AFTER.checked_sub(wait.since.elapsed()))
            .min()
    }

    /// What to say, oldest first.
    pub(super) fn shown(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(|wait| wait.going.strong_count() > 0 && wait.since.elapsed() >= SHOW_AFTER)
            .map(|wait| wait.says.as_str())
    }
}
