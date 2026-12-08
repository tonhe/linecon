//! The loopback hand-off for `telnets`. PuTTY's telnet backend speaks plain telnet, so it is
//! pointed at this relay as an HTTP CONNECT proxy; the relay carries the bytes over the TLS
//! connection `tls::connect` already verified.
//!
//! Anything on this computer can connect to a loopback port, so the relay does not trust
//! its callers. It listens on 127.0.0.1 only, answers every first request with 407, and
//! serves only a request that carries the one-time token PuTTY was given as its proxy
//! password. Once one request has carried the token the listener is closed, so nobody else
//! can connect afterwards. The token is never logged or saved.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustls::crypto::ring;

use crate::tls::Tls;

/// How long a caller may take to send its request line and headers.
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
/// How many unauthenticated connections are looked at at once.
const MAX_PENDING: usize = 8;
const MAX_HEADER_BYTES: usize = 8 * 1024;
/// The proxy user name PuTTY is given. The token is the password.
pub const PROXY_USER: &str = "lc";

/// The loopback port and one-time token to hand to PuTTY. The token is not shown by Debug.
pub struct Relay {
    pub port: u16,
    token: String,
    done: Arc<AtomicBool>,
}

impl std::fmt::Debug for Relay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Relay")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Relay {
    /// The proxy password for PuTTY's launch settings only. Never log or save it.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Binds a loopback port and starts serving `tls` to the first caller with the token.
    pub fn start(tls: Tls) -> std::io::Result<Relay> {
        let listener = bind_loopback()?;
        let port = listener.local_addr()?.port();
        let token = new_token()?;
        let done = Arc::new(AtomicBool::new(false));
        let expected = basic_header(&token);
        let flag = done.clone();
        thread::Builder::new()
            .name("telnets-relay".into())
            .spawn(move || serve(listener, expected, tls, flag))?;
        Ok(Relay { port, token, done })
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        // Stops a relay nobody connected to; a connected one ends when either side closes.
        self.done.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)),
            Duration::from_millis(200),
        );
    }
}

fn bind_loopback() -> std::io::Result<TcpListener> {
    // A port the system picks, on the loopback address only. Another program that reaches the
    // port still needs the token.
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
}

fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| std::io::Error::other("no secure random numbers"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The base64 `Proxy-Authorization` value for `lc:token`.
fn basic_header(token: &str) -> String {
    format!(
        "Basic {}",
        base64(format!("{PROXY_USER}:{token}").as_bytes())
    )
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Equal without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

enum Request {
    /// A CONNECT with this Proxy-Authorization value, if any.
    Connect(Option<String>),
    Bad,
}

fn read_request(stream: &TcpStream) -> Request {
    let _ = stream.set_read_timeout(Some(HEADER_TIMEOUT));
    let started = Instant::now();
    let mut reader = BufReader::new(stream.take(MAX_HEADER_BYTES as u64));
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || !line.starts_with("CONNECT ") {
        return Request::Bad;
    }
    let mut auth = None;
    loop {
        line.clear();
        if started.elapsed() > HEADER_TIMEOUT {
            return Request::Bad;
        }
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return Request::Bad,
            Ok(_) => {}
        }
        let l = line.trim_end();
        if l.is_empty() {
            return Request::Connect(auth);
        }
        if let Some((name, value)) = l.split_once(':') {
            if name.eq_ignore_ascii_case("proxy-authorization") {
                auth = Some(value.trim().to_string());
            }
        }
    }
}

fn serve(listener: TcpListener, expected: String, tls: Tls, done: Arc<AtomicBool>) {
    let pending = Arc::new(Mutex::new(0usize));
    let winner: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
    let _ = listener.set_nonblocking(false);
    for incoming in listener.incoming() {
        if done.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = incoming else { continue };
        if winner.lock().unwrap().is_some() {
            break;
        }
        {
            let mut n = pending.lock().unwrap();
            if *n >= MAX_PENDING {
                continue;
            }
            *n += 1;
        }
        // Each caller is looked at on its own thread so a slow one cannot hold up PuTTY.
        let expected = expected.clone();
        let pending = pending.clone();
        let winner = winner.clone();
        let self_addr = listener.local_addr().ok();
        thread::spawn(move || {
            let ok = match read_request(&stream) {
                Request::Connect(Some(a)) if same(a.as_bytes(), expected.as_bytes()) => true,
                Request::Connect(_) => {
                    let _ = (&stream).write_all(
                        b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"linecon\"\r\nContent-Length: 0\r\n\r\n",
                    );
                    // The same connection may carry the retry, so keep reading.
                    match read_request(&stream) {
                        Request::Connect(Some(a)) => same(a.as_bytes(), expected.as_bytes()),
                        _ => false,
                    }
                }
                Request::Bad => false,
            };
            *pending.lock().unwrap() -= 1;
            if ok {
                let mut w = winner.lock().unwrap();
                if w.is_none() {
                    *w = Some(stream);
                    // Wakes the accept loop so it stops listening.
                    if let Some(addr) = self_addr {
                        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
                    }
                }
            } else {
                let _ = stream.shutdown(Shutdown::Both);
            }
        });
    }
    drop(listener);
    let Some(client) = winner.lock().unwrap().take() else {
        return;
    };
    let _ = (&client).write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
    pump(client, tls);
}

/// Carries bytes both ways until either side closes.
fn pump(client: TcpStream, tls: Tls) {
    let Tls { conn, sock, .. } = tls;
    let stream = Arc::new(Mutex::new(rustls::StreamOwned::new(conn, sock)));
    let _ = stream
        .lock()
        .unwrap()
        .sock
        .set_read_timeout(Some(Duration::from_millis(20)));
    let closed = Arc::new(AtomicBool::new(false));
    let up = {
        let (stream, closed) = (stream.clone(), closed.clone());
        let mut client = client.try_clone().expect("clone loopback socket");
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match client.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut s = stream.lock().unwrap();
                        if s.write_all(&buf[..n]).and_then(|()| s.flush()).is_err() {
                            break;
                        }
                    }
                }
            }
            closed.store(true, Ordering::SeqCst);
            let mut s = stream.lock().unwrap();
            s.conn.send_close_notify();
            let _ = s.flush();
        })
    };
    let mut client = client;
    let mut buf = [0u8; 4096];
    while !closed.load(Ordering::SeqCst) {
        let n = {
            let mut s = stream.lock().unwrap();
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    0
                }
                Err(_) => break,
            }
        };
        if n > 0 && client.write_all(&buf[..n]).is_err() {
            break;
        }
        if n == 0 {
            // Lets the other thread take the lock.
            thread::sleep(Duration::from_millis(1));
        }
    }
    let _ = client.shutdown(Shutdown::Both);
    let _ = up.join();
}
