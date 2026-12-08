//! A throwaway TLS server for the telnets tests. It uses the test-only fixtures and sends
//! a banner once the handshake is done, so a test can tell whether bytes got through.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

pub const BANNER: &str = "BANNER-SECRET\r\n";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tls")
        .join(name)
}

pub fn cert(name: &str) -> CertificateDer<'static> {
    CertificateDer::from_pem_file(fixture(&format!("test-only-{name}.pem"))).unwrap()
}

pub fn ca() -> CertificateDer<'static> {
    CertificateDer::from_pem_file(fixture("test-only-ca.pem")).unwrap()
}

pub struct Server {
    pub port: u16,
    /// Bytes the client sent after the handshake.
    pub received: Arc<AtomicUsize>,
}

/// Serves `leaf` (a name such as "good") on a loopback port. Each connection that finishes
/// the handshake gets the banner, then everything it sends is echoed back in capitals.
pub fn serve(leaf: &str) -> Server {
    let chain = vec![cert(leaf)];
    let key = PrivateKeyDer::from_pem_file(fixture(&format!("test-only-{leaf}.key.pem"))).unwrap();
    let config = Arc::new(
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap(),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(AtomicUsize::new(0));
    let counter = received.clone();
    thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(sock) = sock else { continue };
            let config = config.clone();
            let counter = counter.clone();
            thread::spawn(move || {
                let Ok(conn) = ServerConnection::new(config) else {
                    return;
                };
                let mut tls = StreamOwned::new(conn, sock);
                if tls.write_all(BANNER.as_bytes()).is_err() || tls.flush().is_err() {
                    return;
                }
                let mut buf = [0u8; 1024];
                while let Ok(n) = tls.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    counter.fetch_add(n, Ordering::SeqCst);
                    let up = buf[..n].to_ascii_uppercase();
                    if tls.write_all(&up).and_then(|()| tls.flush()).is_err() {
                        break;
                    }
                }
            });
        }
    });
    Server { port, received }
}
