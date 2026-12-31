//! Session logging: what the device sent, as text or as it arrived, with optional stamps.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use linecon_config::LogRotate;
use time::OffsetDateTime;

pub fn now() -> OffsetDateTime {
    OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc())
}

/// Keeps a session name safe to use as a file name on every platform.
pub fn safe_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.replace('.', "_");
    if clean.is_empty() {
        "session".to_string()
    } else {
        clean
    }
}

/// Windows treats some names as devices in any folder, with or without an extension
/// (`COM1.log` is the serial port, `NUL.log` goes nowhere). Such a name gets an underscore in
/// front, on every platform, as session files travel between them.
fn not_a_device(part: String) -> String {
    if crate::device_names::is_windows_device(&part) {
        format!("_{part}")
    } else {
        part
    }
}

/// What the `%` fields in a log's name and lines stand for.
#[derive(Clone, Debug, Default)]
pub struct LogFields {
    pub session: String,
    pub host: String,
    pub port: String,
    pub user: String,
    /// The folders it is saved in, outermost first, joined with `/`.
    pub folder: String,
}

/// How a session is logged. Built from the resolved settings.
#[derive(Clone, Debug)]
pub struct LogOptions {
    pub dir: PathBuf,
    pub name: String,
    pub append: bool,
    pub raw: bool,
    pub line_prefix: String,
    pub on_connect: String,
    pub on_disconnect: String,
    pub rotate: LogRotate,
    pub max_mb: u32,
    pub fields: LogFields,
}

/// The fields offered in the settings, for listing beside them: the token and what it stands for.
pub const FIELDS: [(&str, &str); 12] = [
    ("%S", "session"),
    ("%H", "host"),
    ("%P", "port"),
    ("%U", "user"),
    ("%F", "folder"),
    ("%Y", "year"),
    ("%M", "month"),
    ("%D", "day"),
    ("%h", "hour"),
    ("%m", "minute"),
    ("%s", "second"),
    ("%t", "milliseconds"),
];

/// The file name a pattern makes for a made-up session at a fixed time, for showing under
/// the field. It goes through the same code as a real log, so it cannot disagree.
pub fn example_log_name(pattern: &str) -> String {
    let options = LogOptions {
        dir: PathBuf::new(),
        name: pattern.to_string(),
        append: false,
        raw: false,
        line_prefix: String::new(),
        on_connect: String::new(),
        on_disconnect: String::new(),
        rotate: LogRotate::default(),
        max_mb: 0,
        fields: LogFields {
            session: "core-sw1".into(),
            host: "10.0.0.1".into(),
            port: "22".into(),
            user: "admin".into(),
            folder: "lab/core".into(),
        },
    };
    let at = time::macros::datetime!(2026-03-02 14:05:09.250 UTC);
    log_path(&options, at).to_string_lossy().replace('\\', "/")
}

/// Fills in the fields. `clean` makes each value safe as part of a file name.
pub fn expand(template: &str, fields: &LogFields, at: OffsetDateTime, clean: bool) -> String {
    let value = |text: &str| {
        if clean {
            safe_name(text)
        } else {
            text.to_string()
        }
    };
    let mut out = String::new();
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('S') => out.push_str(&value(&fields.session)),
            Some('H') => out.push_str(&value(&fields.host)),
            Some('P') => out.push_str(&value(&fields.port)),
            Some('U') => out.push_str(&value(&fields.user)),
            Some('F') if clean => {
                let parts: Vec<String> = fields
                    .folder
                    .split('/')
                    .filter(|p| !p.trim().is_empty())
                    .map(safe_name)
                    .collect();
                out.push_str(&parts.join("_"));
            }
            Some('F') => out.push_str(&fields.folder),
            Some('Y') => out.push_str(&format!("{:04}", at.year())),
            Some('M') => out.push_str(&format!("{:02}", u8::from(at.month()))),
            Some('D') => out.push_str(&format!("{:02}", at.day())),
            Some('h') => out.push_str(&format!("{:02}", at.hour())),
            Some('m') => out.push_str(&format!("{:02}", at.minute())),
            Some('s') => out.push_str(&format!("{:02}", at.second())),
            Some('t') => out.push_str(&format!("{:03}", at.millisecond())),
            Some('%') => out.push('%'),
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

/// Where a log goes. A `/` in the name makes folders inside the log folder, and nothing
/// in the name can climb out of it.
pub fn log_path(options: &LogOptions, at: OffsetDateTime) -> PathBuf {
    let name = expand(&options.name, &options.fields, at, true);
    let parts: Vec<String> = name
        .split(['/', '\\'])
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .map(|p| {
            p.chars()
                .map(|c| {
                    if c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                        '_'
                    } else {
                        c
                    }
                })
                .collect::<String>()
                .trim_start_matches('.')
                .to_string()
        })
        .map(not_a_device)
        .filter(|p| !p.is_empty())
        .collect();
    let mut path = options.dir.clone();
    if parts.is_empty() {
        path.push(not_a_device(safe_name(&options.fields.session)));
    }
    for part in &parts {
        path.push(part);
    }
    // A log is only ever a .log or .txt file; any other name gets .log added.
    let has_extension = path.extension().is_some_and(|e| {
        let e = e.to_string_lossy();
        e.eq_ignore_ascii_case("log") || e.eq_ignore_ascii_case("txt")
    });
    if !has_extension {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        path.set_file_name(format!("{name}.log"));
    }
    path
}

/// The longest line, in characters, the cleaner builds. A longer one is written out as
/// it is, and a device cannot move the cursor past it.
const MAX_LINE: usize = 4096;

/// More than a cursor move or a colour needs; the rest of a longer sequence is dropped.
const MAX_PARAMS: usize = 64;

/// The longest string sequence (a title, say) skipped before the text after it is kept.
const MAX_STRING: usize = 4096;

/// Turns terminal output into the text it shows: escape sequences go, a carriage return
/// goes back to the start of the line, backspace steps back, and erasing to the end of the
/// line erases. A pager's `--More--` and its rubbing out leave nothing behind.
#[derive(Default)]
struct Cleaner {
    line: Vec<char>,
    col: usize,
    state: EscState,
    params: String,
    string_len: usize,
    utf8: Vec<u8>,
}

#[derive(Default, PartialEq)]
enum EscState {
    #[default]
    Text,
    Esc,
    Csi,
    /// An OSC or similar string, to BEL or ESC \.
    Str,
    StrEsc,
    /// ESC and an intermediate byte, waiting for the final one.
    Intermediate,
}

impl Cleaner {
    /// Feeds bytes, calling `line` with each finished line.
    fn feed(&mut self, data: &[u8], line: &mut dyn FnMut(String)) {
        for &b in data {
            match self.state {
                EscState::Esc => {
                    self.state = self.after_esc(b);
                    continue;
                }
                EscState::Intermediate => {
                    if !(0x20..=0x2f).contains(&b) {
                        self.state = EscState::Text;
                    }
                    continue;
                }
                EscState::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        self.state = EscState::Text;
                        self.csi(b);
                    } else if b == 0x1b {
                        self.state = EscState::Esc;
                    } else if self.params.len() < MAX_PARAMS {
                        self.params.push(b as char);
                    }
                    continue;
                }
                EscState::Str => {
                    self.string_len += 1;
                    match b {
                        0x07 | 0x18 | 0x1a => self.state = EscState::Text,
                        0x1b => self.state = EscState::StrEsc,
                        _ if self.string_len > MAX_STRING => self.state = EscState::Text,
                        _ => {}
                    }
                    continue;
                }
                EscState::StrEsc => {
                    // `ESC \` ends the string. Any other ESC starts a new sequence, as in
                    // the terminal.
                    self.state = if b == b'\\' {
                        EscState::Text
                    } else {
                        self.after_esc(b)
                    };
                    continue;
                }
                EscState::Text => {}
            }
            if b >= 0x80 {
                self.utf8.push(b);
                let want = match self.utf8[0] {
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf7 => 4,
                    _ => 1,
                };
                if self.utf8.len() >= want {
                    let text = String::from_utf8_lossy(&self.utf8).into_owned();
                    self.utf8.clear();
                    for c in text.chars() {
                        self.put(c);
                        if self.line.len() > MAX_LINE {
                            line(self.take());
                        }
                    }
                }
                continue;
            }
            self.utf8.clear();
            match b {
                0x1b => self.state = EscState::Esc,
                b'\n' => line(self.take()),
                b'\r' => self.col = 0,
                0x08 => self.col = self.col.saturating_sub(1),
                0x00..=0x1f | 0x7f if b != b'\t' => {}
                _ => {
                    self.put(if b == b'\t' { '\t' } else { b as char });
                    if self.line.len() > MAX_LINE {
                        line(self.take());
                    }
                }
            }
        }
    }

    fn put(&mut self, c: char) {
        if self.col < self.line.len() {
            self.line[self.col] = c;
        } else {
            self.line.resize(self.col, ' ');
            self.line.push(c);
        }
        self.col += 1;
    }

    /// The state after ESC and `b`.
    fn after_esc(&mut self, b: u8) -> EscState {
        match b {
            b'[' => {
                self.params.clear();
                EscState::Csi
            }
            b']' | b'P' | b'X' | b'^' | b'_' => {
                self.string_len = 0;
                EscState::Str
            }
            0x20..=0x2f => EscState::Intermediate,
            _ => EscState::Text,
        }
    }

    fn csi(&mut self, final_byte: u8) {
        let n = || {
            self.params
                .split(';')
                .next()
                .and_then(|p| p.parse::<usize>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(1)
        };
        match final_byte {
            b'K' => match self.params.as_str() {
                "" | "0" => self.line.truncate(self.col),
                "1" => {
                    let end = self.col.min(self.line.len());
                    self.line[..end].fill(' ');
                }
                _ => self.line.clear(),
            },
            b'C' => self.col = self.col.saturating_add(n()).min(MAX_LINE - 1),
            b'D' => self.col = self.col.saturating_sub(n()),
            b'G' => self.col = (n() - 1).min(MAX_LINE - 1),
            _ => {}
        }
    }

    /// The line so far, emptied.
    fn take(&mut self) -> String {
        self.col = 0;
        let text: String = self.line.drain(..).collect();
        text.trim_end().to_string()
    }

    fn has_text(&self) -> bool {
        self.line.iter().any(|c| !c.is_whitespace())
    }
}

pub struct SessionLog {
    options: LogOptions,
    path: PathBuf,
    /// The last name the pattern gave. The file has a number after it if the name was used up.
    named: PathBuf,
    out: BufWriter<File>,
    /// Keeps other logs in the program from emptying this log's files: the one being written and
    /// the earlier ones it moved on from, until the whole log ends.
    in_use: Vec<InUse>,
    opened: OffsetDateTime,
    size: u64,
    at_line_start: bool,
    cleaner: Cleaner,
}

impl SessionLog {
    #[cfg(test)]
    pub fn create(options: LogOptions) -> io::Result<Self> {
        Self::create_at(options, now())
    }

    /// Starts the log, writing the connect line if there is one. `at` is when it was asked for.
    pub fn create_at(options: LogOptions, at: OffsetDateTime) -> io::Result<Self> {
        let named = log_path(&options, at);
        let file = open(&named, options.append)?;
        let mut log = Self {
            options,
            named,
            path: file.path,
            out: file.out,
            in_use: file.in_use.into_iter().collect(),
            opened: at,
            size: file.size,
            at_line_start: true,
            cleaner: Cleaner::default(),
        };
        let text = log.options.on_connect.clone();
        log.note(&text, at)?;
        Ok(log)
    }

    /// Goes on with a log that has ended, so what a dropped connection left is kept even when
    /// logs replace. A name that has moved on since, such as the next day's, is opened as usual.
    pub fn continue_at(options: LogOptions, at: OffsetDateTime, last: &Ended) -> io::Result<Self> {
        if options.append || log_path(&options, at) != last.named {
            return Self::create_at(options, at);
        }
        let file = match InUse::claim(&last.path, false) {
            Some(in_use) => OpenFile::new(&last.path, true, Some(in_use))?,
            None => open_numbered(&last.named, false)?,
        };
        let mut in_use: Vec<_> = file.in_use.into_iter().collect();
        // Its earlier files are its own again, as far as no other log has taken them.
        in_use.extend(last.files.iter().filter_map(|f| InUse::claim(f, false)));
        let mut log = Self {
            options,
            named: last.named.clone(),
            path: file.path,
            out: file.out,
            in_use,
            opened: last.opened,
            size: file.size,
            at_line_start: true,
            cleaner: Cleaner::default(),
        };
        log.rotate_if_due(at)?;
        let text = log.options.on_connect.clone();
        log.note(&text, at)?;
        Ok(log)
    }

    /// What `continue_at` needs once this log is over.
    pub fn ended(&self) -> Ended {
        Ended {
            named: self.named.clone(),
            path: self.path.clone(),
            files: self.in_use.iter().map(|f| PathBuf::from(&f.0)).collect(),
            opened: self.opened,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A line of our own, such as on connect, with the fields filled in.
    fn note(&mut self, template: &str, at: OffsetDateTime) -> io::Result<()> {
        if template.trim().is_empty() {
            return Ok(());
        }
        let text = expand(template, &self.options.fields, at, false);
        if !self.at_line_start {
            self.put(b"\n")?;
            self.at_line_start = true;
        }
        for line in text.lines() {
            self.put(line.as_bytes())?;
            self.put(b"\n")?;
        }
        self.out.flush()
    }

    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.size += bytes.len() as u64;
        self.out.write_all(bytes)
    }

    fn prefix(&mut self, at: OffsetDateTime) -> io::Result<()> {
        if self.options.line_prefix.is_empty() {
            return Ok(());
        }
        let text = expand(&self.options.line_prefix, &self.options.fields, at, false);
        self.put(text.as_bytes())
    }

    /// Moves to a new file when the day or hour has turned, or this one is full.
    fn rotate_if_due(&mut self, at: OffsetDateTime) -> io::Result<()> {
        let turned = match self.options.rotate {
            LogRotate::Never => false,
            LogRotate::Daily => at.date() != self.opened.date(),
            LogRotate::Hourly => (at.date(), at.hour()) != (self.opened.date(), self.opened.hour()),
        };
        let full =
            self.options.max_mb > 0 && self.size >= u64::from(self.options.max_mb) * 1024 * 1024;
        if !(turned || full) {
            return Ok(());
        }
        self.out.flush()?;
        let path = log_path(&self.options, at);
        let file = if path == self.named {
            // The name has nothing new in it, so the next file is numbered.
            open_numbered(&path, self.options.append)?
        } else {
            let append = self.options.append;
            let file = if self.in_use.iter().any(|f| f.is_for(&path)) {
                // The name has come round again, such as the same hour a day later. The file is
                // this log's own, so it is used again, and stays claimed if it can't be opened.
                OpenFile::new(&path, append, None)?
            } else {
                open(&path, append)?
            };
            self.named = path;
            file
        };
        self.path = file.path;
        self.out = file.out;
        self.in_use.extend(file.in_use);
        self.size = file.size;
        self.opened = at;
        Ok(())
    }

    #[cfg(test)]
    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.write_at(data, now())?;
        self.flush()
    }

    /// Logs bytes received at `at`. They are sure to be in the file after `flush`.
    pub fn write_at(&mut self, data: &[u8], at: OffsetDateTime) -> io::Result<()> {
        self.rotate_if_due(at)?;
        if self.options.raw {
            for chunk in data.split_inclusive(|b| *b == b'\n') {
                if self.at_line_start {
                    self.prefix(at)?;
                }
                self.put(chunk)?;
                self.at_line_start = chunk.last() == Some(&b'\n');
            }
        } else {
            let mut lines = Vec::new();
            self.cleaner.feed(data, &mut |line| lines.push(line));
            for line in lines {
                self.prefix(at)?;
                self.put(line.as_bytes())?;
                self.put(b"\n")?;
            }
        }
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        #[cfg(test)]
        gate::pass(&self.path, gate::Step::Write)?;
        self.out.flush()
    }

    /// Says on a line of its own that `bytes` of output are missing at this point. The text
    /// filter starts again, as the gap may have cut a character or an escape sequence.
    pub fn gap_at(&mut self, bytes: u64, at: OffsetDateTime) -> io::Result<()> {
        self.rotate_if_due(at)?;
        if !self.options.raw {
            self.end_line(at)?;
            self.cleaner = Cleaner::default();
        }
        if !self.at_line_start {
            self.put(b"\n")?;
            self.at_line_start = true;
        }
        let line = format!(
            "[linecon: {bytes} bytes of output are missing here. The log could not keep up.]\n"
        );
        self.put(line.as_bytes())?;
        self.flush()
    }

    /// Writes what there is of an unfinished line, as text.
    fn end_line(&mut self, at: OffsetDateTime) -> io::Result<()> {
        if self.cleaner.has_text() {
            let line = self.cleaner.take();
            self.prefix(at)?;
            self.put(line.as_bytes())?;
            self.put(b"\n")?;
            self.at_line_start = true;
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn finish(self) -> io::Result<PathBuf> {
        self.finish_at(now())
    }

    /// Ends the log: what is left of the last line, then the disconnect line.
    pub fn finish_at(mut self, at: OffsetDateTime) -> io::Result<PathBuf> {
        #[cfg(test)]
        gate::pass(&self.path, gate::Step::Close)?;
        if !self.options.raw {
            self.end_line(at)?;
        }
        let text = self.options.on_disconnect.clone();
        self.note(&text, at)?;
        self.out.flush()?;
        Ok(self.path)
    }
}

/// Where a log that is over had got to.
pub struct Ended {
    /// The name before any number was added.
    named: PathBuf,
    /// The file it wrote last.
    path: PathBuf,
    /// Every file it had claimed.
    files: Vec<PathBuf>,
    opened: OffsetDateTime,
}

/// Who is writing to a file.
enum Writers {
    /// This many logs, each adding to it.
    Adding(usize),
    /// One log that replaced what was there, and expects to be the only one.
    One,
}

/// The files the logs in the program are writing to now.
static IN_USE: Mutex<BTreeMap<String, Writers>> = Mutex::new(BTreeMap::new());

fn in_use() -> MutexGuard<'static, BTreeMap<String, Writers>> {
    IN_USE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A log's use of a file, until dropped.
struct InUse(String);

impl InUse {
    /// Windows and macOS take names that differ only in case as one file.
    fn key(path: &Path) -> String {
        path.to_string_lossy().to_lowercase()
    }

    fn is_for(&self, path: &Path) -> bool {
        self.0 == Self::key(path)
    }

    /// None if another log is writing to the file, unless both only add to it.
    fn claim(path: &Path, append: bool) -> Option<Self> {
        let key = Self::key(path);
        let mut files = in_use();
        match files.get_mut(&key) {
            Some(Writers::Adding(count)) if append => *count += 1,
            Some(_) => return None,
            None => {
                let writers = if append {
                    Writers::Adding(1)
                } else {
                    Writers::One
                };
                files.insert(key.clone(), writers);
            }
        }
        Some(Self(key))
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut files = in_use();
        match files.get_mut(&self.0) {
            Some(Writers::Adding(count)) if *count > 1 => *count -= 1,
            _ => {
                files.remove(&self.0);
            }
        }
    }
}

struct OpenFile {
    path: PathBuf,
    out: BufWriter<File>,
    /// None if the log had claimed the file already.
    in_use: Option<InUse>,
    size: u64,
}

impl OpenFile {
    fn new(path: &Path, append: bool, in_use: Option<InUse>) -> io::Result<Self> {
        let (out, size) = open_at(path, append)?;
        Ok(Self {
            path: path.to_path_buf(),
            out,
            in_use,
            size,
        })
    }
}

/// Opens the file, or a numbered one beside it if another log is still writing to it.
fn open(path: &Path, append: bool) -> io::Result<OpenFile> {
    match InUse::claim(path, append) {
        Some(in_use) => OpenFile::new(path, append, Some(in_use)),
        None => open_numbered(path, append),
    }
}

/// Opens a new file with the first free number after the name.
fn open_numbered(path: &Path, append: bool) -> io::Result<OpenFile> {
    let part = |p: Option<&OsStr>| p.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, ext) = (part(path.file_stem()), part(path.extension()));
    let (path, in_use) = (2..)
        .map(|n| path.with_file_name(format!("{stem}-{n}.{ext}")))
        .find_map(|p| {
            // Claimed before looking, so two logs never settle on the same number.
            let in_use = InUse::claim(&p, false)?;
            (!p.exists()).then_some((p, in_use))
        })
        .expect("a free name");
    OpenFile::new(&path, append, Some(in_use))
}

/// Output that is written together fits in here, so it is one write to the disk.
const BUFFER: usize = 64 * 1024;

fn open_at(path: &Path, append: bool) -> io::Result<(BufWriter<File>, u64)> {
    #[cfg(test)]
    gate::pass(path, gate::Step::Open)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = if append {
        linecon_engine::private_files::append(path)?
    } else {
        linecon_engine::private_files::create(path)?
    };
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok((BufWriter::with_capacity(BUFFER, file), size))
}

/// Stands in for a drive that stops answering, is slow or fails, for the files in one folder.
#[cfg(test)]
pub(crate) mod gate {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) enum Step {
        Open,
        Write,
        Close,
        /// Finding out whether a file is there.
        Look,
        /// Giving a file another name.
        Move,
    }

    #[derive(Clone, Copy)]
    enum Action {
        Stall,
        Slow(Duration),
        Fail(io::ErrorKind),
    }

    /// A stalled drive answers by itself after this long, so code that waits for it makes its
    /// test fail and does not hang the suite.
    const LONGEST: Duration = Duration::from_secs(30);

    #[derive(Default)]
    struct State {
        reached: usize,
        waiting: usize,
        open: bool,
    }

    struct Shared {
        dir: PathBuf,
        step: Step,
        action: Action,
        state: Mutex<State>,
        changed: Condvar,
    }

    static GATES: Mutex<Vec<Arc<Shared>>> = Mutex::new(Vec::new());

    /// Works until dropped.
    pub(crate) struct Gate(Arc<Shared>);

    fn add(dir: &Path, step: Step, action: Action) -> Gate {
        let shared = Arc::new(Shared {
            dir: dir.to_path_buf(),
            step,
            action,
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        GATES.lock().unwrap().push(shared.clone());
        Gate(shared)
    }

    /// The step does not come back until the gate is dropped.
    pub(crate) fn stall(dir: &Path, step: Step) -> Gate {
        add(dir, step, Action::Stall)
    }

    /// Each time, the step takes this long.
    pub(crate) fn slow(dir: &Path, step: Step, time: Duration) -> Gate {
        add(dir, step, Action::Slow(time))
    }

    /// The step fails.
    pub(crate) fn fail(dir: &Path, step: Step, kind: io::ErrorKind) -> Gate {
        add(dir, step, Action::Fail(kind))
    }

    impl Gate {
        /// How many times the step has been tried.
        pub(crate) fn reached(&self) -> usize {
            self.0.state.lock().unwrap().reached
        }

        /// Waits until someone is stuck here, and says whether they still are.
        pub(crate) fn holds_someone(&self) -> bool {
            let state = self.0.state.lock().unwrap();
            let (state, _) = self
                .0
                .changed
                .wait_timeout_while(state, LONGEST, |s| s.reached == 0)
                .unwrap();
            state.waiting > 0
        }
    }

    impl Drop for Gate {
        fn drop(&mut self) {
            GATES.lock().unwrap().retain(|g| !Arc::ptr_eq(g, &self.0));
            self.0.state.lock().unwrap().open = true;
            self.0.changed.notify_all();
        }
    }

    pub(crate) fn pass(path: &Path, step: Step) -> io::Result<()> {
        let here: Vec<Arc<Shared>> = GATES
            .lock()
            .unwrap()
            .iter()
            .filter(|g| g.step == step && path.starts_with(&g.dir))
            .cloned()
            .collect();
        for gate in here {
            let mut state = gate.state.lock().unwrap();
            state.reached += 1;
            gate.changed.notify_all();
            match gate.action {
                Action::Stall => {
                    state.waiting += 1;
                    let until = Instant::now() + LONGEST;
                    while !state.open && Instant::now() < until {
                        let left = until.saturating_duration_since(Instant::now());
                        state = gate.changed.wait_timeout(state, left).unwrap().0;
                    }
                    state.waiting -= 1;
                }
                Action::Slow(time) => {
                    drop(state);
                    std::thread::sleep(time);
                }
                Action::Fail(kind) => return Err(kind.into()),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_name_follows_the_pattern() {
        assert_eq!(
            example_log_name("%S-%Y%M%D-%h%m%s"),
            "core-sw1-20260302-140509.log"
        );
        assert_eq!(example_log_name("%F/%H.txt"), "lab_core/10_0_0_1.txt");
        assert_eq!(example_log_name(""), "core-sw1.log");
    }

    fn options(dir: &Path) -> LogOptions {
        LogOptions {
            dir: dir.to_path_buf(),
            name: linecon_config::DEFAULT_LOG_NAME.to_string(),
            append: true,
            raw: false,
            line_prefix: linecon_config::DEFAULT_LOG_LINE_PREFIX.to_string(),
            on_connect: String::new(),
            on_disconnect: String::new(),
            rotate: LogRotate::Never,
            max_mb: 0,
            fields: LogFields {
                session: "core/sw1".into(),
                host: "10.0.0.1".into(),
                port: "22".into(),
                user: "admin".into(),
                folder: "Datacenter/Core".into(),
            },
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linecon-log-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn clean(input: &[&[u8]]) -> Vec<String> {
        let mut cleaner = Cleaner::default();
        let mut lines = Vec::new();
        for chunk in input {
            cleaner.feed(chunk, &mut |l| lines.push(l));
        }
        if cleaner.has_text() {
            lines.push(cleaner.take());
        }
        lines
    }

    #[test]
    fn stamps_each_line_once_across_chunks() {
        let dir = temp("stamps");
        let mut log = SessionLog::create(options(&dir)).unwrap();
        log.write(b"first ").unwrap();
        log.write(b"line\r\nsecond line\r\nthi").unwrap();
        log.write(b"rd").unwrap();
        let path = log.finish().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        for (line, body) in lines.iter().zip(["first line", "second line", "third"]) {
            assert!(line.starts_with("[20"), "{line}");
            assert!(line.ends_with(body), "{line}");
            assert_eq!(line.matches('[').count(), 1, "{line}");
        }
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(
            name.starts_with("core_sw1-") && name.ends_with(".log"),
            "{name}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clean_text_drops_colours_and_the_pager() {
        // Colour, a pager prompt rubbed out with backspaces, and one cleared with \r and EL.
        let lines = clean(&[
            b"\x1b[1;32mup\x1b[0m line\r\n",
            b" --More-- \x08\x08\x08\x08\x08\x08\x08\x08\x08\x08          \x08\x08\x08\x08\x08\x08\x08\x08\x08\x08next\r\n",
            b"--More--\r\x1b[Kafter\r\n",
            b"\x1b]0;title\x07sw1#",
            b" caf\xc3",
            b"\xa9",
        ]);
        assert_eq!(lines, ["up line", "next", "after", "sw1# caf\u{e9}"]);
    }

    #[test]
    fn raw_keeps_what_arrived() {
        let dir = temp("raw");
        let mut o = options(&dir);
        o.raw = true;
        o.line_prefix = String::new();
        let mut log = SessionLog::create(o).unwrap();
        log.write(b"\x1b[1mbold\x1b[0m\r\n").unwrap();
        let path = log.finish().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\x1b[1mbold\x1b[0m\r\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_fill_in_and_stay_inside_the_folder() {
        let dir = temp("names");
        let at = time::macros::datetime!(2026-11-26 09:05:07.250 UTC);
        let mut o = options(&dir);
        o.name = "%F/%H-%U-%P/%Y-%M-%D %h%m%s.%t %S %% %Q".into();
        let path = log_path(&o, at);
        assert_eq!(
            path,
            dir.join("Datacenter_Core")
                .join("10_0_0_1-admin-22")
                .join("2026-11-26 090507.250 core_sw1 % %Q.log")
        );
        o.name = "../../etc/passwd".into();
        assert_eq!(log_path(&o, at), dir.join("etc").join("passwd.log"));
        o.name = "/abs/..\\x:y".into();
        assert_eq!(log_path(&o, at), dir.join("abs").join("x_y.log"));
        o.name = "".into();
        assert_eq!(log_path(&o, at), dir.join("core_sw1.log"));
        assert_eq!(
            expand("[%Y-%M-%D %h:%m:%s] %S on %F", &o.fields, at, false),
            "[2026-11-26 09:05:07] core/sw1 on Datacenter/Core"
        );
    }

    #[test]
    fn connect_and_disconnect_lines_and_replacing() {
        let dir = temp("notes");
        let mut o = options(&dir);
        o.name = "fixed".into();
        o.line_prefix = String::new();
        o.on_connect = "== %S (%H) connected".into();
        o.on_disconnect = "== %S disconnected".into();
        let mut log = SessionLog::create(o.clone()).unwrap();
        log.write(b"sw1#").unwrap();
        let path = log.finish().unwrap();
        let first = fs::read_to_string(&path).unwrap();
        assert_eq!(
            first,
            "== core/sw1 (10.0.0.1) connected\nsw1#\n== core/sw1 disconnected\n"
        );
        // Appending adds to it; not appending starts it again.
        SessionLog::create(o.clone()).unwrap().finish().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 5);
        o.append = false;
        SessionLog::create(o).unwrap().finish().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    /// "Replace" is for a log that has ended. Two tabs on one session, opened together or with
    /// a fixed file name, both get the same name.
    #[test]
    fn a_new_log_never_empties_one_still_being_written() {
        let dir = temp("two-at-once");
        let mut o = options(&dir);
        o.name = "fixed".into();
        o.line_prefix = String::new();
        for (first_appends, second_appends) in [(false, false), (true, false), (false, true)] {
            let _ = fs::remove_dir_all(&dir);
            o.append = first_appends;
            let mut first = SessionLog::create(o.clone()).unwrap();
            first.write(b"first 1\n").unwrap();
            o.append = second_appends;
            let mut second = SessionLog::create(o.clone()).unwrap();
            second.write(b"second\n").unwrap();
            first.write(b"first 2\n").unwrap();
            let (first, second) = (first.finish().unwrap(), second.finish().unwrap());
            let (first, second) = (
                fs::read_to_string(first).unwrap(),
                fs::read_to_string(second).unwrap(),
            );
            let case = format!("append {first_appends} then {second_appends}");
            assert_eq!(first, "first 1\nfirst 2\n", "{case}");
            assert_eq!(second, "second\n", "{case}");
        }
        // Both have ended, so the name is free and its file is replaced.
        o.append = false;
        let path = SessionLog::create(o).unwrap().finish().unwrap();
        assert_eq!(path, dir.join("fixed.log"));
        assert_eq!(fs::read_to_string(path).unwrap(), "");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Moving to a new file is the same: the day's or hour's name may be another tab's by then.
    #[test]
    fn a_log_that_moves_on_never_empties_one_still_being_written() {
        let dir = temp("two-turning");
        let mut o = options(&dir);
        o.name = "%D".into();
        o.line_prefix = String::new();
        o.append = false;
        o.rotate = LogRotate::Daily;
        let day = time::macros::datetime!(2026-11-26 12:00:00 UTC);
        let next = day + time::Duration::days(1);
        let mut first = SessionLog::create_at(o.clone(), day).unwrap();
        let mut second = SessionLog::create_at(o, next).unwrap();
        second.write_at(b"second 1\n", next).unwrap();
        second.flush().unwrap();
        first.write_at(b"first\n", next).unwrap();
        first.flush().unwrap();
        second.write_at(b"second 2\n", next).unwrap();
        let (first, second) = (
            first.finish_at(next).unwrap(),
            second.finish_at(next).unwrap(),
        );
        assert_eq!(fs::read_to_string(first).unwrap(), "first\n");
        assert_eq!(fs::read_to_string(second).unwrap(), "second 1\nsecond 2\n");
        fs::remove_dir_all(dir).unwrap();
    }

    /// A log's earlier files are part of it, so they are kept until the whole log ends.
    #[test]
    fn a_new_log_never_empties_the_earlier_file_of_one_still_being_written() {
        let dir = temp("two-moved-on");
        let mut o = options(&dir);
        o.name = "fixed".into();
        o.line_prefix = String::new();
        o.append = false;
        o.max_mb = 1;
        let mut line = vec![b'x'; 1023];
        line.push(b'\n');
        let mut first = SessionLog::create(o.clone()).unwrap();
        first.write(b"start\n").unwrap();
        // Twice past the limit, so there are two earlier files.
        for _ in 0..2100 {
            first.write(&line).unwrap();
        }
        first.flush().unwrap();
        let earlier = [dir.join("fixed.log"), dir.join("fixed-2.log")];
        let before = earlier.clone().map(|p| fs::read(p).unwrap());
        assert!(before[0].starts_with(b"start\n"));

        let second = SessionLog::create(o.clone()).unwrap().finish().unwrap();
        assert!(!earlier.contains(&second), "took {}", second.display());
        assert!(before == earlier.clone().map(|p| fs::read(p).unwrap()));

        // The whole log has ended, so the name is free and its file is replaced.
        assert_eq!(first.finish().unwrap(), dir.join("fixed-3.log"));
        let path = SessionLog::create(o).unwrap().finish().unwrap();
        assert_eq!(path, earlier[0]);
        assert_eq!(fs::read(path).unwrap(), b"");
        fs::remove_dir_all(dir).unwrap();
    }

    /// A name with only the hour in it asks for a day of files that replace themselves. That goes
    /// for the log's own files, and never for another log's.
    #[test]
    fn a_name_that_comes_round_again_replaces_the_logs_own_file() {
        let dir = temp("round-again");
        let mut o = options(&dir);
        o.name = "%h".into();
        o.line_prefix = String::new();
        o.append = false;
        o.rotate = LogRotate::Hourly;
        let start = time::macros::datetime!(2026-11-26 10:00:00 UTC);
        let hour = |n: i64| start + time::Duration::hours(n);
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        let mut log = SessionLog::create_at(o.clone(), start).unwrap();
        for n in 0..24 {
            log.write_at(format!("hour {n}\n").as_bytes(), hour(n))
                .unwrap();
        }
        log.flush().unwrap();
        assert_eq!(read("10.log"), "hour 0\n");

        // A file that can't be opened again is still this log's.
        let drive = gate::fail(&dir, gate::Step::Open, io::ErrorKind::PermissionDenied);
        assert!(log.write_at(b"lost\n", hour(24)).is_err());
        drop(drive);
        let other = SessionLog::create_at(o.clone(), hour(24)).unwrap();
        assert_eq!(other.finish_at(hour(24)).unwrap(), dir.join("10-2.log"));
        assert_eq!(read("10.log"), "hour 0\n");
        fs::remove_file(dir.join("10-2.log")).unwrap();

        log.write_at(b"hour 24\n", hour(24)).unwrap();
        log.flush().unwrap();
        assert_eq!(log.path(), dir.join("10.log"));
        assert_eq!(read("10.log"), "hour 24\n");
        assert!(!dir.join("10-2.log").exists());

        let other = SessionLog::create_at(o, hour(24)).unwrap();
        assert_eq!(other.finish_at(hour(24)).unwrap(), dir.join("10-2.log"));
        log.finish_at(hour(24)).unwrap();
        assert_eq!(read("10.log"), "hour 24\n");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Ends a log and says where it had got to.
    fn end(log: SessionLog, at: OffsetDateTime) -> Ended {
        let ended = log.ended();
        log.finish_at(at).unwrap();
        ended
    }

    #[test]
    fn logs_that_go_on_after_a_drop_each_keep_their_own_files() {
        let dir = temp("go-on");
        let mut o = options(&dir);
        o.name = "fixed".into();
        o.line_prefix = String::new();
        o.append = false;
        o.rotate = LogRotate::Daily;
        let start = time::macros::datetime!(2026-11-26 10:00:00 UTC);
        let day = |n: i64| start + time::Duration::days(n);
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        let mut first = SessionLog::create_at(o.clone(), day(0)).unwrap();
        let mut second = SessionLog::create_at(o.clone(), day(0)).unwrap();
        first.write_at(b"first\n", day(0)).unwrap();
        second.write_at(b"second\n", day(0)).unwrap();
        let (first, second) = (end(first, day(0)), end(second, day(0)));

        // Whichever comes back first, each goes on in its own file.
        let mut second = SessionLog::continue_at(o.clone(), day(0), &second).unwrap();
        let mut first = SessionLog::continue_at(o.clone(), day(0), &first).unwrap();
        first.write_at(b"first again\n", day(0)).unwrap();
        second.write_at(b"second again\n", day(0)).unwrap();
        end(second, day(0));
        assert_eq!(read("fixed-2.log"), "second\nsecond again\n");

        // Back the next day, it moves on as it would have without the drop.
        let first = end(first, day(0));
        let mut first = SessionLog::continue_at(o.clone(), day(1), &first).unwrap();
        first.write_at(b"next day\n", day(1)).unwrap();
        let first = end(first, day(1));
        assert_eq!(read("fixed.log"), "first\nfirst again\n");
        assert_eq!(read("fixed-3.log"), "next day\n");

        // Its earlier files are safe from other logs again once it goes on.
        let first = SessionLog::continue_at(o.clone(), day(1), &first).unwrap();
        let other = SessionLog::create_at(o.clone(), day(1)).unwrap();
        assert_eq!(end(other, day(1)).path, dir.join("fixed-4.log"));
        assert_eq!(read("fixed.log"), "first\nfirst again\n");
        let first = end(first, day(1));

        // Another log has its file now, so it gets a new one.
        let mut o3 = o.clone();
        o3.name = "fixed-3".into();
        let other = SessionLog::create_at(o3, day(1)).unwrap();
        let first = SessionLog::continue_at(o, day(1), &first).unwrap();
        assert_eq!(first.path(), dir.join("fixed-5.log"));
        assert_eq!(read("fixed.log"), "first\nfirst again\n");
        drop((first, other));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_log_that_goes_on_takes_the_name_the_day_gives() {
        let dir = temp("go-on-name");
        let mut o = options(&dir);
        o.name = "%D".into();
        o.line_prefix = String::new();
        o.append = false;
        let start = time::macros::datetime!(2026-11-26 10:00:00 UTC);
        let next = start + time::Duration::days(1);
        let log = end(SessionLog::create_at(o.clone(), start).unwrap(), start);
        let log = SessionLog::continue_at(o, next, &log).unwrap();
        assert_eq!(log.path(), dir.join("27.log"));
        drop(log);
        fs::remove_dir_all(dir).unwrap();
    }

    /// Adding to a log with the same name still puts every session in the one file.
    #[test]
    fn logs_that_add_still_share_a_file() {
        let dir = temp("two-adding");
        let mut o = options(&dir);
        o.name = "fixed".into();
        o.line_prefix = String::new();
        let mut first = SessionLog::create(o.clone()).unwrap();
        let mut second = SessionLog::create(o).unwrap();
        first.write(b"first\n").unwrap();
        second.write(b"second\n").unwrap();
        assert_eq!(first.finish().unwrap(), second.finish().unwrap());
        let text = fs::read_to_string(dir.join("fixed.log")).unwrap();
        assert_eq!(text, "first\nsecond\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_full_log_moves_on_to_a_new_file() {
        let dir = temp("full");
        let mut o = options(&dir);
        o.name = "fixed".into();
        o.line_prefix = String::new();
        o.max_mb = 1;
        let mut log = SessionLog::create(o).unwrap();
        let line = vec![b'x'; 1023];
        let mut chunk = line.clone();
        chunk.push(b'\n');
        for _ in 0..1024 {
            log.write(&chunk).unwrap();
        }
        assert_eq!(log.path(), dir.join("fixed.log"));
        log.write(b"over\n").unwrap();
        assert_eq!(log.path(), dir.join("fixed-2.log"));
        let path = log.finish().unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "over\n");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Each new file is a new one, however many there have been. Going back to the first would
    /// empty it, or put new lines after old ones that came later.
    #[test]
    fn a_log_that_fills_up_again_never_goes_back_to_an_earlier_file() {
        for append in [false, true] {
            let dir = temp(&format!("full-again-{append}"));
            let mut o = options(&dir);
            o.name = "fixed".into();
            o.line_prefix = String::new();
            o.append = append;
            o.max_mb = 1;
            let mut log = SessionLog::create(o).unwrap();
            let full = |c: char| format!("{}\n", c.to_string().repeat(1023)).repeat(1024);
            for c in ['a', 'b', 'c'] {
                log.write(full(c).as_bytes()).unwrap();
            }
            log.write(b"last\n").unwrap();
            log.finish().unwrap();
            for (name, text) in [
                ("fixed.log", full('a')),
                ("fixed-2.log", full('b')),
                ("fixed-3.log", full('c')),
                ("fixed-4.log", "last\n".to_string()),
            ] {
                let found = fs::read_to_string(dir.join(name)).unwrap_or_default();
                assert!(
                    found == text,
                    "{name} has {} bytes starting {:?}, not {} (append {append})",
                    found.len(),
                    found.chars().next(),
                    text.len()
                );
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The same for a new file each day, when the name has no date in it.
    #[test]
    fn a_daily_log_with_a_fixed_name_keeps_every_day() {
        let dir = temp("daily-fixed");
        let mut o = options(&dir);
        o.name = "fixed".into();
        o.line_prefix = String::new();
        o.append = false;
        o.rotate = LogRotate::Daily;
        let first = time::macros::datetime!(2026-11-26 12:00:00 UTC);
        let mut log = SessionLog::create_at(o, first).unwrap();
        for day in 0..3 {
            let at = first + time::Duration::days(day);
            log.write_at(format!("day {day}\n").as_bytes(), at).unwrap();
        }
        log.finish_at(first + time::Duration::days(2)).unwrap();
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_default();
        assert_eq!(read("fixed.log"), "day 0\n");
        assert_eq!(read("fixed-2.log"), "day 1\n");
        assert_eq!(read("fixed-3.log"), "day 2\n");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Written late, each line still has the time it arrived and is in the file for that hour.
    #[test]
    fn lines_go_by_when_they_arrived() {
        let dir = temp("arrived");
        let before = time::macros::datetime!(2026-11-26 09:59:59 UTC);
        let after = time::macros::datetime!(2026-11-26 10:00:01 UTC);
        let mut o = options(&dir);
        o.name = "at-%h".into();
        o.line_prefix = "%h%m%s ".into();
        o.rotate = LogRotate::Hourly;
        let mut log = SessionLog::create_at(o, before).unwrap();
        log.write_at(b"one\n", before).unwrap();
        log.write_at(b"two\n", after).unwrap();
        log.finish_at(after).unwrap();
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(read("at-09.log"), "095959 one\n");
        assert_eq!(read("at-10.log"), "100001 two\n");
        fs::remove_dir_all(dir).unwrap();
    }

    /// A gap can cut an escape sequence or a character in half. The gap has its own line, and
    /// what comes after is read afresh.
    #[test]
    fn a_gap_is_a_line_of_its_own_and_the_text_starts_clean_after_it() {
        let gap = "[linecon: 7 bytes of output are missing here. The log could not keep up.]\n";
        for (raw, before, kept) in [
            (false, &b"one\r\ntwo\x1b]0;tit"[..], "one\ntwo\n"),
            (false, b"caf\xc3", "caf\n"),
            (false, b"one\r\n", "one\n"),
            (true, b"one\ntwo", "one\ntwo\n"),
            (true, b"one\n", "one\n"),
        ] {
            let dir = temp("gap");
            let mut o = options(&dir);
            o.name = "gap".into();
            o.line_prefix = String::new();
            o.raw = raw;
            let mut log = SessionLog::create(o).unwrap();
            log.write(before).unwrap();
            log.gap_at(7, now()).unwrap();
            log.write(b"after\n").unwrap();
            let path = log.finish().unwrap();
            let text = fs::read_to_string(path).unwrap();
            assert_eq!(text, format!("{kept}{gap}after\n"));
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_far_cursor_move_from_the_device_stays_small() {
        // The device moves the cursor far right, prints one character and ends the line.
        let lines = clean(&[b"\x1b[50000000Cx\r\n"]);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].chars().count() <= 10_000,
            "one character became a line of {} characters",
            lines[0].chars().count()
        );
        // The same with a column, and with a count too large to add to.
        let lines = clean(&[b"\x1b[50000000Gx\r\n"]);
        assert!(lines[0].chars().count() <= 10_000);
        let lines = clean(&[b"\x1b[18446744073709551615C\x1b[5C\r\nok\r\n"]);
        assert_eq!(lines.last().map(String::as_str), Some("ok"));
    }

    #[test]
    fn a_line_with_no_end_is_cut_into_lines() {
        let long = vec![b'a'; 3 * MAX_LINE];
        let lines = clean(&[&long, b"\r\n"]);
        assert!(lines.len() >= 3);
        assert!(lines.iter().all(|l| l.chars().count() <= MAX_LINE + 1));
        // A sequence that never ends does not pile up either.
        let mut open = b"\x1b[".to_vec();
        open.extend(std::iter::repeat_n(b'1', 100_000));
        open.extend_from_slice(b"Cx\r\n");
        assert!(clean(&[&open])
            .iter()
            .all(|l| l.chars().count() <= MAX_LINE + 1));
    }

    #[test]
    fn a_string_sequence_is_dropped_but_not_forever() {
        let lines = clean(&[b"\x1b]0;title\x07a\r\n\x1b]0;t\x1b\\b\r\n"]);
        assert_eq!(lines, ["a", "b"]);
        let mut long = b"\x1b]0;".to_vec();
        long.extend(std::iter::repeat_n(b'x', 100_000));
        long.extend_from_slice(b"\r\nshow run\r\n");
        assert!(clean(&[&long]).iter().any(|l| l.contains("show run")));
    }

    /// Windows treats some names as devices in any folder, with or without an extension
    /// (`COM1.log` is the serial port, `NUL.log` goes nowhere). No part of a log's path
    /// is one of those, on every platform, as session files travel between them.
    #[test]
    fn a_log_is_never_named_as_a_windows_device() {
        let dir = temp("device");
        let at = time::macros::datetime!(2026-11-26 09:05:07.250 UTC);
        let is_device = |part: &str| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_uppercase();
            let numbered = |prefix: &str| {
                stem.strip_prefix(prefix).is_some_and(|n| {
                    n.len() == 1 && n != "0" && n.chars().all(|c| c.is_ascii_digit())
                })
            };
            matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || numbered("COM")
                || numbered("LPT")
        };
        let mut o = options(&dir);
        for (name, session) in [
            ("COM1", "sw1"),
            ("nul", "sw1"),
            ("con.txt", "sw1"),
            ("Aux .log", "sw1"),
            ("%S", "LPT1"),
            ("%S", "com3"),
            ("prn/%S", "sw1"),
            ("", "NUL"),
        ] {
            o.name = name.into();
            o.fields.session = session.into();
            let path = log_path(&o, at);
            let inside = path.strip_prefix(&dir).unwrap();
            for part in inside.components() {
                let part = part.as_os_str().to_string_lossy();
                assert!(
                    !is_device(&part),
                    "log name {name:?} for session {session:?} gives {path:?}"
                );
            }
        }
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_name("a b/c:d"), "a_b_c_d");
        assert_eq!(safe_name("../.."), "_____");
        assert_eq!(safe_name(""), "session");
    }

    /// What the window shows for the same bytes.
    fn on_screen(input: &[u8]) -> String {
        let mut core =
            crate::terminal::TermCore::new(crate::terminal::TermSize { cols: 80, rows: 24 }, 100);
        core.feed(input);
        core.text_with_scrollback(100)
    }

    #[test]
    fn a_title_sequence_with_no_end_does_not_hide_the_rest_of_the_log() {
        // A title that never gets its BEL, then a colour reset, then ordinary output.
        let input = b"\x1b]0;sw1\x1b[0mshow run\r\nhostname sw1\r\n";
        let screen = on_screen(input);
        assert!(screen.contains("show run"), "the window shows it: {screen}");
        let lines = clean(&[input]);
        assert!(
            lines.iter().any(|l| l.contains("show run")),
            "the log lost what the window showed: {lines:?}"
        );
    }

    #[test]
    fn a_cancelled_string_sequence_does_not_hide_the_rest_of_the_log() {
        // CAN ends any sequence in a terminal.
        let input = b"\x1bPjunk\x18show run\r\nhostname sw1\r\n";
        let screen = on_screen(input);
        assert!(screen.contains("show run"), "the window shows it: {screen}");
        let lines = clean(&[input]);
        assert!(
            lines.iter().any(|l| l.contains("show run")),
            "the log lost what the window showed: {lines:?}"
        );
    }

    /// An imported log name never ends in a program extension.
    #[test]
    fn a_session_file_cannot_name_the_log_as_a_program() {
        for extension in [
            "cmd", "bat", "exe", "com", "scr", "vbs", "js", "hta", "lnk", "ps1",
        ] {
            let bundle = format!(
                r#"format = "linecon-sessions-1"

[[nodes]]
kind = "session"
id = 2
name = "sw1"
[nodes.target]
protocol = "ssh"
host = "sw1.example"
[nodes.settings]
log_name = "report.{extension}"
log_raw = true
"#
            );
            let mut config = linecon_config::Config::default();
            let added = linecon_config::import::import_bundle(&mut config, &bundle).unwrap();
            let Some(linecon_config::Node::Folder(folder)) = config.find(added.folder) else {
                panic!("the bundle adds a folder");
            };
            let linecon_config::Node::Session(session) = &folder.children[0] else {
                panic!("the folder holds the session");
            };
            let resolved = config.resolve(session.id).unwrap();
            let dir = temp("program");
            let mut o = options(&dir);
            o.name = resolved.log_name.value.clone();
            let path = log_path(&o, time::macros::datetime!(2026-11-26 09:05:07 UTC));
            let got = path.extension().unwrap_or_default().to_string_lossy();
            assert!(
                !got.eq_ignore_ascii_case(extension),
                "the log would be written as {}",
                path.display()
            );
        }
    }
}
