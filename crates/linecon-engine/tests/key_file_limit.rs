//! What happens to a key file that never arrives, and to what has been read of the others. The
//! time limit and the count of files in memory are for the whole process, so these tests have
//! one of their own and take turns.
#![cfg(unix)]

#[path = "common/key_server.rs"]
mod key_server;

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use key_server::{
    accept_host_key, server, wait_for, wait_for_log, wait_for_login, SlowFile, TIMEOUT,
};
use linecon_engine::{key_format, key_read_limit_for_test, key_reads_held, Event, KeyFormat};

struct Turn(#[allow(dead_code)] MutexGuard<'static, ()>);

fn turn(limit: Option<Duration>) -> Turn {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = Turn(TURN.lock().unwrap_or_else(|e| e.into_inner()));
    key_read_limit_for_test(limit);
    turn
}

impl Drop for Turn {
    fn drop(&mut self) {
        key_read_limit_for_test(None);
    }
}

fn wait_until_wiped(when: &str) {
    let start = Instant::now();
    while key_reads_held() != 0 {
        assert!(
            start.elapsed() < TIMEOUT,
            "{when}: {} still in memory",
            key_reads_held()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits until this many reads have been asked for, and have a thread or a place in the queue.
fn wait_until_asked(count: usize) {
    let start = Instant::now();
    while key_reads_held() < count {
        assert!(start.elapsed() < TIMEOUT, "they never all asked");
        std::thread::sleep(Duration::from_millis(5));
    }
    // They are counted just before they join the queue, and nothing shows when they have.
    std::thread::sleep(Duration::from_millis(300));
}

#[test]
fn a_login_goes_on_without_a_key_file_that_never_arrives() {
    let _turn = turn(Some(Duration::from_secs(1)));
    let Some(server) = server("never") else {
        return;
    };
    let file = SlowFile::new(&server, "slow.ppk");
    let session = server.open(&file.name(), "");
    accept_host_key(&session);
    let writer = file.reader();
    let gave_up = format!("Gave up reading \"{}\": it took too long", file.name());
    wait_for_log(&session, &gave_up);
    // The key was all it had.
    wait_for(
        &session,
        "the end",
        |event| matches!(event, Event::Closed { reason: Some(why), .. } if why.contains("authentication")),
    );
    drop(session);
    assert_ne!(key_reads_held(), 0, "nothing is reading the file");
    // Far too late, the file arrives.
    file.finish(writer, server.read("id.ppk"));
    wait_until_wiped("after a late read");
}

#[test]
fn a_file_that_never_arrives_does_not_use_up_the_reading_of_others() {
    let _turn = turn(Some(Duration::from_secs(3)));
    let Some(server) = server("many") else {
        return;
    };
    let file = SlowFile::new(&server, "slow");
    let waiting: Vec<_> = (0..40)
        .map(|_| {
            let name = file.name();
            std::thread::spawn(move || key_format(&name))
        })
        .collect();
    let writer = file.reader();
    wait_until_asked(40);
    assert_eq!(
        key_format(&server.path("id")),
        KeyFormat::OpenSsh { encrypted: false },
        "the other key was not read"
    );
    let session = server.open(&server.path("id.ppk"), "");
    wait_for_login(&session);
    drop(session);
    for one in waiting {
        // PuTTY says what is wrong with it.
        assert_eq!(one.join().unwrap(), KeyFormat::Usable);
    }
    file.finish(writer, server.read("id"));
    wait_until_wiped("after the late reads");
}

#[test]
fn a_folder_that_never_answers_does_not_use_up_the_reading_of_others() {
    let _turn = turn(Some(Duration::from_secs(3)));
    let Some(server) = server("folder") else {
        return;
    };
    std::fs::create_dir(server.dir.join("share")).unwrap();
    // Enough different files for all the threads.
    let files: Vec<_> = (0..20)
        .map(|n| SlowFile::new(&server, &format!("share/slow{n}")))
        .collect();
    let waiting: Vec<_> = files
        .iter()
        .map(|file| {
            let name = file.name();
            std::thread::spawn(move || key_format(&name))
        })
        .collect();
    wait_until_asked(files.len());
    assert_eq!(
        key_format(&server.path("id")),
        KeyFormat::OpenSsh { encrypted: false },
        "the key in the other folder was not read"
    );
    for one in waiting {
        assert_eq!(one.join().unwrap(), KeyFormat::Usable);
    }
    // The rest gave up before their turn came.
    let mut reading = 0;
    for file in &files {
        if let Ok(writer) = file.writer() {
            reading += 1;
            file.finish(writer, server.read("id"));
        }
    }
    assert_ne!(reading, 0, "nothing was reading the folder");
    wait_until_wiped("after the late reads");
}

#[test]
fn a_key_is_wiped_once_the_login_is_over() {
    let _turn = turn(None);
    let Some(server) = server("wiped") else {
        return;
    };
    let session = server.open(&server.path("id.ppk"), &server.path("id-cert.pub"));
    wait_for_login(&session);
    wait_until_wiped("after logging in");
    drop(session);

    let file = SlowFile::new(&server, "slow.ppk");
    let session = server.open(&file.name(), &server.path("id-cert.pub"));
    accept_host_key(&session);
    let writer = file.reader();
    drop(session);
    assert_ne!(key_reads_held(), 0, "nothing is reading the file");
    file.finish(writer, server.read("id.ppk"));
    wait_until_wiped("after closing in the middle of a read");
}

#[test]
fn every_connection_reads_the_key_file_again() {
    let _turn = turn(None);
    let Some(server) = server("again") else {
        return;
    };
    let session = server.open(&server.path("id.ppk"), "");
    wait_for_login(&session);
    std::fs::write(server.dir.join("id.ppk"), "something else\n").unwrap();
    let session = server.open(&server.path("id.ppk"), "");
    accept_host_key(&session);
    wait_for_log(&session, "not a recognised key file format");
}
