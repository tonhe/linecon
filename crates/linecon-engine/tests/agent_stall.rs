//! An SSH agent can be slow to answer, or never answer. These tests stand in for one and
//! check that only the session asking it waits. The far end is a real sshd, run as the current
//! user on a loopback port. In its own test binary because it sets SSH_AUTH_SOCK.
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use linecon_engine::algorithms::AlgorithmPolicy;
use linecon_engine::settings::Settings;
use linecon_engine::{
    agent_limits_for_test, convert_key, Event, HostKeyVerdict, RecvError, Session,
};

const TIMEOUT: Duration = Duration::from_secs(20);
/// Longer than any test lasts.
const NEVER: Duration = Duration::from_secs(600);
#[cfg(target_os = "linux")]
const FAILURE: &[u8] = &[5];

/// Every session has the same agent, so the tests take turns.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Shortens how long PuTTY waits for the agent, while this lives.
struct Limits;

impl Limits {
    fn new(send: Duration, list: Duration, other: Duration) -> Limits {
        agent_limits_for_test(Some([send, list, other]));
        Limits
    }
}

impl Drop for Limits {
    fn drop(&mut self) {
        agent_limits_for_test(None);
    }
}

/// Where PuTTY looks for the agent. The variable is set once, before the engine starts, and
/// each test puts its own agent there.
fn agent_path() -> &'static Path {
    static PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let path = std::env::temp_dir().join(format!("linecon-stall-{}", std::process::id()));
        // The tests take turns and none has started the engine yet.
        unsafe { std::env::set_var("SSH_AUTH_SOCK", &path) };
        path
    })
}

/// An agent that is not accepting anybody until it is told to answer.
struct Agent {
    listener: Option<UnixListener>,
    waiting: Vec<UnixStream>,
}

impl Agent {
    fn new() -> Agent {
        let _ = std::fs::remove_file(agent_path());
        Agent {
            listener: Some(UnixListener::bind(agent_path()).unwrap()),
            waiting: Vec::new(),
        }
    }

    /// One whose queue is full, so that connecting to it waits. Only Linux makes anybody wait
    /// for that. Elsewhere the connection is refused.
    #[cfg(target_os = "linux")]
    fn full() -> Agent {
        let mut agent = Agent::new();
        let fd = agent.listener.as_ref().unwrap().as_raw_fd();
        assert_eq!(unsafe { libc::listen(fd, 0) }, 0);
        agent
            .waiting
            .push(UnixStream::connect(agent_path()).unwrap());
        agent
    }

    /// Answers every request with what `answer` makes of it, or not at all. The receiver hears
    /// of each connection that ends.
    fn serve(
        &mut self,
        answer: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Receiver<()> {
        let listener = self.listener.take().unwrap();
        self.waiting.clear();
        let answer = Arc::new(answer);
        let (ended, ends) = channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (Ok(mut stream), answer, ended) = (stream, answer.clone(), ended.clone())
                else {
                    return;
                };
                std::thread::spawn(move || {
                    while let Some(request) = read_message(&mut stream) {
                        if let Some(reply) = answer(&request) {
                            if write_message(&mut stream, &reply).is_err() {
                                break;
                            }
                        }
                    }
                    let _ = ended.send(());
                });
            }
        });
        ends
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(agent_path());
    }
}

fn read_message(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).ok()?;
    let mut message = vec![0u8; u32::from_be_bytes(len) as usize];
    stream.read_exact(&mut message).ok()?;
    Some(message)
}

fn write_message(stream: &mut UnixStream, message: &[u8]) -> std::io::Result<()> {
    let mut whole = (message.len() as u32).to_be_bytes().to_vec();
    whole.extend(message);
    stream.write_all(&whole)
}

const SSHD: &str = "/usr/sbin/sshd";

struct Server {
    dir: PathBuf,
    sshd: Child,
    agent: Option<Child>,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        for child in [Some(&mut self.sshd), self.agent.as_mut()]
            .into_iter()
            .flatten()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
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
    agent_path();
    let dir = std::env::temp_dir().join(format!("linecon-stall-{name}-{}", std::process::id()));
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
         ForceCommand echo \"agent=$SSH_AUTH_SOCK=\"; exec cat\n"
    );
    std::fs::write(dir.join("conf"), conf).unwrap();
    let sshd = Command::new(SSHD)
        .args(["-D", "-e", "-f"])
        .arg(dir.join("conf"))
        .stderr(std::fs::File::create(dir.join("log")).unwrap())
        .spawn()
        .unwrap();
    let server = Server {
        dir,
        sshd,
        agent: None,
        port,
    };
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < TIMEOUT, "sshd did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    convert_key(&server.path("id"), "", &server.path("id.ppk")).unwrap();
    Some(server)
}

fn user() -> String {
    let id = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(id.stdout).unwrap().trim().to_string()
}

impl Server {
    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().into()
    }

    fn settings(&self) -> Settings {
        let mut settings = Settings::ssh("127.0.0.1", self.port, &user());
        settings.algorithms(&AlgorithmPolicy::legacy());
        settings
    }

    /// Opens a session that asks the agent for its keys, and has the key file as well.
    fn asking(&self) -> Session {
        let mut settings = self.settings();
        settings
            .set("TryAgent", 1)
            .set("PublicKeyFile", self.path("id.ppk"));
        let session = Session::open(&settings).unwrap();
        wait_for_log(&session, "Requesting keys");
        session
    }

    /// Logs in with the key file and forwards the agent. Also gives the server's end of it.
    #[cfg(target_os = "linux")]
    fn forwarding(&self) -> (Session, String) {
        let mut settings = self.settings();
        settings
            .set("TryAgent", 0)
            .set("AgentFwd", 1)
            .set("PublicKeyFile", self.path("id.ppk"));
        let session = Session::open(&settings).unwrap();
        let mut seen = String::new();
        wait_for(&session, "the forwarded agent", |event| {
            if let Event::Output { data, .. } = event {
                seen.push_str(&String::from_utf8_lossy(data));
            }
            seen.matches('=').count() >= 2
        });
        let path = seen.split('=').nth(1).unwrap().to_string();
        assert!(!path.is_empty(), "the agent was not forwarded");
        (session, path)
    }

    /// Starts a real ssh-agent that holds the login key.
    fn real_agent(&mut self) -> String {
        let path = self.path("real");
        self.agent = Some(
            Command::new("ssh-agent")
                .args(["-D", "-a", &path])
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        while UnixStream::connect(&path).is_err() {
            assert!(start.elapsed() < TIMEOUT, "ssh-agent did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        let added = Command::new("ssh-add")
            .args(["-q", &self.path("id")])
            .env("SSH_AUTH_SOCK", &path)
            .status()
            .unwrap();
        assert!(added.success());
        path
    }
}

/// Reads events until `found` says so, and returns PuTTY's log up to there.
fn wait_for(session: &Session, what: &str, mut found: impl FnMut(&Event) -> bool) -> Vec<String> {
    let end = Instant::now() + TIMEOUT;
    let mut log = Vec::new();
    while Instant::now() < end {
        match session.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => {
                if let Event::Log(line) = &event {
                    log.push(line.clone());
                }
                if found(&event) {
                    return log;
                }
                match event {
                    Event::HostKey(_) => session.answer_hostkey(HostKeyVerdict::AcceptOnce),
                    Event::Closed { reason, .. } => panic!("closed: {reason:?}, log {log:#?}"),
                    _ => {}
                }
            }
            Err(RecvError::Disconnected) => panic!("engine went away"),
            Err(RecvError::Timeout) => {}
        }
    }
    panic!("no sign of {what}: {log:#?}");
}

fn wait_for_log(session: &Session, needle: &str) -> Vec<String> {
    wait_for(
        session,
        needle,
        |event| matches!(event, Event::Log(line) if line.contains(needle)),
    )
}

fn wait_for_login(session: &Session) -> Vec<String> {
    wait_for(session, "a login", |event| matches!(event, Event::SendOk))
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
    let session = Session::open(&Settings::raw("127.0.0.1", port)).unwrap();
    assert!(echoes(&session, "before\n"));
    session
}

/// Whether the other session gets an answer in reasonable time.
fn echoes(session: &Session, text: &str) -> bool {
    session.send(text.as_bytes());
    let end = Instant::now() + Duration::from_secs(5);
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

/// A program on the server, using the forwarded agent.
#[cfg(target_os = "linux")]
fn remote_program(path: &str) -> UnixStream {
    let stream = UnixStream::connect(path).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    stream
}

/// An agent message nobody else sends.
#[cfg(target_os = "linux")]
fn request(program: usize, number: usize) -> Vec<u8> {
    let mut message = vec![27];
    message.extend(format!("program {program} request {number}").into_bytes());
    message
}

#[cfg(target_os = "linux")]
#[test]
fn other_sessions_keep_going_while_the_agent_is_busy() {
    let _turn = turn();
    let Some(server) = server("others") else {
        return;
    };
    let other = echo_session();
    let mut agent = Agent::full();
    let session = server.asking();
    let answered = echoes(&other, "during\n");
    // It has no keys, so the login goes on to the key file.
    let _ends = agent.serve(|_| Some(vec![12, 0, 0, 0, 0]));
    assert!(
        answered,
        "the other session got nothing while the agent was busy"
    );
    wait_for_login(&session);
}

#[cfg(target_os = "linux")]
#[test]
fn a_login_moves_on_when_the_agent_stays_busy() {
    let _turn = turn();
    let Some(server) = server("busy") else {
        return;
    };
    let _agent = Agent::full();
    let _limits = Limits::new(Duration::from_secs(1), NEVER, NEVER);
    let session = server.asking();
    let log = wait_for_login(&session);
    assert!(
        log.iter().any(|l| l.contains("Failed to get reply")),
        "{log:#?}"
    );
}

#[test]
fn a_login_moves_on_when_the_agent_never_answers() {
    let _turn = turn();
    let Some(server) = server("silent") else {
        return;
    };
    let mut agent = Agent::new();
    let ends = agent.serve(|_| None);
    let _limits = Limits::new(NEVER, Duration::from_secs(1), NEVER);
    let session = server.asking();
    let log = wait_for_login(&session);
    assert!(
        log.iter().any(|l| l.contains("Failed to get reply")),
        "{log:#?}"
    );
    ends.recv_timeout(TIMEOUT)
        .expect("the agent is still being waited for");
}

#[test]
fn a_signature_may_take_longer_than_the_key_list() {
    let _turn = turn();
    let Some(mut server) = server("slow") else {
        return;
    };
    let real = server.real_agent();
    let mut agent = Agent::new();
    let _ends = agent.serve(move |request| {
        if request[0] == 13 {
            std::thread::sleep(Duration::from_secs(3));
        }
        let mut real = UnixStream::connect(&real).unwrap();
        write_message(&mut real, request).unwrap();
        read_message(&mut real)
    });
    let _limits = Limits::new(NEVER, Duration::from_secs(2), NEVER);
    let session = server.asking();
    let log = wait_for_login(&session);
    assert!(
        log.iter().any(|l| l.contains("Sending Pageant's response")),
        "{log:#?}"
    );
}

#[test]
fn closing_a_session_lets_go_of_the_agent() {
    let _turn = turn();
    let Some(server) = server("close") else {
        return;
    };
    let other = echo_session();
    let mut agent = Agent::new();
    let ends = agent.serve(|_| None);
    let session = server.asking();
    std::thread::sleep(Duration::from_millis(300));
    drop(session);
    ends.recv_timeout(TIMEOUT)
        .expect("the agent is still being waited for");
    assert!(echoes(&other, "after\n"));
}

#[cfg(target_os = "linux")]
#[test]
fn closing_a_session_ends_the_wait_for_a_busy_agent() {
    let _turn = turn();
    let Some(server) = server("closebusy") else {
        return;
    };
    let other = echo_session();
    let mut agent = Agent::full();
    let asking = server.asking();
    let (forwarding, path) = server.forwarding();
    let mut program = remote_program(&path);
    write_message(&mut program, &request(0, 0)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(asking);
    drop(forwarding);
    assert!(echoes(&other, "closed\n"));
    let (heard, hears) = channel();
    let _ends = agent.serve(move |request| {
        let _ = heard.send(request.to_vec());
        None
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(echoes(&other, "after\n"));
    assert_eq!(hears.try_recv().ok(), None, "a closed session's request");
}

#[cfg(target_os = "linux")]
#[test]
fn forwarded_requests_wait_and_are_answered_in_order() {
    let _turn = turn();
    let Some(server) = server("forward") else {
        return;
    };
    let other = echo_session();
    let mut agent = Agent::full();
    let (_session, path) = server.forwarding();
    let mut programs: Vec<_> = (0..4).map(|_| remote_program(&path)).collect();
    for (p, program) in programs.iter_mut().enumerate() {
        for n in 0..5 {
            write_message(program, &request(p, n)).unwrap();
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    let answered = echoes(&other, "during\n");
    let _ends = agent.serve(|request| Some([b"re: ", request].concat()));
    assert!(
        answered,
        "the other session got nothing while the agent was busy"
    );
    for (p, program) in programs.iter_mut().enumerate() {
        for n in 0..5 {
            let reply = read_message(program).expect("no reply");
            assert_eq!(reply, [b"re: ", &request(p, n)[..]].concat());
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn too_many_forwarded_requests_are_refused() {
    let _turn = turn();
    let Some(server) = server("many") else {
        return;
    };
    let mut agent = Agent::full();
    let (_session, path) = server.forwarding();
    let mut programs: Vec<_> = (0..32).map(|_| remote_program(&path)).collect();
    for (p, program) in programs.iter_mut().enumerate() {
        write_message(program, &request(p, 0)).unwrap();
    }
    std::thread::sleep(Duration::from_secs(1));
    let mut extra = remote_program(&path);
    write_message(&mut extra, &request(32, 0)).unwrap();
    assert_eq!(read_message(&mut extra).as_deref(), Some(FAILURE));

    // The ones that waited all get through, and there is room again.
    let _ends = agent.serve(|request| Some(request.to_vec()));
    for (p, program) in programs.iter_mut().enumerate() {
        assert_eq!(read_message(program), Some(request(p, 0)));
    }
    write_message(&mut extra, &request(32, 1)).unwrap();
    assert_eq!(read_message(&mut extra), Some(request(32, 1)));
}

#[cfg(target_os = "linux")]
#[test]
fn an_empty_forwarded_request_is_refused() {
    let _turn = turn();
    let Some(server) = server("empty") else {
        return;
    };
    let mut agent = Agent::full();
    let (_session, path) = server.forwarding();
    let mut program = remote_program(&path);
    write_message(&mut program, &[]).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let _ends = agent.serve(|request| Some(request.to_vec()));
    assert_eq!(read_message(&mut program).as_deref(), Some(FAILURE));
    write_message(&mut program, &request(0, 1)).unwrap();
    assert_eq!(read_message(&mut program), Some(request(0, 1)));
}
