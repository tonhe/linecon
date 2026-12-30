//! Key passphrases that opened a key, kept in memory until the app quits, so a second tab
//! on the same key does not ask again. Nothing is written to disk. Each one is tied to the
//! key file's size and modified time, and dropped when the file changes.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::SystemTime;

use zeroize::Zeroizing;

struct Entry {
    size: u64,
    modified: Option<SystemTime>,
    passphrase: Zeroizing<String>,
}

static KNOWN: Mutex<Option<HashMap<String, Entry>>> = Mutex::new(None);

/// The key file as it is now, or None if it can't be read.
fn stamp(path: &str) -> Option<(u64, Option<SystemTime>)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// Keeps the passphrase that opened this key.
pub fn remember(path: &str, passphrase: &str) {
    let Some((size, modified)) = stamp(path) else {
        return;
    };
    KNOWN
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(
            path.to_string(),
            Entry {
                size,
                modified,
                passphrase: Zeroizing::new(passphrase.to_string()),
            },
        );
}

/// The passphrase that opened this key, if the file has not changed since.
pub fn recall(path: &str) -> Option<Zeroizing<String>> {
    let is_known = |known: &Option<HashMap<String, Entry>>| {
        known.as_ref().is_some_and(|map| map.contains_key(path))
    };
    if !is_known(&KNOWN.lock().unwrap()) {
        return None;
    }
    // Looked at without the lock: a share that has stopped answering must not hold up every
    // other key.
    let now = stamp(path);
    let mut known = KNOWN.lock().unwrap();
    let map = known.as_mut()?;
    let entry = map.get(path)?;
    if now != Some((entry.size, entry.modified)) {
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
        remember(&path, "sesame");
        assert_eq!(recall(&path).as_deref().map(String::as_str), Some("sesame"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_changed_key_file_drops_it() {
        let (dir, path) = key_file("changed");
        remember(&path, "sesame");
        std::fs::write(&path, "a different, longer key").unwrap();
        assert!(recall(&path).is_none(), "kept for a key file that changed");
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
        remember(&path, "sesame");
        forget(&path);
        assert!(recall(&path).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_key_file_is_not_remembered() {
        let path = std::env::temp_dir()
            .join(format!("linecon-known-keys-{}-none", std::process::id()))
            .join("id")
            .display()
            .to_string();
        remember(&path, "sesame");
        assert!(recall(&path).is_none());
    }
}
