//! The TLS side of `telnets`: connect to the server, decide whether to trust its
//! certificate, and hand back the established connection. PuTTY never sees any of this; it
//! talks plain telnet to the relay (see `relay.rs`), which carries the bytes over the
//! connection made here.
//!
//! Trust works like SSH host keys. A chain a public authority vouches for, for the name
//! typed, is accepted and noted. Otherwise the certificate's public key pin must match the
//! one remembered for that name and port. A server never seen before, or one whose
//! certificate changed, is a decision for the user (`TlsError::Decision`), and nothing
//! beyond the handshake is sent until they have made it.

use std::fmt::Write as _;
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::Resumption;
use rustls::crypto::{ring, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, Error, SignatureScheme,
};
use sha2::{Digest, Sha256};

use crate::certs::{canonical_host, CertRecord, CertStore, Pin};

/// Why the user is being asked about a certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Never seen before, and no authority vouches for it.
    Unknown,
    /// It is not the one remembered for this server.
    Changed,
    /// It is not valid for the name that was typed.
    NameMismatch,
    /// It has expired.
    Expired,
    /// Its chain does not lead to an authority this computer trusts.
    UntrustedAuthority,
}

/// What the user is shown to decide on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertDecision {
    pub reason: Reason,
    /// Lowercase hex SHA-256 of the public key. This is what Trust remembers.
    pub spki: String,
    /// Lowercase hex SHA-256 of the whole certificate.
    pub cert: String,
    /// The public key pin remembered for this server, when the reason is `Changed`.
    pub previous: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TlsError {
    /// The user has to decide. Nothing but the handshake was sent.
    Decision(CertDecision),
    /// The connection cannot be made, with words for the user.
    Failed(String),
}

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TlsError::Decision(_) => write!(f, "the server's certificate needs a decision"),
            TlsError::Failed(why) => write!(f, "{why}"),
        }
    }
}

pub struct TrustParams {
    pub store: Arc<dyn CertStore>,
    /// Roots to trust besides the system's. Empty in the application; tests add their own.
    pub extra_roots: Vec<CertificateDer<'static>>,
    /// After the user chose Trust: only a certificate with exactly this public key pin is
    /// accepted, so the one they approved is the one that is used.
    pub expect: Option<String>,
    /// Today as `YYYY-MM-DD`, written beside a new pin.
    pub today: String,
    pub timeout: Duration,
}

/// An established connection, verified.
pub struct Tls {
    pub conn: ClientConnection,
    pub sock: TcpStream,
    /// A line for the session log when something was remembered or replaced.
    pub note: Option<String>,
}

enum How {
    /// A public authority vouched for it. `replaced_pin` when a pin was remembered before.
    Public { replaced_pin: bool },
    /// It matched the pin remembered (or the one just approved).
    Pinned { remember: bool },
}

enum Verdict {
    Accepted {
        spki: String,
        cert: String,
        how: How,
    },
    Decision(CertDecision),
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// One DER element: its tag, where its content starts and ends, as offsets into `data`.
fn der_element(data: &[u8], at: usize) -> Option<(u8, usize, usize)> {
    let tag = *data.get(at)?;
    let first = *data.get(at + 1)?;
    let (len, header) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *data.get(at + 2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let start = at + header;
    let end = start.checked_add(len)?;
    (end <= data.len()).then_some((tag, start, end))
}

/// SHA-256 of the SubjectPublicKeyInfo in a DER certificate.
pub fn spki_pin(cert: &[u8]) -> Option<String> {
    let (_, cert_start, _) = der_element(cert, 0)?;
    let (_, tbs_start, tbs_end) = der_element(cert, cert_start)?;
    let mut at = tbs_start;
    // [0] version is optional; then serial, signature, issuer, validity, subject.
    if *cert.get(at)? == 0xa0 {
        at = der_element(cert, at)?.2;
    }
    for _ in 0..5 {
        at = der_element(cert, at)?.2;
    }
    let (tag, _, end) = der_element(cert, at)?;
    (tag == 0x30 && end <= tbs_end).then(|| hex(&Sha256::digest(&cert[at..end])))
}

fn reason_for(error: &Error) -> Reason {
    match error {
        Error::InvalidCertificate(CertificateError::NotValidForName)
        | Error::InvalidCertificate(CertificateError::NotValidForNameContext { .. }) => {
            Reason::NameMismatch
        }
        Error::InvalidCertificate(CertificateError::Expired)
        | Error::InvalidCertificate(CertificateError::ExpiredContext { .. }) => Reason::Expired,
        // A self-signed certificate, with or without the CA flag, is a server nobody vouches
        // for: the pin is what the user is asked about.
        Error::InvalidCertificate(CertificateError::UnknownIssuer)
        | Error::InvalidCertificate(CertificateError::Other(_)) => Reason::Unknown,
        _ => Reason::UntrustedAuthority,
    }
}

struct Judge {
    public: Arc<dyn ServerCertVerifier>,
    provider: Arc<CryptoProvider>,
    host: String,
    port: i32,
    store: Arc<dyn CertStore>,
    expect: Option<String>,
    verdict: Arc<Mutex<Option<Verdict>>>,
}

impl std::fmt::Debug for Judge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Judge").finish_non_exhaustive()
    }
}

impl Judge {
    fn judge(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Verdict {
        let cert = hex(&Sha256::digest(end_entity.as_ref()));
        let Some(spki) = spki_pin(end_entity.as_ref()) else {
            // Cannot be pinned, so cannot be remembered: refuse rather than guess.
            return Verdict::Decision(CertDecision {
                reason: Reason::UntrustedAuthority,
                spki: String::new(),
                cert,
                previous: None,
            });
        };
        let decision = |reason, previous| {
            Verdict::Decision(CertDecision {
                reason,
                spki: spki.clone(),
                cert: cert.clone(),
                previous,
            })
        };
        // The user approved one certificate; no other is used, even a valid one.
        if let Some(expected) = &self.expect {
            return if *expected == spki {
                Verdict::Accepted {
                    spki,
                    cert,
                    how: How::Pinned { remember: true },
                }
            } else {
                decision(Reason::Changed, Some(expected.clone()))
            };
        }
        let record = self.store.get(&self.host, self.port);
        match self
            .public
            .verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
        {
            Ok(_) => {
                let replaced_pin = matches!(record, Some(CertRecord::Pinned(_)));
                Verdict::Accepted {
                    spki,
                    cert,
                    how: How::Public { replaced_pin },
                }
            }
            Err(error) => match record {
                // It was vouched for before; now it is not, which is a change.
                Some(CertRecord::Public) => decision(Reason::Changed, None),
                Some(CertRecord::Pinned(pin)) if pin.spki == spki => Verdict::Accepted {
                    spki,
                    cert,
                    how: How::Pinned { remember: false },
                },
                Some(CertRecord::Pinned(pin)) => decision(Reason::Changed, Some(pin.spki)),
                None => decision(reason_for(&error), None),
            },
        }
    }
}

impl ServerCertVerifier for Judge {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let verdict = self.judge(end_entity, intermediates, server_name, ocsp_response, now);
        let ok = matches!(verdict, Verdict::Accepted { .. });
        *self.verdict.lock().unwrap() = Some(verdict);
        if ok {
            Ok(ServerCertVerified::assertion())
        } else {
            // Ends the handshake before any application data is exchanged.
            Err(Error::General("certificate needs a decision".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Today's date, `YYYY-MM-DD`, in UTC.
pub fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Connects to `host:port`, runs the TLS handshake and decides about the certificate.
pub fn connect(host: &str, port: u16, params: &TrustParams) -> Result<Tls, TlsError> {
    let key = canonical_host(host).ok_or_else(|| {
        TlsError::Failed(format!(
            "\"{host}\" is not a name telnet over TLS can verify"
        ))
    })?;
    let server_name = match key.parse::<IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(key.clone())
            .map_err(|_| TlsError::Failed(format!("\"{host}\" is not a valid server name")))?,
    };
    let provider = Arc::new(ring::default_provider());
    let public = rustls_platform_verifier::Verifier::new_with_extra_roots(
        params.extra_roots.clone(),
        provider.clone(),
    )
    .map_err(|e| {
        TlsError::Failed(format!(
            "could not load the system's trusted authorities: {e}"
        ))
    })?;
    let verdict = Arc::new(Mutex::new(None));
    let judge = Judge {
        public: Arc::new(public),
        provider: provider.clone(),
        host: key.clone(),
        port: i32::from(port),
        store: params.store.clone(),
        expect: params.expect.clone(),
        verdict: verdict.clone(),
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .map_err(|e| TlsError::Failed(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(judge))
        .with_no_client_auth();
    // A resumed session skips the certificate check, so every connect checks it afresh.
    config.resumption = Resumption::disabled();

    #[cfg(feature = "test-hooks")]
    if crate::own_servers::refused(host, port) {
        return Err(TlsError::Failed(
            crate::own_servers::error(host).to_string(),
        ));
    }
    let addr = (host.trim_matches(['[', ']']), port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .ok_or_else(|| TlsError::Failed(format!("could not find {host}")))?;
    let mut sock = TcpStream::connect_timeout(&addr, params.timeout)
        .map_err(|e| TlsError::Failed(format!("could not connect to {host}:{port}: {e}")))?;
    let _ = sock.set_nodelay(true);
    sock.set_read_timeout(Some(params.timeout)).ok();
    sock.set_write_timeout(Some(params.timeout)).ok();
    let mut conn = ClientConnection::new(Arc::new(config), server_name)
        .map_err(|e| TlsError::Failed(e.to_string()))?;
    while conn.is_handshaking() {
        if let Err(e) = conn.complete_io(&mut sock) {
            if let Some(Verdict::Decision(d)) = verdict.lock().unwrap().take() {
                return Err(TlsError::Decision(d));
            }
            return Err(TlsError::Failed(explain(host, port, &e)));
        }
    }
    sock.set_read_timeout(None).ok();
    sock.set_write_timeout(None).ok();
    let accepted = verdict.lock().unwrap().take();
    let Some(Verdict::Accepted { spki, cert, how }) = accepted else {
        return Err(TlsError::Failed("the certificate was not checked".into()));
    };
    let note = match how {
        How::Public { replaced_pin } => {
            params.store.mark_public(&key, i32::from(port));
            replaced_pin.then(|| {
                format!("{key}:{port} now presents a certificate a public authority vouches for; the remembered key was replaced")
            })
        }
        How::Pinned { remember: true } => {
            params.store.pin(
                &key,
                i32::from(port),
                Pin {
                    spki,
                    cert,
                    first_trusted: params.today.clone(),
                },
            );
            None
        }
        How::Pinned { remember: false } => None,
    };
    Ok(Tls { conn, sock, note })
}

/// Words for a failed connection. A server that does not speak TLS is the common one.
fn explain(host: &str, port: u16, error: &std::io::Error) -> String {
    let text = error.to_string();
    if text.contains("InvalidMessage")
        || text.contains("corrupt message")
        || text.contains("unexpected eof")
        || text.contains("handshake")
        || text.contains("alert")
    {
        format!("{host}:{port} did not complete a TLS handshake. It may be a plain telnet port: try the telnet protocol instead ({text})")
    } else {
        format!("the TLS connection to {host}:{port} failed: {text}")
    }
}
