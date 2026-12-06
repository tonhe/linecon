//! Converting a key that is slow to decrypt must not stop the engine thread, which every
//! open session runs on.

#![cfg(unix)]

use std::process::Command;
use std::time::{Duration, Instant};

use linecon_engine::{convert_key, random_pool_live};

#[test]
#[ignore = "conversion runs on the engine thread again until it can safely run elsewhere (#620)"]
fn a_slow_key_conversion_leaves_the_engine_free_for_other_sessions() {
    let dir = std::env::temp_dir().join(format!("linecon-slow-key-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("id_slow");
    let key = key.to_str().unwrap().to_string();
    // A high bcrypt round count makes the key take seconds to decrypt.
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-a", "400", "-N", "slow", "-f", &key])
        .status();
    if !matches!(made, Ok(status) if status.success()) {
        eprintln!("SKIPPED: no ssh-keygen");
        return;
    }
    // A quick conversion first starts the engine and builds the random pool, which
    // takes seconds of its own on some machines and is not what this test is about.
    let quick = format!("{key}_quick");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f", &quick])
        .status();
    assert!(matches!(made, Ok(status) if status.success()));
    convert_key(&quick, "", &format!("{quick}.ppk")).expect("quick convert");
    assert!(random_pool_live());

    let out = format!("{key}.ppk");
    let converting = std::thread::spawn(move || {
        let started = Instant::now();
        let result = convert_key(&key, "slow", &out);
        (result, started.elapsed())
    });
    std::thread::sleep(Duration::from_millis(200));
    let asked = Instant::now();
    random_pool_live();
    let answered = asked.elapsed();
    let (result, took) = converting.join().unwrap();
    result.expect("convert");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        took > Duration::from_secs(1),
        "the key converted in {took:?}, too fast to show anything"
    );
    assert!(
        answered < took / 4,
        "the engine took {answered:?} to answer while a {took:?} key conversion ran"
    );
}
