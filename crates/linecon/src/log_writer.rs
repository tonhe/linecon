//! Writes a pane's session logs on their own thread. A log can be on a network drive that has
//! stopped answering, and neither the session nor the window may wait for it.
//!
//! What is to be written waits in a queue, in memory. The lock around it is never held while
//! the disk is used, so looking at the state of the log is always quick.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use time::OffsetDateTime;

use crate::pane::Repaint;
use crate::session_log::{log_path, now, Ended, LogOptions, SessionLog};
use crate::sftp_pane::human_size;

/// Waiting output already here is written together, up to about this much.
const BATCH: usize = 64 * 1024;

/// What a waiting entry takes besides its bytes.
const ENTRY: usize = 64;

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// The most output kept in memory for one pane.
    pub cap: usize,
    /// A drive that has finished nothing for this long is not moving.
    pub stalled: Duration,
    /// Waiting this long for the drive is said in the tab.
    pub slow: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            cap: 16 * 1024 * 1024,
            stalled: Duration::from_secs(1),
            slow: Duration::from_secs(10),
        }
    }
}

/// Once the limit is reached: whether the session waits for the drive, as opposed to going on
/// with a gap in its log. `still` is how long ago the drive last finished something.
fn worth_waiting(still: Duration, limits: &Limits) -> bool {
    still < limits.stalled
}

/// Every log in the program has a number, in the order they were started.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// The files of logs that have ended and are still being written, by the log's number.
static CLOSING: Mutex<BTreeMap<u64, PathBuf>> = Mutex::new(BTreeMap::new());
static CLOSED: Condvar = Condvar::new();

fn closing() -> MutexGuard<'static, BTreeMap<u64, PathBuf>> {
    CLOSING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Waits until no earlier log in the program is still being written to `path`. Only earlier
/// ones count, so two logs never wait for each other.
fn wait_for_earlier(number: u64, path: &Path) {
    let mut logs = closing();
    while logs.range(..number).any(|(_, p)| p == path) {
        logs = CLOSED.wait(logs).unwrap_or_else(|e| e.into_inner());
    }
}

/// A log that is ending. Dropped once its file is closed, or if closing it panics.
struct Closing(u64);

impl Drop for Closing {
    fn drop(&mut self) {
        closing().remove(&self.0);
        CLOSED.notify_all();
    }
}

enum Job {
    Open {
        number: u64,
        options: Box<LogOptions>,
        at: OffsetDateTime,
        /// Started by hand, so the answer goes to whoever asked.
        asked: bool,
        /// Goes on with the pane's last log instead of replacing it.
        go_on: bool,
    },
    Data {
        bytes: Vec<u8>,
        at: OffsetDateTime,
    },
    Gap {
        bytes: u64,
        at: OffsetDateTime,
    },
    Finish {
        log: Closing,
        at: OffsetDateTime,
    },
}

impl Job {
    fn size(&self) -> usize {
        ENTRY
            + match self {
                Job::Data { bytes, .. } => bytes.len(),
                _ => 0,
            }
    }
}

/// The log output goes to now.
struct Current {
    number: u64,
    path: PathBuf,
    /// The file is open. Until then the log is only starting.
    on: bool,
}

/// What the tab says about missing output.
struct Missing {
    path: PathBuf,
    /// None while output is still being dropped.
    bytes: Option<u64>,
    /// The log ended since.
    ended: bool,
}

/// What the tab says about a log that failed.
struct Problem {
    text: String,
    /// It is about a log that had already ended, so a new one starting does not settle it.
    ended: bool,
}

struct State {
    queue: VecDeque<Job>,
    /// The size of everything not yet written, what the thread has in hand included.
    waiting: usize,
    /// The thread has work.
    busy: bool,
    /// When the drive last finished something, or was first given work.
    moved: Instant,
    /// The thread is there.
    running: bool,
    /// The pane is gone and nothing more will come.
    pane_closed: bool,
    current: Option<Current>,
    /// The file of the newest log, open or not.
    path: PathBuf,
    /// The newest file that was opened.
    opened: Option<PathBuf>,
    /// Bytes dropped since output last fitted. Not 0 means output is being dropped.
    gap: u64,
    /// Bytes missing from the current log in all.
    missing_total: u64,
    missing: Option<Missing>,
    missing_dismissed: bool,
    problem: Option<Problem>,
    /// Something took so long that it was said, and the log has not caught up since.
    behind: bool,
    slow_dismissed: bool,
    /// How a start by hand went.
    started: Option<Result<PathBuf, String>>,
    /// A log that failed after its pane closed.
    late_failure: Option<String>,
}

struct Inner {
    state: Mutex<State>,
    changed: Condvar,
    limits: Limits,
    repaint: Repaint,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl State {
    fn push(&mut self, job: Job) {
        if !self.busy {
            self.busy = true;
            self.moved = Instant::now();
        }
        self.waiting += job.size();
        self.queue.push_back(job);
    }

    fn is_current(&self, number: u64) -> bool {
        self.current.as_ref().is_some_and(|c| c.number == number)
    }

    /// Puts what was dropped into the log as a line, before anything that comes after it.
    fn end_gap(&mut self) {
        if self.gap == 0 {
            return;
        }
        let bytes = std::mem::take(&mut self.gap);
        self.push(Job::Gap { bytes, at: now() });
        self.missing = Some(Missing {
            path: self.path.clone(),
            bytes: Some(self.missing_total),
            ended: false,
        });
        self.missing_dismissed = false;
    }

    fn drop_output(&mut self, bytes: usize) {
        if self.gap == 0 {
            self.missing = Some(Missing {
                path: self.path.clone(),
                bytes: None,
                ended: false,
            });
            self.missing_dismissed = false;
        }
        self.gap += bytes as u64;
        self.missing_total += bytes as u64;
    }

    /// The drive finished something.
    fn moved(&mut self, limits: &Limits) {
        if self.moved.elapsed() >= limits.slow {
            self.behind = true;
        }
        self.moved = Instant::now();
    }

    fn slow(&self, limits: &Limits) -> bool {
        self.behind || (self.busy && self.moved.elapsed() >= limits.slow)
    }

    /// The log `number` is written to `path` now, which changes when it moves to a new file.
    fn now_at(&mut self, number: u64, path: &Path) {
        if self.opened.as_deref() != Some(path) {
            self.opened = Some(path.to_path_buf());
        }
        if let Some(current) = self.current.as_mut().filter(|c| c.number == number) {
            if current.path != path {
                current.path = path.to_path_buf();
                self.path = path.to_path_buf();
            }
        } else if let Some(p) = closing().get_mut(&number) {
            *p = path.to_path_buf();
        }
    }

    /// Output goes nowhere from here, so what was missing is said by why.
    fn end_current(&mut self) {
        self.current = None;
        self.gap = 0;
        self.missing = None;
    }

    /// The log `number` failed. `current` is what to say while output still goes to it, and
    /// `ended` when it had already ended.
    fn failed(&mut self, number: u64, current: String, ended: String, closed: String) {
        if self.is_current(number) {
            self.end_current();
            self.problem = Some(Problem {
                text: current,
                ended: false,
            });
        } else if self.pane_closed {
            self.late_failure = Some(closed);
        } else {
            self.problem = Some(Problem {
                text: ended,
                ended: true,
            });
        }
    }
}

/// A pane's logs, one after the other. Clones are the same logs.
#[derive(Clone)]
pub(crate) struct LogWriter(Arc<Inner>);

impl LogWriter {
    pub(crate) fn new(repaint: Repaint) -> Self {
        Self::with_limits(repaint, Limits::default())
    }

    pub(crate) fn with_limits(repaint: Repaint, limits: Limits) -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                waiting: 0,
                busy: false,
                moved: Instant::now(),
                running: false,
                pane_closed: false,
                current: None,
                path: PathBuf::new(),
                opened: None,
                gap: 0,
                missing_total: 0,
                missing: None,
                missing_dismissed: false,
                problem: None,
                behind: false,
                slow_dismissed: false,
                started: None,
                late_failure: None,
            }),
            changed: Condvar::new(),
            limits,
            repaint,
        }))
    }

    /// Starts a log if there is none. It is on once its file is open.
    pub(crate) fn open(&self, options: &LogOptions, asked: bool) -> std::io::Result<()> {
        self.start(options, asked, false)
    }

    /// Like `open`, for a pane that connected again by itself: goes on with its last log.
    pub(crate) fn go_on(&self, options: &LogOptions) -> std::io::Result<()> {
        self.start(options, false, true)
    }

    fn start(&self, options: &LogOptions, asked: bool, go_on: bool) -> std::io::Result<()> {
        let mut state = self.0.lock();
        if state.current.is_some() {
            return Ok(());
        }
        if !state.running {
            let inner = self.0.clone();
            std::thread::Builder::new()
                .name("session-log".into())
                .spawn(move || run(&inner))?;
            state.running = true;
        }
        let at = now();
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = log_path(options, at);
        state.path = path.clone();
        state.current = Some(Current {
            number,
            path,
            on: false,
        });
        state.missing_total = 0;
        state.started = None;
        state.push(Job::Open {
            number,
            options: Box::new(options.clone()),
            at,
            asked,
            go_on,
        });
        self.0.changed.notify_all();
        Ok(())
    }

    /// Logs received bytes. At the limit this waits for a drive that is moving, until `stop`.
    pub(crate) fn write(&self, bytes: &[u8], stop: &AtomicBool) {
        let at = now();
        let mut state = self.0.lock();
        let Some(number) = state.current.as_ref().map(|c| c.number) else {
            return;
        };
        loop {
            let stopping = stop.load(Ordering::SeqCst);
            if state.gap == 0 && (stopping || state.waiting < self.0.limits.cap) {
                let bytes = bytes.to_vec();
                state.push(Job::Data { bytes, at });
                self.0.changed.notify_all();
                return;
            }
            if stopping || !worth_waiting(state.moved.elapsed(), &self.0.limits) {
                state.drop_output(bytes.len());
                return;
            }
            // `stop` is set without a wake, so look again soon.
            state = self
                .0
                .changed
                .wait_timeout(state, Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner())
                .0;
            if !state.is_current(number) {
                return;
            }
        }
    }

    /// Ends the log. What is waiting is still written, then the disconnect line.
    pub(crate) fn close(&self) {
        let mut state = self.0.lock();
        if state.current.is_none() {
            return;
        }
        state.end_gap();
        if let Some(missing) = state.missing.as_mut() {
            missing.ended = true;
        }
        if let Some(Current { number, path, .. }) = state.current.take() {
            closing().insert(number, path);
            state.push(Job::Finish {
                log: Closing(number),
                at: now(),
            });
        }
        self.0.changed.notify_all();
    }

    /// The pane is closing. The thread ends once the last log is written.
    pub(crate) fn pane_closed(&self) {
        self.0.lock().pane_closed = true;
        self.0.changed.notify_all();
    }

    /// Nothing is left to write and nothing more will come.
    pub(crate) fn is_done(&self) -> bool {
        let state = self.0.lock();
        state.pane_closed && !state.running
    }

    /// Waits for `is_done`, and says whether it was in time.
    pub(crate) fn wait_done(&self, deadline: Instant) -> bool {
        let limit = deadline.saturating_duration_since(Instant::now());
        let (state, _) = self
            .0
            .changed
            .wait_timeout_while(self.0.lock(), limit, |s| s.running || !s.pane_closed)
            .unwrap_or_else(|e| e.into_inner());
        state.pane_closed && !state.running
    }

    /// The thread has nothing to do.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        !self.0.lock().busy
    }

    /// The file is open and output goes to it.
    #[cfg(test)]
    pub(crate) fn is_on(&self) -> bool {
        self.0.lock().current.as_ref().is_some_and(|c| c.on)
    }

    /// On, or about to be.
    pub(crate) fn is_active(&self) -> bool {
        self.0.lock().current.is_some()
    }

    /// The file being written, or the last one written.
    pub(crate) fn file(&self) -> Option<PathBuf> {
        self.0.lock().opened.clone()
    }

    /// The file of the newest log, open or not.
    pub(crate) fn newest(&self) -> PathBuf {
        self.0.lock().path.clone()
    }

    /// How a start by hand went, once.
    pub(crate) fn take_started(&self) -> Option<Result<PathBuf, String>> {
        self.0.lock().started.take()
    }

    /// What went wrong after the pane closed, once.
    pub(crate) fn take_late_failure(&self) -> Option<String> {
        self.0.lock().late_failure.take()
    }

    /// What the tab says about its log, the most pressing first.
    pub(crate) fn problem(&self) -> Option<String> {
        let state = self.0.lock();
        if let Some(missing) = state.missing.as_ref().filter(|_| !state.missing_dismissed) {
            let path = missing.path.display();
            return Some(match missing.bytes {
                None => format!(
                    "The log is not keeping up and new output is not being saved ({path}). The \
                     drive may be slow or not answering."
                ),
                Some(bytes) => {
                    let size = human_size(bytes);
                    let again = if missing.ended {
                        ""
                    } else {
                        " Saving has started again."
                    };
                    format!("The log is missing {size} of output ({path}).{again}")
                }
            });
        }
        if state.slow(&self.0.limits) && !state.slow_dismissed {
            return Some(format!(
                "The log is waiting for its drive ({}). Output is being kept and will be saved \
                 if the drive answers.",
                state.path.display()
            ));
        }
        state.problem.as_ref().map(|p| p.text.clone())
    }

    /// Hides what `problem` says now. Something new brings it back.
    pub(crate) fn dismiss_problem(&self) {
        let mut state = self.0.lock();
        if state.missing.is_some() && !state.missing_dismissed {
            state.missing_dismissed = true;
        } else if state.slow(&self.0.limits) && !state.slow_dismissed {
            state.slow_dismissed = true;
        } else {
            state.problem = None;
        }
    }

    /// How long until the wait for the drive is worth saying, if it is waiting.
    pub(crate) fn slow_in(&self) -> Option<Duration> {
        let state = self.0.lock();
        state
            .busy
            .then(|| self.0.limits.slow.checked_sub(state.moved.elapsed()))
            .flatten()
    }

    pub(crate) fn say_not_logging(&self, why: &str) {
        self.0.lock().problem = Some(Problem {
            text: format!("Not logging this session. {why}."),
            ended: false,
        });
    }
}

/// A panic in the thread ends the log. Saying nothing would leave the tab claiming to log.
struct Panicked<'a>(&'a Inner);

impl Drop for Panicked<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let mut state = self.0.lock();
        state.running = false;
        state.busy = false;
        state.current = None;
        state.gap = 0;
        state.waiting = 0;
        let left = std::mem::take(&mut state.queue);
        let text = "Logging stopped and nothing more is being saved. Internal error.".to_string();
        if state.pane_closed {
            state.late_failure = Some(text);
        } else {
            state.problem = Some(Problem { text, ended: false });
        }
        drop(state);
        drop(left);
        self.0.changed.notify_all();
        (self.0.repaint)();
    }
}

/// The next work, waiting for it. None once the pane is gone and all is written.
fn next_jobs(inner: &Inner) -> Option<Vec<Job>> {
    let mut state = inner.lock();
    loop {
        if state.gap > 0 && state.waiting <= inner.limits.cap / 2 {
            state.end_gap();
            inner.changed.notify_all();
            drop(state);
            (inner.repaint)();
            state = inner.lock();
        }
        if let Some(job) = state.queue.pop_front() {
            let mut size = job.size();
            let mut jobs = vec![job];
            // Output that is already waiting goes to the disk together.
            while size < BATCH
                && matches!(jobs[0], Job::Data { .. })
                && matches!(state.queue.front(), Some(Job::Data { .. }))
            {
                let job = state.queue.pop_front().unwrap();
                size += job.size();
                jobs.push(job);
            }
            return Some(jobs);
        }
        state.busy = false;
        state.slow_dismissed = false;
        if std::mem::take(&mut state.behind) {
            drop(state);
            (inner.repaint)();
            state = inner.lock();
            continue;
        }
        if state.pane_closed && state.current.is_none() {
            state.running = false;
            drop(state);
            inner.changed.notify_all();
            (inner.repaint)();
            return None;
        }
        state = inner.changed.wait(state).unwrap_or_else(|e| e.into_inner());
    }
}

fn run(inner: &Inner) {
    let _panicked = Panicked(inner);
    let mut log: Option<(u64, SessionLog)> = None;
    let mut last: Option<Ended> = None;
    while let Some(jobs) = next_jobs(inner) {
        let size: usize = jobs.iter().map(Job::size).sum();
        let mut wrote = false;
        for job in jobs {
            match job {
                Job::Open {
                    number,
                    options,
                    at,
                    asked,
                    go_on,
                } => {
                    let last = last.as_ref().filter(|_| go_on);
                    log = open(inner, number, *options, at, asked, last).map(|l| (number, l));
                }
                Job::Data { bytes, at } => {
                    if let Some((_, open)) = log.as_mut() {
                        let result = open.write_at(&bytes, at);
                        wrote = true;
                        check(inner, &mut log, &mut last, result);
                    }
                }
                Job::Gap { bytes, at } => {
                    if let Some((_, open)) = log.as_mut() {
                        let result = open.gap_at(bytes, at);
                        check(inner, &mut log, &mut last, result);
                    }
                }
                Job::Finish { log: ending, at } => {
                    if let Some((_, open)) = log.take() {
                        let path = open.path().to_path_buf();
                        last = Some(open.ended());
                        if let Err(e) = open.finish_at(at) {
                            eprintln!("could not finish the session log: {e}");
                            not_all_saved(inner, ending.0, &path, &e);
                        }
                    }
                }
            }
        }
        if wrote {
            if let Some((_, open)) = log.as_mut() {
                let result = open.flush();
                check(inner, &mut log, &mut last, result);
            }
        }
        // Only now, since output sits in a buffer until the flush.
        let mut state = inner.lock();
        state.waiting -= size;
        state.moved(&inner.limits);
        drop(state);
        inner.changed.notify_all();
    }
}

fn open(
    inner: &Inner,
    number: u64,
    options: LogOptions,
    at: OffsetDateTime,
    asked: bool,
    last: Option<&Ended>,
) -> Option<SessionLog> {
    wait_for_earlier(number, &log_path(&options, at));
    let dir = options.dir.clone();
    let result = match last {
        Some(last) => SessionLog::continue_at(options, at, last),
        None => SessionLog::create_at(options, at),
    }
    .map_err(|e| plain_log_error(&e, &dir));
    let mut state = inner.lock();
    let log = match result {
        Ok(log) => {
            state.now_at(number, log.path());
            if let Some(current) = state.current.as_mut().filter(|c| c.number == number) {
                current.on = true;
                if asked {
                    state.started = Some(Ok(log.path().to_path_buf()));
                }
            }
            // Logging works now, so what was said about it no longer holds.
            if state.problem.as_ref().is_some_and(|p| !p.ended) {
                state.problem = None;
            }
            Some(log)
        }
        Err(e) => {
            eprintln!("could not start the session log: {e}");
            if asked && state.is_current(number) {
                state.end_current();
                state.started = Some(Err(e));
            } else {
                state.failed(
                    number,
                    format!("Not logging this session. {e}."),
                    format!("The log was not saved. {e}."),
                    format!("The session log of a closed tab was not saved. {e}."),
                );
            }
            None
        }
    };
    drop(state);
    (inner.repaint)();
    log
}

/// Takes in how a write went. A log that failed is over.
fn check(
    inner: &Inner,
    log: &mut Option<(u64, SessionLog)>,
    last: &mut Option<Ended>,
    result: std::io::Result<()>,
) {
    let Some((number, open)) = log.as_ref() else {
        return;
    };
    match result {
        Ok(()) => inner.lock().now_at(*number, open.path()),
        Err(e) => {
            eprintln!("session log stopped: {e}");
            not_all_saved(inner, *number, open.path(), &e);
            *last = Some(open.ended());
            *log = None;
        }
    }
}

fn not_all_saved(inner: &Inner, number: u64, path: &Path, e: &std::io::Error) {
    let reason = format!("({}). {}.", path.display(), capitalise(&plain_reason(e)));
    inner.lock().failed(
        number,
        format!("Logging stopped and nothing more is being saved {reason}"),
        format!("The end of the log was not saved {reason}"),
        format!("The session log of a closed tab was not saved in full {reason}"),
    );
    (inner.repaint)();
}

/// The usual reasons a log cannot be written, in plain words. The system's own text is the
/// fallback.
fn plain_reason(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::NotADirectory => "not a folder".to_string(),
        ErrorKind::PermissionDenied => "no permission".to_string(),
        ErrorKind::StorageFull => "the disk is full".to_string(),
        ErrorKind::ReadOnlyFilesystem => "the disk is read-only".to_string(),
        _ => e.to_string(),
    }
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

/// A plain file somewhere along the log folder's path. Windows reports that as "already
/// exists" rather than "not a directory", so the error kind alone cannot say it.
fn file_in_the_way(dir: &Path) -> bool {
    dir.ancestors().any(|p| p.is_file())
}

pub(crate) fn plain_log_error(e: &std::io::Error, dir: &Path) -> String {
    let reason = if file_in_the_way(dir) {
        "not a folder".to_string()
    } else {
        plain_reason(e)
    };
    format!("Could not write to {} ({reason})", dir.display())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_log::gate::{self, Step};
    use crate::session_log::LogFields;
    use linecon_config::LogRotate;
    use std::fs;
    use std::io::ErrorKind;

    static GOING: AtomicBool = AtomicBool::new(false);

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("linecon-writer-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn options(dir: &Path) -> LogOptions {
        LogOptions {
            dir: dir.to_path_buf(),
            name: "sw1".to_string(),
            append: true,
            raw: false,
            line_prefix: String::new(),
            on_connect: "== start".to_string(),
            on_disconnect: "== stop".to_string(),
            rotate: LogRotate::Never,
            max_mb: 0,
            fields: LogFields {
                session: "sw1".into(),
                host: "10.0.0.1".into(),
                port: "22".into(),
                user: "admin".into(),
                folder: String::new(),
            },
        }
    }

    fn small() -> Limits {
        Limits {
            cap: 32 * 1024,
            stalled: Duration::from_millis(100),
            slow: Duration::from_secs(60),
        }
    }

    fn writer(limits: Limits) -> LogWriter {
        LogWriter::with_limits(Arc::new(|| ()), limits)
    }

    fn wait(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn idle(log: &LogWriter) {
        wait("the log is still busy", || log.is_idle());
    }

    fn read(dir: &Path) -> String {
        fs::read_to_string(dir.join("sw1.log")).unwrap()
    }

    fn said(log: &LogWriter, what: &str) -> bool {
        log.problem().is_some_and(|p| p.contains(what))
    }

    /// Writes numbered lines until some are dropped. Returns everything sent.
    fn fill(log: &LogWriter) -> String {
        let mut sent = String::new();
        for n in 0.. {
            let piece = format!("line {n:06} {}\n", "x".repeat(500));
            log.write(piece.as_bytes(), &GOING);
            sent.push_str(&piece);
            if said(log, "not keeping up") {
                return sent;
            }
            assert!(n < 10_000, "nothing was ever dropped");
        }
        unreachable!()
    }

    /// The number in the one gap line, and the text before and after it.
    fn split_at_gap(text: &str) -> (&str, usize, &str) {
        let (before, rest) = text.split_once("[linecon: ").expect("a gap line");
        let (bytes, after) = rest
            .split_once(" bytes of output are missing here. The log could not keep up.]\n")
            .expect("the whole gap line");
        assert!(!after.contains("[linecon: "), "more than one gap line");
        (before, bytes.parse().unwrap(), after)
    }

    /// A full disk, say, and then the connection drops: what was saved is still worth keeping.
    #[test]
    fn going_on_after_a_failed_write_keeps_what_was_saved() {
        let dir = temp("go-on-failed");
        let log = writer(Limits::default());
        let mut o = options(&dir);
        o.append = false;
        log.open(&o, false).unwrap();
        log.write(b"one\n", &GOING);
        idle(&log);
        let drive = gate::fail(&dir, Step::Write, std::io::ErrorKind::StorageFull);
        log.write(b"two\n", &GOING);
        idle(&log);
        assert!(!log.is_active());
        drop(drive);
        log.go_on(&o).unwrap();
        log.write(b"three\n", &GOING);
        idle(&log);
        let text = read(&dir);
        assert!(
            text.contains("one\n") && text.ends_with("three\n"),
            "{text:?}"
        );
        log.close();
        idle(&log);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_new_log_in_the_same_tab_waits_for_the_old_one_to_close() {
        let dir = temp("same-tab");
        let log = writer(Limits::default());
        log.open(&options(&dir), false).unwrap();
        log.write(b"one\n", &GOING);
        let drive = gate::stall(&dir, Step::Close);
        log.close();
        assert!(drive.holds_someone());
        assert!(!log.is_active());
        log.open(&options(&dir), true).unwrap();
        log.write(b"two\n", &GOING);
        assert!(log.is_active() && !log.is_on(), "it is only starting");
        assert!(log.take_started().is_none());
        assert_eq!(read(&dir), "== start\none\n");
        drop(drive);
        idle(&log);
        assert!(log.is_on());
        assert_eq!(log.take_started(), Some(Ok(dir.join("sw1.log"))));
        log.close();
        idle(&log);
        assert_eq!(
            read(&dir),
            "== start\none\n== stop\n== start\ntwo\n== stop\n"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_reopened_tab_waits_for_the_closed_tabs_log_and_says_so() {
        let dir = temp("other-tab");
        let old = writer(Limits::default());
        old.open(&options(&dir), false).unwrap();
        old.write(b"one\n", &GOING);
        idle(&old);
        let drive = gate::stall(&dir, Step::Close);
        old.pane_closed();
        old.close();
        assert!(drive.holds_someone());
        assert!(!old.is_done());

        let new = writer(Limits {
            slow: Duration::from_millis(200),
            ..Limits::default()
        });
        new.open(&options(&dir), false).unwrap();
        new.write(b"two\n", &GOING);
        wait("the wait is never said", || {
            said(&new, "waiting for its drive")
        });
        assert!(!new.is_on());
        assert_eq!(read(&dir), "== start\none\n");
        drop(drive);
        idle(&new);
        assert!(old.is_done());
        assert_eq!(new.problem(), None, "it caught up");
        new.close();
        idle(&new);
        assert_eq!(
            read(&dir),
            "== start\none\n== stop\n== start\ntwo\n== stop\n"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_log_waiting_for_another_tab_knows_when_it_will_be_slow() {
        let dir = temp("other-tab-slow-in");
        let slow = Duration::from_secs(600);
        let limits = || Limits {
            slow,
            ..Limits::default()
        };
        let old = writer(limits());
        old.open(&options(&dir), false).unwrap();
        idle(&old);
        assert_eq!(old.slow_in(), None, "nothing is waiting");
        let drive = gate::stall(&dir, Step::Close);
        old.close();
        assert!(drive.holds_someone());

        let new = writer(limits());
        new.open(&options(&dir), false).unwrap();
        let left = new.slow_in().expect("it is waiting");
        assert!(left <= slow);
        drop(drive);
        idle(&new);
        new.close();
        idle(&new);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_drive_that_does_not_answer_is_said_until_it_does() {
        for step in [Step::Open, Step::Write] {
            let dir = temp(&format!("slow-{step:?}"));
            let log = writer(Limits {
                slow: Duration::from_millis(200),
                ..Limits::default()
            });
            let drive = gate::stall(&dir, step);
            log.open(&options(&dir), false).unwrap();
            log.write(b"kept\n", &GOING);
            assert!(drive.holds_someone());
            wait("it is never said", || said(&log, "waiting for its drive"));
            log.dismiss_problem();
            assert_eq!(log.problem(), None);
            drop(drive);
            idle(&log);
            assert_eq!(log.problem(), None, "it caught up");
            log.close();
            idle(&log);
            assert_eq!(read(&dir), "== start\nkept\n== stop\n");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_stalled_drive_leaves_a_gap_that_is_said_and_counted() {
        let dir = temp("gap");
        let log = writer(small());
        log.open(&options(&dir), false).unwrap();
        idle(&log);
        let drive = gate::stall(&dir, Step::Write);
        let mut sent = fill(&log);
        let more = "dropped too\n";
        log.write(more.as_bytes(), &GOING);
        sent.push_str(more);
        drop(drive);
        wait("saving never starts again", || {
            said(&log, "Saving has started again")
        });
        idle(&log);
        log.write(b"after\n", &GOING);
        log.close();
        idle(&log);
        assert!(said(&log, "The log is missing"));
        assert!(!said(&log, "started again"), "the log has ended");
        log.dismiss_problem();
        assert_eq!(log.problem(), None);

        let text = read(&dir);
        let (before, missing, after) = split_at_gap(&text);
        let kept = before.strip_prefix("== start\n").unwrap();
        assert!(kept.len() >= 16 * 1024, "only {} bytes kept", kept.len());
        assert!(sent.starts_with(kept));
        assert_eq!(kept.len() + missing, sent.len());
        assert_eq!(after, "after\n== stop\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_log_that_ends_during_a_gap_still_says_it() {
        let dir = temp("gap-end");
        let log = writer(small());
        log.open(&options(&dir), false).unwrap();
        idle(&log);
        let drive = gate::stall(&dir, Step::Write);
        let sent = fill(&log);
        log.close();
        drop(drive);
        idle(&log);
        let text = read(&dir);
        let (before, missing, after) = split_at_gap(&text);
        assert_eq!(before.len() - "== start\n".len() + missing, sent.len());
        assert_eq!(after, "== stop\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_slow_drive_that_keeps_moving_loses_nothing() {
        let dir = temp("moving");
        let limits = Limits {
            stalled: Duration::from_secs(5),
            ..small()
        };
        let log = writer(limits);
        log.open(&options(&dir), false).unwrap();
        let _drive = gate::slow(&dir, Step::Write, Duration::from_millis(20));
        let mut sent = String::new();
        for n in 0..1000 {
            let piece = format!("line {n:06} {}\n", "x".repeat(1000));
            log.write(piece.as_bytes(), &GOING);
            sent.push_str(&piece);
        }
        assert!(sent.len() > 20 * limits.cap);
        log.close();
        idle(&log);
        assert_eq!(log.problem(), None);
        assert!(read(&dir) == format!("== start\n{sent}== stop\n"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn waiting_at_the_limit_ends_when_the_session_stops_or_the_log_does() {
        for by_stop in [true, false] {
            let dir = temp(&format!("stop-{by_stop}"));
            let log = writer(Limits {
                cap: 1,
                stalled: Duration::from_secs(60),
                ..small()
            });
            log.open(&options(&dir), false).unwrap();
            idle(&log);
            let drive = gate::stall(&dir, Step::Write);
            let stop = Arc::new(AtomicBool::new(false));
            log.write(b"one\n", &stop);
            assert!(drive.holds_someone());
            let waiting = {
                let (log, stop) = (log.clone(), stop.clone());
                std::thread::spawn(move || log.write(b"two\n", &stop))
            };
            std::thread::sleep(Duration::from_millis(100));
            assert!(!waiting.is_finished(), "it should wait for the drive");
            if by_stop {
                stop.store(true, Ordering::SeqCst);
            } else {
                log.close();
            }
            wait("it still waits", || waiting.is_finished());
            assert!(drive.holds_someone());
            drop(drive);
            idle(&log);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_failed_write_ends_the_log_and_the_next_one_works() {
        let dir = temp("fails");
        let log = writer(Limits::default());
        log.open(&options(&dir), false).unwrap();
        idle(&log);
        let drive = gate::fail(&dir, Step::Write, ErrorKind::StorageFull);
        log.write(b"lost\n", &GOING);
        idle(&log);
        assert!(drive.reached() > 0);
        assert!(!log.is_active());
        assert!(said(
            &log,
            "Logging stopped and nothing more is being saved"
        ));
        assert!(said(&log, "The disk is full."));
        drop(drive);
        log.open(&options(&dir), false).unwrap();
        idle(&log);
        assert!(log.is_on());
        assert_eq!(log.problem(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_log_that_fails_after_it_ended_is_still_said() {
        let dir = temp("fails-late");
        let log = writer(Limits::default());
        log.open(&options(&dir), false).unwrap();
        let drive = gate::fail(&dir, Step::Close, ErrorKind::StorageFull);
        log.close();
        idle(&log);
        assert!(said(&log, "The end of the log was not saved"));
        // A new log that works does not take that back.
        log.open(&options(&dir), false).unwrap();
        idle(&log);
        assert!(said(&log, "The end of the log was not saved"));

        log.pane_closed();
        log.close();
        assert!(log.wait_done(Instant::now() + Duration::from_secs(20)));
        let late = log.take_late_failure().expect("said after the tab closed");
        assert!(late.contains("The session log of a closed tab"), "{late}");
        drop(drive);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_start_by_hand_that_fails_answers_whoever_asked() {
        let dir = temp("by-hand");
        let log = writer(Limits::default());
        let drive = gate::fail(&dir, Step::Open, ErrorKind::PermissionDenied);
        log.open(&options(&dir), true).unwrap();
        idle(&log);
        let e = log.take_started().unwrap().unwrap_err();
        assert!(e.contains("no permission"), "{e}");
        assert_eq!(log.problem(), None, "it is not said twice");
        assert!(!log.is_active());
        drop(drive);
    }

    /// The files are what they were when the session wrote them itself.
    #[test]
    fn the_files_are_the_same_as_when_written_directly() {
        for raw in [false, true] {
            let (there, here) = (
                temp(&format!("direct-{raw}")),
                temp(&format!("queued-{raw}")),
            );
            let with = |dir: &Path| LogOptions {
                raw,
                max_mb: 1,
                line_prefix: "%S> ".to_string(),
                ..options(dir)
            };
            let pieces: Vec<Vec<u8>> = (0..6000)
                .map(|n| {
                    let text = format!(
                        "\x1b[32mport {n}\x1b[0m caf\u{e9} --More--\r\x1b[K{}\r\nsw1#",
                        "y".repeat(n % 900)
                    );
                    text.into_bytes()
                })
                .collect();
            // Cut anywhere, characters and escape sequences included.
            let all = pieces.concat();
            let mut direct = SessionLog::create(with(&there)).unwrap();
            let queued = writer(Limits::default());
            queued.open(&with(&here), false).unwrap();
            for piece in all.chunks(997) {
                direct.write(piece).unwrap();
                queued.write(piece, &GOING);
            }
            direct.finish().unwrap();
            queued.close();
            idle(&queued);
            let files = |dir: &Path| -> BTreeMap<_, _> {
                fs::read_dir(dir)
                    .unwrap()
                    .map(|f| f.unwrap())
                    .map(|f| (f.file_name(), fs::read(f.path()).unwrap()))
                    .collect()
            };
            let (a, b) = (files(&there), files(&here));
            assert!(a.len() > 2, "it should have moved to new files");
            assert!(a.keys().eq(b.keys()), "{:?} {:?}", a.keys(), b.keys());
            assert!(a == b, "the files differ");
            fs::remove_dir_all(there).unwrap();
            fs::remove_dir_all(here).unwrap();
        }
    }
}
