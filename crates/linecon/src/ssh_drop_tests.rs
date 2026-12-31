//! What a pane does by itself after an SSH connection ends, against a real sshd reached
//! through a line the test can cut.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use linecon_config::LogRotate;
use linecon_engine::algorithms::AlgorithmPolicy;
use linecon_engine::settings::{JumpHost, Settings};
use linecon_engine::HostKeyVerdict;
use zeroize::Zeroizing;

use crate::pane::{Pane, PaneSpec, Pending, Status};
use crate::session_log::{LogFields, LogOptions};
use crate::test_ssh_server::server_that_gives_no_exit_status;
use crate::test_sshd::{sshd_ports, start_sshd};

const PATIENCE: Duration = Duration::from_secs(15);
const SHELL: &str = "ForceCommand echo ready; exec cat\n";

fn user() -> String {
    let id = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(id.stdout).unwrap().trim().to_string()
}

fn keygen(path: &Path) {
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(path)
        .status();
    assert!(made.unwrap().success());
}

/// Relays connections to a port, and can cut them.
struct Line {
    port: u16,
    state: Arc<LineState>,
}

struct LineState {
    to: AtomicU16,
    /// Nothing listens, so a connection is refused.
    down: AtomicBool,
    /// Hang up when the client next says something, without passing it on.
    hang_up_when_spoken_to: AtomicBool,
    /// What the server says is kept here while this is set.
    held: Mutex<Option<Vec<u8>>>,
    accepted: AtomicUsize,
    open: Mutex<Vec<TcpStream>>,
    finished: AtomicBool,
}

impl LineState {
    fn cut(&self) {
        for end in self.open.lock().unwrap().drain(..) {
            let _ = end.shutdown(Shutdown::Both);
        }
    }

    /// Hands the client the first `bytes` held back, with the end of the connection right behind it.
    /// The returned end has to be kept: letting it go would reset the connection.
    fn release_and_cut(&self, bytes: usize) -> TcpStream {
        let mut client = self.open.lock().unwrap()[0].try_clone().unwrap();
        // Kept locked until the line is cut, or what the server says next would get in between.
        let mut held = self.held.lock().unwrap();
        client.write_all(&held.as_ref().unwrap()[..bytes]).unwrap();
        self.cut();
        *held = None;
        client
    }

    fn pass_on(&self, mut from: TcpStream, mut to: TcpStream, from_client: bool) {
        let mut buf = [0; 16 * 1024];
        while let Ok(n @ 1..) = from.read(&mut buf) {
            if from_client && self.hang_up_when_spoken_to.load(Ordering::SeqCst) {
                self.cut();
                return;
            }
            if !from_client {
                if let Some(held) = self.held.lock().unwrap().as_mut() {
                    held.extend(&buf[..n]);
                    continue;
                }
            }
            if to.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Write);
    }
}

impl Line {
    fn new(to: u16) -> Line {
        let mut listener = sshd_ports()
            .find_map(|port| TcpListener::bind(("127.0.0.1", port)).ok())
            .map(Some)
            .unwrap();
        let port = listener.as_ref().unwrap().local_addr().unwrap().port();
        let state = Arc::new(LineState {
            to: AtomicU16::new(to),
            down: AtomicBool::new(false),
            hang_up_when_spoken_to: AtomicBool::new(false),
            held: Mutex::default(),
            accepted: AtomicUsize::new(0),
            open: Mutex::default(),
            finished: AtomicBool::new(false),
        });
        let shared = state.clone();
        std::thread::spawn(move || {
            while !shared.finished.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
                if shared.down.load(Ordering::SeqCst) {
                    listener = None;
                    continue;
                }
                let listener = listener.get_or_insert_with(|| {
                    TcpListener::bind(("127.0.0.1", port)).expect("the port was taken meanwhile")
                });
                listener.set_nonblocking(true).unwrap();
                let Ok((near, _)) = listener.accept() else {
                    continue;
                };
                near.set_nonblocking(false).unwrap();
                shared.accepted.fetch_add(1, Ordering::SeqCst);
                let to = shared.to.load(Ordering::SeqCst);
                let far = TcpStream::connect(("127.0.0.1", to)).unwrap();
                let ends = [near.try_clone().unwrap(), far.try_clone().unwrap()];
                shared.open.lock().unwrap().extend(ends);
                let (from, back) = (near.try_clone().unwrap(), far.try_clone().unwrap());
                let (up, down) = (shared.clone(), shared.clone());
                std::thread::spawn(move || up.pass_on(from, far, true));
                std::thread::spawn(move || down.pass_on(back, near, false));
            }
        });
        Line { port, state }
    }

    fn accepted(&self) -> usize {
        self.state.accepted.load(Ordering::SeqCst)
    }

    /// Whether anything listens, once the change has taken effect.
    fn set_down(&self, down: bool) {
        self.state.down.store(down, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.state.finished.store(true, Ordering::SeqCst);
        self.state.cut();
    }
}

/// An sshd that takes our key, at the far end of a line.
struct Server {
    dir: PathBuf,
    sshd: std::process::Child,
    line: Line,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.sshd.kill();
        let _ = self.sshd.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Server {
    fn start(name: &str, conf: &str) -> Option<Server> {
        const SSHD: &str = "/usr/sbin/sshd";
        if !Path::new(SSHD).exists() {
            assert!(
                std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
                "{SSHD} is missing"
            );
            eprintln!("SKIPPED: {SSHD} is missing");
            return None;
        }
        let dir = std::env::temp_dir().join(format!("linecon-drop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        keygen(&dir.join("host"));
        keygen(&dir.join("id"));
        std::fs::copy(dir.join("id.pub"), dir.join("keys")).unwrap();
        let path = |name: &str| dir.join(name).to_str().unwrap().to_string();
        linecon_engine::convert_key(&path("id"), "", &path("id.ppk")).unwrap();
        let conf = format!("AuthorizedKeysFile {}\n{conf}", path("keys"));
        let (sshd, port) = start_sshd(&dir, sshd_ports(), &conf);
        Some(Server {
            dir,
            sshd,
            line: Line::new(port),
        })
    }

    fn settings(&self) -> Settings {
        let mut settings = Settings::ssh("127.0.0.1", self.line.port, &user());
        settings.algorithms(&AlgorithmPolicy::modern());
        settings
            .set("TryAgent", 0)
            .set("PublicKeyFile", self.dir.join("id.ppk").to_str().unwrap());
        settings
    }

    /// These settings, by way of this server.
    fn as_jump_for(&self, mut target: Settings) -> Settings {
        let jump = JumpHost {
            user: user(),
            host: "127.0.0.1".into(),
            port: self.line.port,
        };
        target.via_jump_host(&jump, &self.settings());
        target
    }

    /// Our key is refused from now on, and the user's password is asked for.
    fn forget_our_key(&self) {
        std::fs::write(self.dir.join("keys"), "").unwrap();
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("log")).unwrap()
    }
}

/// A server that takes a connection, says goodbye properly and closes.
fn server_that_sends_us_away() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.write_all(b"SSH-2.0-test\r\n");
            let mut version = [0];
            while matches!(stream.read(&mut version), Ok(1)) && version[0] != b'\n' {}
            let text = b"No more sessions";
            let mut body = vec![1u8]; // SSH_MSG_DISCONNECT
            body.extend(12u32.to_be_bytes()); // too many connections
            body.extend((text.len() as u32).to_be_bytes());
            body.extend(text);
            body.extend(0u32.to_be_bytes());
            let pad = 4 + (8 - (5 + body.len() + 4) % 8) % 8;
            let mut packet = ((1 + body.len() + pad) as u32).to_be_bytes().to_vec();
            packet.push(pad as u8);
            packet.extend(body);
            packet.extend(vec![0; pad]);
            let _ = stream.write_all(&packet);
            // Until the client has read it and gone.
            let _ = std::io::copy(&mut stream, &mut std::io::sink());
        }
    });
    port
}

struct Tab(std::cell::RefCell<Pane>);

impl Tab {
    fn open(settings: Settings, password: Option<&'static str>) -> Tab {
        Tab::open_with_log(settings, password, None)
    }

    fn open_with_log(
        settings: Settings,
        password: Option<&'static str>,
        log: Option<LogOptions>,
    ) -> Tab {
        let spec = PaneSpec {
            cert_store: None,
            key_passphrase: None,
            telnet_login: None,
            name: "sw1".into(),
            session_id: None,
            settings,
            policy: AlgorithmPolicy::modern(),
            log_at_start: log.is_some(),
            log,
            scrollback: 1000,
            encoding: linecon_config::Encoding::Utf8,
            copy_on_select: true,
            auto_reconnect: true,
            accept_weak: false,
            trust_new_host_keys: true,
            password: password.map(|p| {
                let lookup: crate::pane::PasswordLookup =
                    Arc::new(move || Some(Zeroizing::new(p.to_string())));
                lookup
            }),
        };
        Tab(Pane::new(spec, Arc::new(|| {})).into())
    }

    fn status(&self) -> Status {
        self.0.borrow().status()
    }

    fn screen(&self) -> String {
        let pane = self.0.borrow();
        let core = pane.shared.core.lock().unwrap();
        core.term.grid().display_iter().map(|cell| cell.c).collect()
    }

    /// Runs the pane as the window does until `done`.
    fn run_until(&self, what: &str, done: impl Fn() -> bool) {
        crate::test_wait::wait_for(
            PATIENCE,
            &|| {
                format!(
                    "{what}: {:?}, retry {:?}",
                    self.status(),
                    self.0.borrow().reconnect_at
                )
            },
            &|| {
                self.0.borrow_mut().tick_reconnect();
                done()
            },
        );
    }

    fn wait_for_login(&self, line: &Line, count: usize) {
        self.run_until("no login", || {
            line.accepted() == count && self.status() == Status::Live
        });
    }

    fn wait_for_password_prompt(&self) {
        self.run_until("no password prompt", || {
            let pane = self.0.borrow();
            let pending = pane.shared.pending.lock().unwrap();
            matches!(&*pending, Some(Pending::Prompt(p)) if p.fields[0].text.contains("assword"))
        });
    }

    /// Waits for the end, which has to say `reason`, and checks that the pane leaves it at that.
    fn stays_closed(&self, line: &Line, reason: Option<&str>) {
        crate::test_wait::wait_for(
            PATIENCE,
            &|| format!("still open: {:?}", self.status()),
            &|| matches!(self.status(), Status::Closed { .. }),
        );
        let Status::Closed { reason: said } = self.status() else {
            unreachable!()
        };
        match reason {
            Some(reason) => assert!(
                said.as_deref().is_some_and(|s| s.contains(reason)),
                "{said:?}"
            ),
            None => assert_eq!(said, None),
        }
        let before = line.accepted();
        let start = Instant::now();
        // The countdown shows at once if there is going to be one.
        while start.elapsed() < Duration::from_millis(300) {
            self.0.borrow_mut().tick_reconnect();
            assert!(self.0.borrow().reconnect_at.is_none(), "it will retry");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(line.accepted(), before);
    }
}

#[test]
fn an_ssh_connection_that_is_cut_logs_in_again() {
    let Some(server) = Server::start("cut", SHELL) else {
        return;
    };
    let tab = Tab::open(server.settings(), None);
    tab.wait_for_login(&server.line, 1);
    server.line.state.cut();
    tab.wait_for_login(&server.line, 2);
    // Each drop counts, not only the first.
    server.line.state.cut();
    tab.wait_for_login(&server.line, 3);
}

/// With a fixed file name that is replaced each time, connecting again by itself used to empty
/// the log of the connection that dropped.
#[test]
fn a_log_that_replaces_keeps_what_came_before_a_drop() {
    let Some(server) = Server::start("log", SHELL) else {
        return;
    };
    let options = LogOptions {
        dir: server.dir.join("logs"),
        name: "same".into(),
        append: false,
        raw: false,
        line_prefix: String::new(),
        on_connect: String::new(),
        on_disconnect: String::new(),
        rotate: LogRotate::Never,
        max_mb: 0,
        fields: LogFields::default(),
    };
    let file = options.dir.join("same.log");
    let tab = Tab::open_with_log(server.settings(), None, Some(options));
    let logged = || std::fs::read_to_string(&file).unwrap_or_default();
    let say = |text: &str| {
        tab.0.borrow().send(format!("{text}\r").as_bytes());
        tab.run_until("not logged", || logged().contains(text));
    };
    tab.wait_for_login(&server.line, 1);
    say("first");
    server.line.state.cut();
    tab.wait_for_login(&server.line, 2);
    say("second");
    assert!(logged().contains("first"), "{:?}", logged());

    // Attempts that fail leave it alone too.
    server.line.set_down(true);
    server.line.state.cut();
    tab.run_until(
        "not refused",
        || matches!(tab.status(), Status::Closed { reason: Some(r) } if r.contains("refused")),
    );
    server.line.set_down(false);
    tab.wait_for_login(&server.line, 3);
    say("third");
    let text = logged();
    let at = ["first", "second", "third"].map(|t| text.find(t));
    assert!(at.is_sorted() && at[0].is_some(), "{text:?}");

    // Connecting again by hand starts over, as the setting says.
    tab.0.borrow_mut().connect();
    tab.wait_for_login(&server.line, 4);
    say("fourth");
    assert!(!logged().contains("third"), "{:?}", logged());
    assert_eq!(
        std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
        1
    );
}

/// More than the engine reads in one go (20480 bytes) and less than in two, so that it reads
/// the end while packets from the second read are still waiting.
const TWO_READS: usize = 30_000;

/// PuTTY reports the end of a connection only once it has dealt with everything that came
/// before, so output with the end right behind it takes the engine through both at once.
#[test]
fn a_line_cut_right_behind_output_is_noticed() {
    // Each line in a packet of its own.
    let conf = "ForceCommand echo ready; read x; \
                while :; do echo some output; sleep 0.001; done\n";
    let Some(server) = Server::start("behind", conf) else {
        return;
    };
    let tab = Tab::open(server.settings(), None);
    tab.wait_for_login(&server.line, 1);
    // Until then the shell waits for answers of ours.
    tab.run_until("no shell", || tab.screen().contains("ready"));
    let state = &server.line.state;
    *state.held.lock().unwrap() = Some(Vec::new());
    tab.0.borrow().send(b"\r");
    let held = || state.held.lock().unwrap().as_ref().unwrap().len();
    tab.run_until("no output", || held() > TWO_READS);
    let _client = state.release_and_cut(TWO_READS);
    tab.wait_for_login(&server.line, 2);
}

/// A device that reboots refuses connections, or closes them, before it takes one again.
#[test]
fn ssh_keeps_trying_while_the_server_is_away() {
    let Some(server) = Server::start("away", SHELL) else {
        return;
    };
    let tab = Tab::open(server.settings(), None);
    tab.wait_for_login(&server.line, 1);
    server.line.set_down(true);
    server.line.state.cut();
    tab.run_until(
        "not refused",
        || matches!(tab.status(), Status::Closed { reason: Some(r) } if r.contains("refused")),
    );
    server
        .line
        .state
        .hang_up_when_spoken_to
        .store(true, Ordering::SeqCst);
    server.line.set_down(false);
    tab.run_until("not hung up on", || server.line.accepted() == 2);
    tab.run_until("not closed", || {
        matches!(tab.status(), Status::Closed { .. })
    });
    server
        .line
        .state
        .hang_up_when_spoken_to
        .store(false, Ordering::SeqCst);
    tab.wait_for_login(&server.line, 3);
}

#[test]
fn a_session_that_ends_with_a_status_stays_closed() {
    for status in [0, 3] {
        let conf = format!("ForceCommand echo ready; read x; exit {status}\n");
        let Some(server) = Server::start(&format!("exit{status}"), &conf) else {
            return;
        };
        let tab = Tab::open(server.settings(), None);
        tab.wait_for_login(&server.line, 1);
        tab.0.borrow().send(b"\r");
        tab.stays_closed(&server.line, None);
    }
}

/// Some devices close the session without saying how it ended. The user still typed `exit`.
#[test]
fn a_session_closed_without_a_status_stays_closed() {
    let line = Line::new(server_that_gives_no_exit_status());
    let mut settings = Settings::ssh("127.0.0.1", line.port, "me");
    settings.algorithms(&AlgorithmPolicy::modern());
    settings.set("TryAgent", 0);
    let tab = Tab::open(settings, None);
    tab.wait_for_login(&line, 1);
    tab.run_until("no shell", || tab.screen().contains("ready"));
    tab.0.borrow().send(b"\r");
    tab.stays_closed(&line, None);
}

/// Something the shell left running keeps the connection open after the exit status, and the
/// line goes before it is done.
#[test]
fn a_line_cut_after_the_exit_status_is_not_a_drop() {
    let conf = "ForceCommand echo ready; sleep 30 & exit 3\n";
    let Some(server) = Server::start("late", conf) else {
        return;
    };
    // On a terminal sshd would not wait for it.
    let mut settings = server.settings();
    settings.set("NoPTY", 1);
    let tab = Tab::open(settings, None);
    tab.wait_for_login(&server.line, 1);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(tab.status(), Status::Live);
    server.line.state.cut();
    tab.stays_closed(&server.line, Some("unexpectedly closed"));
}

#[test]
fn a_server_that_says_goodbye_is_left_alone() {
    let Some(server) = Server::start("goodbye", SHELL) else {
        return;
    };
    let tab = Tab::open(server.settings(), None);
    tab.wait_for_login(&server.line, 1);
    let to = server_that_sends_us_away();
    server.line.state.to.store(to, Ordering::SeqCst);
    server.line.state.cut();
    tab.run_until("no second try", || server.line.accepted() == 2);
    tab.stays_closed(&server.line, Some("Remote side sent disconnect message"));
}

/// A wrong password sent again and again locks the account.
#[test]
fn a_password_the_server_hangs_up_on_is_not_sent_again() {
    let Some(server) = Server::start("hangup", SHELL) else {
        return;
    };
    let tab = Tab::open(server.settings(), None);
    tab.wait_for_login(&server.line, 1);
    server.forget_our_key();
    server.line.state.cut();
    tab.wait_for_password_prompt();
    server
        .line
        .state
        .hang_up_when_spoken_to
        .store(true, Ordering::SeqCst);
    tab.0.borrow().answer_prompt(&["wrong"]);
    tab.stays_closed(&server.line, Some("unexpectedly closed"));
    assert_eq!(server.line.accepted(), 2);
}

#[test]
fn a_saved_password_that_is_refused_is_sent_once() {
    let Some(server) = Server::start("saved", SHELL) else {
        return;
    };
    let tab = Tab::open(server.settings(), Some("wrong"));
    tab.wait_for_login(&server.line, 1);
    server.forget_our_key();
    server.line.state.cut();
    // Asked for again, so the saved one was refused.
    tab.wait_for_password_prompt();
    server.line.state.cut();
    tab.stays_closed(&server.line, Some("unexpectedly closed"));
    assert_eq!(server.log().matches("Failed password").count(), 1);
}

#[test]
fn a_line_cut_at_a_changed_host_key_is_not_retried() {
    let Some(server) = Server::start("key", SHELL) else {
        return;
    };
    let Some(other) = Server::start("otherkey", SHELL) else {
        return;
    };
    let tab = Tab::open(server.settings(), None);
    tab.wait_for_login(&server.line, 1);
    let to = other.line.port;
    server.line.state.to.store(to, Ordering::SeqCst);
    server.line.state.cut();
    tab.run_until("no question", || {
        let pane = tab.0.borrow();
        let pending = pane.shared.pending.lock().unwrap();
        matches!(&*pending, Some(Pending::HostKey(key)) if !key.is_new_host())
    });
    server.line.state.cut();
    tab.stays_closed(&server.line, Some("unexpectedly closed"));
}

#[test]
fn a_changed_host_key_the_user_refuses_is_not_retried() {
    let Some(server) = Server::start("refuse", SHELL) else {
        return;
    };
    let Some(other) = Server::start("otherrefuse", SHELL) else {
        return;
    };
    let tab = Tab::open(server.settings(), None);
    tab.wait_for_login(&server.line, 1);
    let to = other.line.port;
    server.line.state.to.store(to, Ordering::SeqCst);
    server.line.state.cut();
    tab.run_until("no question", || {
        matches!(
            *tab.0.borrow().shared.pending.lock().unwrap(),
            Some(Pending::HostKey(_))
        )
    });
    tab.0.borrow().answer_hostkey(HostKeyVerdict::Reject);
    crate::test_wait::wait_for(PATIENCE, &|| "still open".into(), &|| {
        matches!(tab.status(), Status::Closed { .. })
    });
    let Status::Closed { reason } = tab.status() else {
        unreachable!()
    };
    tab.stays_closed(&server.line, reason.as_deref());
}

#[test]
fn a_cut_line_to_the_jump_host_or_beyond_it_logs_in_again() {
    let Some(jump) = Server::start("jump", SHELL) else {
        return;
    };
    let Some(server) = Server::start("beyond", SHELL) else {
        return;
    };
    let tab = Tab::open(jump.as_jump_for(server.settings()), None);
    tab.wait_for_login(&server.line, 1);
    jump.line.state.cut();
    tab.wait_for_login(&server.line, 2);
    // The jump host still answers, and says that the device is not there.
    server.line.set_down(true);
    server.line.state.cut();
    let tried = jump.line.accepted();
    tab.run_until("no try", || {
        jump.line.accepted() > tried
            && matches!(tab.status(), Status::Closed { reason: Some(r) } if r.contains("refused"))
    });
    server.line.set_down(false);
    tab.wait_for_login(&server.line, 3);
}

#[test]
fn a_jump_host_that_sends_us_away_is_left_alone() {
    let Some(jump) = Server::start("jumpbye", SHELL) else {
        return;
    };
    let Some(server) = Server::start("beyondbye", SHELL) else {
        return;
    };
    let tab = Tab::open(jump.as_jump_for(server.settings()), None);
    tab.wait_for_login(&server.line, 1);
    let to = server_that_sends_us_away();
    jump.line.state.to.store(to, Ordering::SeqCst);
    jump.line.state.cut();
    tab.run_until("no second try", || jump.line.accepted() == 2);
    tab.stays_closed(&jump.line, Some("Remote side sent disconnect message"));
}

#[test]
fn a_password_the_jump_host_hangs_up_on_is_not_sent_again() {
    let Some(jump) = Server::start("jumphangup", SHELL) else {
        return;
    };
    let Some(server) = Server::start("beyondhangup", SHELL) else {
        return;
    };
    let tab = Tab::open(jump.as_jump_for(server.settings()), None);
    tab.wait_for_login(&server.line, 1);
    jump.forget_our_key();
    jump.line.state.cut();
    tab.wait_for_password_prompt();
    jump.line
        .state
        .hang_up_when_spoken_to
        .store(true, Ordering::SeqCst);
    tab.0.borrow().answer_prompt(&["wrong"]);
    tab.stays_closed(&jump.line, Some("unexpectedly closed"));
    assert_eq!(jump.line.accepted(), 2);
}
