//! Saving a host key waits for the lock other copies of linecon share, and looking one up reads
//! a file that can be slow to answer. Only the session that asked may wait for either.
#![cfg(unix)]

use linecon_engine::algorithms::AlgorithmPolicy;
use linecon_engine::hostkeys::{HostKeyLookup, HostKeyStore, KnownHostsFile, MemoryHostKeys};
use linecon_engine::settings::{JumpHost, Settings};
use linecon_engine::*;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);
/// Long enough to show that something is still waiting.
const A_WHILE: Duration = Duration::from_millis(700);
const SSHD: &str = "/usr/sbin/sshd";

/// The key store is shared by the whole process, so these tests take turns.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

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

fn server(name: &str) -> Option<Server> {
    if !Path::new(SSHD).exists() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "{SSHD} is missing"
        );
        eprintln!("SKIPPED: {SSHD} is missing");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("linecon-keysave-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for key in ["host", "id"] {
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(dir.join(key))
            .status()
            .unwrap();
        assert!(made.success());
    }
    let (sshd, port) = start_sshd(&dir);
    let server = Server { dir, sshd, port };
    convert_key(&server.path("id"), "", &server.path("id.ppk")).unwrap();
    Some(server)
}

/// Starts sshd on a port below the range the system hands out to outgoing connections, and
/// waits until it says itself that it is listening: a connection that succeeds may have
/// reached something else.
fn start_sshd(dir: &Path) -> (Child, u16) {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let seed = std::process::id() as u16 ^ NEXT.fetch_add(97, Ordering::SeqCst);
    let start = Instant::now();
    for step in 0..50u16 {
        let port = 20_000 + seed.wrapping_mul(31).wrapping_add(step * 7) % 10_000;
        let conf = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {d}/host\nAuthorizedKeysFile {d}/id.pub\n\
             StrictModes no\nUsePAM no\nPasswordAuthentication no\nPidFile none\n\
             ForceCommand /bin/cat\n",
            d = dir.display()
        );
        std::fs::write(dir.join("conf"), conf).unwrap();
        let mut sshd = Command::new(SSHD)
            .args(["-D", "-e", "-f"])
            .arg(dir.join("conf"))
            .stderr(File::create(dir.join("log")).unwrap())
            .spawn()
            .unwrap();
        let listening = format!("Server listening on 127.0.0.1 port {port}.");
        loop {
            // Read the exit first, so a log read after it is complete.
            let ended = sshd.try_wait().unwrap().is_some();
            let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
            if log.contains(&listening) {
                return (sshd, port);
            }
            if ended {
                break;
            }
            assert!(start.elapsed() < TIMEOUT, "sshd did not start: {log}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    // A bad config or key ends sshd too, and only its log tells that from a taken port.
    let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
    panic!("sshd got none of the ports: {log}");
}

impl Server {
    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().into()
    }

    /// Connects as far as the host key question.
    fn asks(&self) -> (Session, HostKeyPrompt) {
        self.asks_through(self.port)
    }

    /// The same, with something in between that listens on `port`.
    fn asks_through(&self, port: u16) -> (Session, HostKeyPrompt) {
        asked(&self.settings(port))
    }

    /// The same, where the server at `port` is a jump host and its key is the one in question.
    fn asks_as_jump_host(&self, port: u16) -> (Session, HostKeyPrompt) {
        let mut target = self.settings(self.port);
        let jump = JumpHost {
            user: self.user(),
            host: "127.0.0.1".into(),
            port,
        };
        target.via_jump_host(&jump, &self.settings(port));
        asked(&target)
    }

    fn user(&self) -> String {
        let id = Command::new("id").arg("-un").output().unwrap();
        String::from_utf8(id.stdout).unwrap().trim().into()
    }

    fn settings(&self, port: u16) -> Settings {
        let mut settings = Settings::ssh("127.0.0.1", port, &self.user());
        settings
            .algorithms(&AlgorithmPolicy::legacy())
            .set("TryAgent", 0)
            .set("PublicKeyFile", self.path("id.ppk"));
        settings
    }
}

/// Opens a session and waits for its host key question.
fn asked(settings: &Settings) -> (Session, HostKeyPrompt) {
    let session = Session::open(settings).unwrap();
    let end = Instant::now() + TIMEOUT;
    while Instant::now() < end {
        match session.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::HostKey(prompt)) => return (session, prompt),
            Ok(Event::Closed { reason, .. }) => panic!("closed: {reason:?}"),
            _ => {}
        }
    }
    panic!("the host key was not asked about");
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Connected,
    Closed,
    Waiting,
}

/// What becomes of the session within `time`.
fn outcome(session: &Session, time: Duration) -> Outcome {
    let end = Instant::now() + time;
    while Instant::now() < end {
        match session.recv_timeout(Duration::from_millis(20)) {
            Ok(Event::Started | Event::SendOk) => return Outcome::Connected,
            Ok(Event::Closed { .. }) | Err(RecvError::Disconnected) => return Outcome::Closed,
            Ok(Event::HostKey(_)) => panic!("asked twice"),
            _ => {}
        }
    }
    Outcome::Waiting
}

/// Passes one connection on to `port`. Gives the port to use instead, and what hangs up.
fn relay(port: u16) -> (u16, impl FnOnce()) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let through = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (near, _) = listener.accept().unwrap();
        let far = TcpStream::connect(("127.0.0.1", port)).unwrap();
        tx.send((near.try_clone().unwrap(), far.try_clone().unwrap()))
            .unwrap();
        let (mut from, mut to) = (near.try_clone().unwrap(), far.try_clone().unwrap());
        std::thread::spawn(move || std::io::copy(&mut from, &mut to));
        let _ = std::io::copy(&mut &far, &mut &near);
    });
    let hang_up = move || {
        let (near, far) = rx.recv_timeout(TIMEOUT).unwrap();
        near.shutdown(Shutdown::Both).unwrap();
        let _ = far.shutdown(Shutdown::Both);
    };
    (through, hang_up)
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

fn echoes(session: &Session, text: &str, time: Duration) -> bool {
    session.send(text.as_bytes());
    let end = Instant::now() + time;
    let mut seen = Vec::new();
    while Instant::now() < end {
        if let Ok(Event::Output { data, .. }) = session.recv_timeout(Duration::from_millis(20)) {
            seen.extend(data);
            if String::from_utf8_lossy(&seen).contains(text) {
                return true;
            }
        }
    }
    false
}

/// A key store whose saves wait until it is let go. It lets go by itself in the end, so that
/// a save on the wrong thread fails the test and doesn't hang it.
#[derive(Default)]
struct SlowStore {
    keys: MemoryHostKeys,
    /// Saves begun, and whether they may finish.
    state: Mutex<(Vec<String>, bool)>,
    changed: Condvar,
}

impl SlowStore {
    fn install() -> Arc<SlowStore> {
        let store = Arc::new(SlowStore::default());
        set_hostkey_store(store.clone());
        store
    }

    fn begun(&self) -> usize {
        self.state.lock().unwrap().0.len()
    }

    fn wait_for_save(&self) {
        let state = self.state.lock().unwrap();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, TIMEOUT, |s| s.0.is_empty())
            .unwrap();
        assert!(!state.0.is_empty(), "no save began");
    }

    fn let_go(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

impl HostKeyStore for SlowStore {
    fn check(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyLookup {
        self.keys.check(host, port, key_type, key)
    }
    fn store(&self, host: &str, port: i32, key_type: &str, key: &str) {
        let mut state = self.state.lock().unwrap();
        state.0.push(key.to_string());
        self.changed.notify_all();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, Duration::from_secs(8), |s| !s.1)
            .unwrap();
        drop(state);
        self.keys.store(host, port, key_type, key);
    }
    fn known_types(&self, host: &str, port: i32) -> Vec<String> {
        self.keys.known_types(host, port)
    }
    fn forgotten(&self, host: &str, port: i32) -> bool {
        self.keys.forgotten(host, port)
    }
}

#[test]
fn other_sessions_keep_going_while_a_key_waits_for_the_lock() {
    let _turn = turn();
    let Some(server) = server("lock") else {
        return;
    };
    let path = server.dir.join("known_hosts");
    set_hostkey_store(Arc::new(KnownHostsFile::open(&path).unwrap()));
    let other = echo_session();
    assert!(echoes(&other, "before\n", TIMEOUT));
    let (session, prompt) = server.asks();

    // Another copy of linecon holds the lock, for longer than this test waits for an answer.
    let lock = File::create(path.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _ = released.recv_timeout(Duration::from_secs(8));
        drop(lock);
    });
    session.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    let answered = echoes(&other, "during\n", Duration::from_secs(4));
    assert!(
        answered,
        "the other session got nothing while the key waited"
    );
    assert_eq!(outcome(&session, A_WHILE), Outcome::Waiting);

    release.send(()).unwrap();
    holder.join().unwrap();
    assert_eq!(outcome(&session, TIMEOUT), Outcome::Connected);
    // The connection went on only once the key was in the file.
    let reopened = KnownHostsFile::open(&path).unwrap();
    assert_eq!(
        reopened.check(&prompt.host, prompt.port, &prompt.key_type, &prompt.key),
        HostKeyLookup::Match
    );
}

#[test]
fn connect_once_does_not_wait_for_another_sessions_save() {
    let _turn = turn();
    let Some(server) = server("once") else {
        return;
    };
    let store = SlowStore::install();
    let (first, _) = server.asks();
    let (second, _) = server.asks();
    first.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    store.wait_for_save();
    second.answer_hostkey(HostKeyVerdict::AcceptOnce);
    assert_eq!(outcome(&second, Duration::from_secs(5)), Outcome::Connected);
    assert_eq!(outcome(&first, A_WHILE), Outcome::Waiting);
    store.let_go();
    assert_eq!(outcome(&first, TIMEOUT), Outcome::Connected);
}

#[test]
fn closing_while_a_save_waits_drops_what_has_not_begun() {
    let _turn = turn();
    let Some(server) = server("close") else {
        return;
    };
    let store = SlowStore::install();
    let other = echo_session();
    let (first, _) = server.asks();
    let (second, _) = server.asks();
    first.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    store.wait_for_save();
    second.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    drop(second);
    drop(first);
    assert!(echoes(&other, "closed\n", Duration::from_secs(4)));
    store.let_go();
    // The save that had begun comes back to a session that has gone.
    std::thread::sleep(A_WHILE);
    assert_eq!(store.begun(), 1);
    assert!(echoes(&other, "after\n", TIMEOUT));
}

#[test]
fn a_connection_lost_while_its_key_is_saved_harms_no_other() {
    let _turn = turn();
    let Some(server) = server("lost") else {
        return;
    };
    let store = SlowStore::install();
    let other = echo_session();
    let (port, hang_up) = relay(server.port);
    let (session, _) = server.asks_through(port);
    session.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    store.wait_for_save();
    hang_up();
    assert!(echoes(&other, "during\n", Duration::from_secs(4)));
    store.let_go();
    // The saved key goes back to a connection with nobody at the other end.
    std::thread::sleep(A_WHILE);
    assert_eq!(store.begun(), 1);
    assert!(echoes(&other, "saved\n", TIMEOUT));
    drop(session);
    assert!(echoes(&other, "after\n", TIMEOUT));
}

#[test]
fn a_second_answer_does_not_save_twice_and_connect_once_goes_ahead() {
    let _turn = turn();
    let Some(server) = server("twice") else {
        return;
    };
    let store = SlowStore::install();
    let (session, _) = server.asks();
    session.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    store.wait_for_save();
    session.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    assert_eq!(outcome(&session, A_WHILE), Outcome::Waiting);
    session.answer_hostkey(HostKeyVerdict::AcceptOnce);
    assert_eq!(
        outcome(&session, Duration::from_secs(4)),
        Outcome::Connected
    );
    store.let_go();
    std::thread::sleep(A_WHILE);
    assert_eq!(store.begun(), 1);
    assert!(echoes(&session, "still here", TIMEOUT));
}

#[test]
fn cancel_ends_the_connection_while_its_key_is_saved() {
    let _turn = turn();
    let Some(server) = server("cancel") else {
        return;
    };
    let store = SlowStore::install();
    let (session, _) = server.asks();
    session.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    store.wait_for_save();
    session.answer_hostkey(HostKeyVerdict::Reject);
    assert_eq!(outcome(&session, Duration::from_secs(4)), Outcome::Closed);
    store.let_go();
}

const HUNG_UP: &str = "Remote side unexpectedly closed network connection";

/// Why the session closed, if it did within `time`.
fn close_reason(session: &Session, time: Duration) -> Option<String> {
    let end = Instant::now() + time;
    while Instant::now() < end {
        if let Ok(Event::Closed { reason, .. }) = session.recv_timeout(Duration::from_millis(20)) {
            return Some(reason.unwrap_or_default());
        }
    }
    None
}

#[test]
fn a_server_that_hangs_up_during_the_question_ends_the_connection() {
    let _turn = turn();
    let Some(server) = server("hangup") else {
        return;
    };
    set_hostkey_store(Arc::new(MemoryHostKeys::default()));
    let other = echo_session();
    let (port, hang_up) = relay(server.port);
    let (session, _) = server.asks_through(port);
    // The question waits for as long as the server does.
    assert_eq!(outcome(&session, A_WHILE), Outcome::Waiting);
    hang_up();
    let reason = close_reason(&session, Duration::from_secs(4));
    assert_eq!(reason.as_deref(), Some(HUNG_UP));
    // An answer that was already on its way has nothing left to answer.
    session.answer_hostkey(HostKeyVerdict::AcceptOnce);
    assert!(echoes(&other, "after\n", TIMEOUT));
}

#[test]
fn a_server_that_hangs_up_during_the_save_ends_the_connection() {
    let _turn = turn();
    let Some(server) = server("hangup-save") else {
        return;
    };
    let store = SlowStore::install();
    let other = echo_session();
    let (port, hang_up) = relay(server.port);
    let (session, _) = server.asks_through(port);
    session.answer_hostkey(HostKeyVerdict::AcceptAndStore);
    store.wait_for_save();
    hang_up();
    let reason = close_reason(&session, Duration::from_secs(4));
    assert_eq!(reason.as_deref(), Some(HUNG_UP));
    store.let_go();
    std::thread::sleep(A_WHILE);
    assert!(echoes(&other, "after\n", TIMEOUT));
}

#[test]
fn a_jump_host_that_hangs_up_during_its_question_ends_the_connection() {
    let _turn = turn();
    let Some(server) = server("hangup-jump") else {
        return;
    };
    set_hostkey_store(Arc::new(MemoryHostKeys::default()));
    let other = echo_session();
    let (port, hang_up) = relay(server.port);
    let (session, prompt) = server.asks_as_jump_host(port);
    assert_eq!(prompt.port, i32::from(port));
    assert_eq!(outcome(&session, A_WHILE), Outcome::Waiting);
    hang_up();
    let reason = close_reason(&session, Duration::from_secs(4)).expect("still open");
    assert!(reason.contains(HUNG_UP), "{reason}");
    session.answer_hostkey(HostKeyVerdict::AcceptOnce);
    assert!(echoes(&other, "after\n", TIMEOUT));
}

/// A key store that takes its time to look anything up, until it is let go. It lets go by itself
/// 8 seconds after the first lookup, so that one on the wrong thread fails the test and doesn't
/// hang it.
#[derive(Default)]
struct SlowLookups {
    keys: MemoryHostKeys,
    /// When the first lookup began, and whether lookups may finish.
    state: Mutex<(Option<Instant>, bool)>,
    changed: Condvar,
}

impl SlowLookups {
    fn install() -> Arc<SlowLookups> {
        let store = Arc::new(SlowLookups::default());
        set_hostkey_store(store.clone());
        store
    }

    fn hold(&self) {
        let mut state = self.state.lock().unwrap();
        let began = *state.0.get_or_insert_with(Instant::now);
        self.changed.notify_all();
        let left = Duration::from_secs(8).saturating_sub(began.elapsed());
        let _ = self
            .changed
            .wait_timeout_while(state, left, |s| !s.1)
            .unwrap();
    }

    fn wait_for_lookup(&self) {
        let state = self.state.lock().unwrap();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, TIMEOUT, |s| s.0.is_none())
            .unwrap();
        assert!(state.0.is_some(), "nothing was looked up");
    }

    fn let_go(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

impl HostKeyStore for SlowLookups {
    fn check(&self, host: &str, port: i32, key_type: &str, key: &str) -> HostKeyLookup {
        self.hold();
        self.keys.check(host, port, key_type, key)
    }
    fn store(&self, host: &str, port: i32, key_type: &str, key: &str) {
        self.keys.store(host, port, key_type, key);
    }
    fn known_types(&self, host: &str, port: i32) -> Vec<String> {
        self.hold();
        self.keys.known_types(host, port)
    }
    fn forgotten(&self, host: &str, port: i32) -> bool {
        self.hold();
        self.keys.forgotten(host, port)
    }
}

/// The key `server` shows, asked about once and turned down.
fn key_of(server: &Server) -> HostKeyPrompt {
    set_hostkey_store(Arc::new(MemoryHostKeys::default()));
    let (session, prompt) = server.asks();
    session.answer_hostkey(HostKeyVerdict::Reject);
    prompt
}

/// The question about the host key, if it comes within `time`.
fn question(session: &Session, time: Duration) -> Option<HostKeyPrompt> {
    let end = Instant::now() + time;
    while Instant::now() < end {
        match session.recv_timeout(Duration::from_millis(20)) {
            Ok(Event::HostKey(prompt)) => return Some(prompt),
            Ok(Event::Started | Event::SendOk) => panic!("connected without asking"),
            Ok(Event::Closed { reason, .. }) => panic!("closed: {reason:?}"),
            _ => {}
        }
    }
    None
}

#[test]
fn other_sessions_keep_going_while_a_key_is_looked_up() {
    let _turn = turn();
    let Some(server) = server("lookup") else {
        return;
    };
    let store = SlowLookups::install();
    let other = echo_session();
    let session = Session::open(&server.settings(server.port)).unwrap();
    store.wait_for_lookup();
    assert!(
        echoes(&other, "during\n", Duration::from_secs(4)),
        "the other session got nothing while the key was looked up"
    );
    // The connection being made waits for its answer.
    assert!(question(&session, A_WHILE).is_none());
    store.let_go();
    let prompt = question(&session, TIMEOUT).expect("not asked about");
    assert!(prompt.is_new_host());
    session.answer_hostkey(HostKeyVerdict::AcceptOnce);
    assert_eq!(outcome(&session, TIMEOUT), Outcome::Connected);
}

#[test]
fn a_known_key_connects_without_a_question_once_it_is_looked_up() {
    let _turn = turn();
    let Some(server) = server("lookup-known") else {
        return;
    };
    let key = key_of(&server);
    let store = SlowLookups::install();
    store.store(&key.host, key.port, &key.key_type, &key.key);
    let other = echo_session();
    let session = Session::open(&server.settings(server.port)).unwrap();
    store.wait_for_lookup();
    assert!(echoes(&other, "during\n", Duration::from_secs(4)));
    assert_eq!(outcome(&session, A_WHILE), Outcome::Waiting);
    store.let_go();
    // `outcome` fails if there is a question.
    assert_eq!(outcome(&session, TIMEOUT), Outcome::Connected);
    assert!(echoes(&session, "through", TIMEOUT));
}

#[test]
fn a_changed_key_is_warned_about_once_it_is_looked_up() {
    let _turn = turn();
    let Some(server) = server("lookup-changed") else {
        return;
    };
    let key = key_of(&server);
    let store = SlowLookups::install();
    store.store(&key.host, key.port, &key.key_type, "0x1,0x2");
    let other = echo_session();
    let session = Session::open(&server.settings(server.port)).unwrap();
    store.wait_for_lookup();
    assert!(echoes(&other, "during\n", Duration::from_secs(4)));
    assert!(question(&session, A_WHILE).is_none());
    store.let_go();
    let prompt = question(&session, TIMEOUT).expect("not asked about");
    assert!(prompt.changed);
    // The command line shows only this text.
    assert!(
        prompt
            .description
            .contains("WARNING - POTENTIAL SECURITY BREACH"),
        "{}",
        prompt.description
    );
    session.answer_hostkey(HostKeyVerdict::Reject);
    assert_eq!(outcome(&session, TIMEOUT), Outcome::Closed);
}

#[test]
fn a_server_that_hangs_up_during_the_lookup_ends_the_connection() {
    let _turn = turn();
    let Some(server) = server("lookup-hangup") else {
        return;
    };
    let store = SlowLookups::install();
    let other = echo_session();
    let (port, hang_up) = relay(server.port);
    let session = Session::open(&server.settings(port)).unwrap();
    store.wait_for_lookup();
    hang_up();
    let reason = close_reason(&session, Duration::from_secs(4));
    assert_eq!(reason.as_deref(), Some(HUNG_UP));
    store.let_go();
    // There is nobody left to ask about.
    assert!(question(&session, A_WHILE).is_none());
    assert!(echoes(&other, "after\n", TIMEOUT));
}

#[test]
fn closing_during_the_lookup_harms_no_other() {
    let _turn = turn();
    let Some(server) = server("lookup-close") else {
        return;
    };
    let store = SlowLookups::install();
    let other = echo_session();
    let session = Session::open(&server.settings(server.port)).unwrap();
    store.wait_for_lookup();
    drop(session);
    assert!(echoes(&other, "closed\n", Duration::from_secs(4)));
    store.let_go();
    std::thread::sleep(A_WHILE);
    assert!(echoes(&other, "after\n", TIMEOUT));
}

/// The writing end of a pipe, once somebody has opened the pipe to read it.
fn open_once_read(pipe: &Path) -> std::fs::File {
    use std::os::unix::fs::OpenOptionsExt;
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        // Without this flag it would wait for a reader for ever. With it, having none is an error.
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(pipe);
        match opened {
            Ok(opened) => return opened,
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {}
            Err(e) => panic!("could not open {}: {e}", pipe.display()),
        }
        assert!(
            Instant::now() < end,
            "nobody opened {} to read it",
            pipe.display()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The known hosts file itself, on a disk that does not answer: a pipe, which whoever opens it
/// to read waits for.
#[test]
fn other_sessions_keep_going_while_the_known_hosts_file_does_not_answer() {
    let _turn = turn();
    let Some(server) = server("stuck") else {
        return;
    };
    let key = key_of(&server);
    let path = server.dir.join("known_hosts");
    set_hostkey_store(Arc::new(KnownHostsFile::open(&path).unwrap()));
    let other = echo_session();
    assert!(echoes(&other, "before\n", TIMEOUT));

    let made = Command::new("mkfifo").arg(&path).status().unwrap();
    assert!(made.success());
    let (answer, told) = std::sync::mpsc::channel::<()>();
    let disk = std::thread::spawn({
        let path = path.clone();
        // Another copy of linecon remembered the key since this one last looked.
        let line = format!("{} {} {} {}\n", key.host, key.port, key.key_type, key.key);
        move || {
            let _ = told.recv_timeout(Duration::from_secs(8));
            // Only once it is being read. Whoever came after the change would find the file, and
            // nobody would read the pipe. Later reads get the same from the file.
            let mut pipe = open_once_read(&path);
            let file = path.with_extension("new");
            std::fs::write(&file, &line).unwrap();
            std::fs::rename(&file, &path).unwrap();
            pipe.write_all(line.as_bytes()).unwrap();
        }
    });

    let session = Session::open(&server.settings(server.port)).unwrap();
    assert_eq!(outcome(&session, A_WHILE), Outcome::Waiting);
    assert!(
        echoes(&other, "during\n", Duration::from_secs(4)),
        "the other session got nothing while the file did not answer"
    );
    assert_eq!(outcome(&session, A_WHILE), Outcome::Waiting);
    answer.send(()).unwrap();
    disk.join().unwrap();
    assert_eq!(outcome(&session, TIMEOUT), Outcome::Connected);
}
