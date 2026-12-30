//! Keys are converted away from the engine thread, so a conversion can run while a session
//! there checks a signature on the same curve. Both must come out right.

use std::ffi::{c_void, CString};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use linecon_putty_sys as sys;

#[repr(C)]
#[derive(Clone, Copy)]
struct Ptrlen {
    ptr: *const c_void,
    len: usize,
}

impl Ptrlen {
    fn new(bytes: &[u8]) -> Ptrlen {
        Ptrlen {
            ptr: bytes.as_ptr().cast(),
            len: bytes.len(),
        }
    }
}

#[repr(C)]
struct SshKey {
    _opaque: [u8; 0],
}

/// The start of PuTTY's `ssh_keyalg` in ssh.h, as far as `verify`.
#[repr(C)]
struct KeyAlg {
    new_pub: extern "C" fn(*const KeyAlg, Ptrlen) -> *mut SshKey,
    new_priv: *const c_void,
    new_priv_openssh: *const c_void,
    freekey: extern "C" fn(*mut SshKey),
    invalid: *const c_void,
    sign: *const c_void,
    verify: extern "C" fn(*mut SshKey, Ptrlen, Ptrlen) -> bool,
}

extern "C" {
    #[link_name = "ssh_ecdsa_ed25519"]
    static ED25519: KeyAlg;
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

/// An SSH blob: the algorithm's name, then the data, each with its length first.
fn blob(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in [b"ssh-ed25519".as_slice(), data] {
        out.extend((part.len() as u32).to_be_bytes());
        out.extend(part);
    }
    out
}

/// Checks a known good signature, as a session does with the server's at login.
/// Test 1 of RFC 8032, section 7.1, which signs an empty message.
fn known_signature_verifies() -> bool {
    let public = blob(&unhex(
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
    ));
    let signature = blob(&unhex(concat!(
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555",
        "fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    )));
    // SAFETY: the blobs outlive the calls, and the key is freed once.
    unsafe {
        let key = (ED25519.new_pub)(&ED25519, Ptrlen::new(&public));
        if key.is_null() {
            return false;
        }
        let good = (ED25519.verify)(key, Ptrlen::new(&signature), Ptrlen::new(b""));
        (ED25519.freekey)(key);
        good
    }
}

#[test]
fn converting_keys_beside_a_sessions_signature_checks_keeps_both_right() {
    const CONVERTERS: usize = 3;
    const CHECKS: usize = 400;
    let dir = std::env::temp_dir().join(format!("linecon-beside-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut keys = Vec::new();
    for i in 0..CONVERTERS {
        let key = dir.join(format!("id_{i}")).to_str().unwrap().to_string();
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f", &key])
            .status();
        if !matches!(made, Ok(status) if status.success()) {
            eprintln!("SKIPPED: no ssh-keygen");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        keys.push(key);
    }

    let mut salt = [0u8; sys::LC_KEY_SALT_LEN];
    // SAFETY: the buffer holds LC_KEY_SALT_LEN bytes, and no other thread has started.
    unsafe { sys::lc_key_convert_prepare(salt.as_mut_ptr()) };
    assert!(known_signature_verifies(), "the check is wrong on its own");

    let done = AtomicBool::new(false);
    let (refused, converted, failed) = std::thread::scope(|scope| {
        let converters: Vec<_> = keys
            .iter()
            .map(|key| {
                let done = &done;
                scope.spawn(move || {
                    let path = CString::new(key.as_str()).unwrap();
                    let out = CString::new(format!("{key}.ppk")).unwrap();
                    let (mut converted, mut failed) = (0, 0);
                    while !done.load(Ordering::Relaxed) {
                        // SAFETY: every pointer outlives the call, and no error text is asked for.
                        // The read is this thread's own, and is freed once.
                        let status = unsafe {
                            let read = sys::lc_key_read_new(path.as_ptr());
                            sys::lc_key_read_run(read);
                            let status = sys::lc_key_convert(
                                read,
                                c"".as_ptr(),
                                out.as_ptr(),
                                salt.as_ptr(),
                                std::ptr::null_mut(),
                            );
                            sys::lc_key_read_free(read);
                            status
                        };
                        if status == 0 {
                            converted += 1;
                        } else {
                            failed += 1;
                        }
                    }
                    (converted, failed)
                })
            })
            .collect();
        let refused = (0..CHECKS).filter(|_| !known_signature_verifies()).count();
        done.store(true, Ordering::Relaxed);
        let (mut converted, mut failed) = (0, 0);
        for thread in converters {
            let (c, f) = thread.join().unwrap();
            converted += c;
            failed += f;
        }
        (refused, converted, failed)
    });
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        converted + failed > 0,
        "no conversion ran beside the checks"
    );
    assert_eq!(
        (refused, failed),
        (0, 0),
        "good signatures refused out of {CHECKS}, and conversions failed out of {}",
        converted + failed
    );
}
