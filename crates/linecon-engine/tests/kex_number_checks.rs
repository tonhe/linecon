//! A server sends numbers during key exchange. One that can't be right must end that
//! connection with an error. The servers here are fakes on loopback.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use linecon_engine::algorithms::AlgorithmPolicy;
use linecon_engine::settings::Settings;
use linecon_engine::{Event, Session};

const TIMEOUT: Duration = Duration::from_secs(30);
const CHILD: &str = "LINECON_KEX_CHECK_CHILD";

const GROUP_EXCHANGE: &str = "diffie-hellman-group-exchange-sha256";
const CURVE25519: &str = "curve25519-sha256";
const RSA_KEX: &str = "rsa2048-sha256";
const ED25519: &str = "ssh-ed25519";
const ED448: &str = "ssh-ed448";

const KEXINIT: u8 = 20;
const FIRST_KEX_MESSAGE: u8 = 30;
const SECOND_KEX_MESSAGE: u8 = 31;
const GROUP_EXCHANGE_INIT: u8 = 32;

/// Runs a check in a process of its own, so that each one stands alone.
fn alone(test: &str, check: impl FnOnce()) {
    if std::env::var(CHILD).is_ok_and(|name| name == test) {
        return check();
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture"])
        .env(CHILD, test)
        .output()
        .unwrap();
    // A misspelled name would run no test at all and still succeed.
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{}\n{said}{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn string(bytes: &[u8]) -> Vec<u8> {
    let mut out = (bytes.len() as u32).to_be_bytes().to_vec();
    out.extend(bytes);
    out
}

/// A positive number, big-endian.
fn number(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if bytes.first().is_some_and(|b| b & 0x80 != 0) {
        out.push(0);
    }
    out.extend(bytes);
    string(&out)
}

/// A number of `bits` bits, all ones except that the last byte is `last`.
fn ones(bits: usize, last: u8) -> Vec<u8> {
    let mut out = vec![0xff; bits / 8];
    if let Some(byte) = out.last_mut() {
        *byte = last;
    }
    out
}

fn packet(payload: &[u8]) -> Vec<u8> {
    let mut padding = 8 - (payload.len() + 5) % 8;
    if padding < 4 {
        padding += 8;
    }
    let mut out = ((payload.len() + padding + 1) as u32)
        .to_be_bytes()
        .to_vec();
    out.push(padding as u8);
    out.extend(payload);
    out.extend(vec![0; padding]);
    out
}

fn read_packet(from: &mut impl Read) -> Option<Vec<u8>> {
    let mut length = [0; 4];
    from.read_exact(&mut length).ok()?;
    let mut body = vec![0; u32::from_be_bytes(length) as usize];
    from.read_exact(&mut body).ok()?;
    let padding = body[0] as usize;
    Some(body[1..body.len() - padding].to_vec())
}

/// Serves one connection: agrees on `kex` and `host_key`, sends `reply`, and passes on the
/// type of each message the client sends.
fn server(kex: &str, host_key: &str, reply: Vec<u8>) -> (u16, Receiver<u8>) {
    let mut hello = vec![KEXINIT];
    hello.extend([7; 16]);
    for list in [
        kex,
        host_key,
        "aes256-ctr",
        "aes256-ctr",
        "hmac-sha2-256",
        "hmac-sha2-256",
        "none",
        "none",
        "",
        "",
    ] {
        hello.extend(string(list.as_bytes()));
    }
    hello.extend([0; 5]);
    // In RSA key exchange the server speaks first.
    let server_first = kex == RSA_KEX;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sent, received) = channel();
    std::thread::spawn(move || {
        let (mut to, _) = listener.accept().unwrap();
        let mut from = BufReader::new(to.try_clone().unwrap());
        to.write_all(b"SSH-2.0-Fake\r\n").unwrap();
        from.read_line(&mut String::new()).unwrap();
        to.write_all(&packet(&hello)).unwrap();
        let mut waiting = if server_first { 1 } else { 2 };
        while let Some(message) = read_packet(&mut from) {
            let _ = sent.send(message[0]);
            waiting -= 1;
            if waiting == 0 && to.write_all(&packet(&reply)).is_err() {
                return;
            }
        }
    });
    (port, received)
}

fn connect(port: u16) -> Session {
    let mut settings = Settings::ssh("127.0.0.1", port, "lab");
    settings
        .algorithms(&AlgorithmPolicy::legacy())
        .set("TryAgent", 0);
    Session::open(&settings).unwrap()
}

/// Why the connection to a server that sends `reply` ended.
fn refusal(kex: &str, host_key: &str, reply: Vec<u8>) -> String {
    let (port, _received) = server(kex, host_key, reply);
    let session = connect(port);
    let start = Instant::now();
    while start.elapsed() < TIMEOUT {
        match session.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::HostKey(_)) => panic!("asked about the host key"),
            Ok(Event::Closed { reason, .. }) => return format!("{reason:?}"),
            _ => {}
        }
    }
    panic!("still connected after {TIMEOUT:?}");
}

fn group(prime: &[u8]) -> Vec<u8> {
    let mut out = vec![SECOND_KEX_MESSAGE];
    out.extend(number(prime));
    out.extend(number(&[2]));
    out
}

fn assert_group_refused(prime: &[u8], why: &str) {
    let reason = refusal(GROUP_EXCHANGE, ED25519, group(prime));
    assert!(reason.contains(why), "{reason}");
}

#[test]
fn an_even_group_is_refused() {
    alone("an_even_group_is_refused", || {
        assert_group_refused(&ones(2048, 0xfe), "even number in place of a prime");
    });
}

#[test]
fn a_group_of_zero_is_refused() {
    alone("a_group_of_zero_is_refused", || {
        assert_group_refused(&[], "smaller than our minimum");
    });
}

#[test]
fn a_group_smaller_than_we_asked_for_is_refused() {
    alone("a_group_smaller_than_we_asked_for_is_refused", || {
        assert_group_refused(&ones(1016, 0xff), "smaller than our minimum");
    });
}

#[test]
fn a_group_larger_than_we_asked_for_is_refused() {
    alone("a_group_larger_than_we_asked_for_is_refused", || {
        assert_group_refused(&ones(8200, 0xff), "larger than our maximum");
    });
}

/// Old equipment sends 1024 bits, the smallest size we ask for. 8192 is the largest.
#[test]
fn the_smallest_and_largest_groups_still_work() {
    alone("the_smallest_and_largest_groups_still_work", || {
        for bits in [1024, 8192] {
            let (port, received) = server(GROUP_EXCHANGE, ED25519, group(&ones(bits, 0xff)));
            let _session = connect(port);
            loop {
                let message = received.recv_timeout(TIMEOUT);
                if message.unwrap_or_else(|e| panic!("{bits} bits: {e}")) == GROUP_EXCHANGE_INIT {
                    break;
                }
            }
        }
    });
}

fn curve_reply(host_key: &[u8], signature: &[u8]) -> Vec<u8> {
    let mut point = [0; 32];
    point[0] = 9;
    let mut out = vec![SECOND_KEX_MESSAGE];
    out.extend(string(host_key));
    out.extend(string(&point));
    out.extend(string(signature));
    out
}

fn edwards_reply(algorithm: &str, point_bytes: usize, signature_bytes: usize) -> Vec<u8> {
    let mut key = string(algorithm.as_bytes());
    key.extend(string(&vec![0; point_bytes]));
    let mut signature = string(algorithm.as_bytes());
    signature.extend(string(&vec![0; signature_bytes]));
    curve_reply(&key, &signature)
}

#[test]
fn a_short_ed25519_host_key_is_refused() {
    alone("a_short_ed25519_host_key_is_refused", || {
        for bytes in [0, 5, 31] {
            let reason = refusal(CURVE25519, ED25519, edwards_reply(ED25519, bytes, 64));
            assert!(reason.contains("host key is invalid"), "{bytes}: {reason}");
        }
    });
}

#[test]
fn a_short_ed448_host_key_is_refused() {
    alone("a_short_ed448_host_key_is_refused", || {
        let reason = refusal(CURVE25519, ED448, edwards_reply(ED448, 5, 114));
        assert!(reason.contains("host key is invalid"), "{reason}");
    });
}

fn rsa_key(modulus: &[u8]) -> Vec<u8> {
    let mut key = string(b"ssh-rsa");
    key.extend(number(&[1, 0, 1]));
    key.extend(number(modulus));
    key
}

#[test]
fn an_even_rsa_host_key_is_refused() {
    alone("an_even_rsa_host_key_is_refused", || {
        let mut signature = string(b"rsa-sha2-256");
        signature.extend(string(&[1; 256]));
        let reply = curve_reply(&rsa_key(&ones(2048, 0xfe)), &signature);
        let reason = refusal(CURVE25519, "rsa-sha2-256", reply);
        assert!(reason.contains("host key is invalid"), "{reason}");
    });
}

#[test]
fn an_even_rsa_key_exchange_key_is_refused() {
    alone("an_even_rsa_key_exchange_key_is_refused", || {
        let mut host_key = string(ED25519.as_bytes());
        host_key.extend(string(&[0; 32]));
        let mut reply = vec![FIRST_KEX_MESSAGE];
        reply.extend(string(&host_key));
        reply.extend(string(&rsa_key(&ones(2048, 0xfe))));
        let reason = refusal(RSA_KEX, ED25519, reply);
        assert!(reason.contains("RSA public key"), "{reason}");
    });
}

#[test]
fn a_dsa_host_key_with_an_even_prime_is_refused() {
    alone("a_dsa_host_key_with_an_even_prime_is_refused", || {
        for (p, q) in [(0xfe, 0xff), (0xff, 0xfe)] {
            let mut key = string(b"ssh-dss");
            for part in [&ones(1024, p)[..], &ones(160, q), &[2], &[3]] {
                key.extend(number(part));
            }
            let mut signature = string(b"ssh-dss");
            signature.extend(string(&[1; 40]));
            let reason = refusal(CURVE25519, "ssh-dss", curve_reply(&key, &signature));
            assert!(reason.contains("host key is invalid"), "{reason}");
        }
    });
}
