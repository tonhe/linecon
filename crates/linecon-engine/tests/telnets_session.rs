//! A whole `telnets` session through the engine: certificate decision, relay, PuTTY's telnet.
mod common;
use common::tls_server::{self, BANNER};

use std::sync::Arc;
use std::time::{Duration, Instant};

use linecon_engine::certs::MemoryCerts;
use linecon_engine::settings::Settings;
use linecon_engine::tls::{spki_pin, Reason, TrustParams};
use linecon_engine::{Event, OpenError, RecvError, Session};

fn params(expect: Option<String>) -> TrustParams {
    TrustParams {
        store: Arc::new(MemoryCerts::default()),
        extra_roots: vec![],
        expect,
        today: "2026-01-02".into(),
        timeout: Duration::from_secs(5),
    }
}

fn read_until(session: &Session, needle: &[u8]) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        match session.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Output { data, .. }) => {
                seen.extend(data);
                if seen.windows(needle.len()).any(|w| w == needle) {
                    return seen;
                }
            }
            Ok(Event::Closed { reason, .. }) => panic!("closed early: {reason:?}"),
            Ok(_) | Err(RecvError::Timeout) => {}
            Err(RecvError::Disconnected) => panic!("engine went away"),
        }
    }
    panic!("timed out; saw {:?}", String::from_utf8_lossy(&seen));
}

#[test]
fn an_unknown_certificate_is_a_decision_and_opens_nothing() {
    let server = tls_server::serve("selfsigned-a");
    let settings = Settings::telnets("127.0.0.1", server.port);
    let Err(OpenError::Certificate(decision)) = Session::open_telnets(&settings, &params(None))
    else {
        panic!("expected a certificate decision");
    };
    assert_eq!(decision.reason, Reason::Unknown);
}

#[test]
fn a_telnets_session_runs_over_tls_once_the_certificate_is_approved() {
    let server = tls_server::serve("selfsigned-a");
    let pin = spki_pin(tls_server::cert("selfsigned-a").as_ref()).unwrap();
    let settings = Settings::telnets("127.0.0.1", server.port);
    let session = Session::open_telnets(&settings, &params(Some(pin))).unwrap();
    read_until(&session, BANNER.as_bytes());
    session.send(b"hello-tls\r\n");
    read_until(&session, b"HELLO-TLS");
}

#[test]
fn the_callers_settings_never_gain_proxy_keys() {
    let server = tls_server::serve("selfsigned-a");
    let pin = spki_pin(tls_server::cert("selfsigned-a").as_ref()).unwrap();
    let settings = Settings::telnets("127.0.0.1", server.port);
    let _session = Session::open_telnets(&settings, &params(Some(pin))).unwrap();
    assert_eq!(settings.get("Protocol"), Some("telnets"));
    assert!(settings.iter().all(|(k, _)| !k.starts_with("Proxy")));
}
