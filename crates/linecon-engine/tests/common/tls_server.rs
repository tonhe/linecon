//! A throwaway TLS server for the telnets tests. It uses the test-only fixtures and sends
//! a banner once the handshake is done, so a test can tell whether bytes got through.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use std::thread;

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, SanType,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

pub const BANNER: &str = "BANNER-SECRET\r\n";

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tls")
        .join(name)
}

/// A CA and two server certificates made when the tests start. Apple's verifier turns down
/// server certificates that live for years, so a file in the repository cannot stand in.
struct Made {
    ca: CertificateDer<'static>,
    leaves: Vec<(
        &'static str,
        CertificateDer<'static>,
        PrivateKeyDer<'static>,
    )>,
}

fn made() -> &'static Made {
    static MADE: OnceLock<Made> = OnceLock::new();
    MADE.get_or_init(|| {
        let now = time::OffsetDateTime::now_utc();
        let window = |params: &mut CertificateParams| {
            params.not_before = now - time::Duration::days(1);
            params.not_after = now + time::Duration::days(30);
        };
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::new()).unwrap();
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "linecon test-only CA");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        window(&mut ca_params);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(ca_params, ca_key);
        let leaf = |names: Vec<SanType>, cn: &str, key: KeyPair| {
            let mut params = CertificateParams::new(Vec::new()).unwrap();
            params.subject_alt_names = names;
            params.distinguished_name.push(DnType::CommonName, cn);
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            window(&mut params);
            let cert = params.signed_by(&key, &issuer).unwrap();
            (
                cert.der().clone(),
                PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
        };
        let (good, good_key) = leaf(
            vec![
                SanType::DnsName("server.test".try_into().unwrap()),
                SanType::IpAddress(Ipv4Addr::LOCALHOST.into()),
            ],
            "good",
            // A fixed key, so the tests can pin its known public-key hash.
            KeyPair::from_pem(&std::fs::read_to_string(fixture("test-only-good.key.pem")).unwrap())
                .unwrap(),
        );
        let (wrong, wrong_key) = leaf(
            vec![SanType::DnsName("other.test".try_into().unwrap())],
            "wrongname",
            KeyPair::generate().unwrap(),
        );
        Made {
            ca: ca.der().clone(),
            leaves: vec![("good", good, good_key), ("wrongname", wrong, wrong_key)],
        }
    })
}

pub fn cert(name: &str) -> CertificateDer<'static> {
    if let Some((_, cert, _)) = made().leaves.iter().find(|(n, _, _)| *n == name) {
        return cert.clone();
    }
    CertificateDer::from_pem_file(fixture(&format!("test-only-{name}.pem"))).unwrap()
}

fn key(name: &str) -> PrivateKeyDer<'static> {
    if let Some((_, _, key)) = made().leaves.iter().find(|(n, _, _)| *n == name) {
        return key.clone_key();
    }
    PrivateKeyDer::from_pem_file(fixture(&format!("test-only-{name}.key.pem"))).unwrap()
}

pub fn ca() -> CertificateDer<'static> {
    made().ca.clone()
}

pub struct Server {
    pub port: u16,
    addr: std::net::SocketAddr,
    /// How many connections the accept loop has taken.
    accepted: Arc<AtomicUsize>,
    accept_thread: thread::JoinHandle<()>,
    /// Bytes the client sent after the handshake.
    pub received: Arc<AtomicUsize>,
}

/// Like `serve`, but sends no banner, and echoes while reading, so a big upload and the
/// echo of it are in flight together.
pub fn serve_echo(leaf: &str) -> Server {
    serve_with(leaf, false, 0, End::Echo)
}

/// Serves `leaf` (a name such as "good") on a loopback port. Each connection that finishes
/// the handshake gets the banner, then everything it sends is echoed back in capitals.
pub fn serve(leaf: &str) -> Server {
    serve_with(leaf, true, 0, End::Echo)
}

/// Like `serve_echo`, but it first writes `dump` bytes of 'x' without reading anything, the
/// way a server printing a long file does while the user pastes into the session.
pub fn serve_dump_then_echo(leaf: &str, dump: usize) -> Server {
    serve_with(leaf, false, dump, End::Echo)
}

/// Writes `dump` bytes of 'x', then drops the connection at once.
pub fn serve_dump_then_close(leaf: &str, dump: usize) -> Server {
    serve_with(leaf, false, dump, End::Close)
}

/// Sends `dump` bytes of output, then resets the connection (a TCP reset, not a clean close).
pub fn serve_dump_then_reset(leaf: &str, dump: usize) -> Server {
    serve_with(leaf, false, dump, End::Reset)
}

#[derive(Clone, Copy)]
enum End {
    Echo,
    Close,
    Reset,
}

fn serve_with(leaf: &str, banner: bool, dump: usize, end: End) -> Server {
    let chain = vec![cert(leaf)];
    let key = key(leaf);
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
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepts = accepted.clone();
    let addr = listener.local_addr().unwrap();
    let accept_thread = thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(sock) = sock else { continue };
            accepts.fetch_add(1, Ordering::SeqCst);
            let config = config.clone();
            let counter = counter.clone();
            thread::spawn(move || {
                let Ok(conn) = ServerConnection::new(config) else {
                    return;
                };
                let mut tls = StreamOwned::new(conn, sock);
                if banner && (tls.write_all(BANNER.as_bytes()).is_err() || tls.flush().is_err()) {
                    return;
                }
                let block = vec![b'x'; 16 * 1024];
                let mut left = dump;
                while left > 0 {
                    let n = left.min(block.len());
                    if tls.write_all(&block[..n]).is_err() {
                        return;
                    }
                    left -= n;
                }
                if tls.flush().is_err() {
                    return;
                }
                match end {
                    End::Echo => {}
                    // Dropped with no close_notify, as many telnet servers do.
                    End::Close => return,
                    End::Reset => {
                        #[cfg(unix)]
                        {
                            use std::os::fd::AsRawFd;
                            let linger = libc::linger {
                                l_onoff: 1,
                                l_linger: 0,
                            };
                            // SAFETY: a valid fd and a correctly sized linger struct.
                            unsafe {
                                libc::setsockopt(
                                    tls.sock.as_raw_fd(),
                                    libc::SOL_SOCKET,
                                    libc::SO_LINGER,
                                    (&linger as *const libc::linger).cast(),
                                    std::mem::size_of::<libc::linger>() as libc::socklen_t,
                                );
                            }
                        }
                        return;
                    }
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
    Server {
        port,
        addr,
        accepted,
        accept_thread,
        received,
    }
}

impl Server {
    /// What to print to stderr when a connect to this server fails: whether the accept loop
    /// is alive, whether it ever took a connection, and where the listener is. On macOS it
    /// adds the port's lines from `netstat`, to tell a dropped connect from a busy machine.
    pub fn report_connect_failure(&self, error: &str) {
        eprintln!(
            "connect to the test TLS server failed: {error}\n  listener: {}\n  accept thread alive: {}\n  connections accepted so far: {}",
            self.addr,
            !self.accept_thread.is_finished(),
            self.accepted.load(Ordering::SeqCst),
        );
        #[cfg(target_os = "macos")]
        if let Ok(out) = std::process::Command::new("netstat")
            .args(["-an", "-p", "tcp"])
            .output()
        {
            let port = format!(".{}", self.port);
            let lines: Vec<_> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| l.contains(&port))
                .map(str::to_owned)
                .collect();
            eprintln!(
                "  netstat lines for port {}:\n{}",
                self.port,
                lines.join("\n")
            );
        }
    }
}
