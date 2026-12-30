//! A remote forward's destination is often a host name, and looking one up can take many
//! seconds. These tests hold a lookup for as long as they like and check that nothing else
//! waits for it. The far end is a real sshd, run as the current user on a loopback port.
#![cfg(unix)]

use std::collections::HashSet;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use linecon_engine::algorithms::AlgorithmPolicy;
use linecon_engine::settings::Settings;
use linecon_engine::{convert_key, Event, HostKeyVerdict, RecvError, Session};

const TIMEOUT: Duration = Duration::from_secs(20);

/// The names whose lookups are held, and how many lookups are waiting.
struct Held {
    names: HashSet<String>,
    waiting: usize,
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);
static CHANGED: Condvar = Condvar::new();

type GetAddrInfo =
    unsafe extern "C" fn(*const c_char, *const c_char, *const c_void, *mut *mut c_void) -> c_int;

/// Stands in for the C library's function in this test program. A held name waits until it is
/// let go. After that `missing*` does not exist and any other `*.test` is this machine.
///
/// # Safety
///
/// The same as the C library's `getaddrinfo`.
#[no_mangle]
pub unsafe extern "C" fn getaddrinfo(
    node: *const c_char,
    service: *const c_char,
    hints: *const c_void,
    found: *mut *mut c_void,
) -> c_int {
    let real: GetAddrInfo =
        std::mem::transmute(libc::dlsym(libc::RTLD_NEXT, c"getaddrinfo".as_ptr()));
    if node.is_null() {
        return real(node, service, hints, found);
    }
    let name = CStr::from_ptr(node).to_string_lossy().into_owned();
    if !name.ends_with(".test") {
        return real(node, service, hints, found);
    }
    // A panic here would abort the whole program, so a failed test must not cause one.
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = held.as_mut() {
        h.waiting += 1;
    }
    CHANGED.notify_all();
    held = CHANGED
        .wait_while(held, |h| {
            h.as_ref().is_some_and(|h| h.names.contains(&name))
        })
        .unwrap_or_else(|e| e.into_inner());
    if let Some(h) = held.as_mut() {
        h.waiting = h.waiting.saturating_sub(1);
    }
    drop(held);
    if name.starts_with("missing") {
        return libc::EAI_NONAME;
    }
    real(c"127.0.0.1".as_ptr(), service, hints, found)
}

/// Lookups of one name wait while this lives.
struct Hold(String);

impl Hold {
    fn new(name: &str) -> Hold {
        let mut held = HELD.lock().unwrap();
        held.get_or_insert_with(|| Held {
            names: HashSet::new(),
            waiting: 0,
        })
        .names
        .insert(name.to_string());
        Hold(name.to_string())
    }

    /// Waits until this many lookups are being held.
    fn wait_for(&self, lookups: usize) {
        let held = HELD.lock().unwrap();
        let (held, late) = CHANGED
            .wait_timeout_while(held, TIMEOUT, |h| h.as_ref().unwrap().waiting < lookups)
            .unwrap();
        let waiting = held.as_ref().unwrap().waiting;
        drop(held);
        assert!(
            !late.timed_out(),
            "{waiting} of {lookups} lookups of {} were started",
            self.0
        );
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        held.as_mut().unwrap().names.remove(&self.0);
        CHANGED.notify_all();
    }
}

/// The lookups are shared by every session, so the tests take turns.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

const SSHD: &str = "/usr/sbin/sshd";

struct Server {
    dir: PathBuf,
    sshd: Child,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.sshd.kill();
        let _ = self.sshd.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn server(name: &str) -> Option<Server> {
    if !Path::new(SSHD).exists() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "{SSHD} is missing"
        );
        eprintln!("SKIPPED: {SSHD} is missing");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("linecon-forward-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_str().unwrap();
    for key in ["host", "id"] {
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(dir.join(key))
            .status()
            .unwrap();
        assert!(made.success());
    }
    let port = free_port();
    let conf = format!(
        "Port {port}\nListenAddress 127.0.0.1\nHostKey {d}/host\nAuthorizedKeysFile {d}/id.pub\n\
         StrictModes no\nUsePAM no\nPasswordAuthentication no\nPidFile none\n\
         ForceCommand /bin/cat\n"
    );
    std::fs::write(dir.join("conf"), conf).unwrap();
    let sshd = Command::new(SSHD)
        .args(["-D", "-e", "-f"])
        .arg(dir.join("conf"))
        .stderr(std::fs::File::create(dir.join("log")).unwrap())
        .spawn()
        .unwrap();
    let server = Server { dir, sshd, port };
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < TIMEOUT, "sshd did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    convert_key(&server.path("id"), "", &server.path("id.ppk")).unwrap();
    Some(server)
}

impl Server {
    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().into()
    }

    fn login(&self, target: &str) -> Forwarding {
        login(self.port, &self.path("id.ppk"), target)
    }
}

/// A session whose server listens on `port` and forwards to the target it was opened with.
struct Forwarding {
    session: Session,
    port: u16,
}

fn user() -> String {
    let id = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(id.stdout).unwrap().trim().to_string()
}

fn login(ssh_port: u16, key: &str, target: &str) -> Forwarding {
    let port = free_port();
    let mut settings = Settings::ssh("127.0.0.1", ssh_port, &user());
    settings
        .algorithms(&AlgorithmPolicy::legacy())
        .set("TryAgent", 0)
        .set("PublicKeyFile", key)
        .set("PortForwardings", format!("R127.0.0.1:{port}={target}"));
    let forwarding = Forwarding {
        session: Session::open(&settings).unwrap(),
        port,
    };
    forwarding.wait_for_log("Remote port forwarding from");
    forwarding
}

impl Forwarding {
    /// Reads events until PuTTY logs a line holding `needle`.
    fn wait_for_log(&self, needle: &str) -> String {
        let end = Instant::now() + TIMEOUT;
        let mut log = Vec::new();
        while Instant::now() < end {
            match self.session.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::HostKey(_)) => self.session.answer_hostkey(HostKeyVerdict::AcceptOnce),
                Ok(Event::Log(line)) => {
                    let found = line.contains(needle) && !line.contains("Requesting");
                    log.push(line);
                    if found {
                        return log.pop().unwrap();
                    }
                }
                Ok(Event::Closed { reason, .. }) => panic!("closed: {reason:?}, log {log:#?}"),
                Err(RecvError::Disconnected) => panic!("engine went away"),
                Ok(_) | Err(RecvError::Timeout) => {}
            }
        }
        panic!("{needle:?} was not logged: {log:#?}");
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream
    }
}

/// Accepts a connection, or fails instead of waiting for ever.
fn accept(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let end = Instant::now() + TIMEOUT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                return stream;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < end, "nobody connected");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// Another session, to a peer that sends everything back.
fn echo_session() -> Session {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 1024];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 || stream.write_all(&buf[..n]).is_err() {
                break;
            }
        }
    });
    Session::open(&Settings::raw("127.0.0.1", port)).unwrap()
}

/// Whether the other session gets an answer within `time`.
fn echoes(session: &Session, text: &str, time: Duration) -> bool {
    session.send(text.as_bytes());
    let end = Instant::now() + time;
    let mut seen = Vec::new();
    while Instant::now() < end {
        if let Ok(Event::Output { data, .. }) = session.recv_timeout(Duration::from_millis(50)) {
            seen.extend(data);
            if String::from_utf8_lossy(&seen).contains(text) {
                return true;
            }
        }
    }
    false
}

#[test]
fn other_sessions_keep_going_while_a_forwards_name_is_looked_up() {
    let _turn = turn();
    let Some(server) = server("others") else {
        return;
    };
    let other = echo_session();
    assert!(echoes(&other, "before\n", TIMEOUT));
    let forwarding = server.login("slow-others.test:80");

    let hold = Hold::new("slow-others.test");
    let _client = forwarding.connect();
    hold.wait_for(1);
    let answered = echoes(&other, "during\n", Duration::from_secs(5));
    drop(hold);
    assert!(
        answered,
        "the other session got nothing while the name was looked up"
    );
}

#[test]
fn what_is_sent_during_the_lookup_arrives_in_order() {
    let _turn = turn();
    let Some(server) = server("order") else {
        return;
    };
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = target.local_addr().unwrap().port();
    let forwarding = server.login(&format!("slow-order.test:{port}"));

    let hold = Hold::new("slow-order.test");
    let mut client = forwarding.connect();
    hold.wait_for(1);
    // More than one SSH window, so the rest has to follow once the connection is made.
    let sent: Vec<u8> = (0..300_000u32).flat_map(u32::to_be_bytes).collect();
    let writer = {
        let mut client = client.try_clone().unwrap();
        let sent = sent.clone();
        std::thread::spawn(move || {
            client.write_all(&sent).unwrap();
            client.shutdown(Shutdown::Write).unwrap();
        })
    };
    std::thread::sleep(Duration::from_millis(500));
    drop(hold);

    let (mut peer, _) = target.accept().unwrap();
    peer.set_read_timeout(Some(TIMEOUT)).unwrap();
    let mut got = Vec::new();
    peer.read_to_end(&mut got).unwrap();
    assert!(
        got == sent,
        "{} of {} bytes, or out of order",
        got.len(),
        sent.len()
    );
    writer.join().unwrap();
    // The other direction stays open after the client's EOF.
    peer.write_all(b"goodbye").unwrap();
    drop(peer);
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).unwrap();
    assert_eq!(answer, b"goodbye");
}

#[test]
fn a_name_that_is_not_found_closes_the_connection() {
    let _turn = turn();
    let Some(server) = server("missing") else {
        return;
    };
    let forwarding = server.login("missing.test:80");
    let mut client = forwarding.connect();
    let mut answer = Vec::new();
    // Closed or reset, depending on the server.
    let _ = client.read_to_end(&mut answer);
    assert!(answer.is_empty());
    let reason = unsafe { CStr::from_ptr(libc::gai_strerror(libc::EAI_NONAME)) };
    forwarding.wait_for_log(&reason.to_string_lossy());
}

#[test]
fn a_session_can_close_during_the_lookup() {
    let _turn = turn();
    let Some(server) = server("close") else {
        return;
    };
    let other = echo_session();
    let forwarding = server.login("slow-close.test:80");
    let hold = Hold::new("slow-close.test");
    let _client = forwarding.connect();
    hold.wait_for(1);
    drop(forwarding);
    assert!(echoes(&other, "closed\n", Duration::from_secs(5)));
    // The answer now comes back for a connection that is gone.
    drop(hold);
    std::thread::sleep(Duration::from_millis(300));
    assert!(echoes(&other, "after\n", Duration::from_secs(5)));
}

#[test]
fn too_many_lookups_at_once_are_refused() {
    let _turn = turn();
    let Some(server) = server("many") else {
        return;
    };
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = target.local_addr().unwrap().port();
    let forwarding = server.login(&format!("slow-many.test:{port}"));
    let hold = Hold::new("slow-many.test");
    // Four being looked up and sixty-four waiting.
    let clients: Vec<_> = (0..68).map(|_| forwarding.connect()).collect();
    hold.wait_for(4);
    let mut refused = forwarding.connect();
    forwarding.wait_for_log("Too many host names are being looked up");
    let _ = refused.read_to_end(&mut Vec::new());

    // The ones that waited all get through, and there is room again.
    drop(hold);
    let accepted: Vec<_> = clients.iter().map(|_| accept(&target)).collect();
    drop(accepted);
    let _again = forwarding.connect();
    accept(&target);
}

const QUIT: &str = "LINECON_TEST_QUIT_DURING_LOOKUP";

/// The program the next test starts: it exits while a lookup is held.
#[test]
fn quits_during_the_lookup() {
    let Ok(lab) = std::env::var(QUIT) else {
        return;
    };
    let (port, key) = lab.split_once(' ').unwrap();
    let forwarding = login(port.parse().unwrap(), key, "slow-quit.test:80");
    let hold = Hold::new("slow-quit.test");
    let _client = forwarding.connect();
    hold.wait_for(1);
    println!("quitting");
    std::io::stdout().flush().unwrap();
    std::process::exit(7);
}

#[test]
fn quitting_does_not_wait_for_a_lookup() {
    let _turn = turn();
    let Some(server) = server("quit") else {
        return;
    };
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["quits_during_the_lookup", "--exact", "--nocapture"])
        .env(QUIT, format!("{} {}", server.port, server.path("id.ppk")))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = String::new();
    let mut pipe = child.stdout.take().unwrap();
    let mut byte = [0u8; 1];
    while !out.contains("quitting") {
        assert_eq!(pipe.read(&mut byte).unwrap(), 1, "it ended early: {out}");
        out.push(byte[0] as char);
    }
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("it was still running five seconds later");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(7));
}
