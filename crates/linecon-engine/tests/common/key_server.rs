//! A key file that is slow to arrive, stood in for by a named pipe, and a real sshd to log in to,
//! run as the current user on a loopback port.
#![allow(dead_code)]

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use linecon_engine::algorithms::AlgorithmPolicy;
use linecon_engine::settings::Settings;
use linecon_engine::{convert_key, Event, HostKeyVerdict, RecvError, Session};

pub const TIMEOUT: Duration = Duration::from_secs(20);
const SSHD: &str = "/usr/sbin/sshd";

/// A key file that keeps its reader waiting until `finish`.
pub struct SlowFile {
    pub path: PathBuf,
}

impl SlowFile {
    pub fn new(server: &Server, name: &str) -> SlowFile {
        let path = server.dir.join(name);
        let made = Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        SlowFile { path }
    }

    pub fn name(&self) -> String {
        self.path.to_str().unwrap().into()
    }

    /// Refused for as long as there is no reader.
    pub fn writer(&self) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&self.path)
    }

    /// Waits until something reads the file, which then waits for this writer.
    pub fn reader(&self) -> std::fs::File {
        let start = Instant::now();
        loop {
            match self.writer() {
                Ok(writer) => return writer,
                Err(e) => assert!(start.elapsed() < TIMEOUT, "nothing read the file: {e}"),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Lets the reader have the whole file, and anybody who reads it again.
    pub fn finish(&self, writer: std::fs::File, content: Vec<u8>) {
        let path = self.path.clone();
        std::thread::spawn(move || {
            let mut writer = Some(writer);
            while path.exists() {
                if let Some(mut writer) = writer.take() {
                    let _ = writer.write_all(&content);
                }
                std::thread::sleep(Duration::from_millis(100));
                writer = std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&path)
                    .ok();
            }
        });
    }
}

pub struct Server {
    pub dir: PathBuf,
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

fn keygen(args: &[&str]) {
    let made = Command::new("ssh-keygen").arg("-q").args(args).status();
    assert!(made.unwrap().success());
}

pub fn server(name: &str) -> Option<Server> {
    if !Path::new(SSHD).exists() {
        assert!(
            std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
            "{SSHD} is missing"
        );
        eprintln!("SKIPPED: {SSHD} is missing");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("linecon-keyfile-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_str().unwrap();
    for key in ["host", "id", "ca"] {
        keygen(&["-t", "ed25519", "-N", "", "-f", &format!("{d}/{key}")]);
    }
    let id = format!("{d}/id.pub");
    // Makes id-cert.pub. The server knows the key only by this certificate.
    keygen(&["-s", &format!("{d}/ca"), "-I", "test", "-n", &user(), &id]);
    let port = free_port();
    let conf = format!(
        "Port {port}\nListenAddress 127.0.0.1\nHostKey {d}/host\nAuthorizedKeysFile {d}/keys\n\
         TrustedUserCAKeys {d}/ca.pub\nStrictModes no\nUsePAM no\nPasswordAuthentication no\n\
         PidFile none\nForceCommand exec cat\n"
    );
    std::fs::write(dir.join("conf"), conf).unwrap();
    std::fs::copy(&id, dir.join("keys")).unwrap();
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

fn user() -> String {
    let id = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(id.stdout).unwrap().trim().to_string()
}

impl Server {
    pub fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().into()
    }

    pub fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.dir.join(name)).unwrap()
    }

    pub fn open(&self, key: &str, certificate: &str) -> Session {
        let mut settings = Settings::ssh("127.0.0.1", self.port, &user());
        settings.algorithms(&AlgorithmPolicy::legacy());
        settings
            .set("TryAgent", 0)
            .set("PublicKeyFile", key)
            .set("DetachedCertificate", certificate);
        Session::open(&settings).unwrap()
    }
}

/// Accepts the host key, so that the login gets as far as the key file.
pub fn accept_host_key(session: &Session) {
    let end = Instant::now() + TIMEOUT;
    while Instant::now() < end {
        if let Ok(Event::HostKey(_)) = session.recv_timeout(Duration::from_millis(100)) {
            session.answer_hostkey(HostKeyVerdict::AcceptOnce);
            return;
        }
    }
    panic!("no host key");
}

/// Reads events until `found` says so, and returns PuTTY's log up to there.
pub fn wait_for(
    session: &Session,
    what: &str,
    mut found: impl FnMut(&Event) -> bool,
) -> Vec<String> {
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

pub fn wait_for_log(session: &Session, needle: &str) -> Vec<String> {
    wait_for(
        session,
        needle,
        |event| matches!(event, Event::Log(line) if line.contains(needle)),
    )
}

pub fn wait_for_login(session: &Session) -> Vec<String> {
    wait_for(session, "a login", |event| matches!(event, Event::SendOk))
}
