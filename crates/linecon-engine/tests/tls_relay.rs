//! Telnet over TLS, engine side: who is trusted, and what is asked about the rest.
mod common;
use common::tls_server::{self, BANNER};

use std::sync::Arc;
use std::time::Duration;

use linecon_engine::certs::{CertRecord, CertStore, MemoryCerts};
use linecon_engine::tls::{self, spki_pin, Reason, TlsError, TrustParams};

fn params(store: &Arc<MemoryCerts>, with_ca: bool, expect: Option<String>) -> TrustParams {
    TrustParams {
        store: store.clone(),
        extra_roots: if with_ca {
            vec![tls_server::ca()]
        } else {
            vec![]
        },
        expect,
        today: "2026-01-02".into(),
        timeout: Duration::from_secs(5),
    }
}

fn pin_of(name: &str) -> String {
    spki_pin(tls_server::cert(name).as_ref()).unwrap()
}

#[test]
fn the_public_key_pin_is_the_sha256_of_the_spki() {
    // Worked out with openssl: pkey -pubin -outform DER | sha256sum.
    assert_eq!(
        pin_of("selfsigned-a"),
        "81d2123364a6f7655f4e784ade004761968abf3f429ab395c7f08aa1d711ffe5"
    );
    assert_eq!(
        pin_of("good"),
        "25027213f340e740109d4c2b5df9f882cce51ffe1e38fc5d23a40fe8ffc97994"
    );
    assert_eq!(spki_pin(&[0x30, 0x03, 0x01, 0x02, 0x03]), None);
    assert_eq!(spki_pin(&[]), None);
}

#[test]
fn a_certificate_a_trusted_authority_vouches_for_is_accepted_and_noted() {
    let server = tls_server::serve("good");
    let store = Arc::new(MemoryCerts::default());
    let host = "127.0.0.1";
    let ok = tls::connect(host, server.port, &params(&store, true, None));
    assert!(ok.is_ok(), "{:?}", ok.err());
    assert_eq!(
        store.get(host, i32::from(server.port)),
        Some(CertRecord::Public)
    );
}

#[test]
fn a_certificate_made_for_another_name_asks_the_user() {
    let server = tls_server::serve("wrongname");
    let store = Arc::new(MemoryCerts::default());
    match tls::connect("127.0.0.1", server.port, &params(&store, true, None)) {
        Err(TlsError::Decision(d)) => {
            assert_eq!(d.reason, Reason::NameMismatch);
            assert_eq!(d.spki, pin_of("wrongname"));
        }
        other => panic!("expected a decision, got {:?}", other.err()),
    }
    assert_eq!(store.get("127.0.0.1", i32::from(server.port)), None);
}

#[test]
fn an_unknown_self_signed_certificate_asks_and_nothing_is_sent_first() {
    let server = tls_server::serve("selfsigned-a");
    let store = Arc::new(MemoryCerts::default());
    match tls::connect("127.0.0.1", server.port, &params(&store, false, None)) {
        Err(TlsError::Decision(d)) => {
            assert_eq!(d.reason, Reason::Unknown);
            assert_eq!(d.spki, pin_of("selfsigned-a"));
            assert_eq!(d.previous, None);
            assert_eq!(d.cert.len(), 64);
        }
        other => panic!("expected a decision, got {:?}", other.err()),
    }
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(server.received.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(store.get("127.0.0.1", i32::from(server.port)), None);
}

#[test]
fn trusting_the_shown_certificate_remembers_it_and_the_next_connect_is_silent() {
    let server = tls_server::serve("selfsigned-a");
    let store = Arc::new(MemoryCerts::default());
    let port = i32::from(server.port);
    let pin = pin_of("selfsigned-a");
    let first = tls::connect(
        "127.0.0.1",
        server.port,
        &params(&store, false, Some(pin.clone())),
    );
    assert!(first.is_ok(), "{:?}", first.err());
    match store.get("127.0.0.1", port) {
        Some(CertRecord::Pinned(p)) => {
            assert_eq!(p.spki, pin);
            assert_eq!(p.first_trusted, "2026-01-02");
        }
        other => panic!("not remembered: {other:?}"),
    }
    let again = tls::connect("127.0.0.1", server.port, &params(&store, false, None));
    assert!(again.is_ok(), "{:?}", again.err());
}

#[test]
fn a_changed_certificate_is_a_change_not_a_first_sight() {
    let first = tls_server::serve("selfsigned-a");
    let store = Arc::new(MemoryCerts::default());
    tls::connect(
        "127.0.0.1",
        first.port,
        &params(&store, false, Some(pin_of("selfsigned-a"))),
    )
    .map(|_| ())
    .unwrap();
    // The same host and port now presents another certificate.
    let second = tls_server::serve("selfsigned-b");
    let stored = store.get("127.0.0.1", i32::from(first.port)).unwrap();
    store.forget("127.0.0.1", i32::from(first.port));
    if let CertRecord::Pinned(p) = stored {
        store.pin("127.0.0.1", i32::from(second.port), p);
    }
    match tls::connect("127.0.0.1", second.port, &params(&store, false, None)) {
        Err(TlsError::Decision(d)) => {
            assert_eq!(d.reason, Reason::Changed);
            assert_eq!(d.spki, pin_of("selfsigned-b"));
            assert_eq!(d.previous, Some(pin_of("selfsigned-a")));
        }
        other => panic!("expected a change, got {:?}", other.err()),
    }
}

#[test]
fn the_approved_certificate_is_the_one_used() {
    // The user approved certificate A; the server now presents B on the redial.
    let server = tls_server::serve("selfsigned-b");
    let store = Arc::new(MemoryCerts::default());
    match tls::connect(
        "127.0.0.1",
        server.port,
        &params(&store, false, Some(pin_of("selfsigned-a"))),
    ) {
        Err(TlsError::Decision(d)) => {
            assert_eq!(d.reason, Reason::Changed);
            assert_eq!(d.spki, pin_of("selfsigned-b"));
        }
        other => panic!("expected a change, got {:?}", other.err()),
    }
    assert_eq!(store.get("127.0.0.1", i32::from(server.port)), None);
}

#[test]
fn a_host_once_vouched_for_that_stops_being_vouched_for_is_a_change() {
    let server = tls_server::serve("selfsigned-a");
    let store = Arc::new(MemoryCerts::default());
    store.mark_public("127.0.0.1", i32::from(server.port));
    match tls::connect("127.0.0.1", server.port, &params(&store, false, None)) {
        Err(TlsError::Decision(d)) => assert_eq!(d.reason, Reason::Changed),
        other => panic!("expected a change, got {:?}", other.err()),
    }
}

#[test]
fn a_pin_is_replaced_when_a_public_authority_vouches_later() {
    let server = tls_server::serve("good");
    let store = Arc::new(MemoryCerts::default());
    let port = i32::from(server.port);
    store.pin(
        "127.0.0.1",
        port,
        linecon_engine::certs::Pin {
            spki: pin_of("selfsigned-a"),
            cert: "00".repeat(32),
            first_trusted: "2025-01-01".into(),
        },
    );
    let tls = tls::connect("127.0.0.1", server.port, &params(&store, true, None)).unwrap();
    assert!(tls.note.is_some());
    assert_eq!(store.get("127.0.0.1", port), Some(CertRecord::Public));
}

#[test]
fn a_server_that_does_not_speak_tls_says_so() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            use std::io::Write;
            let mut s = s;
            let _ = s.write_all(b"login: \r\n");
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    let store = Arc::new(MemoryCerts::default());
    match tls::connect("127.0.0.1", port, &params(&store, false, None)) {
        Err(TlsError::Failed(why)) => assert!(why.contains("telnet"), "{why}"),
        other => panic!("expected a failure, got {:?}", other.err()),
    }
}

#[test]
fn a_name_that_cannot_be_checked_is_refused() {
    let store = Arc::new(MemoryCerts::default());
    assert!(matches!(
        tls::connect("sérver.test", 992, &params(&store, false, None)),
        Err(TlsError::Failed(_))
    ));
    let _ = BANNER;
}

#[test]
fn an_ipv6_address_with_a_zone_is_refused_in_plain_words() {
    let store = Arc::new(MemoryCerts::default());
    match tls::connect("fe80::1%eth0", 992, &params(&store, false, None)) {
        Err(TlsError::Failed(why)) => assert!(why.contains('%'), "{why}"),
        other => panic!("expected a refusal, got {:?}", other.err()),
    }
}
