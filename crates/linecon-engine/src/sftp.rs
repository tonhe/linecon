//! SFTP version 3 file requests, carried over a PuTTY session on the `sftp`
//! subsystem. Everything SSH stays in PuTTY: this only frames file operations.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use crate::settings::Settings;
use crate::{Event, HostKeyPrompt, HostKeyVerdict, Prompt, RecvError, Session};

const FXP_INIT: u8 = 1;
const FXP_VERSION: u8 = 2;
const FXP_OPEN: u8 = 3;
const FXP_CLOSE: u8 = 4;
const FXP_READ: u8 = 5;
const FXP_WRITE: u8 = 6;
const FXP_OPENDIR: u8 = 11;
const FXP_READDIR: u8 = 12;
const FXP_REMOVE: u8 = 13;
const FXP_MKDIR: u8 = 14;
const FXP_RMDIR: u8 = 15;
const FXP_REALPATH: u8 = 16;
const FXP_LSTAT: u8 = 7;
const FXP_STAT: u8 = 17;
const FXP_RENAME: u8 = 18;
const FXP_STATUS: u8 = 101;
const FXP_HANDLE: u8 = 102;
const FXP_DATA: u8 = 103;
const FXP_NAME: u8 = 104;
const FXP_ATTRS: u8 = 105;

const STATUS_OK: u32 = 0;
const STATUS_EOF: u32 = 1;

const OPEN_READ: u32 = 1;
const OPEN_WRITE: u32 = 2;
const OPEN_CREATE: u32 = 8;
const OPEN_TRUNCATE: u32 = 0x10;

const ATTR_SIZE: u32 = 1;
const ATTR_UIDGID: u32 = 2;
const ATTR_PERMISSIONS: u32 = 4;
const ATTR_ACMODTIME: u32 = 8;
const ATTR_EXTENDED: u32 = 0x8000_0000;

/// Largest packet accepted from a server. Bounds what a hostile one can allocate.
const MAX_PACKET: usize = 1024 * 1024;
/// The most entries one folder listing holds, so a hostile server cannot fill memory.
const MAX_ENTRIES: usize = 100_000;
/// Reads in a row that return neither names nor the end of the folder.
const MAX_EMPTY_READS: usize = 16;
const CHUNK: usize = 32 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attrs {
    pub size: Option<u64>,
    pub permissions: Option<u32>,
    pub modified: Option<u32>,
}

impl Attrs {
    pub fn is_dir(&self) -> bool {
        self.permissions.is_some_and(|p| p & 0o170000 == 0o040000)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub attrs: Attrs,
}

fn bad(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("bad SFTP reply: {what}"),
    )
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.0.len() < n {
            return Err(bad("truncated"));
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn u32(&mut self) -> io::Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> io::Result<u64> {
        Ok((u64::from(self.u32()?) << 32) | u64::from(self.u32()?))
    }

    fn bytes(&mut self) -> io::Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    fn string(&mut self) -> io::Result<String> {
        Ok(String::from_utf8_lossy(self.bytes()?).into_owned())
    }

    fn attrs(&mut self) -> io::Result<Attrs> {
        let flags = self.u32()?;
        let mut attrs = Attrs::default();
        if flags & ATTR_SIZE != 0 {
            attrs.size = Some(self.u64()?);
        }
        if flags & ATTR_UIDGID != 0 {
            self.take(8)?;
        }
        if flags & ATTR_PERMISSIONS != 0 {
            attrs.permissions = Some(self.u32()?);
        }
        if flags & ATTR_ACMODTIME != 0 {
            self.u32()?;
            attrs.modified = Some(self.u32()?);
        }
        if flags & ATTR_EXTENDED != 0 {
            for _ in 0..self.u32()? {
                self.bytes()?;
                self.bytes()?;
            }
        }
        Ok(attrs)
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend(v.to_be_bytes());
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_u32(out, b.len() as u32);
    out.extend(b);
}

/// Reads a directory's names. A server could send names forever, or answer each read
/// with neither names nor an end, so both are limited.
fn collect_names(
    mut next_reply: impl FnMut() -> io::Result<(u8, Vec<u8>)>,
) -> io::Result<Vec<DirEntry>> {
    let mut entries = Vec::new();
    let mut empty_replies = 0;
    loop {
        let (reply, body) = next_reply()?;
        if reply == FXP_STATUS {
            if status_code(&body)? == STATUS_EOF {
                return Ok(entries);
            }
            check_status(reply, &body)?;
            empty_replies += 1;
            if empty_replies > MAX_EMPTY_READS {
                return Err(bad("the server never finished listing this folder"));
            }
            continue;
        }
        if reply != FXP_NAME {
            return Err(bad("expected names"));
        }
        let mut reader = Reader(&body);
        for _ in 0..reader.u32()? {
            let name = reader.string()?;
            let _long_name = reader.bytes()?;
            let attrs = reader.attrs()?;
            if name != "." && name != ".." {
                if entries.len() == MAX_ENTRIES {
                    return Err(io::Error::other(format!(
                        "this folder has more than {MAX_ENTRIES} entries, more than \
                         linecon0 lists"
                    )));
                }
                entries.push(DirEntry { name, attrs });
            }
        }
    }
}

/// PuTTY's words for a server that turned the SFTP subsystem down are about shells, which
/// means nothing to someone opening a file browser.
fn explain_refusal(reason: String) -> String {
    if reason.contains("refused to start a shell/command") {
        NO_SFTP.to_string()
    } else {
        reason
    }
}

/// What a server without SFTP is reported as.
pub const NO_SFTP: &str = "this device does not offer SFTP file transfer";

/// Pulls complete packets out of the byte stream from the server.
#[derive(Default)]
struct Framer(Vec<u8>);

impl Framer {
    fn feed(&mut self, data: &[u8]) {
        self.0.extend(data);
    }

    /// The next packet's type and body, if a whole one has arrived.
    fn next(&mut self) -> io::Result<Option<(u8, Vec<u8>)>> {
        if self.0.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.0[0], self.0[1], self.0[2], self.0[3]]) as usize;
        if !(1..=MAX_PACKET).contains(&len) {
            return Err(bad("implausible packet length"));
        }
        if self.0.len() < 4 + len {
            return Ok(None);
        }
        let kind = self.0[4];
        let body = self.0[5..4 + len].to_vec();
        self.0.drain(..4 + len);
        Ok(Some((kind, body)))
    }
}

/// Answers the questions a connection can ask. `ended` says whether the connection is over, which
/// leaves nothing to answer. An `Auth` that waits for the user has to ask it now and then, as
/// nothing else looks at the connection meanwhile.
pub trait Auth {
    fn host_key(
        &mut self,
        prompt: &HostKeyPrompt,
        ended: &mut dyn FnMut() -> bool,
    ) -> HostKeyVerdict;
    fn prompt(&mut self, prompt: &Prompt, ended: &mut dyn FnMut() -> bool) -> Option<Vec<String>>;
    fn weak_crypto(&mut self, description: &str) -> bool;
}

/// A file name as text on screen: a new line, a tab or any other control character shows
/// as a mark (`\n`, `\t`), so a name stays on one line and cannot pass for the text
/// around it.
pub fn printable(name: &str) -> std::borrow::Cow<'_, str> {
    if !name.contains(char::is_control) {
        return name.into();
    }
    name.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect::<String>()
        .into()
}

/// An upload that failed and left a file behind that may not be whole. It is the inner
/// error of the `io::Error` that `upload` returns.
#[derive(Debug)]
pub struct PartialUpload {
    /// What stopped the upload.
    pub why: String,
    name: String,
    /// Every byte was accepted, and only closing the file failed.
    all_sent: bool,
}

impl PartialUpload {
    /// The state the file on the device is in.
    pub fn left(&self) -> String {
        let is = if self.all_sent { "may be" } else { "is now" };
        format!("{} on the device {is} incomplete", printable(&self.name))
    }
}

impl std::fmt::Display for PartialUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}. {}", self.why, self.left())
    }
}

impl std::error::Error for PartialUpload {}

/// An open SFTP connection. All calls block, so use it from its own thread.
pub struct Sftp {
    session: Session,
    /// Events that arrived during a question, still to be handled.
    held: VecDeque<Event>,
    framer: Framer,
    next_id: u32,
    /// Why the connection can no longer be used, once that is so.
    lost: Option<String>,
}

impl Sftp {
    /// Connects using ordinary session settings plus the `sftp` subsystem.
    pub fn connect(settings: &Settings, auth: &mut dyn Auth) -> io::Result<Self> {
        let mut settings = settings.clone();
        settings
            .set("Protocol", "ssh")
            .set("RemoteCommand", "sftp")
            .set("Linecon.Subsystem", 1)
            .set("NoPTY", 1);
        // PuTTY would look the name up on the thread every session shares, and wait there.
        if let Some((host, port)) = settings.name_to_look_up() {
            #[cfg(feature = "test-hooks")]
            if crate::own_servers::look_up_refused(&host) {
                return Err(crate::own_servers::error(&host));
            }
            std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), port))
                .map_err(|e| io::Error::new(e.kind(), format!("could not look up {host}: {e}")))?;
        }
        let session = Session::open(&settings).map_err(|e| io::Error::other(e.to_string()))?;
        let mut sftp = Self {
            session,
            held: VecDeque::new(),
            framer: Framer::default(),
            next_id: 1,
            lost: None,
        };
        sftp.wait_ready(auth)?;
        let mut init = Vec::new();
        put_u32(&mut init, 3);
        sftp.send_packet(FXP_INIT, &init);
        let (kind, _) = sftp.read_packet()?;
        if kind != FXP_VERSION {
            return Err(bad("no version reply"));
        }
        Ok(sftp)
    }

    /// Whether the connection is over. The events read to find out are kept for `next_event`.
    fn ended(&mut self) -> bool {
        loop {
            match self.session.try_recv() {
                Ok(event) => self.held.push_back(event),
                Err(RecvError::Timeout) => break,
                Err(RecvError::Disconnected) => return true,
            }
        }
        self.held
            .iter()
            .any(|event| matches!(event, Event::Closed { .. }))
    }

    fn next_event(&mut self) -> Result<Event, RecvError> {
        match self.held.pop_front() {
            Some(event) => Ok(event),
            None => self.session.recv_timeout(TIMEOUT),
        }
    }

    fn wait_ready(&mut self, auth: &mut dyn Auth) -> io::Result<()> {
        let mut failure = None;
        loop {
            match self.next_event() {
                Ok(Event::HostKey(prompt)) => {
                    let verdict = auth.host_key(&prompt, &mut || self.ended());
                    self.session.answer_hostkey(verdict);
                }
                Ok(Event::WeakCrypto { description }) => {
                    let accept = auth.weak_crypto(&description);
                    if !accept {
                        failure = Some(description);
                    }
                    self.session.answer_weak(accept);
                }
                Ok(Event::Prompt(prompt)) => match auth.prompt(&prompt, &mut || self.ended()) {
                    Some(answers) => {
                        let answers: Vec<&str> = answers.iter().map(String::as_str).collect();
                        self.session.answer_prompt(&answers);
                    }
                    None => self.session.cancel_prompt(),
                },
                Ok(Event::SendOk) => return Ok(()),
                Ok(Event::Fatal(reason)) => {
                    failure.get_or_insert(reason);
                }
                Ok(Event::Closed { reason, .. }) => {
                    let reason = failure.or(reason).unwrap_or_else(|| {
                        "the server closed the connection; it may not offer SFTP".to_string()
                    });
                    return Err(io::Error::other(explain_refusal(reason)));
                }
                Ok(_) => {}
                Err(RecvError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "connecting timed out",
                    ));
                }
                Err(RecvError::Disconnected) => return Err(io::Error::other("engine stopped")),
            }
        }
    }

    fn send_packet(&self, kind: u8, body: &[u8]) {
        let mut packet = Vec::with_capacity(body.len() + 5);
        put_u32(&mut packet, body.len() as u32 + 1);
        packet.push(kind);
        packet.extend(body);
        self.session.send(&packet);
    }

    /// Why the connection can no longer be used: it closed, stopped answering or
    /// answered out of turn. Every later request fails, so a new `Sftp` is needed.
    pub fn lost(&self) -> Option<&str> {
        self.lost.as_deref()
    }

    fn read_packet(&mut self) -> io::Result<(u8, Vec<u8>)> {
        let packet = self.next_packet();
        if let Err(e) = &packet {
            self.lost = Some(e.to_string());
        }
        packet
    }

    fn next_packet(&mut self) -> io::Result<(u8, Vec<u8>)> {
        loop {
            if let Some(packet) = self.framer.next()? {
                return Ok(packet);
            }
            match self.next_event() {
                Ok(Event::Output {
                    data,
                    stderr: false,
                }) => self.framer.feed(&data),
                Ok(Event::Closed { reason, .. }) => {
                    let reason = reason.unwrap_or_else(|| {
                        // Before the first request, a server without SFTP is the likely cause.
                        if self.next_id == 1 {
                            "the server closed the connection; it may not offer SFTP".to_string()
                        } else {
                            "the server closed the connection".to_string()
                        }
                    });
                    return Err(io::Error::new(io::ErrorKind::ConnectionAborted, reason));
                }
                Ok(_) => {}
                Err(RecvError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the server stopped answering",
                    ));
                }
                Err(RecvError::Disconnected) => return Err(io::Error::other("engine stopped")),
            }
        }
    }

    /// Sends a request and returns the reply matching its id.
    fn request(&mut self, kind: u8, build: impl FnOnce(&mut Vec<u8>)) -> io::Result<(u8, Vec<u8>)> {
        if let Some(reason) = &self.lost {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                reason.clone(),
            ));
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let mut body = Vec::new();
        put_u32(&mut body, id);
        build(&mut body);
        self.send_packet(kind, &body);
        let (reply, body) = self.read_packet()?;
        let mut reader = Reader(&body);
        let answered = reader.u32().and_then(|got| {
            if got == id {
                Ok(())
            } else {
                Err(bad("reply to the wrong request"))
            }
        });
        if let Err(e) = answered {
            self.lost = Some(e.to_string());
            return Err(e);
        }
        let rest = reader.0.to_vec();
        Ok((reply, rest))
    }

    /// Turns a status reply into a result, for requests that only return status.
    fn expect_ok(&mut self, kind: u8, build: impl FnOnce(&mut Vec<u8>)) -> io::Result<()> {
        let (reply, body) = self.request(kind, build)?;
        check_status(reply, &body)
    }

    fn handle(&mut self, kind: u8, build: impl FnOnce(&mut Vec<u8>)) -> io::Result<Vec<u8>> {
        let (reply, body) = self.request(kind, build)?;
        if reply != FXP_HANDLE {
            check_status(reply, &body)?;
            return Err(bad("expected a handle"));
        }
        Ok(Reader(&body).bytes()?.to_vec())
    }

    fn close_handle(&mut self, handle: &[u8]) -> io::Result<()> {
        self.expect_ok(FXP_CLOSE, |b| put_bytes(b, handle))
    }

    /// Resolves a path, such as `.` for the home directory.
    pub fn real_path(&mut self, path: &str) -> io::Result<String> {
        let (reply, body) = self.request(FXP_REALPATH, |b| put_bytes(b, path.as_bytes()))?;
        if reply != FXP_NAME {
            check_status(reply, &body)?;
            return Err(bad("expected a name"));
        }
        let mut reader = Reader(&body);
        if reader.u32()? == 0 {
            return Err(bad("no name returned"));
        }
        reader.string()
    }

    pub fn stat(&mut self, path: &str) -> io::Result<Attrs> {
        self.attrs(FXP_STAT, path)
    }

    /// Like `stat`, but a link is looked at rather than followed.
    fn lstat(&mut self, path: &str) -> io::Result<Attrs> {
        self.attrs(FXP_LSTAT, path)
    }

    fn attrs(&mut self, kind: u8, path: &str) -> io::Result<Attrs> {
        let (reply, body) = self.request(kind, |b| put_bytes(b, path.as_bytes()))?;
        if reply != FXP_ATTRS {
            check_status(reply, &body)?;
            return Err(bad("expected attributes"));
        }
        Reader(&body).attrs()
    }

    /// Lists a directory, folders first, without `.` and `..`.
    pub fn list(&mut self, path: &str) -> io::Result<Vec<DirEntry>> {
        let handle = self.handle(FXP_OPENDIR, |b| put_bytes(b, path.as_bytes()))?;
        let listed = collect_names(|| self.request(FXP_READDIR, |b| put_bytes(b, &handle)));
        // The handle is closed whatever happened, or the server keeps it open.
        let closed = self.close_handle(&handle);
        let mut entries = listed?;
        closed?;
        entries.sort_by(|a, b| {
            b.attrs
                .is_dir()
                .cmp(&a.attrs.is_dir())
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(entries)
    }

    /// Reads a remote file. `sink` gets each chunk and returns false to cancel.
    pub fn download(
        &mut self,
        path: &str,
        sink: &mut dyn FnMut(&[u8]) -> io::Result<bool>,
    ) -> io::Result<u64> {
        let handle = self.handle(FXP_OPEN, |b| {
            put_bytes(b, path.as_bytes());
            put_u32(b, OPEN_READ);
            put_u32(b, 0);
        })?;
        let mut offset = 0u64;
        let result = loop {
            let at = offset;
            let (reply, body) = self.request(FXP_READ, |b| {
                put_bytes(b, &handle);
                b.extend(at.to_be_bytes());
                put_u32(b, CHUNK as u32);
            })?;
            match reply {
                FXP_DATA => {
                    let data = Reader(&body).bytes()?;
                    offset += data.len() as u64;
                    match sink(data) {
                        Ok(true) => {}
                        Ok(false) => {
                            break Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                        }
                        Err(e) => break Err(e),
                    }
                }
                FXP_STATUS if status_code(&body)? == STATUS_EOF => break Ok(offset),
                _ => {
                    break match check_status(reply, &body) {
                        Err(e) => Err(e),
                        Ok(()) => Err(bad("expected data")),
                    };
                }
            }
        };
        let closed = self.close_handle(&handle);
        let total = result?;
        closed?;
        Ok(total)
    }

    /// Writes a remote file, replacing any existing one. `source` fills the buffer
    /// and returns how much it wrote, 0 at the end, or `None` to cancel.
    ///
    /// An upload that stops part way does not leave a new file behind. One that was
    /// replacing a file is not deleted: the error says it is incomplete.
    pub fn upload(
        &mut self,
        path: &str,
        source: &mut dyn FnMut(&mut [u8]) -> io::Result<Option<usize>>,
    ) -> io::Result<u64> {
        // Only a server that says there is no such file makes it safe to delete later.
        let new = matches!(self.lstat(path), Err(e) if e.kind() == io::ErrorKind::NotFound);
        let handle = self.handle(FXP_OPEN, |b| {
            put_bytes(b, path.as_bytes());
            put_u32(b, OPEN_WRITE | OPEN_CREATE | OPEN_TRUNCATE);
            put_u32(b, 0);
        })?;
        let mut buf = vec![0u8; CHUNK];
        let mut offset = 0u64;
        let result = loop {
            let n = match source(&mut buf) {
                Ok(Some(0)) => break Ok(offset),
                Ok(Some(n)) => n,
                Ok(None) => break Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled")),
                Err(e) => break Err(e),
            };
            let at = offset;
            let data = &buf[..n];
            let written = self.expect_ok(FXP_WRITE, |b| {
                put_bytes(b, &handle);
                b.extend(at.to_be_bytes());
                put_bytes(b, data);
            });
            if let Err(e) = written {
                break Err(e);
            }
            offset += n as u64;
        };
        let closed = self.close_handle(&handle);
        let (error, all_sent) = match (result, closed) {
            (Ok(total), Ok(())) => return Ok(total),
            (Ok(_), Err(e)) => (e, true),
            (Err(e), _) => (e, false),
        };
        if new && self.remove_file(path).is_ok() {
            return Err(error);
        }
        let why = if error.kind() == io::ErrorKind::Interrupted {
            "Upload cancelled".to_string()
        } else {
            error.to_string()
        };
        Err(io::Error::other(PartialUpload {
            why,
            name: path.rsplit('/').next().unwrap_or(path).to_string(),
            all_sent,
        }))
    }

    pub fn mkdir(&mut self, path: &str) -> io::Result<()> {
        self.expect_ok(FXP_MKDIR, |b| {
            put_bytes(b, path.as_bytes());
            put_u32(b, 0);
        })
    }

    pub fn remove_file(&mut self, path: &str) -> io::Result<()> {
        self.expect_ok(FXP_REMOVE, |b| put_bytes(b, path.as_bytes()))
    }

    pub fn remove_dir(&mut self, path: &str) -> io::Result<()> {
        self.expect_ok(FXP_RMDIR, |b| put_bytes(b, path.as_bytes()))
    }

    pub fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        self.expect_ok(FXP_RENAME, |b| {
            put_bytes(b, from.as_bytes());
            put_bytes(b, to.as_bytes());
        })
    }
}

fn status_code(body: &[u8]) -> io::Result<u32> {
    Reader(body).u32()
}

fn check_status(kind: u8, body: &[u8]) -> io::Result<()> {
    if kind != FXP_STATUS {
        return Err(bad("expected a status"));
    }
    let mut reader = Reader(body);
    let code = reader.u32()?;
    if code == STATUS_OK {
        return Ok(());
    }
    let message = reader.string().unwrap_or_default();
    let message = if message.is_empty() {
        format!("SFTP error {code}")
    } else {
        message
    };
    let kind = match code {
        2 => io::ErrorKind::NotFound,
        3 => io::ErrorKind::PermissionDenied,
        _ => io::ErrorKind::Other,
    };
    Err(io::Error::new(kind, message))
}

/// Joins a remote path. SFTP paths always use forward slashes.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// The parent of a remote path.
pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) | None => "/".to_string(),
        Some((head, _)) => head.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, body.len() as u32 + 1);
        out.push(kind);
        out.extend(body);
        out
    }

    #[test]
    fn framer_handles_split_and_joined_packets() {
        let mut framer = Framer::default();
        let mut stream = packet(FXP_STATUS, b"abc");
        stream.extend(packet(FXP_DATA, b"de"));
        framer.feed(&stream[..3]);
        assert!(framer.next().unwrap().is_none());
        framer.feed(&stream[3..]);
        assert_eq!(framer.next().unwrap(), Some((FXP_STATUS, b"abc".to_vec())));
        assert_eq!(framer.next().unwrap(), Some((FXP_DATA, b"de".to_vec())));
        assert!(framer.next().unwrap().is_none());
    }

    fn names(count: u32, prefix: &str) -> Vec<u8> {
        let mut body = Vec::new();
        put_u32(&mut body, count);
        for n in 0..count {
            put_bytes(&mut body, format!("{prefix}{n}").as_bytes());
            put_bytes(&mut body, b"");
            put_u32(&mut body, 0);
        }
        body
    }

    fn status(code: u32) -> Vec<u8> {
        let mut body = Vec::new();
        put_u32(&mut body, code);
        body
    }

    #[test]
    fn a_listing_ends_at_the_servers_end() {
        let mut replies = vec![
            (FXP_NAME, names(2, "a")),
            (FXP_NAME, names(1, "b")),
            (FXP_STATUS, status(STATUS_EOF)),
        ]
        .into_iter();
        let entries = collect_names(|| Ok(replies.next().unwrap())).unwrap();
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn a_server_listing_forever_is_cut_off() {
        let mut sent = 0;
        let result = collect_names(|| {
            sent += 1;
            assert!(sent < 1000, "still reading");
            Ok((FXP_NAME, names(500, "f")))
        });
        let error = result.unwrap_err().to_string();
        assert!(error.contains("100000 entries"), "{error}");
    }

    #[test]
    fn a_server_that_never_finishes_is_cut_off() {
        let mut sent = 0;
        let result = collect_names(|| {
            sent += 1;
            assert!(sent < 1000, "still reading");
            Ok((FXP_STATUS, status(0)))
        });
        assert!(result.is_err());
        assert!(sent <= MAX_EMPTY_READS + 1);
    }

    #[test]
    fn hostile_lengths_are_refused() {
        for len in [0u32, u32::MAX, (MAX_PACKET + 1) as u32] {
            let mut framer = Framer::default();
            framer.feed(&len.to_be_bytes());
            assert!(framer.next().is_err(), "accepted {len}");
        }
        // A string claiming more bytes than exist must fail, not panic.
        let mut body = Vec::new();
        put_u32(&mut body, 1000);
        body.extend(b"short");
        assert!(Reader(&body).bytes().is_err());
        assert!(Reader(&[1, 2]).u32().is_err());
    }

    #[test]
    fn decodes_attributes() {
        let mut body = Vec::new();
        put_u32(
            &mut body,
            ATTR_SIZE | ATTR_UIDGID | ATTR_PERMISSIONS | ATTR_ACMODTIME | ATTR_EXTENDED,
        );
        body.extend(4096u64.to_be_bytes());
        body.extend([0u8; 8]);
        put_u32(&mut body, 0o040755);
        put_u32(&mut body, 1);
        put_u32(&mut body, 2);
        put_u32(&mut body, 1);
        put_bytes(&mut body, b"k");
        put_bytes(&mut body, b"v");
        let attrs = Reader(&body).attrs().unwrap();
        assert_eq!(attrs.size, Some(4096));
        assert_eq!(attrs.modified, Some(2));
        assert!(attrs.is_dir());
        assert!(!Attrs {
            permissions: Some(0o100644),
            ..Default::default()
        }
        .is_dir());
        assert!(!Attrs::default().is_dir());
    }

    #[test]
    fn status_maps_to_errors() {
        let status = |code: u32, message: &str| {
            let mut body = Vec::new();
            put_u32(&mut body, code);
            put_bytes(&mut body, message.as_bytes());
            body
        };
        assert!(check_status(FXP_STATUS, &status(0, "")).is_ok());
        let e = check_status(FXP_STATUS, &status(2, "No such file")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert_eq!(e.to_string(), "No such file");
        assert_eq!(
            check_status(FXP_STATUS, &status(3, "")).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(check_status(FXP_DATA, &[]).is_err());
    }

    #[test]
    fn remote_paths() {
        assert_eq!(join("/home/lab", "a"), "/home/lab/a");
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(parent("/home/lab"), "/home");
        assert_eq!(parent("/home"), "/");
        assert_eq!(parent("/"), "/");
    }
}
