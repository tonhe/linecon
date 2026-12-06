//! Building the random pool must not run system commands. PuTTY's Unix code
//! runs `ps` and `ls /tmp` for extra entropy, and listing a large /tmp holds
//! the engine thread (and every open session) for seconds. This file is its
//! own test binary because the pool is built once per process and the test
//! changes PATH.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

#[test]
fn building_the_random_pool_runs_no_commands() {
    let dir = std::env::temp_dir().join(format!("linecon-seed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("ran");
    for name in ["ps", "ls"] {
        let path = dir.join(name);
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho {name} >> '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // This test binary has one test, so no other thread reads the environment.
    std::env::set_var("PATH", &dir);

    let mut salt = [0u8; linecon_putty_sys::LC_KEY_SALT_LEN];
    // SAFETY: the buffer holds LC_KEY_SALT_LEN bytes, and nothing else uses
    // the engine in this process.
    unsafe { linecon_putty_sys::lc_key_convert_prepare(salt.as_mut_ptr()) };
    let ran = std::fs::read_to_string(&marker).unwrap_or_default();
    std::fs::remove_dir_all(&dir).unwrap();

    assert_eq!(ran, "", "building the random pool ran these commands");
    assert_ne!(salt, [0u8; linecon_putty_sys::LC_KEY_SALT_LEN]);
}
