//! The loopback relay must serve only the caller that has the token. A fake TLS server sends
//! BANNER-SECRET once connected; no caller without the token may ever see it.
mod common;
use common::tls_server::{self, BANNER};

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use linecon_engine::certs::MemoryCerts;
use linecon_engine::relay::{Relay, PROXY_USER};
use linecon_engine::tls::{self, spki_pin, TrustParams};

fn relay() -> Relay {
    let server = tls_server::serve("selfsigned-a");
    let pin = spki_pin(tls_server::cert("selfsigned-a").as_ref()).unwrap();
    let tls = tls::connect(
        "127.0.0.1",
        server.port,
        &TrustParams {
            store: Arc::new(MemoryCerts::default()),
            extra_roots: vec![],
            expect: Some(pin),
            today: "2026-01-02".into(),
            timeout: Duration::from_secs(5),
        },
    )
    .map_err(|e| {
        server.report_connect_failure(&e.to_string());
        e.to_string()
    })
    .unwrap();
    Relay::start(tls).unwrap()
}

fn b64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() {
                A[((n >> (18 - 6 * i)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

fn dial(port: u16) -> TcpStream {
    let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(800)))
        .unwrap();
    s
}

fn connect_request(auth: Option<&str>) -> String {
    let mut r = String::from("CONNECT telnet.test:992 HTTP/1.1\r\nHost: telnet.test:992\r\n");
    if let Some(a) = auth {
        r += &format!("Proxy-Authorization: Basic {}\r\n", b64(a.as_bytes()));
    }
    r + "\r\n"
}

/// Everything the relay sends until it goes quiet or closes.
fn drain(s: &mut TcpStream) -> String {
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    while let Ok(n) = s.read(&mut buf) {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn a_caller_without_the_token_is_asked_for_it_and_gets_no_server_bytes() {
    let relay = relay();
    let mut s = dial(relay.port);
    s.write_all(connect_request(None).as_bytes()).unwrap();
    let reply = drain(&mut s);
    assert!(reply.starts_with("HTTP/1.1 407"), "{reply}");
    assert!(reply.contains("Proxy-Authenticate: Basic"), "{reply}");
    assert!(!reply.contains(BANNER.trim()), "{reply}");
}

#[test]
fn a_wrong_token_gets_nothing_and_does_not_close_the_door_on_the_right_one() {
    let relay = relay();
    let mut bad = dial(relay.port);
    bad.write_all(connect_request(Some(&format!("{PROXY_USER}:wrong"))).as_bytes())
        .unwrap();
    let reply = drain(&mut bad);
    assert!(!reply.contains("200"), "{reply}");
    assert!(!reply.contains(BANNER.trim()), "{reply}");

    let mut good = dial(relay.port);
    good.write_all(connect_request(Some(&format!("{PROXY_USER}:{}", relay.token()))).as_bytes())
        .unwrap();
    let mut got = String::new();
    let mut buf = [0u8; 512];
    while !got.contains("BANNER-SECRET") {
        let n = good.read(&mut buf).unwrap();
        assert!(n > 0, "closed early: {got}");
        got += &String::from_utf8_lossy(&buf[..n]);
    }
    assert!(got.starts_with("HTTP/1.1 200"), "{got}");
}

#[test]
fn the_retry_after_a_407_on_the_same_connection_works_and_bytes_flow_both_ways() {
    let relay = relay();
    let mut s = dial(relay.port);
    s.write_all(connect_request(None).as_bytes()).unwrap();
    let mut head = [0u8; 512];
    let n = s.read(&mut head).unwrap();
    assert!(String::from_utf8_lossy(&head[..n]).starts_with("HTTP/1.1 407"));
    s.write_all(connect_request(Some(&format!("{PROXY_USER}:{}", relay.token()))).as_bytes())
        .unwrap();
    s.write_all(b"hello").unwrap();
    let mut got = String::new();
    while !got.contains("HELLO") {
        let n = s.read(&mut head).unwrap();
        assert!(n > 0, "closed early: {got}");
        got += &String::from_utf8_lossy(&head[..n]);
    }
    assert!(got.contains("200"), "{got}");
    assert!(got.contains("BANNER-SECRET"), "{got}");
}

#[test]
fn bytes_sent_in_the_same_segment_as_the_request_are_not_lost() {
    let relay = relay();
    let mut s = dial(relay.port);
    let mut all = connect_request(Some(&format!("{PROXY_USER}:{}", relay.token())));
    all += "hello";
    s.write_all(all.as_bytes()).unwrap();
    let mut buf = [0u8; 512];
    let mut got = String::new();
    while !got.contains("HELLO") {
        let n = s.read(&mut buf).unwrap();
        assert!(n > 0, "closed early: {got}");
        got += &String::from_utf8_lossy(&buf[..n]);
    }
}

#[test]
fn a_second_local_client_gets_nothing_once_one_is_served() {
    let relay = relay();
    let mut first = dial(relay.port);
    first
        .write_all(connect_request(Some(&format!("{PROXY_USER}:{}", relay.token()))).as_bytes())
        .unwrap();
    let mut buf = [0u8; 512];
    assert!(first.read(&mut buf).unwrap() > 0);
    // The listener is closed or the connection is dropped; either way no server bytes.
    match TcpStream::connect((Ipv4Addr::LOCALHOST, relay.port)) {
        Err(_) => {}
        Ok(mut second) => {
            second
                .set_read_timeout(Some(Duration::from_millis(800)))
                .unwrap();
            let _ = second.write_all(
                connect_request(Some(&format!("{PROXY_USER}:{}", relay.token()))).as_bytes(),
            );
            let reply = drain(&mut second);
            assert!(!reply.contains("BANNER-SECRET"), "{reply}");
            assert!(!reply.contains("200"), "{reply}");
        }
    }
}

#[test]
fn something_that_is_not_a_connect_gets_nothing() {
    let relay = relay();
    let mut s = dial(relay.port);
    s.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    let reply = drain(&mut s);
    assert!(!reply.contains("BANNER-SECRET"), "{reply}");
}

#[test]
fn the_token_is_not_in_debug_output() {
    let relay = relay();
    let shown = format!("{relay:?}");
    assert!(!shown.contains(relay.token()), "{shown}");
    assert_eq!(relay.token().len(), 32);
}

fn relay_to(server: &tls_server::Server) -> Relay {
    let pin = spki_pin(tls_server::cert("selfsigned-a").as_ref()).unwrap();
    let tls = tls::connect(
        "127.0.0.1",
        server.port,
        &TrustParams {
            store: Arc::new(MemoryCerts::default()),
            extra_roots: vec![],
            expect: Some(pin),
            today: "2026-01-02".into(),
            timeout: Duration::from_secs(5),
        },
    )
    .map_err(|e| {
        server.report_connect_failure(&e.to_string());
        e.to_string()
    })
    .unwrap();
    Relay::start(tls).unwrap()
}

#[test]
fn a_paste_during_a_long_server_output_does_not_stall_the_relay() {
    // The server prints 16 MB before it reads anything, while the user pastes 8 MB. Both
    // directions must keep moving, or the session hangs for good.
    const DUMP: usize = 16 * 1024 * 1024;
    const PASTE: usize = 8 * 1024 * 1024;
    let server = tls_server::serve_dump_then_echo("selfsigned-a", DUMP);
    let relay = relay_to(&server);
    let mut s = dial(relay.port);
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(connect_request(Some(&format!("{PROXY_USER}:{}", relay.token()))).as_bytes())
        .unwrap();
    let mut head = [0u8; 39];
    s.read_exact(&mut head).unwrap(); // "HTTP/1.1 200 Connection established\r\n\r\n"
    assert!(head.starts_with(b"HTTP/1.1 200"));
    let mut writer = s.try_clone().unwrap();
    let sender = std::thread::spawn(move || {
        let chunk = vec![b'a'; 64 * 1024];
        for _ in 0..PASTE / chunk.len() {
            writer.write_all(&chunk).unwrap();
        }
    });
    let started = std::time::Instant::now();
    let mut got = 0usize;
    let mut buf = vec![0u8; 64 * 1024];
    while got < DUMP + PASTE {
        let n = s.read(&mut buf).expect("output stalled");
        assert!(n > 0, "closed after {got} bytes");
        got += n;
        assert!(
            started.elapsed() < Duration::from_secs(40),
            "too slow: {got}"
        );
    }
    sender.join().unwrap();
    assert_eq!(
        server.received.load(std::sync::atomic::Ordering::SeqCst),
        PASTE
    );
}

#[test]
fn output_sent_just_before_the_server_closes_is_not_lost() {
    const DUMP: usize = 1024 * 1024;
    // The race is narrow, so it is tried a number of times.
    for run in 0..20 {
        let server = tls_server::serve_dump_then_close("selfsigned-a", DUMP);
        let relay = relay_to(&server);
        let mut s = dial(relay.port);
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(connect_request(Some(&format!("{PROXY_USER}:{}", relay.token()))).as_bytes())
            .unwrap();
        let mut head = [0u8; 39];
        s.read_exact(&mut head).unwrap();
        let mut all = Vec::new();
        let mut buf = vec![0u8; 8 * 1024];
        loop {
            let n = s.read(&mut buf).expect("read");
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n]);
            if run % 2 == 1 {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
        assert_eq!(all.len(), DUMP, "run {run} lost output at close");
    }
}

#[cfg(unix)]
#[test]
fn a_server_that_resets_the_connection_ends_the_session() {
    let server = tls_server::serve_dump_then_reset("selfsigned-a", 1000);
    let relay = relay_to(&server);
    let mut s = dial(relay.port);
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(connect_request(Some(&format!("{PROXY_USER}:{}", relay.token()))).as_bytes())
        .unwrap();
    let mut head = [0u8; 39];
    s.read_exact(&mut head).unwrap();
    let mut buf = vec![0u8; 4096];
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => panic!("the relay never closed after a reset: {e}"),
        }
    }
}

#[test]
fn a_caller_that_drips_its_request_is_cut_off_after_the_header_timeout_in_total() {
    let relay = relay();
    let mut s = dial(relay.port);
    s.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let started = std::time::Instant::now();
    let request = connect_request(None);
    let mut closed = false;
    for b in request.bytes() {
        if s.write_all(&[b]).is_err() {
            closed = true;
            break;
        }
        let mut one = [0u8; 1];
        // The relay closing shows up as a read of 0 (the read timing out is just the drip).
        if let Ok(0) = s.read(&mut one) {
            closed = true;
            break;
        }
        if started.elapsed() > Duration::from_secs(12) {
            break;
        }
    }
    let took = started.elapsed();
    assert!(closed, "still being served after {took:?}");
    assert!(took < Duration::from_secs(8), "cut off too late: {took:?}");
}
