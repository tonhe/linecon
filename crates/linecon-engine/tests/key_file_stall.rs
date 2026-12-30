//! A key file can sit on a drive that is slow or gone. These tests check that only the session
//! reading it waits.
#![cfg(unix)]

#[path = "common/key_server.rs"]
mod key_server;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use key_server::{accept_host_key, server, wait_for_log, wait_for_login, SlowFile};
use linecon_engine::settings::Settings;
use linecon_engine::{convert_key, key_format, Event, KeyFormat, Session};

/// Another session, to a peer that sends everything back.
fn echo_session() -> Session {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 || stream.write_all(&buf[..n]).is_err() {
                break;
            }
        }
    });
    let session = Session::open(&Settings::raw("127.0.0.1", port)).unwrap();
    assert!(echoes(&session, "before\n"));
    session
}

/// Whether the other session gets an answer in reasonable time.
fn echoes(session: &Session, text: &str) -> bool {
    session.send(text.as_bytes());
    let end = Instant::now() + Duration::from_secs(5);
    let mut seen = Vec::new();
    while Instant::now() < end {
        if let Ok(Event::Output { data, .. }) = session.recv_timeout(Duration::from_millis(50)) {
            seen.extend(data);
            if String::from_utf8_lossy(&seen).contains(text) {
                return true;
            }
        }
    }
    false
}

#[test]
fn other_sessions_keep_going_while_a_key_file_is_read() {
    let Some(server) = server("key") else {
        return;
    };
    let other = echo_session();
    let file = SlowFile::new(&server, "slow.ppk");
    let session = server.open(&file.name(), "");
    accept_host_key(&session);
    let writer = file.reader();
    let answered = echoes(&other, "during\n");
    file.finish(writer, server.read("id.ppk"));
    assert!(answered, "the other session waited for the key file");
    wait_for_login(&session);
}

#[test]
fn other_sessions_keep_going_while_a_certificate_is_read() {
    let Some(server) = server("cert") else {
        return;
    };
    // Only the certificate can log in.
    std::fs::write(server.dir.join("keys"), "").unwrap();
    let other = echo_session();
    let file = SlowFile::new(&server, "slow-cert.pub");
    let session = server.open(&server.path("id.ppk"), &file.name());
    accept_host_key(&session);
    let writer = file.reader();
    let answered = echoes(&other, "during\n");
    file.finish(writer, server.read("id-cert.pub"));
    assert!(answered, "the other session waited for the certificate");
    wait_for_login(&session);
}

#[test]
fn closing_a_session_does_not_wait_for_its_key_file() {
    let Some(server) = server("close") else {
        return;
    };
    let other = echo_session();
    let file = SlowFile::new(&server, "slow.ppk");
    let session = server.open(&file.name(), "");
    accept_host_key(&session);
    let writer = file.reader();
    let (closed, closes) = channel();
    std::thread::spawn(move || {
        drop(session);
        let _ = closed.send(());
    });
    let prompt = closes.recv_timeout(Duration::from_secs(5)).is_ok();
    let answered = echoes(&other, "during\n");
    // What the read brings now has nobody to go to.
    file.finish(writer, server.read("id.ppk"));
    assert!(prompt, "closing waited for the key file");
    assert!(answered, "the other session waited for the key file");
    assert!(echoes(&other, "after\n"));
}

/// Runs `work` on a slow copy of the OpenSSH key, and checks on another session meanwhile.
fn off_the_engine<T: Send + 'static>(
    name: &str,
    work: impl FnOnce(&Path) -> T + Send + 'static,
) -> Option<T> {
    let server = server(name)?;
    let other = echo_session();
    let file = SlowFile::new(&server, "slow");
    let path = file.path.clone();
    let working = std::thread::spawn(move || work(&path));
    let writer = file.reader();
    let answered = echoes(&other, "during\n");
    file.finish(writer, server.read("id"));
    assert!(answered, "the other session waited for the key file");
    Some(working.join().unwrap())
}

#[test]
fn other_sessions_keep_going_while_a_key_is_looked_at() {
    let found = off_the_engine("format", |path| key_format(path.to_str().unwrap()));
    if let Some(found) = found {
        assert_eq!(found, KeyFormat::OpenSsh { encrypted: false });
    }
}

#[test]
fn other_sessions_keep_going_while_a_key_to_convert_is_read() {
    let made = off_the_engine("convert", |path| {
        let out = path.with_extension("ppk");
        convert_key(path.to_str().unwrap(), "", out.to_str().unwrap()).unwrap();
        std::fs::read_to_string(out).unwrap()
    });
    if let Some(made) = made {
        assert!(made.starts_with("PuTTY-User-Key-File-3: ssh-ed25519"));
    }
}

/// The same words as before the file was read on a thread of its own.
#[test]
fn a_file_that_is_no_use_as_a_key_says_why() {
    let Some(server) = server("useless") else {
        return;
    };
    let mut large = server.read("id.ppk");
    large.resize(1 << 20, b'\n');
    std::fs::write(server.dir.join("large"), large).unwrap();
    for (file, why) in [
        (server.path("missing"), "unable to open file"),
        ("/dev/zero".to_string(), "not a recognised key file format"),
        (server.path("id"), "OpenSSH SSH-2 private key"),
        (server.path("large"), "file is too large to be a key file"),
    ] {
        let session = server.open(&file, "");
        accept_host_key(&session);
        wait_for_log(&session, why);
    }
}
