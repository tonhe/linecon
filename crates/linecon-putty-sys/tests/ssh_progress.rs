//! What the shim makes of PuTTY's event log, for telling whether a login is under way. A login that
//! looks accepted when it isn't could be sent again by itself.

use std::ffi::CString;

use linecon_putty_sys::{lc_follow_ssh_log, lc_ssh_progress};

fn after(lines: &[&str]) -> lc_ssh_progress {
    let mut progress = lc_ssh_progress::default();
    for line in lines {
        let line = CString::new(*line).unwrap();
        // SAFETY: both pointers are valid for the call, which keeps neither.
        unsafe { lc_follow_ssh_log(&mut progress, line.as_ptr()) };
    }
    progress
}

#[test]
fn a_login_is_open_until_it_is_accepted() {
    assert!(!after(&["Connecting to 192.0.2.1 port 22"]).login_open);
    assert!(after(&["Offered public key"]).login_open);
    assert!(after(&["Sent password", "Password authentication failed"]).login_open);
    assert!(!after(&["Sent password", "Access granted"]).login_open);
}

#[test]
fn a_login_to_a_jump_host_counts_too() {
    assert!(after(&["proxy: Offered public key"]).login_open);
    assert!(after(&["proxy: proxy: Sent password"]).login_open);
    assert!(!after(&["proxy: Offered public key", "proxy: Access granted"]).login_open);
}

#[test]
fn a_jump_host_cannot_accept_the_login_beyond_it() {
    let beyond = [
        "proxy: Offered public key",
        "proxy: Access granted",
        "Sent password",
        "proxy: Access granted",
    ];
    assert!(after(&beyond).login_open);
    // Nor one jump host the login to the next.
    assert!(after(&["proxy: Sent password", "proxy: proxy: Access granted"]).login_open);
}

#[test]
fn only_our_own_session_ending_counts() {
    assert!(after(&["Session sent command exit status 0"]).exit_status_seen);
    assert!(after(&["Session exited on signal \"TERM\""]).exit_status_seen);
    assert!(!after(&["proxy: Session sent command exit status 0"]).exit_status_seen);
}
