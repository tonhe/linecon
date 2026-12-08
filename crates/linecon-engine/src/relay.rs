//! The loopback hand-off for `telnets`. PuTTY's telnet backend speaks plain telnet, so it is
//! pointed at this relay as an HTTP CONNECT proxy; the relay carries the bytes over the TLS
//! connection `tls::connect` already verified.
//!
//! Anything on this computer can connect to a loopback port, so the relay does not trust
//! its callers. It listens on 127.0.0.1 only, answers every first request with 407, and
//! serves only a request that carries the one-time token PuTTY was given as its proxy
//! password. Once one request has carried the token the listener is closed, so nobody else
//! can connect afterwards. The token is never logged or saved.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustls::crypto::ring;

use crate::tls::Tls;

/// How long a caller may take to send its request line and headers.
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);

/// Seconds the relay waits for a caller's header; zero means `HEADER_TIMEOUT`. Tests that share
/// the engine thread with many others raise it, since PuTTY can't answer while it is held.
static HEADER_TIMEOUT_SECS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Lets the relay wait `secs` seconds for a header. Only built with the `test-hooks` feature,
/// which no release build turns on.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn header_timeout_for_test(secs: u64) {
    HEADER_TIMEOUT_SECS.store(secs, std::sync::atomic::Ordering::Relaxed);
}

fn header_timeout() -> Duration {
    match HEADER_TIMEOUT_SECS.load(std::sync::atomic::Ordering::Relaxed) {
        0 => HEADER_TIMEOUT,
        n => Duration::from_secs(n),
    }
}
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

/// Reads from a socket until a fixed moment, however slowly the other side sends. A plain
/// read timeout restarts with every byte, so a caller sending one byte at a time could
/// hold a slot for as long as it liked.
struct Until<'a> {
    stream: &'a TcpStream,
    when: Instant,
}

impl Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.when.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// Reads lines without reading past the end of the last one.
struct Lines<R: Read> {
    src: R,
    left: usize,
}

impl<R: Read> Lines<R> {
    fn read_line(&mut self, out: &mut String) -> std::io::Result<usize> {
        let mut bytes = Vec::new();
        let mut b = [0u8; 1];
        while self.left > 0 {
            if self.src.read(&mut b)? == 0 {
                break;
            }
            self.left -= 1;
            bytes.push(b[0]);
            if b[0] == b'\n' {
                break;
            }
        }
        out.push_str(&String::from_utf8_lossy(&bytes));
        Ok(bytes.len())
    }
}

/// Reads one request, finishing before `when` in total.
fn read_request(stream: &TcpStream, when: Instant) -> Request {
    // One byte at a time, never a BufReader: a buffer would swallow whatever the caller sent
    // right behind the request (the first bytes for the device) and lose it.
    let mut reader = Lines {
        src: Until { stream, when },
        left: MAX_HEADER_BYTES,
    };
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || !line.starts_with("CONNECT ") {
        return Request::Bad;
    }
    let mut auth = None;
    loop {
        line.clear();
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
            // One deadline covers the whole exchange, the 407 and the retry together.
            let limit = header_timeout();
            let when = Instant::now() + limit;
            let _ = stream.set_write_timeout(Some(limit));
            let ok = match read_request(&stream, when) {
                Request::Connect(Some(a)) if same(a.as_bytes(), expected.as_bytes()) => true,
                Request::Connect(_) => {
                    // PuTTY ends a header block only when it sees one more byte after the
                    // blank line, so the reply carries a one-byte body. With an empty body
                    // it would wait for that byte and never send the retry.
                    let _ = (&stream).write_all(
                        b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"linecon\"\r\nContent-Length: 1\r\n\r\n\n",
                    );
                    // The same connection may carry the retry, so keep reading.
                    match read_request(&stream, when) {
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

/// How much is held in each direction before the sender is told to wait.
const HOLD: usize = 256 * 1024;

/// Carries bytes both ways until either side closes.
///
/// One loop drives both directions over non-blocking sockets, so a stalled write in one
/// direction can never keep the other direction from being read. (Two threads sharing one
/// locked TLS stream did exactly that: a long upload and a long reply could wedge each
/// other for good.)
fn pump(client: TcpStream, tls: Tls) {
    let Tls { mut conn, sock, .. } = tls;
    let (mut client, mut sock) = (client, sock);
    if client.set_nonblocking(true).is_err() || sock.set_nonblocking(true).is_err() {
        return;
    }
    let _ = client.set_nodelay(true);
    let _ = sock.set_nodelay(true);
    conn.set_buffer_limit(Some(HOLD));
    let mut up: Vec<u8> = Vec::new(); // from the client, not yet taken by TLS
    let mut down: Vec<u8> = Vec::new(); // from the server, not yet written to the client
    let mut client_eof = false;
    // `tls_ended`: the socket has no more bytes, so stop reading it. `server_eof`: TLS itself
    // says every decrypted byte has been handed over. Only the second ends the session, so
    // text still held inside rustls when the socket closes is not cut off.
    let mut tls_ended = false;
    let mut server_eof = false;
    // The socket broke (a reset, say). rustls only notes an end when it reads 0 bytes, so once
    // what it already holds is drained, nothing more will come.
    let mut tls_failed = false;
    let mut idle = Duration::from_millis(1);
    let mut close_sent = false;
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let mut moved = false;
        // The client's bytes, towards the server.
        if !client_eof && up.len() < HOLD {
            match client.read(&mut chunk) {
                Ok(0) => {
                    client_eof = true;
                    moved = true;
                }
                Ok(n) => {
                    up.extend_from_slice(&chunk[..n]);
                    moved = true;
                }
                Err(e) if would_block(&e) => {}
                Err(_) => break,
            }
        }
        if !up.is_empty() {
            match conn.writer().write(&up) {
                Ok(n) if n > 0 => {
                    up.drain(..n);
                    moved = true;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if client_eof && up.is_empty() && !close_sent {
            conn.send_close_notify();
            close_sent = true;
        }
        while conn.wants_write() {
            match conn.write_tls(&mut sock) {
                Ok(0) => break,
                Ok(_) => moved = true,
                Err(e) if would_block(&e) => break,
                Err(_) => return finish(&client, &sock),
            }
        }
        if client_eof && up.is_empty() && !conn.wants_write() {
            break;
        }
        // The server's bytes, towards the client.
        if !tls_ended && conn.wants_read() && down.len() < HOLD {
            match conn.read_tls(&mut sock) {
                Ok(0) => tls_ended = true,
                Ok(_) => {
                    moved = true;
                    if conn.process_new_packets().is_err() {
                        // Sends the alert, if there is one, and gives up.
                        let _ = conn.write_tls(&mut sock);
                        break;
                    }
                }
                Err(e) if would_block(&e) => {}
                Err(_) => {
                    tls_ended = true;
                    tls_failed = true;
                }
            }
        }
        if !server_eof && down.len() < HOLD {
            match conn.reader().read(&mut chunk) {
                Ok(0) => server_eof = true,
                Ok(n) => {
                    down.extend_from_slice(&chunk[..n]);
                    moved = true;
                }
                Err(e) if would_block(&e) => server_eof = tls_failed,
                Err(_) => server_eof = true,
            }
        }
        if !down.is_empty() {
            match client.write(&down) {
                Ok(n) if n > 0 => {
                    down.drain(..n);
                    moved = true;
                }
                Ok(_) => {}
                Err(e) if would_block(&e) => {}
                Err(_) => break,
            }
        }
        if server_eof && down.is_empty() {
            break;
        }
        if moved {
            idle = Duration::from_millis(1);
        } else {
            // An idle session backs off so it does not wake a thousand times a second.
            thread::sleep(idle);
            idle = (idle * 2).min(Duration::from_millis(20));
        }
    }
    finish(&client, &sock);
}

fn would_block(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

fn finish(client: &TcpStream, sock: &TcpStream) {
    let _ = client.shutdown(Shutdown::Both);
    let _ = sock.shutdown(Shutdown::Both);
}
