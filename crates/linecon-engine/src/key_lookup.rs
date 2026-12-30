//! Looks host keys up away from the engine thread. The known hosts file can be on a disk that is
//! slow to answer, and the engine thread runs every session.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;

use crate::engine::{current_hostkey_store, HostKeyPrompt};
use crate::hostkeys::{HostKeyLookup, HostKeyStore};

type Job = Box<dyn FnOnce() + Send>;

/// Runs `job` after those already waiting. There is one thread, so reads of a file that does not
/// answer cannot pile up threads. It is not the one that saves: a save can wait for long.
fn queue(job: Job) {
    static WORKER: OnceLock<Option<Sender<Job>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("host-key-check".into())
            .spawn(move || rx.into_iter().for_each(|job| job()))
            .ok()
            .map(|_| tx)
    });
    match worker {
        Some(worker) => {
            if let Err(mpsc::SendError(job)) = worker.send(job) {
                job();
            }
        }
        // No thread to be had: looking here is slow at worst, not looking would leave the
        // connection waiting for good.
        None => job(),
    }
}

/// Picks up keys that other copies of linecon remembered since, so that a connection being
/// opened asks its server for a type of key that is known.
pub(crate) fn refresh() {
    static WAITING: AtomicBool = AtomicBool::new(false);
    if WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    queue(Box::new(|| {
        WAITING.store(false, Ordering::SeqCst);
        let _ = catch_unwind(AssertUnwindSafe(|| current_hostkey_store().refresh()));
    }));
}

/// Looks up the key in `prompt`, then calls `done` with whether it is the one remembered, and
/// with what there is to say about it in the prompt.
pub(crate) fn look_up(
    prompt: HostKeyPrompt,
    done: impl FnOnce(bool, HostKeyPrompt) + Send + 'static,
) {
    queue(Box::new(move || {
        let store = current_hostkey_store();
        let (known, prompt) = answer(&*store, prompt);
        done(known, prompt);
    }));
}

fn answer(store: &dyn HostKeyStore, mut prompt: HostKeyPrompt) -> (bool, HostKeyPrompt) {
    let looked = catch_unwind(AssertUnwindSafe(|| {
        store.facts(&prompt.host, prompt.port, &prompt.key_type, &prompt.key)
    }));
    match looked {
        Ok(facts) if facts.found == HostKeyLookup::Match => return (true, prompt),
        Ok(facts) => {
            prompt.changed = facts.found == HostKeyLookup::Changed;
            prompt.known_types = facts.known_types;
            prompt.known_types.retain(|known| *known != prompt.key_type);
            prompt.forgotten = facts.forgotten;
            prompt.unread = facts.unread;
        }
        // Nothing is known about the host, not even that it is new.
        Err(_) => prompt.unread = true,
    }
    if prompt.changed {
        prompt.description = warn_of_change(&prompt.description);
    }
    (false, prompt)
}

const WARNING: &str = "WARNING - POTENTIAL SECURITY BREACH!";

/// PuTTY's text for a changed key. It wrote the one for a new key when only the lookup found
/// that there is another.
fn warn_of_change(description: &str) -> String {
    if description.contains(WARNING) {
        return description.to_string();
    }
    let text = description
        .replace(
            "The host key is not cached for this server:",
            "The host key does not match the one remembered for this server:",
        )
        .replace(
            "You have no guarantee that the server is the computer you think it is.",
            "This means that either the server administrator has changed the host key, or you \
             have actually connected to another computer pretending to be the server.",
        );
    format!("{WARNING}\n{text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Broken;

    impl HostKeyStore for Broken {
        fn check(&self, _: &str, _: i32, _: &str, _: &str) -> HostKeyLookup {
            panic!("broken on purpose")
        }
        fn store(&self, _: &str, _: i32, _: &str, _: &str) {}
    }

    fn prompt() -> HostKeyPrompt {
        HostKeyPrompt {
            host: "sw1".into(),
            key_type: "ssh-ed25519".into(),
            key: "a".into(),
            port: 22,
            description: "The host key is not cached for this server:\nsw1 (port 22)\n".into(),
            known_types: Vec::new(),
            changed: false,
            forgotten: false,
            unread: false,
        }
    }

    /// A new host can be trusted without a question. One that could not be looked up is not new.
    #[test]
    fn a_lookup_that_breaks_still_asks() {
        let (known, prompt) = answer(&Broken, prompt());
        assert!(!known);
        assert!(!prompt.is_new_host());
    }

    /// The key may be in the part of the file that could not be read. Another copy of linecon can
    /// have remembered a different one there.
    #[test]
    fn a_known_hosts_file_that_cannot_be_read_still_asks() {
        let dir = std::env::temp_dir().join(format!("linecon-hkl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("known_hosts");
        let store = crate::hostkeys::KnownHostsFile::open(&path).unwrap();
        let (known, missing) = answer(&store, prompt());
        assert!(!known);
        assert!(missing.is_new_host(), "no file yet means a new host");

        // Reading a folder as a file is an error on every system.
        std::fs::create_dir(&path).unwrap();
        let (known, unread) = answer(&store, prompt());
        assert!(!known);
        assert!(unread.unread && !unread.is_new_host());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_text_for_a_new_key_becomes_the_warning_for_a_changed_one() {
        let store = crate::hostkeys::MemoryHostKeys::default();
        store.store("sw1", 22, "ssh-ed25519", "b");
        let (known, prompt) = answer(&store, prompt());
        assert!(!known);
        assert!(prompt.changed);
        assert!(prompt.description.starts_with(WARNING));
        assert!(!prompt.description.contains("not cached"));
        assert!(prompt.description.contains("sw1 (port 22)"));
        assert_eq!(warn_of_change(&prompt.description), prompt.description);
    }
}
