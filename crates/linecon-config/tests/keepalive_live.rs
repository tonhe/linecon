//! A keepalive interval read from a file, against a real SSH server. Runs where a
//! container runtime is available and reports itself skipped elsewhere. Set
//! LINECON_REQUIRE_DOCKER to turn a missing runtime into a failure.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use linecon_config::{Config, Protocol, Target};
use linecon_engine::negotiation;
use linecon_engine::{Event, HostKeyVerdict, RecvError, Session};

const TIMEOUT: Duration = Duration::from_secs(60);
const IMAGE: &str = "linecon-legacy-sshd";
const PASSWORD: &str = "lab-password";

fn docker(args: &[&str]) -> Option<String> {
    let out = Command::new("docker").args(args).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        eprintln!("docker {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        None
    }
}

static CONTAINER: OnceLock<String> = OnceLock::new();
extern "C" {
    fn atexit(f: extern "C" fn()) -> std::ffi::c_int;
}

/// Starts the legacy sshd container and returns the port of its first server.
fn start_server() -> Option<u16> {
    let context = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/docker/legacy-sshd");
    docker(&["build", "-q", "-t", IMAGE, context.to_str()?])?;
    let name = format!("linecon-keepalive-{}", std::process::id());
    docker(&["run", "-d", "--rm", "--name", &name, "-P", IMAGE])?;
    // Reap the container when the test process exits, whatever happens.
    extern "C" fn stop() {
        if let Some(name) = CONTAINER.get() {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
    }
    CONTAINER.set(name.clone()).ok();
    unsafe { atexit(stop) };
    let out = docker(&["port", &name, "2201"])?;
    let port: u16 = out.lines().next()?.rsplit(':').next()?.parse().ok()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if negotiation::probe("127.0.0.1", port, Duration::from_secs(2)).is_ok() {
            return Some(port);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    panic!("legacy sshd did not come up");
}

/// Passes one connection through to `upstream` and counts the bytes the client sends.
fn counting_proxy(upstream: u16) -> (u16, Arc<AtomicU64>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let sent = Arc::new(AtomicU64::new(0));
    let counter = sent.clone();
    std::thread::spawn(move || {
        let (client, _) = listener.accept().unwrap();
        let server = TcpStream::connect(("127.0.0.1", upstream)).unwrap();
        let (mut client_in, mut server_out) =
            (client.try_clone().unwrap(), server.try_clone().unwrap());
        let (mut server_in, mut client_out) = (server, client);
        std::thread::spawn(move || {
            let mut buf = [0u8; 16384];
            while let Ok(n) = server_in.read(&mut buf) {
                if n == 0 || client_out.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            let _ = client_out.shutdown(Shutdown::Both);
        });
        let mut buf = [0u8; 16384];
        while let Ok(n) = client_in.read(&mut buf) {
            if n == 0 || server_out.write_all(&buf[..n]).is_err() {
                break;
            }
            counter.fetch_add(n as u64, Ordering::Relaxed);
        }
        let _ = server_out.shutdown(Shutdown::Both);
    });
    (port, sent)
}

/// Logs in and reads until `needle` shows up in the output.
fn read_until(session: &Session, needle: &str) {
    let deadline = Instant::now() + TIMEOUT;
    let mut output = String::new();
    while Instant::now() < deadline {
        match session.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::HostKey(_)) => session.answer_hostkey(HostKeyVerdict::AcceptOnce),
            Ok(Event::WeakCrypto { .. }) => session.answer_weak(true),
            Ok(Event::Prompt(prompt)) => {
                let answers: Vec<&str> = prompt
                    .fields
                    .iter()
                    .map(|f| if f.echo { "lab" } else { PASSWORD })
                    .collect();
                session.answer_prompt(&answers);
            }
            Ok(Event::Output { data, .. }) => {
                output.push_str(&String::from_utf8_lossy(&data));
                if output.contains(needle) {
                    return;
                }
            }
            Ok(Event::Closed { reason, .. }) => panic!("closed: {reason:?}; saw {output:?}"),
            Ok(_) | Err(RecvError::Timeout) => {}
            Err(RecvError::Disconnected) => panic!("engine went away"),
        }
    }
    panic!("timed out waiting for {needle:?}; saw {output:?}");
}

/// The settings window allows 0 to 3600 seconds. A session file or config.toml can
/// carry any number, and an idle session must stay idle whatever it says.
#[test]
#[ignore = "fails until the keepalive interval from a file is limited to what the settings window allows"]
fn an_absurd_keepalive_from_a_file_leaves_an_idle_session_quiet() {
    let Some(server) = start_server() else {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "a container runtime is required here"
        );
        eprintln!("SKIPPED: no container runtime");
        return;
    };
    let (port, sent) = counting_proxy(server);

    let config: Config =
        toml::from_str("[settings]\nkeepalive_secs = 536870912\nlegacy_algorithms = true\n")
            .expect("a config file with a large keepalive loads");
    let target = Target {
        protocol: Protocol::Ssh,
        host: "127.0.0.1".into(),
        port: Some(port),
        ..Default::default()
    };
    let settings = config.resolve_root().engine_settings(&target, "lab");
    let session = Session::open(&settings).expect("open");

    session.send(b"echo READY-$((40+2))\n");
    read_until(&session, "READY-42");

    // Nothing is typed from here on. With the default keepalive of 30 seconds the
    // client sends nothing at all in this window.
    std::thread::sleep(Duration::from_secs(1));
    let before = sent.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs(3));
    let idle = sent.load(Ordering::Relaxed) - before;
    assert!(
        idle < 1024,
        "an idle session sent {idle} bytes to the server in 3 seconds"
    );

    // And the session still answers.
    session.send(b"echo STILL-$((40+2))\n");
    read_until(&session, "STILL-42");
}
