//! Key passphrases that opened a key, kept in memory until the app quits, so a second tab
//! on the same key does not ask again. Nothing is written to disk. Each one is tied to the
//! key file's size and modified time, and dropped when the file changes.
//!
//! Looking those up can take as long as the drive the file is on. So it is done once, where the
//! key is read, and the rest goes by that `Stamp`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::SystemTime;

use zeroize::Zeroizing;

/// A key file's size and modified time when it was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
}

struct Entry {
    stamp: Stamp,
    passphrase: Zeroizing<String>,
}

static KNOWN: Mutex<Option<HashMap<String, Entry>>> = Mutex::new(None);

/// Key files on a drive that has stopped answering, for tests: looking one up waits until it is
/// taken off this list, or 10 seconds, so that a test that fails still ends.
#[cfg(test)]
pub(crate) static STALLED: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[cfg(test)]
fn wait_while_stalled(path: &str) {
    let started = std::time::Instant::now();
    while started.elapsed().as_secs() < 10 && STALLED.lock().unwrap().iter().any(|p| p == path) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The key file as it is now, or None if it can't be read. This waits for the drive, so never
/// call it on the window's thread or a session's. Take it before reading the key: if the file
/// changes in between, the passphrase is dropped rather than kept for the wrong key.
pub fn stamp(path: &str) -> Option<Stamp> {
    #[cfg(test)]
    wait_while_stalled(path);
    let meta = std::fs::metadata(path).ok()?;
    Some(Stamp {
        size: meta.len(),
        modified: meta.modified().ok(),
    })
}

/// Keeps the passphrase that opened this key, as the file was at `stamp`. Without one the file
/// could not be looked at, and nothing is kept.
pub fn remember(path: &str, stamp: Option<Stamp>, passphrase: &str) {
    let Some(stamp) = stamp else {
        return;
    };
    KNOWN
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(
            path.to_string(),
            Entry {
                stamp,
                passphrase: Zeroizing::new(passphrase.to_string()),
            },
        );
}

/// The passphrase that opened this key, if the file at `stamp` was the same one.
pub fn recall(path: &str, stamp: Option<Stamp>) -> Option<Zeroizing<String>> {
    let mut known = KNOWN.lock().unwrap();
    let map = known.as_mut()?;
    let entry = map.get(path)?;
    if stamp != Some(entry.stamp) {
        map.remove(path);
        return None;
    }
    Some(entry.passphrase.clone())
}

/// Drops the passphrase for this key, because it no longer opens it.
pub fn forget(path: &str) {
    if let Some(map) = KNOWN.lock().unwrap().as_mut() {
        map.remove(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_file(name: &str) -> (std::path::PathBuf, String) {
        let dir =
            std::env::temp_dir().join(format!("linecon-known-keys-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("id");
        std::fs::write(&path, "first key").unwrap();
        let text = path.display().to_string();
        (dir, text)
    }

    #[test]
    fn a_remembered_passphrase_comes_back() {
        let (dir, path) = key_file("back");
        remember(&path, stamp(&path), "sesame");
        assert_eq!(
            recall(&path, stamp(&path)).as_deref().map(String::as_str),
            Some("sesame")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_changed_key_file_drops_it() {
        let (dir, path) = key_file("changed");
        remember(&path, stamp(&path), "sesame");
        std::fs::write(&path, "a different, longer key").unwrap();
        assert!(
            recall(&path, stamp(&path)).is_none(),
            "kept for a key file that changed"
        );
        // Gone for good, not just hidden while the file differs.
        std::fs::write(&path, "first key").unwrap();
        assert!(
            KNOWN
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(|m| !m.contains_key(&path)),
            "the entry was kept"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn forget_drops_it() {
        let (dir, path) = key_file("forget");
        remember(&path, stamp(&path), "sesame");
        forget(&path);
        assert!(recall(&path, stamp(&path)).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_key_file_is_not_remembered() {
        let path = std::env::temp_dir()
            .join(format!("linecon-known-keys-{}-none", std::process::id()))
            .join("id")
            .display()
            .to_string();
        remember(&path, stamp(&path), "sesame");
        assert!(recall(&path, stamp(&path)).is_none());
    }
}
