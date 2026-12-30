//! The system's Kerberos library stays open once an SSH session has used it. The library
//! keeps its last error text for each thread, and closing it after every connection lost
//! that memory each time (#805).
//! This file holds a single test so no other session can keep the library open for it.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use linecon_engine::settings::Settings;
use linecon_engine::{Event, RecvError, Session};

/// Whether the library is open in this process. Asking does not open it.
fn library_is_open() -> bool {
    // SAFETY: the name is a C string, and a handle that was found is given back.
    unsafe {
        let handle = libc::dlopen(
            c"libgssapi_krb5.so.2".as_ptr(),
            libc::RTLD_LAZY | libc::RTLD_NOLOAD,
        );
        !handle.is_null() && libc::dlclose(handle) == 0
    }
}

#[test]
fn the_kerberos_library_stays_open_after_the_last_ssh_session_closes() {
    assert!(!library_is_open(), "something else opened the library");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        stream.write_all(b"SSH-2.0-test\r\n").unwrap();
        // The client opens the library before it sends its first packet, which has the names
        // of its key exchange methods in it.
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        while !got.windows(10).any(|w| w == b"diffie-hel") {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0, "the client left before its first packet");
            got.extend_from_slice(&buf[..n]);
        }
        library_is_open()
    });
    let session = Session::open(&Settings::ssh("127.0.0.1", port, "nobody")).unwrap();
    if !server.join().unwrap() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "this machine has no Kerberos library"
        );
        eprintln!("SKIPPED: this machine has no Kerberos library");
        return;
    }

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "the session never closed");
        match session.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Closed { .. }) | Err(RecvError::Disconnected) => break,
            Ok(_) | Err(RecvError::Timeout) => {}
        }
    }
    drop(session);
    // The engine frees a session in its own time, but takes requests in order: once it has
    // answered this one, the session above is gone.
    let _ = Session::open(&Settings::telnet("127.0.0.1", port));
    assert!(
        library_is_open(),
        "the library was closed with the last session"
    );
}
