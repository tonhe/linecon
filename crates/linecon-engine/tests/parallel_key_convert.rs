//! Several tabs can open at once on keys that need converting. Each conversion must work
//! as it would on its own.

#![cfg(unix)]

use std::process::Command;

use linecon_engine::convert_key;

#[test]
fn key_conversions_running_at_once_all_succeed() {
    const KEYS: usize = 8;
    const ROUNDS: usize = 6;
    let dir = std::env::temp_dir().join(format!("linecon-parallel-key-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut keys = Vec::new();
    for i in 0..KEYS {
        let key = dir.join(format!("id_{i}")).to_str().unwrap().to_string();
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "sesame", "-f", &key])
            .status();
        if !matches!(made, Ok(status) if status.success()) {
            eprintln!("SKIPPED: no ssh-keygen");
            return;
        }
        keys.push(key);
    }
    let mut failures = Vec::new();
    for round in 0..ROUNDS {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(KEYS));
        let threads: Vec<_> = keys
            .iter()
            .cloned()
            .map(|key| {
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let out = format!("{key}.{round}.ppk");
                    barrier.wait();
                    convert_key(&key, "sesame", &out).map_err(|e| format!("{key}: {e:?}"))
                })
            })
            .collect();
        for thread in threads {
            if let Err(e) = thread.join().unwrap() {
                failures.push(format!("round {round}: {e}"));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
