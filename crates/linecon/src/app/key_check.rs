//! Looks at the key file a login names without the window waiting for the disk.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

type Problem = Option<&'static str>;

/// How long an answer is used before the file is looked at again.
const FRESH: Duration = Duration::from_secs(2);
/// How long a first look may take before the form says so.
const SLOW: Duration = Duration::from_secs(1);
/// How many files are looked at together. A read from a dead share can't be interrupted, and
/// every letter typed into the field is another path.
const AT_ONCE: usize = 4;

struct Check {
    asked: Instant,
    running: Option<Receiver<Problem>>,
    answer: Option<(Instant, Problem)>,
}

/// What the last look at each path found.
#[derive(Default)]
pub(super) struct KeyChecks(HashMap<String, Check>);

impl KeyChecks {
    /// What is wrong with the key file at `path`, as far as is known. The file is read on a
    /// thread of its own, and the last answer stands until the next one arrives.
    pub(super) fn problem(&mut self, path: &str, ctx: &egui::Context) -> Problem {
        if path.trim().is_empty() {
            return None;
        }
        for check in self.0.values_mut() {
            let Some(running) = &check.running else {
                continue;
            };
            let found = match running.try_recv() {
                Ok(found) => found,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => None,
            };
            check.running = None;
            check.answer = Some((Instant::now(), found));
        }
        let running = self.0.values().filter(|c| c.running.is_some()).count();
        let check = self.0.entry(path.to_string()).or_insert_with(|| Check {
            asked: Instant::now(),
            running: None,
            answer: None,
        });
        let fresh = check.answer.is_some_and(|(at, _)| at.elapsed() < FRESH);
        if !fresh && check.running.is_none() && running < AT_ONCE {
            check.running = Some(look(path, ctx));
        }
        match check.answer {
            Some((_, found)) => found,
            None if check.asked.elapsed() >= SLOW => Some("Still waiting for this file."),
            None => {
                ctx.request_repaint_after(SLOW.saturating_sub(check.asked.elapsed()));
                None
            }
        }
    }
}

#[cfg(test)]
impl super::App {
    /// True once the form has an answer about the key file at `path`.
    pub fn key_file_looked_at_for_test(&self, path: &str) -> bool {
        self.key_checks
            .0
            .get(path)
            .is_some_and(|c| c.answer.is_some())
    }
}

fn look(path: &str, ctx: &egui::Context) -> Receiver<Problem> {
    let (tx, rx) = channel();
    let (path, ctx) = (path.to_string(), ctx.clone());
    // If no thread can be had, the sender is dropped and that counts as nothing found.
    let _ = std::thread::Builder::new()
        .name("key-check".into())
        .spawn(move || {
            let _ = tx.send(super::logins::key_file_problem(&path));
            ctx.request_repaint();
        });
    rx
}
