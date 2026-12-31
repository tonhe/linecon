//! The serial backend against a pseudo-terminal. Unix only: Windows has no
//! equivalent without a virtual port driver, so it gets build and link coverage.
#![cfg(unix)]

use std::ffi::CStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use linecon_engine::settings::Settings;
use linecon_engine::{Event, OpenError, RecvError, Session, Special};

const TIMEOUT: Duration = Duration::from_secs(20);

/// Opens a pty in raw mode, returning the controller and the device path.
fn open_pty() -> (File, String) {
    unsafe {
        let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(fd >= 0, "posix_openpt failed");
        assert_eq!(libc::grantpt(fd), 0);
        assert_eq!(libc::unlockpt(fd), 0);
        let name = CStr::from_ptr(libc::ptsname(fd))
            .to_string_lossy()
            .into_owned();
        (File::from_raw_fd(fd), name)
    }
}

#[test]
fn data_flows_both_ways_and_break_is_safe() {
    let (controller, device) = open_pty();
    let mut writer = controller.try_clone().unwrap();
    let (tx, rx) = mpsc::channel();
    let mut reader = controller;
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    let session = Session::open(&Settings::serial(&device, 9600)).expect("open serial");
    session.send(b"to-device\n");
    session.special(Special::Break);

    let deadline = Instant::now() + TIMEOUT;
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("to-device") {
        assert!(Instant::now() < deadline, "device never got the data");
        if let Ok(data) = rx.recv_timeout(Duration::from_millis(200)) {
            seen.extend(data);
        }
    }

    writer.write_all(b"from-device\n").unwrap();
    let mut output = Vec::new();
    while !String::from_utf8_lossy(&output).contains("from-device") {
        assert!(Instant::now() < deadline, "no data from device: {output:?}");
        match session.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Output { data, .. }) => output.extend(data),
            Ok(Event::Closed { reason, .. }) => panic!("closed: {reason:?}"),
            Ok(_) | Err(RecvError::Timeout) => {}
            Err(RecvError::Disconnected) => panic!("engine went away"),
        }
    }
}

#[test]
fn missing_device_is_reported() {
    let result = Session::open(&Settings::serial("/dev/linecon-no-such-port", 9600));
    match result {
        Err(OpenError::Backend(reason)) => {
            assert!(reason.contains("linecon-no-such-port"), "{reason}")
        }
        Err(other) => panic!("unexpected: {other:?}"),
        Ok(_) => panic!("opened a device that does not exist"),
    }
}

/// Reads events until the session closes, and gives the reason.
fn closed_because(session: &Session) -> Option<String> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(Instant::now() < deadline, "the session never closed");
        match session.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Closed {
                reason, exit_code, ..
            }) => {
                assert_eq!(exit_code, None);
                return reason;
            }
            Ok(_) | Err(RecvError::Timeout) => {}
            Err(RecvError::Disconnected) => panic!("engine went away"),
        }
    }
}

/// Sends a line each way through the port.
fn assert_works(session: &Session, controller: &mut File, what: &str) {
    session.send(b"ping");
    let mut ready = libc::pollfd {
        fd: controller.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let n = unsafe { libc::poll(&mut ready, 1, 5_000) };
    assert_eq!(n, 1, "{what}: nothing reached the device");
    let mut buf = [0u8; 64];
    let n = controller.read(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"ping", "{what}");

    controller.write_all(b"pong").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut output = Vec::new();
    while output != b"pong" {
        assert!(
            Instant::now() < deadline,
            "{what}: nothing came from the device: {output:?}"
        );
        if let Ok(Event::Output { data, .. }) = session.recv_timeout(Duration::from_millis(100)) {
            output.extend(data);
        }
    }
}

/// The far end hangs up, as far as a pseudo-terminal can show it.
#[test]
fn a_port_that_goes_away_closes_the_session() {
    let (mut controller, device) = open_pty();
    let session = Session::open(&Settings::serial(&device, 9600)).expect("open serial");
    assert_works(&session, &mut controller, "before");
    drop(controller);
    let reason = closed_because(&session).expect("a reason");
    assert!(reason.contains("serial device"), "{reason}");
    // All of these can still arrive from the window.
    session.send(b"after");
    session.special(Special::Break);
    let (mut controller, device) = open_pty();
    let next = Session::open(&Settings::serial(&device, 9600)).expect("open serial");
    assert_works(&next, &mut controller, "the next session");
}

/// Gives true in a process of its own, for a fault that ends the whole program. Elsewhere runs
/// the test `name` in one and gives false.
fn in_own_process(name: &str) -> bool {
    const CHILD: &str = "LINECON_TEST_SERIAL_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    false
}

/// Typing into a port that has just gone.
#[test]
fn a_write_to_a_port_that_has_gone_closes_only_that_session() {
    if !in_own_process("a_write_to_a_port_that_has_gone_closes_only_that_session") {
        return;
    }
    let (mut other_controller, device) = open_pty();
    let other = Session::open(&Settings::serial(&device, 9600)).expect("open serial");
    let (mut controller, device) = open_pty();
    let session = Session::open(&Settings::serial(&device, 9600)).expect("open serial");

    // Output nobody takes stops the engine reading the port, so the write is what finds out.
    unsafe {
        let flags = libc::fcntl(controller.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(
            controller.as_raw_fd(),
            libc::F_SETFL,
            flags | libc::O_NONBLOCK,
        );
    }
    let mut last_taken = Instant::now();
    while last_taken.elapsed() < Duration::from_secs(1) {
        match controller.write(&[b'x'; 1024]) {
            Ok(taken) => {
                assert!(taken > 0, "the port took nothing");
                last_taken = Instant::now();
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    drop(controller);
    session.send(b"typed");
    // The engine is past the failed write once this has gone through it. The waiting output is
    // taken after that.
    assert_works(&other, &mut other_controller, "before the output is taken");
    let reason = closed_because(&session).expect("a reason");
    assert!(reason.contains("writing to serial device"), "{reason}");
    assert_works(&other, &mut other_controller, "the other session");
}

/// Taking output tells the engine to read the port again, which may have gone by then.
#[test]
fn output_taken_after_the_port_has_gone_harms_nothing() {
    if !in_own_process("output_taken_after_the_port_has_gone_harms_nothing") {
        return;
    }
    let (mut other_controller, device) = open_pty();
    let other = Session::open(&Settings::serial(&device, 9600)).expect("open serial");
    let (mut controller, device) = open_pty();
    let session = Session::open(&Settings::serial(&device, 9600)).expect("open serial");

    controller.write_all(b"last words").unwrap();
    // Time for the engine to read that, then to find the port gone.
    std::thread::sleep(Duration::from_millis(500));
    drop(controller);
    std::thread::sleep(Duration::from_millis(500));
    let mut output = Vec::new();
    while output != b"last words" {
        match session.recv_timeout(TIMEOUT).expect("the output") {
            Event::Output { data, .. } => output.extend(data),
            Event::Closed { .. } => panic!("closed before all the output: {output:?}"),
            _ => {}
        }
    }
    assert_works(&other, &mut other_controller, "the other session");
    closed_because(&session).expect("a reason");
}

/// Ports are looked up in one list, which a closed one has to leave.
#[test]
fn closing_a_port_leaves_the_others_working() {
    let open = || {
        let (controller, device) = open_pty();
        let session = Session::open(&Settings::serial(&device, 9600)).expect("open serial");
        (controller, session)
    };
    for closed in 0..6 {
        let mut ports: Vec<_> = (0..6).map(|_| open()).collect();
        drop(ports.remove(closed));
        ports.push(open());
        for (i, (controller, session)) in ports.iter_mut().enumerate() {
            assert_works(session, controller, &format!("closed {closed}, port {i}"));
        }
    }
}
