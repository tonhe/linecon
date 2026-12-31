//! One terminal pane: a session, its emulator state, and the thread that moves
//! bytes between them.

use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::key_passphrases::Stamp;
use crate::openssh_keys::Prepared;
use linecon_config::Id;
use linecon_engine::algorithms::{AlgorithmPolicy, SshVersion};
use linecon_engine::negotiation::{self, NegotiationFailure};
use linecon_engine::settings::Settings;
use linecon_engine::{
    Event, HostKeyPrompt, HostKeyVerdict, Prompt, PromptField, RecvError, Session, Special,
};

use zeroize::Zeroizing;

use crate::log_writer::LogWriter;
use crate::session_log::LogOptions;
use crate::terminal::{TermCore, TermSize};

pub type Repaint = Arc<dyn Fn() + Send + Sync>;

/// Everything needed to (re)connect.
#[derive(Clone)]
pub struct PaneSpec {
    pub name: String,
    /// The saved session this came from, if any.
    pub session_id: Option<Id>,
    pub settings: Settings,
    pub policy: AlgorithmPolicy,
    /// How to log, whether or not it starts with the connection.
    pub log: Option<LogOptions>,
    /// Log from the moment it connects.
    pub log_at_start: bool,
    pub scrollback: usize,
    /// The character set the device speaks.
    pub encoding: linecon_config::Encoding,
    pub copy_on_select: bool,
    pub auto_reconnect: bool,
    /// Accept weak algorithms without asking. True when the legacy toggle is on.
    pub accept_weak: bool,
    pub trust_new_host_keys: bool,
    /// Fetches the saved password when the device asks for one. Held as a lookup
    /// so the secret spends as little time in memory as possible.
    pub password: Option<PasswordLookup>,
    /// Fetches the login's saved key passphrase, tried once when the key asks for one.
    pub key_passphrase: Option<PasswordLookup>,
    /// Where certificates the user trusted for telnet over TLS are remembered. Without one
    /// nothing is remembered and every new certificate is asked about again.
    pub cert_store: Option<Arc<dyn linecon_engine::certs::CertStore>>,
    /// Signs in to a telnet device by answering its prompts, when asked for.
    pub telnet_login: Option<crate::telnet_login::TelnetLogin>,
}

pub type PasswordLookup = Arc<dyn Fn() -> Option<Zeroizing<String>> + Send + Sync>;

type DialResult = Result<Session, linecon_engine::OpenError>;

/// The addresses a name has, or why it could not be looked up.
type LookupResult = Result<Vec<std::net::IpAddr>, String>;

fn system_look_up(host: &str, port: u16) -> std::io::Result<Vec<std::net::IpAddr>> {
    #[cfg(test)]
    if linecon_engine::own_servers::look_up_refused(host) {
        return Err(linecon_engine::own_servers::error(host));
    }
    Ok((host, port).to_socket_addrs()?.map(|a| a.ip()).collect())
}

/// Asks the server what it offers, without making whoever is closing this pane wait for it.
fn probe_unless_stopped(
    host: &str,
    port: u16,
    shared: &PaneShared,
) -> Option<negotiation::ServerOffer> {
    let (tx, rx) = std::sync::mpsc::channel();
    let host = host.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(negotiation::probe(&host, port, Duration::from_secs(5)).ok());
    });
    while !shared.stop.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(offer) => return offer,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
    None
}

/// PuTTY's own question for the passphrase of the key it was given.
pub(crate) fn is_key_prompt(prompt: &Prompt) -> bool {
    !prompt.from_server
        && prompt.fields.len() == 1
        && !prompt.fields[0].echo
        && prompt.fields[0].text.starts_with("Passphrase for key \"")
}

/// Is this the key file's passphrase being asked for, by PuTTY or by the conversion of
/// an OpenSSH key?
pub fn is_key_passphrase_prompt(prompt: &Prompt) -> bool {
    is_key_prompt(prompt)
        || (!prompt.from_server
            && prompt.name.as_deref() == Some(KEY_PROMPT_NAME)
            && prompt.fields.len() == 1
            && !prompt.fields[0].echo)
}

/// A key file that takes no longer than this to read is not worth a message.
const SAY_KEY_WAIT_AFTER: Duration = Duration::from_millis(500);

/// What to say about a key file waited for since `began`, or nothing while the wait is short.
pub fn key_wait_words(began: Instant, path: &str) -> Option<String> {
    if began.elapsed() < SAY_KEY_WAIT_AFTER {
        return None;
    }
    let path = std::path::Path::new(path);
    let name = path.file_name().unwrap_or(path.as_os_str());
    Some(format!(
        "Getting the key file {} ready\u{2026}",
        name.to_string_lossy()
    ))
}

/// How long until `key_wait_words` has something to say, if it hasn't yet.
pub fn key_wait_words_in(began: Instant) -> Option<Duration> {
    SAY_KEY_WAIT_AFTER.checked_sub(began.elapsed())
}

const KEY_PROMPT_NAME: &str = "SSH key passphrase";

/// Said when a typed passphrase does not open the key.
pub(crate) const KEY_PASSPHRASE_WRONG: &str = "That passphrase does not open this key.";

/// What the saved login can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoAnswer {
    /// A single hidden password field.
    Password,
    /// A visible username field followed by a hidden password field, asked together.
    UserAndPassword,
}

impl AutoAnswer {
    /// The answers, one per field. `None` when the prompt wants a username and there is none.
    pub fn answers(self, username: Option<&str>, password: &str) -> Option<Vec<String>> {
        match self {
            AutoAnswer::Password => Some(vec![password.to_string()]),
            AutoAnswer::UserAndPassword => username
                .filter(|u| !u.is_empty())
                .map(|u| vec![u.to_string(), password.to_string()]),
        }
    }
}

/// Whether to answer this prompt with the saved password, and in what shape. Only once per
/// connection, so a wrong password falls back to the user instead of locking the
/// account. Never through a jump host, because the prompt could be the jump
/// host's own and the password would go to the wrong machine. Any other question goes to
/// the person.
pub fn auto_answer_kind(
    prompt: &Prompt,
    already_tried: bool,
    through_proxy: bool,
) -> Option<AutoAnswer> {
    if already_tried || through_proxy {
        return None;
    }
    let asks = |field: &linecon_engine::PromptField, words: &[&str]| {
        let text = field.text.to_lowercase();
        words.iter().any(|w| text.contains(w))
    };
    match prompt.fields.as_slice() {
        [pw] if !pw.echo && asks(pw, &["password"]) => Some(AutoAnswer::Password),
        [user, pw]
            if user.echo
                && asks(user, &["user", "login"])
                && !asks(user, &["password"])
                && !pw.echo
                && asks(pw, &["password"]) =>
        {
            Some(AutoAnswer::UserAndPassword)
        }
        _ => None,
    }
}

/// Is this field asking for a password? Passphrases and one-time codes are not
/// things to save as a login.
pub fn is_password_field(field: &linecon_engine::PromptField) -> bool {
    !field.echo && field.text.to_lowercase().contains("password")
}

/// Is this field asking for a username?
pub fn is_username_field(field: &linecon_engine::PromptField) -> bool {
    field.echo && {
        let text = field.text.to_lowercase();
        text.contains("login") || text.contains("user")
    }
}

/// Why a prompt that goes to the user is being asked again. Only a hidden password field
/// counts. The same question after the user answered it means their answer was refused;
/// otherwise, if the saved password was sent, that one was.
pub fn refusal_of(prompt: &Prompt, answered: &[String], saved_sent: bool) -> Refusal {
    if !prompt.fields.iter().any(is_password_field) {
        return Refusal::None;
    }
    let same = !answered.is_empty()
        && answered.len() == prompt.fields.len()
        && answered
            .iter()
            .zip(&prompt.fields)
            .all(|(a, f)| *a == f.text);
    match (same, saved_sent) {
        (true, _) => Refusal::Typed,
        (false, true) => Refusal::Saved,
        (false, false) => Refusal::None,
    }
}

/// The answers the saved login gives to this prompt, if any. The password is looked up
/// only once the prompt is one we will answer, so a locked store is not asked for
/// passphrase or code prompts, or after the saved password was already tried.
pub fn saved_answers(
    prompt: &Prompt,
    already_tried: bool,
    through_proxy: bool,
    username: Option<&str>,
    lookup: Option<&PasswordLookup>,
) -> Option<Vec<String>> {
    let kind = auto_answer_kind(prompt, already_tried, through_proxy)?;
    let password = lookup?()?;
    kind.answers(username, password.as_str())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Connecting,
    Live,
    Closed { reason: Option<String> },
}

/// Why a password prompt on screen is a repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Refusal {
    /// The first time this is asked.
    #[default]
    None,
    /// The saved password was sent and the device refused it.
    Saved,
    /// The password the user typed for this same question was refused.
    Typed,
}

/// A question the user has to answer before the session can go on.
#[derive(Debug, Clone)]
pub enum Pending {
    Prompt(Prompt),
    HostKey(HostKeyPrompt),
    /// Telnet over TLS: the server's certificate is not one that can be trusted unasked.
    Cert(linecon_engine::tls::CertDecision),
}

/// What came of getting a key file ready.
struct KeyResult {
    path: String,
    /// The file as it was just before it was read.
    stamp: Option<Stamp>,
    prepared: Prepared,
    /// The passphrase that was tried, if there was one.
    passphrase: Option<Zeroizing<String>>,
    /// It was the one saved with the login.
    from_saved: bool,
}

pub struct PaneShared {
    pub core: Mutex<TermCore>,
    pub status: Mutex<Status>,
    pub pending: Mutex<Option<Pending>>,
    pub failure: Mutex<Option<NegotiationFailure>>,
    pub title: Mutex<String>,
    pub clipboard: Mutex<Option<String>>,
    pub local_echo: AtomicBool,
    /// The character set the device speaks; text is converted to and from UTF-8 at the edge.
    encoding: Mutex<linecon_config::Encoding>,
    /// Everything sent to the device, so tests can check exactly what went out.
    #[cfg(test)]
    pub sent: Mutex<Vec<u8>>,
    /// The answers given to host key questions, so tests can tell refusing from trusting.
    #[cfg(test)]
    pub verdicts: Mutex<Vec<HostKeyVerdict>>,
    /// The user has typed or pasted into this connection, so no automatic sign-in follows.
    pub typed: AtomicBool,
    pub stop: AtomicBool,
    /// Has this pane ever had a working connection?
    pub ever_live: AtomicBool,
    /// May auto-reconnect act on the current closure?
    pub may_retry: AtomicBool,
    /// The card on screen is asking for an OpenSSH key's passphrase, not PuTTY.
    asking_for_key: AtomicBool,
    /// Why the prompt now pending is being asked again, if it is.
    pub refusal: Mutex<Refusal>,
    /// The questions the user last answered on this connection.
    answered: Mutex<Vec<String>>,
    /// Answered, so connect again.
    retry_with_key: AtomicBool,
    /// Used to convert the key, then to answer PuTTY when it asks for the same thing.
    key_passphrase: Mutex<Option<Zeroizing<String>>>,
    /// The last passphrase given for the key on this connection, kept for later tabs once
    /// the session is live.
    key_candidate: Mutex<Option<Zeroizing<String>>>,
    /// The saved key passphrase was sent on this connection.
    saved_key_tried: AtomicBool,
    /// The key asked again after the saved passphrase was sent: it no longer opens it.
    pub(crate) saved_key_failed: AtomicBool,
    /// The key file as it was when this connection read it, so that the session's thread never
    /// has to look at the drive it is on.
    key_stamp: Mutex<Option<Stamp>>,
    /// A key file read on its own thread, waiting to be picked up.
    key_done: Mutex<Option<(u64, KeyResult)>>,
    lookup_done: Mutex<Option<(u64, LookupResult)>>,
    /// A telnet over TLS connection made on its own thread, waiting to be picked up.
    dial_done: Mutex<Option<(u64, DialResult)>>,
    /// The device only speaks SSH-1, and the legacy toggle allows it.
    pub wants_ssh1: AtomicBool,
    /// The session's logs, shared so they can be started and stopped from the menu.
    log: LogWriter,
    /// Logging is on: a reconnect starts a new log.
    log_wanted: AtomicBool,
    /// Not on screen in the window in front, so its output is drawn less often. Set by the
    /// app each frame.
    pub out_of_view: AtomicBool,
    /// The device rang the bell since the app last looked.
    pub bell: AtomicBool,
    /// Words to watch for in the output (lower case), set by the app. Empty when not watching.
    pub watch: Mutex<Vec<String>>,
    /// The unfinished word at the end of the last output, for the watch.
    watch_carry: Mutex<crate::highlight::WatchCarry>,
    /// One of the watched words came up since the app last looked.
    pub watch_hit: AtomicBool,
}

impl PaneShared {
    fn new(core: TermCore, status: Status, log_wanted: bool, repaint: Repaint) -> Self {
        Self {
            core: Mutex::new(core),
            status: Mutex::new(status),
            pending: Mutex::new(None),
            failure: Mutex::new(None),
            title: Mutex::new(String::new()),
            clipboard: Mutex::new(None),
            local_echo: AtomicBool::new(false),
            encoding: Mutex::new(linecon_config::Encoding::Utf8),
            #[cfg(test)]
            sent: Mutex::new(Vec::new()),
            #[cfg(test)]
            verdicts: Mutex::new(Vec::new()),
            typed: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            ever_live: AtomicBool::new(false),
            may_retry: AtomicBool::new(false),
            asking_for_key: AtomicBool::new(false),
            refusal: Mutex::new(Refusal::None),
            answered: Mutex::new(Vec::new()),
            retry_with_key: AtomicBool::new(false),
            key_passphrase: Mutex::new(None),
            key_candidate: Mutex::new(None),
            saved_key_tried: AtomicBool::new(false),
            saved_key_failed: AtomicBool::new(false),
            key_stamp: Mutex::new(None),
            key_done: Mutex::new(None),
            lookup_done: Mutex::new(None),
            dial_done: Mutex::new(None),
            wants_ssh1: AtomicBool::new(false),
            log: LogWriter::new(repaint),
            log_wanted: AtomicBool::new(log_wanted),
            out_of_view: AtomicBool::new(false),
            bell: AtomicBool::new(false),
            watch: Mutex::new(Vec::new()),
            watch_carry: Mutex::new(Default::default()),
            watch_hit: AtomicBool::new(false),
        }
    }

    /// Starts a log if logging is on and there is none. `asked` when it was started by hand.
    /// `go_on` when the pane connected again by itself, which must not cost what is logged.
    fn open_log(
        &self,
        options: Option<&LogOptions>,
        asked: bool,
        go_on: bool,
    ) -> Result<(), String> {
        let Some(options) = options else {
            return Err("this session has nowhere to log to".to_string());
        };
        if !self.log_wanted.load(Ordering::SeqCst) {
            return Ok(());
        }
        let opened = if go_on {
            self.log.go_on(options)
        } else {
            self.log.open(options, asked)
        };
        opened.map_err(|e| e.to_string())
    }

    /// Takes what the device sent: logs it, draws it, and keeps any title, clipboard text or
    /// bell for the app. Returns the terminal's answers to send back, and whether it rang.
    pub(crate) fn take_output(&self, data: &[u8]) -> (Vec<u8>, bool) {
        let encoding = *self.encoding.lock().unwrap();
        let decoded;
        let data = if encoding == linecon_config::Encoding::Utf8 {
            data
        } else {
            decoded = encoding.decode(data);
            &decoded
        };
        self.log.write(data, &self.stop);
        let out = self.core.lock().unwrap().feed(data);
        if let Some(title) = out.title {
            *self.title.lock().unwrap() = title;
        }
        if let Some(text) = out.clipboard {
            *self.clipboard.lock().unwrap() = Some(text);
        }
        if out.bell {
            self.bell.store(true, Ordering::Relaxed);
        }
        let watch = self.watch.lock().unwrap();
        if !watch.is_empty()
            && crate::highlight::output_has_word(
                data,
                &watch,
                &mut self.watch_carry.lock().unwrap(),
            )
        {
            self.watch_hit.store(true, Ordering::Relaxed);
        }
        (out.replies, out.bell)
    }
}

pub struct Pane {
    pub spec: PaneSpec,
    pub shared: Arc<PaneShared>,
    session: Option<Arc<Session>>,
    pump: Option<std::thread::JoinHandle<()>>,
    repaint: Repaint,
    pub reconnect_at: Option<Instant>,
    /// The person told this tab to stop retrying. Lasts until they reconnect by hand.
    pub retry_stopped: bool,
    /// This connection fell back to SSH-1. It lasts for the one connection: an attacker who
    /// forced it once should not keep it for the life of the pane.
    on_ssh1_fallback: bool,
    /// Tests only: offline demo panes are raw, so the not-encrypted tag stays off
    /// unless a test asks for it.
    #[cfg(test)]
    pub plain_tag_off: bool,
    /// Test only: stands in for a verified, running relay on a pane that has no session.
    #[cfg(test)]
    pub tls_live_for_test: bool,
    starting_ssh1_fallback: bool,
    /// The log goes on where the last connection's ended, even when logs replace.
    log_goes_on: bool,
    lookup_generation: u64,
    waiting_on_lookup: Option<(u64, Settings)>,
    /// The connection to make once its key file is ready.
    waiting_on_key: Option<(u64, Settings)>,
    /// When the wait for that key file began.
    key_wait_began: Instant,
    /// The public key pin of the certificate the user just chose to trust, used for the one
    /// connection that follows so that exactly that certificate is the one accepted.
    trusted_pin: Option<String>,
    pub look_up: fn(&str, u16) -> std::io::Result<Vec<std::net::IpAddr>>,
    pub reconnect_attempts: u32,
}

fn reconnect_delay(attempts: u32) -> Duration {
    Duration::from_secs(u64::from(1u32 << attempts.min(5)))
}

impl Pane {
    pub fn new(spec: PaneSpec, repaint: Repaint) -> Self {
        let core = TermCore::new(TermSize { cols: 80, rows: 24 }, spec.scrollback);
        let shared = Arc::new(PaneShared::new(
            core,
            Status::Connecting,
            spec.log_at_start,
            repaint.clone(),
        ));
        *shared.encoding.lock().unwrap() = spec.encoding;
        let mut pane = Self {
            spec,
            shared,
            session: None,
            pump: None,
            repaint,
            reconnect_at: None,
            retry_stopped: false,
            reconnect_attempts: 0,
            on_ssh1_fallback: false,
            #[cfg(test)]
            plain_tag_off: false,
            #[cfg(test)]
            tls_live_for_test: false,
            starting_ssh1_fallback: false,
            log_goes_on: false,
            lookup_generation: 0,
            waiting_on_lookup: None,
            waiting_on_key: None,
            key_wait_began: Instant::now(),
            trusted_pin: None,
            look_up: system_look_up,
        };
        pane.connect();
        pane
    }

    /// A pane with no connection, for tests and screenshots.
    #[cfg(test)]
    pub fn offline(spec: PaneSpec, repaint: Repaint) -> Self {
        let core = TermCore::new(TermSize { cols: 80, rows: 24 }, spec.scrollback);
        let shared = Arc::new(PaneShared::new(
            core,
            Status::Live,
            spec.log_at_start,
            repaint.clone(),
        ));
        *shared.encoding.lock().unwrap() = spec.encoding;
        Self {
            spec,
            shared,
            session: None,
            pump: None,
            repaint,
            reconnect_at: None,
            retry_stopped: false,
            reconnect_attempts: 0,
            on_ssh1_fallback: false,
            #[cfg(test)]
            plain_tag_off: true,
            #[cfg(test)]
            tls_live_for_test: false,
            starting_ssh1_fallback: false,
            log_goes_on: false,
            lookup_generation: 0,
            waiting_on_lookup: None,
            waiting_on_key: None,
            key_wait_began: Instant::now(),
            trusted_pin: None,
            look_up: system_look_up,
        }
    }

    pub fn connect(&mut self) {
        self.log_goes_on = false;
        self.connect_now();
    }

    /// Connects without anyone asking for it, so the log so far is kept.
    fn connect_again(&mut self) {
        self.log_goes_on = true;
        self.connect_now();
    }

    fn connect_now(&mut self) {
        if self.starting_ssh1_fallback {
            self.starting_ssh1_fallback = false;
            self.on_ssh1_fallback = true;
        } else if self.on_ssh1_fallback {
            self.on_ssh1_fallback = false;
            self.spec.policy.version = SshVersion::V2;
            let policy = self.spec.policy.clone();
            self.spec.settings.algorithms(&policy);
        }
        self.stop_pump();
        self.reconnect_at = None;
        self.retry_stopped = false;
        self.shared.stop.store(false, Ordering::SeqCst);
        if self.shared.ever_live.load(Ordering::SeqCst) {
            self.shared.core.lock().unwrap().reset_modes();
            self.shared.local_echo.store(false, Ordering::SeqCst);
        }
        *self.shared.status.lock().unwrap() = Status::Connecting;
        *self.shared.pending.lock().unwrap() = None;
        *self.shared.refusal.lock().unwrap() = Refusal::None;
        self.shared.answered.lock().unwrap().clear();
        *self.shared.failure.lock().unwrap() = None;

        self.lookup_generation += 1;
        let settings = self.spec.settings.clone();
        match settings.get("PublicKeyFile").map(str::to_string) {
            Some(path) => self.prepare_key(path, settings),
            None => self.connect_with(settings),
        }
    }

    /// The rest of `connect`, once the key file is ready or there is none.
    fn connect_with(&mut self, mut settings: Settings) {
        let size = self.shared.core.lock().unwrap().size();
        settings.terminal_size(size.cols as u16, size.rows as u16);
        // Telnet over TLS checks the certificate against the name that was typed, so the
        // name is not swapped for an address; the TLS dial looks it up on its own thread.
        let lookup = if settings.get("Protocol") == Some("telnets") {
            None
        } else {
            settings.name_to_look_up()
        };
        match lookup {
            Some((host, port)) => self.look_up_first(host, port, settings),
            None => self.open_session(settings),
        }
    }

    /// PuTTY looks names up on the one thread all sessions share, and waits. Doing it here
    /// first means a dead DNS server fails this session alone, and a slow one is waited on
    /// once: PuTTY is handed the address when there is just one.
    fn look_up_first(&mut self, host: String, port: u16, settings: Settings) {
        let look_up = self.look_up;
        let generation = self.lookup_generation;
        self.waiting_on_lookup = Some((generation, settings));
        let shared = self.shared.clone();
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let result = look_up(&host, port).map_err(|e| format!("could not look up {host}: {e}"));
            let mut done = shared.lookup_done.lock().unwrap();
            // A slow lookup from an earlier connect must not replace a newer one's answer.
            if done.as_ref().is_none_or(|(newest, _)| *newest < generation) {
                *done = Some((generation, result));
            }
            drop(done);
            repaint();
        });
    }

    /// Picks up a finished TLS dial: a session to run, a certificate to ask about, or a failure.
    fn finish_dial(&mut self) {
        let Some((generation, result)) = self.shared.dial_done.lock().unwrap().take() else {
            return;
        };
        // A newer connect or a stop has moved on from this one.
        if generation != self.lookup_generation || self.shared.stop.load(Ordering::SeqCst) {
            return;
        }
        match result {
            Ok(session) => self.start_session(session),
            Err(linecon_engine::OpenError::Certificate(decision)) => {
                *self.shared.pending.lock().unwrap() = Some(Pending::Cert(decision));
            }
            Err(e) => {
                *self.shared.status.lock().unwrap() = Status::Closed {
                    reason: Some(e.to_string()),
                };
            }
        }
    }

    fn finish_lookup(&mut self) {
        self.finish_dial();
        let Some((generation, result)) = self.shared.lookup_done.lock().unwrap().take() else {
            return;
        };
        // A newer connect or a stop has moved on from this one.
        if generation != self.lookup_generation {
            return;
        }
        let Some((_, mut settings)) = self.waiting_on_lookup.take() else {
            return;
        };
        match result {
            Ok(addresses) => {
                settings.use_looked_up_address(&addresses);
                self.open_session(settings)
            }
            Err(reason) => {
                *self.shared.status.lock().unwrap() = Status::Closed {
                    reason: Some(reason),
                };
            }
        }
    }

    fn open_session(&mut self, settings: Settings) {
        if settings.get("Protocol") == Some("telnets") {
            // The relay uses PuTTY's proxy setting itself, so a jump host cannot be combined
            // with it. Say so rather than quietly connecting some other way.
            if settings.get("ProxyHost").is_some() {
                self.session = None;
                *self.shared.status.lock().unwrap() = Status::Closed {
                    reason: Some(
                        "Telnet over TLS cannot go through a jump host. Clear the jump host for this session."
                            .to_string(),
                    ),
                };
                return;
            }
            self.dial_telnets(settings);
            return;
        }
        match Session::open(&settings) {
            Ok(session) => self.start_session(session),
            Err(e) => {
                self.session = None;
                *self.shared.status.lock().unwrap() = Status::Closed {
                    reason: Some(e.to_string()),
                };
            }
        }
    }

    fn start_session(&mut self, session: Session) {
        let session = Arc::new(session);
        self.session = Some(session.clone());
        let shared = self.shared.clone();
        let spec = self.spec.clone();
        let repaint = self.repaint.clone();
        let log_goes_on = self.log_goes_on;
        self.pump = Some(std::thread::spawn(move || {
            pump(session, shared, spec, log_goes_on, repaint);
        }));
    }

    /// Telnet over TLS: the handshake waits on the network, so it runs on its own thread and
    /// the result is picked up on the next tick. The proxy keys PuTTY needs exist only in the
    /// copy of the settings made inside `open_telnets`, never in `self.spec`.
    fn dial_telnets(&mut self, settings: Settings) {
        let trust = linecon_engine::tls::TrustParams {
            store: self
                .spec
                .cert_store
                .clone()
                .unwrap_or_else(|| Arc::new(linecon_engine::certs::MemoryCerts::default())),
            extra_roots: Vec::new(),
            expect: self.trusted_pin.take(),
            today: linecon_engine::tls::today(),
            timeout: Duration::from_secs(10),
        };
        let generation = self.lookup_generation;
        let shared = self.shared.clone();
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let result = Session::open_telnets(&settings, &trust);
            let mut done = shared.dial_done.lock().unwrap();
            if done.as_ref().is_none_or(|(newest, _)| *newest < generation) {
                *done = Some((generation, result));
            }
            drop(done);
            repaint();
        });
    }

    /// The person chose to trust the certificate being asked about: connect again, accepting
    /// exactly that one. Only a `telnets` session has a certificate to trust.
    pub fn trust_certificate(&mut self) {
        let pending = self.shared.pending.lock().unwrap().take();
        let Some(Pending::Cert(decision)) = pending else {
            *self.shared.pending.lock().unwrap() = pending;
            return;
        };
        if self.spec.settings.get("Protocol") == Some("telnets") {
            self.trusted_pin = Some(decision.spki);
            // The same attempt goes on, whoever began it.
            self.connect_now();
        }
    }

    /// The person declined the certificate: nothing was sent, so the tab just ends.
    pub fn refuse_certificate(&mut self) {
        *self.shared.pending.lock().unwrap() = None;
        *self.shared.status.lock().unwrap() = Status::Closed {
            reason: Some("The server's certificate was not trusted.".to_string()),
        };
    }

    /// Gets the key file ready on a thread of its own, since it may be on a share that has
    /// stopped answering. The result is picked up on the next tick.
    fn prepare_key(&mut self, path: String, settings: Settings) {
        let generation = self.lookup_generation;
        self.waiting_on_key = Some((generation, settings));
        self.key_wait_began = Instant::now();
        let typed = self.shared.key_passphrase.lock().unwrap().clone();
        // The one saved with the login, unless it has already failed.
        let saved = if self.shared.saved_key_failed.load(Ordering::SeqCst) {
            None
        } else {
            self.spec.key_passphrase.clone()
        };
        let shared = self.shared.clone();
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let mut from_saved = false;
            let stamp = crate::key_passphrases::stamp(&path);
            let passphrase = typed
                .or_else(|| crate::key_passphrases::recall(&path, stamp))
                .or_else(|| {
                    let saved = saved.and_then(|lookup| lookup());
                    from_saved = saved.is_some();
                    saved
                });
            let prepared =
                crate::openssh_keys::prepare(&path, passphrase.as_ref().map(|p| p.as_str()));
            let mut done = shared.key_done.lock().unwrap();
            // A slow read from an earlier connect must not replace a newer one's answer.
            if done.as_ref().is_none_or(|(newest, _)| *newest < generation) {
                *done = Some((
                    generation,
                    KeyResult {
                        path,
                        stamp,
                        prepared,
                        passphrase,
                        from_saved,
                    },
                ));
            }
            drop(done);
            repaint();
        });
    }

    /// What the session is held up by, once its key file has kept it waiting long enough to
    /// notice. A file that is read at once is never mentioned, since that would only flicker.
    /// The saved passphrase is fetched in the same wait, so this doesn't claim to be reading.
    pub fn slow_key(&self) -> Option<String> {
        let (_, settings) = self.waiting_on_key.as_ref()?;
        key_wait_words(self.key_wait_began, settings.get("PublicKeyFile")?)
    }

    /// How long until `slow_key` has something to say, if it is still waiting and hasn't yet.
    pub fn slow_key_in(&self) -> Option<Duration> {
        self.waiting_on_key.as_ref()?;
        key_wait_words_in(self.key_wait_began)
    }

    /// Picks up a key file that is ready: connects with it, asks for its passphrase, or says
    /// what is wrong with it.
    fn finish_key(&mut self) {
        let Some((generation, result)) = self.shared.key_done.lock().unwrap().take() else {
            return;
        };
        // A newer connect or a stop has moved on from this one.
        if generation != self.lookup_generation {
            return;
        }
        let Some((_, mut settings)) = self.waiting_on_key.take() else {
            return;
        };
        let path = result.path;
        *self.shared.key_stamp.lock().unwrap() = result.stamp;
        let ask = |error: Option<&str>| {
            self.shared.asking_for_key.store(true, Ordering::SeqCst);
            let host = settings.get("HostName").unwrap_or_default();
            *self.shared.pending.lock().unwrap() = Some(Pending::Prompt(key_prompt(
                &path,
                &self.spec.name,
                host,
                error,
            )));
        };
        match result.prepared {
            Prepared::AsIs => self.connect_with(settings),
            Prepared::Converted(out) => {
                settings.set("PublicKeyFile", out.display().to_string());
                if let Some(passphrase) = result.passphrase {
                    // Kept for later tabs once this one connects.
                    self.shared
                        .key_candidate
                        .lock()
                        .unwrap()
                        .get_or_insert(passphrase);
                }
                self.connect_with(settings);
            }
            Prepared::NeedsPassphrase => ask(None),
            Prepared::WrongPassphrase => {
                *self.shared.key_passphrase.lock().unwrap() = None;
                crate::key_passphrases::forget(&path);
                if result.from_saved {
                    // The saved one is kept: the card says it failed and typing a new
                    // one replaces it.
                    self.shared.saved_key_failed.store(true, Ordering::SeqCst);
                    ask(None);
                } else {
                    ask(Some(KEY_PASSPHRASE_WRONG));
                }
            }
            Prepared::Failed(reason) => {
                *self.shared.status.lock().unwrap() = Status::Closed {
                    reason: Some(reason),
                };
            }
        }
    }

    fn stop_pump(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.session = None;
        if let Some(handle) = self.pump.take() {
            let _ = handle.join();
        }
    }

    /// Starts logging now, and after each reconnect. `take_log_started` says how it went.
    pub fn start_log(&self) -> Result<(), String> {
        self.shared.log_wanted.store(true, Ordering::SeqCst);
        self.shared.open_log(self.spec.log.as_ref(), true, false)
    }

    /// How a log started by hand went and where it is going, once that is known.
    pub fn take_log_started(&self) -> Option<Result<PathBuf, String>> {
        self.shared.log.take_started()
    }

    /// The session's logs, which can outlive the pane.
    pub(crate) fn log_writer(&self) -> &LogWriter {
        &self.shared.log
    }

    /// Tells the session to end, ahead of dropping the pane, so many can end at once.
    pub fn begin_close(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }

    /// Stops logging, until it is started again.
    pub fn stop_log(&self) {
        self.shared.log_wanted.store(false, Ordering::SeqCst);
        self.shared.log.close();
    }

    /// True when everything on this session crosses the network in clear: telnet and raw.
    /// SSH and serial are not.
    pub fn is_unencrypted(&self) -> bool {
        #[cfg(test)]
        if self.plain_tag_off {
            return false;
        }
        matches!(self.spec.settings.get("Protocol"), Some("telnet" | "raw"))
    }

    /// True when this is a telnets session whose certificate was accepted and whose relay is
    /// running. A session still negotiating, waiting on a certificate answer, or ended makes
    /// no claim either way.
    pub fn is_encrypted_tls(&self) -> bool {
        #[cfg(test)]
        if self.tls_live_for_test {
            return true;
        }
        self.spec.settings.get("Protocol") == Some("telnets")
            && self.session.is_some()
            && matches!(self.status(), Status::Live)
    }

    /// What is wrong with this session's log, until that is over or it is dismissed.
    pub fn log_problem(&self) -> Option<String> {
        self.shared.log.problem()
    }

    /// Hides the warning. A new problem brings it back.
    pub fn dismiss_log_problem(&self) {
        self.shared.log.dismiss_problem();
    }

    /// The log's file is open and output goes to it.
    #[cfg(test)]
    pub fn is_logging(&self) -> bool {
        self.shared.log.is_on()
    }

    /// Logging, or waiting for the file to open.
    pub fn is_log_active(&self) -> bool {
        self.shared.log.is_active()
    }

    /// The log being written, or the last one written.
    pub fn log_file(&self) -> Option<PathBuf> {
        self.shared.log.file()
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }

    /// Why the session ended, when it has and said so.
    pub fn status_reason(&self) -> Option<String> {
        match self.status() {
            Status::Closed { reason } => reason,
            _ => None,
        }
    }

    /// The saved key passphrase was sent and the key asked again.
    pub fn saved_key_failed(&self) -> bool {
        self.shared.saved_key_failed.load(Ordering::SeqCst)
    }

    /// Changes each time the pane connects again or is disconnected.
    pub fn connection(&self) -> u64 {
        self.lookup_generation
    }

    pub fn send(&self, data: &[u8]) {
        self.shared.typed.store(true, Ordering::SeqCst);
        let encoding = *self.shared.encoding.lock().unwrap();
        let wire;
        let out = if encoding == linecon_config::Encoding::Utf8 {
            data
        } else {
            wire = encoding.encode(data);
            &wire
        };
        #[cfg(test)]
        self.shared.sent.lock().unwrap().extend_from_slice(out);
        if let Some(session) = &self.session {
            session.send(out);
        }
        if self.shared.local_echo.load(Ordering::Relaxed) {
            self.shared.core.lock().unwrap().feed(data);
        }
    }

    pub fn resize(&self, size: TermSize) {
        let mut core = self.shared.core.lock().unwrap();
        if core.size() != size {
            core.resize(size);
            drop(core);
            if let Some(session) = &self.session {
                session.resize(size.cols as u16, size.rows as u16);
            }
        }
    }

    pub fn send_break(&self) {
        if let Some(session) = &self.session {
            session.special(Special::Break);
        }
    }

    pub fn answer_prompt(&self, answers: &[&str]) {
        let pending = self.shared.pending.lock().unwrap().take();
        if let Some(Pending::Prompt(prompt)) = &pending {
            *self.shared.answered.lock().unwrap() =
                prompt.fields.iter().map(|f| f.text.clone()).collect();
        }
        *self.shared.refusal.lock().unwrap() = Refusal::None;
        if matches!(&pending, Some(Pending::Prompt(p)) if is_key_prompt(p)) {
            let answer = answers.first().copied().unwrap_or_default();
            *self.shared.key_candidate.lock().unwrap() = Some(Zeroizing::new(answer.to_string()));
        }
        if self.shared.asking_for_key.swap(false, Ordering::SeqCst) {
            let answer = answers.first().copied().unwrap_or_default();
            *self.shared.key_passphrase.lock().unwrap() = Some(Zeroizing::new(answer.to_string()));
            self.shared.retry_with_key.store(true, Ordering::SeqCst);
            (self.repaint)();
            return;
        }
        if let Some(session) = &self.session {
            session.answer_prompt(answers);
        }
    }

    pub fn cancel_prompt(&self) {
        *self.shared.pending.lock().unwrap() = None;
        *self.shared.refusal.lock().unwrap() = Refusal::None;
        *self.shared.key_candidate.lock().unwrap() = None;
        if self.shared.asking_for_key.swap(false, Ordering::SeqCst) {
            *self.shared.status.lock().unwrap() = Status::Closed {
                reason: Some("the key's passphrase was not given".to_string()),
            };
            return;
        }
        if let Some(session) = &self.session {
            session.cancel_prompt();
        }
    }

    pub fn answer_hostkey(&self, verdict: HostKeyVerdict) {
        #[cfg(test)]
        self.shared.verdicts.lock().unwrap().push(verdict);
        *self.shared.pending.lock().unwrap() = None;
        if let Some(session) = &self.session {
            session.answer_hostkey(verdict);
        }
    }

    /// Ends the connection and keeps the tab and its text, like a session the far end closed.
    /// It does not start the automatic reconnect; Reconnect brings the session back.
    pub fn disconnect(&mut self) {
        self.stop_pump();
        self.lookup_generation += 1;
        self.waiting_on_lookup = None;
        self.waiting_on_key = None;
        self.reconnect_at = None;
        self.retry_stopped = true;
        *self.shared.pending.lock().unwrap() = None;
        *self.shared.refusal.lock().unwrap() = Refusal::None;
        *self.shared.status.lock().unwrap() = Status::Closed {
            reason: Some("You disconnected this session.".to_string()),
        };
    }

    /// Stop the countdown for this tab. The tab and its scrollback stay; the saved
    /// auto reconnect setting is untouched, and connecting again turns retrying back on.
    pub fn stop_retrying(&mut self) {
        self.reconnect_at = None;
        self.retry_stopped = true;
    }

    /// Follow-up after a closure: fall back to SSH-1 if that is what the device
    /// needs, otherwise reconnect on a schedule if this session asked for that.
    pub fn tick_reconnect(&mut self) {
        self.finish_key();
        self.finish_lookup();
        if self.shared.retry_with_key.swap(false, Ordering::SeqCst) {
            self.connect_again();
            return;
        }
        if self.shared.wants_ssh1.swap(false, Ordering::SeqCst) {
            self.spec.policy.version = SshVersion::V1;
            let policy = self.spec.policy.clone();
            self.spec.settings.algorithms(&policy);
            self.shared.core.lock().unwrap().feed(
                b"\r\n[linecon0: this device only offered SSH-1, which is weak. Falling back \
                  because legacy algorithms are on. If it normally speaks SSH-2, something may \
                  be interfering.]\r\n",
            );
            self.starting_ssh1_fallback = true;
            self.connect_again();
            return;
        }
        if !self.spec.auto_reconnect || self.retry_stopped {
            return;
        }
        match self.status() {
            Status::Closed { .. } if self.shared.may_retry.load(Ordering::SeqCst) => {
                let now = Instant::now();
                match self.reconnect_at {
                    None => {
                        self.reconnect_at = Some(now + reconnect_delay(self.reconnect_attempts));
                    }
                    Some(at) if now >= at => {
                        self.reconnect_attempts += 1;
                        self.connect_again();
                    }
                    Some(_) => {}
                }
            }
            Status::Live => self.reconnect_attempts = 0,
            _ => {}
        }
    }
}

/// Whether a closed connection is worth retrying automatically. It must have
/// worked at some point, or retrying just repeats a mistake. For SSH the engine
/// says whether the connection was `dropped`; Telnet, raw and serial can't tell,
/// so any close is treated as a drop. Anything the user refused stays refused.
pub fn may_retry(ever_live: bool, is_ssh: bool, dropped: bool, reason: Option<&str>) -> bool {
    let refused = reason.is_some_and(|r| r.contains("aborted") || r.contains("abandoned"));
    ever_live && !refused && (dropped || !is_ssh)
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.shared.log.pane_closed();
        self.stop_pump();
        // Without a connection there is no pump to end the log.
        self.shared.log.close();
    }
}

/// Marks the pane closed if its pump panics, rather than leaving it looking connected.
struct PumpGuard(Arc<PaneShared>);

impl Drop for PumpGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut status = self.0.status.lock().unwrap_or_else(|e| e.into_inner());
            *status = Status::Closed {
                reason: Some("internal error in this session".to_string()),
            };
        }
    }
}

/// Sends what the automatic sign-in decided on.
fn answer_login(session: &Session, spec: &PaneSpec, step: crate::telnet_login::Step) {
    use crate::telnet_login::Step;
    match step {
        Step::Nothing => {}
        Step::SendUser => {
            let user = spec.telnet_login.as_ref().map(|l| l.user.as_str());
            session.send(format!("{}\r", user.unwrap_or_default()).as_bytes());
        }
        Step::SendPassword => {
            // Looked up only now, with its prompt on screen.
            if let Some(password) = spec.password.as_ref().and_then(|f| f()) {
                let mut line = zeroize::Zeroizing::new(Vec::from(password.as_bytes()));
                line.push(b'\r');
                session.send(&line);
            }
        }
    }
}

/// A lookup that gives up when the pane is closed. The store can take long to answer, or
/// wait for the user, and closing a pane waits for the thread that asks.
fn until_stopped(lookup: PasswordLookup, shared: &Arc<PaneShared>) -> PasswordLookup {
    let shared = shared.clone();
    Arc::new(move || {
        let (tx, rx) = std::sync::mpsc::channel();
        let lookup = lookup.clone();
        std::thread::spawn(move || tx.send(lookup()));
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(found) => return found,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if shared.stop.load(Ordering::SeqCst) {
                        return None;
                    }
                }
            }
        }
    })
}

fn pump(
    session: Arc<Session>,
    shared: Arc<PaneShared>,
    mut spec: PaneSpec,
    log_goes_on: bool,
    repaint: Repaint,
) {
    spec.password = spec.password.map(|l| until_stopped(l, &shared));
    spec.key_passphrase = spec.key_passphrase.map(|l| until_stopped(l, &shared));
    let _guard = PumpGuard(shared.clone());
    if spec.log.is_some() {
        if let Err(e) = shared.open_log(spec.log.as_ref(), false, log_goes_on) {
            eprintln!("could not start the session log: {e}");
            shared.log.say_not_logging(&e);
            repaint();
        }
    }
    let mut weak_reason = None;
    let mut sent_started = false;
    let mut tried_password = false;
    let mut tried_known_key = false;
    let mut password_refused = false;
    let mut frames = FrameGate::default();
    shared.typed.store(false, Ordering::SeqCst);
    let mut login = spec
        .telnet_login
        .clone()
        .map(crate::telnet_login::Matcher::new);
    while !shared.stop.load(Ordering::SeqCst) {
        if let Some(m) = login.as_mut() {
            if shared.typed.load(Ordering::SeqCst) {
                m.user_took_over();
            }
            m.tick(Instant::now());
            if m.finished() {
                login = None;
            }
        }
        let event = match session.recv_timeout(frames.wait(Instant::now())) {
            Ok(event) => event,
            Err(RecvError::Timeout) => {
                // A quiet device must not leave the screen held.
                let released = shared.core.lock().unwrap().release_overdue_hold();
                if frames.due(Instant::now()) || released {
                    repaint();
                }
                continue;
            }
            Err(RecvError::Disconnected) => break,
        };
        match event {
            Event::Output { data, .. } => {
                let (replies, bell) = shared.take_output(&data);
                if !replies.is_empty() {
                    session.send(&replies);
                }
                if bell {
                    repaint();
                }
                if let Some(m) = login.as_mut() {
                    let step = m.feed(&data, Instant::now());
                    answer_login(&session, &spec, step);
                    if m.refused() {
                        // Stops an automatic reconnect from trying the same password again.
                        password_refused = true;
                    }
                    if m.finished() {
                        login = None;
                    }
                }
            }
            Event::Started | Event::SendOk => {
                if let Some(m) = login.as_mut() {
                    // The device may have sent its prompt before this event was handled.
                    let step = m.started(Instant::now());
                    answer_login(&session, &spec, step);
                }
                if !sent_started {
                    sent_started = true;
                    shared.ever_live.store(true, Ordering::SeqCst);
                    *shared.status.lock().unwrap() = Status::Live;
                    // The key opened, so later tabs on it need not ask, and a reconnect may
                    // send the saved passphrase again.
                    shared.saved_key_tried.store(false, Ordering::SeqCst);
                    shared.saved_key_failed.store(false, Ordering::SeqCst);
                    let candidate = shared.key_candidate.lock().unwrap().take();
                    if let (Some(passphrase), Some(path)) =
                        (candidate, spec.settings.get("PublicKeyFile"))
                    {
                        let stamp = *shared.key_stamp.lock().unwrap();
                        crate::key_passphrases::remember(path, stamp, &passphrase);
                    }
                }
            }
            Event::EchoEdit { echo, .. } => {
                shared.local_echo.store(echo, Ordering::Relaxed);
            }
            Event::Prompt(prompt) if prompt.fields.is_empty() => {
                // A server can send text with no questions, as Arista does at every
                // login. There is nothing to answer, so show it and carry on.
                if let Some(text) = prompt.instruction.as_ref().filter(|t| !t.is_empty()) {
                    let text = format!("{}\r\n", text.replace('\n', "\r\n"));
                    shared.core.lock().unwrap().feed(text.as_bytes());
                }
                session.answer_prompt(&[]);
            }
            Event::Prompt(prompt) => {
                let through_proxy = spec.settings.get("ProxyHost").is_some();
                // PuTTY asking for the passphrase just typed for the conversion. Only that
                // question gets it: any other prompt, a password for one, must not.
                // Failing that, the one that opened this key in an earlier tab, sent once.
                let key_path = spec.settings.get("PublicKeyFile").unwrap_or_default();
                let key_passphrase = if is_key_prompt(&prompt) {
                    let typed = shared.key_passphrase.lock().unwrap().take();
                    typed.or_else(|| {
                        if tried_known_key {
                            // Asked again after it was sent: it no longer opens the key.
                            crate::key_passphrases::forget(key_path);
                            if shared.saved_key_tried.load(Ordering::SeqCst) {
                                shared.saved_key_failed.store(true, Ordering::SeqCst);
                            }
                            return None;
                        }
                        tried_known_key = true;
                        let stamp = *shared.key_stamp.lock().unwrap();
                        crate::key_passphrases::recall(key_path, stamp).or_else(|| {
                            if shared.saved_key_failed.load(Ordering::SeqCst) {
                                return None;
                            }
                            // The one saved with the login, sent once.
                            let saved = spec.key_passphrase.as_ref().and_then(|lookup| lookup());
                            if saved.is_some() {
                                shared.saved_key_tried.store(true, Ordering::SeqCst);
                            }
                            saved
                        })
                    })
                } else {
                    None
                };
                if let Some(passphrase) = key_passphrase {
                    session.answer_prompt(&[passphrase.as_str()]);
                    *shared.key_candidate.lock().unwrap() = Some(passphrase);
                    continue;
                }
                let saved = saved_answers(
                    &prompt,
                    tried_password,
                    through_proxy,
                    spec.settings.get("UserName"),
                    spec.password.as_ref(),
                );
                if let Some(answers) = saved {
                    tried_password = true;
                    let answers: Vec<&str> = answers.iter().map(String::as_str).collect();
                    session.answer_prompt(&answers);
                } else {
                    // Asked again after the saved one was sent: it was refused.
                    password_refused |= tried_password;
                    let refusal =
                        refusal_of(&prompt, &shared.answered.lock().unwrap(), tried_password);
                    *shared.refusal.lock().unwrap() = refusal;
                    *shared.pending.lock().unwrap() = Some(Pending::Prompt(prompt));
                }
            }
            Event::HostKey(key) if spec.trust_new_host_keys && key.is_new_host() => {
                let notice = format!(
                    "\r\n[linecon0: remembered this new host's key: {}]\r\n",
                    key.fingerprint()
                );
                shared.core.lock().unwrap().feed(notice.as_bytes());
                session.answer_hostkey(HostKeyVerdict::AcceptAndStore);
            }
            Event::HostKey(key) => {
                *shared.pending.lock().unwrap() = Some(Pending::HostKey(key));
            }
            Event::WeakCrypto { description } => {
                if spec.accept_weak || negotiation::weak_is_acceptable(&description) {
                    session.answer_weak(true);
                } else {
                    // Legacy is off for this session, so this is a refusal.
                    weak_reason = Some(description);
                    session.answer_weak(false);
                }
            }
            Event::Log(line) => {
                if let Some(notice) = forward_failure_notice(&line) {
                    shared.core.lock().unwrap().feed(notice.as_bytes());
                }
            }
            Event::Fatal(reason) => {
                weak_reason.get_or_insert(reason);
            }
            Event::Closed {
                reason, dropped, ..
            } => {
                // A passphrase PuTTY never asked for does not wait for a later prompt.
                *shared.key_passphrase.lock().unwrap() = None;
                *shared.key_candidate.lock().unwrap() = None;
                let reason = weak_reason.take().or(reason);
                let is_ssh = spec.settings.get("Protocol") == Some("ssh");
                let ever_live = shared.ever_live.load(Ordering::SeqCst);
                shared.may_retry.store(
                    may_retry(ever_live, is_ssh, dropped, reason.as_deref()) && !password_refused,
                    Ordering::SeqCst,
                );
                if reason
                    .as_deref()
                    .is_some_and(|r| negotiation::should_fall_back_to_ssh1(r, &spec.policy))
                {
                    shared.wants_ssh1.store(true, Ordering::SeqCst);
                    repaint();
                    break;
                }
                if let Some(text) = &reason {
                    if negotiation::is_negotiation_failure(text) {
                        let host = spec.settings.get("HostName").unwrap_or_default();
                        let port = spec
                            .settings
                            .get("PortNumber")
                            .and_then(|p| p.parse().ok())
                            .unwrap_or(22);
                        let direct = spec.settings.get("ProxyHost").is_none();
                        let offer = direct
                            .then(|| probe_unless_stopped(host, port, &shared))
                            .flatten();
                        *shared.failure.lock().unwrap() =
                            Some(NegotiationFailure::new(text, &spec.policy, offer));
                    }
                }
                *shared.pending.lock().unwrap() = None;
                *shared.status.lock().unwrap() = Status::Closed { reason };
                repaint();
                break;
            }
        }
        let in_view = !shared.out_of_view.load(Ordering::Relaxed);
        if frames.changed(Instant::now(), in_view) {
            repaint();
        }
    }
    // Disconnected or closed: the disconnect line, and the file is let go.
    shared.log.close();
}

/// How often a pane out of view asks for a frame, about 20 a second. Every frame draws every
/// window, so a few busy windows in the back asking for one per read would keep frames going
/// back to back, and the key just typed in front would wait for them.
const OUT_OF_VIEW_FRAME: Duration = Duration::from_millis(50);

/// How long the pump waits for the engine before it checks on a held screen.
const QUIET_WAIT: Duration = Duration::from_millis(100);

/// Decides when a pane's changes ask for a frame.
#[derive(Default)]
struct FrameGate {
    /// When this pane last asked for a frame.
    last: Option<Instant>,
    /// A change was held back and has not been drawn yet.
    owed: bool,
}

impl FrameGate {
    /// Something changed at `now`. Whether to ask for a frame for it now.
    fn changed(&mut self, now: Instant, in_view: bool) -> bool {
        let recent = self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < OUT_OF_VIEW_FRAME);
        if in_view || !recent {
            self.last = Some(now);
            self.owed = false;
            true
        } else {
            self.owed = true;
            false
        }
    }

    /// How long to wait for the next event, so a change held back is drawn on time.
    fn wait(&self, now: Instant) -> Duration {
        match self.last.filter(|_| self.owed) {
            Some(last) => (last + OUT_OF_VIEW_FRAME)
                .saturating_duration_since(now)
                .min(QUIET_WAIT),
            None => QUIET_WAIT,
        }
    }

    /// Nothing new came. Whether a change held back is due a frame now.
    fn due(&mut self, now: Instant) -> bool {
        let due = self.owed && self.wait(now).is_zero();
        if due {
            self.last = Some(now);
            self.owed = false;
        }
        due
    }
}

/// The question asked for a protected key: what is asked, for which session, and what happens to
/// the answer. A wrong answer comes back as `error`, shown apart from the help text.
pub(crate) fn key_prompt(path: &str, session: &str, host: &str, error: Option<&str>) -> Prompt {
    let file = Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
    let target = if host.is_empty() || host == session {
        session.to_string()
    } else {
        format!("{session} ({host})")
    };
    Prompt {
        name: Some(KEY_PROMPT_NAME.to_string()),
        instruction: Some(format!(
            "The key {file} for {target} is protected by a passphrase. Your key file is not changed."
        )),
        from_server: false,
        error: error.map(str::to_string),
        fields: vec![PromptField {
            text: "Passphrase".to_string(),
            echo: false,
            hover: Some(path.to_string()),
        }],
    }
}

#[cfg(test)]
mod tests {
    /// Closing a pane waits for its thread, which can be asking a store that never answers.
    #[test]
    fn a_lookup_ends_when_its_pane_is_closed() {
        use super::*;
        let core = TermCore::new(crate::terminal::TermSize { cols: 80, rows: 24 }, 100);
        let shared = Arc::new(PaneShared::new(
            core,
            Status::Connecting,
            false,
            Arc::new(|| {}),
        ));
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        let lookup: PasswordLookup = Arc::new(move || {
            let _ = held.lock().unwrap().recv();
            Some(Zeroizing::new("late".to_string()))
        });
        let lookup = until_stopped(lookup, &shared);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(lookup()));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        shared.stop.store(true, Ordering::SeqCst);
        let found = rx.recv_timeout(Duration::from_secs(10));
        drop(release);
        assert!(found.expect("it waited for the store").is_none());
    }

    #[test]
    fn a_repeated_password_question_says_whose_answer_was_refused() {
        use super::*;
        let ask = |text: &str, echo: bool| Prompt {
            name: None,
            instruction: None,
            from_server: false,
            error: None,
            fields: vec![PromptField {
                text: text.into(),
                echo,
                hover: None,
            }],
        };
        let password = ask("admin@sw1's password: ", false);
        let answered = vec!["admin@sw1's password: ".to_string()];
        // The first time, with nothing saved.
        assert_eq!(refusal_of(&password, &[], false), Refusal::None);
        // The saved one was sent.
        assert_eq!(refusal_of(&password, &[], true), Refusal::Saved);
        // The user answered this same question.
        assert_eq!(refusal_of(&password, &answered, false), Refusal::Typed);
        assert_eq!(refusal_of(&password, &answered, true), Refusal::Typed);
        // A different question, or one with a visible field, is not a refusal.
        let other = ask("Verification code: ", false);
        assert_eq!(refusal_of(&other, &answered, true), Refusal::None);
        let shown = ask("Password: ", true);
        assert_eq!(refusal_of(&shown, &[], true), Refusal::None);
    }

    use super::*;

    /// Telnet over TLS uses the proxy setting for its own relay, so a jump host on the
    /// session is refused with a plain message and nothing is dialled.
    #[test]
    fn telnets_through_a_jump_host_is_refused() {
        let mut settings = Settings::telnets("192.0.2.1", 992);
        settings.set("ProxyHost", "bastion.example");
        let spec = PaneSpec {
            telnet_login: None,
            encoding: linecon_config::Encoding::Utf8,
            cert_store: None,
            key_passphrase: None,
            name: "tls".into(),
            session_id: None,
            settings,
            policy: AlgorithmPolicy::modern(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: false,
            trust_new_host_keys: false,
            password: None,
        };
        let pane = Pane::new(spec, Arc::new(|| {}));
        let reason = pane.status_reason().expect("the tab should have ended");
        assert!(reason.contains("jump host"), "{reason}");
        assert!(pane.shared.dial_done.lock().unwrap().is_none());
    }

    /// A port whose dials end at once. Freeing a port and dialling it leaves a gap in which
    /// another test's fake server can take the number, and then the dial succeeds or hangs
    /// instead of ending. This one stays ours: it takes each connection and drops it.
    fn a_port_that_ends_every_dial() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                drop(stream);
            }
        });
        port
    }

    /// The relay's proxy keys and token live only in the copy of the settings used to open
    /// the session. What a pane keeps, and so what could ever be saved or shown, has neither.
    #[test]
    fn a_telnets_pane_never_keeps_the_relay_keys() {
        // A port that ends every dial at once.
        let port = a_port_that_ends_every_dial();
        let spec = PaneSpec {
            telnet_login: None,
            encoding: linecon_config::Encoding::Utf8,
            cert_store: None,
            key_passphrase: None,
            name: "tls".into(),
            session_id: None,
            settings: Settings::telnets("127.0.0.1", port),
            policy: AlgorithmPolicy::modern(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: false,
            trust_new_host_keys: false,
            password: None,
        };
        let mut pane = Pane::new(spec, Arc::new(|| {}));
        let start = Instant::now();
        loop {
            pane.finish_dial();
            if matches!(pane.status(), Status::Closed { .. }) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "the dial never finished"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        for key in [
            "ProxyHost",
            "ProxyPort",
            "ProxyUsername",
            "ProxyPassword",
            "ProxyMethod",
        ] {
            assert_eq!(pane.spec.settings.get(key), None, "{key}");
        }
        let all = format!("{:?}", pane.spec.settings);
        assert!(
            !all.contains("127.0.0.1:") || !all.contains("Proxy"),
            "{all}"
        );
    }

    /// The encrypted tag makes a claim only for a live telnets session that has a session.
    /// A pane that is Live with no session yet, or one that has ended, claims nothing.
    #[test]
    fn a_telnets_pane_claims_encryption_only_while_live_with_a_session() {
        let port = a_port_that_ends_every_dial();
        let spec = PaneSpec {
            telnet_login: None,
            encoding: linecon_config::Encoding::Utf8,
            cert_store: None,
            key_passphrase: None,
            name: "tls".into(),
            session_id: None,
            settings: Settings::telnets("127.0.0.1", port),
            policy: AlgorithmPolicy::modern(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: false,
            trust_new_host_keys: false,
            password: None,
        };
        let pane = Pane::new(spec, Arc::new(|| {}));
        // Live, but the dial has not produced a session (finish_dial is never called).
        *pane.shared.status.lock().unwrap() = Status::Live;
        assert!(pane.session.is_none());
        assert!(!pane.is_encrypted_tls());
        // Ended.
        *pane.shared.status.lock().unwrap() = Status::Closed { reason: None };
        assert!(!pane.is_encrypted_tls());
    }

    /// A drive that stops answering once the key is read holds up neither the tab nor closing
    /// it, and the passphrase that opened the key is still kept for the next tab.
    #[test]
    fn keeping_a_key_passphrase_does_not_wait_for_the_key_files_drive() {
        let dir = std::env::temp_dir().join(format!("linecon-key-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("id").display().to_string();
        std::fs::write(&path, "a key").unwrap();
        // Takes the connection and keeps it open.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let held: Vec<_> = listener.incoming().collect();
            drop(held);
        });

        // A raw session has no use for a key, but gets it ready and goes live like any other.
        let mut settings = Settings::raw("127.0.0.1", port);
        settings.set("PublicKeyFile", path.as_str());
        let spec = PaneSpec {
            telnet_login: None,
            encoding: linecon_config::Encoding::Utf8,
            cert_store: None,
            key_passphrase: None,
            name: "late".into(),
            session_id: None,
            settings,
            policy: AlgorithmPolicy::modern(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: false,
            trust_new_host_keys: false,
            password: None,
        };
        let mut pane = Pane::new(spec, Arc::new(|| {}));
        let patience = Duration::from_secs(20);
        crate::test_wait::wait_for(patience, &|| "the key was never read".into(), &|| {
            pane.shared.key_done.lock().unwrap().is_some()
        });

        // The drive goes away. The passphrase is the one the key's own prompt was given.
        let stalled = &crate::key_passphrases::STALLED;
        stalled.lock().unwrap().push(path.clone());
        *pane.shared.key_candidate.lock().unwrap() = Some(Zeroizing::new("sesame".to_string()));
        let mut left = crate::test_wait::Patience::new(patience);
        while pane.shared.key_candidate.lock().unwrap().is_some() {
            assert!(left.left(), "never went live: {:?}", pane.status());
            pane.tick_reconnect();
            std::thread::sleep(Duration::from_millis(5));
        }
        let started = Instant::now();
        drop(pane);
        let took = started.elapsed();
        stalled.lock().unwrap().retain(|p| *p != path);
        assert!(
            took < Duration::from_secs(2),
            "closing the tab waited for the key file's drive: {took:?}"
        );
        assert_eq!(
            crate::key_passphrases::recall(&path, crate::key_passphrases::stamp(&path))
                .as_deref()
                .map(String::as_str),
            Some("sesame")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_gate_holds_back_changes_out_of_view() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut gate = FrameGate::default();
        // In view, every change is drawn.
        assert!((0..10).all(|ms| gate.changed(at(ms), true)));
        assert_eq!(gate.wait(at(9)), QUIET_WAIT);
        // Out of view, one frame for each 50 ms at most.
        let drawn: Vec<u64> = (10..100)
            .filter(|&ms| gate.changed(at(ms), false))
            .collect();
        assert_eq!(drawn, [59]);
        // The last change still gets its frame once 50 ms have passed since the last one.
        assert_eq!(gate.wait(at(100)), Duration::from_millis(9));
        assert!(!gate.due(at(100)));
        assert!(gate.due(at(109)));
        assert!(!gate.due(at(200)));
        assert_eq!(gate.wait(at(200)), QUIET_WAIT);
    }

    /// A pane out of view, its device sending without pause, asks for about 20 frames a
    /// second rather than one for each read, and its last output is still drawn.
    #[test]
    fn busy_pane_out_of_view_asks_for_few_frames() {
        busy_pane_out_of_view(Duration::from_secs(20), Duration::ZERO);
    }

    /// The same, with the engine thread held for a while first, as it is when other sessions
    /// in the process are loading keys. The pane is late, not wrong.
    #[test]
    fn busy_pane_out_of_view_is_patient_with_a_busy_engine() {
        busy_pane_out_of_view(Duration::from_secs(1), Duration::from_secs(3));
    }

    fn busy_pane_out_of_view(patience: Duration, engine_held: Duration) {
        use linecon_engine::settings::Settings;
        use std::io::Write;
        use std::sync::atomic::AtomicUsize;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent_tx, sent_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_nodelay(true).unwrap();
            stream.write_all(b"ready\r\n").unwrap();
            go_rx.recv().unwrap();
            let start = Instant::now();
            let mut line = 0;
            while start.elapsed() < Duration::from_millis(600) {
                line += 1;
                stream
                    .write_all(format!("line {line}\r\n").as_bytes())
                    .unwrap();
                std::thread::sleep(Duration::from_millis(2));
            }
            stream.write_all(b"last line\r\n").unwrap();
            sent_tx.send(line).unwrap();
            std::thread::sleep(Duration::from_secs(30));
        });
        let frames = Arc::new(AtomicUsize::new(0));
        let counted = frames.clone();
        // Whether a frame was asked for once the last line was on the grid.
        let watched: Arc<std::sync::OnceLock<Arc<PaneShared>>> = Arc::default();
        let last_drawn = Arc::new(AtomicBool::new(false));
        let (watching, drawn) = (watched.clone(), last_drawn.clone());
        let spec = PaneSpec {
            cert_store: None,
            key_passphrase: None,
            telnet_login: None,
            name: "console".into(),
            session_id: None,
            settings: Settings::raw("127.0.0.1", port),
            policy: AlgorithmPolicy::modern(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            encoding: linecon_config::Encoding::Utf8,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: false,
            trust_new_host_keys: false,
            password: None,
        };
        let pane = Pane::new(
            spec,
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                if let Some(shared) = watching.get() {
                    let core = shared.core.lock().unwrap();
                    if core.visible_lines().iter().any(|l| l.contains("last line")) {
                        drawn.store(true, Ordering::SeqCst);
                    }
                }
            }),
        );
        let _ = watched.set(pane.shared.clone());
        let sees = |text: &str| {
            let core = pane.shared.core.lock().unwrap();
            core.visible_lines().iter().any(|l| l.contains(text))
        };
        crate::test_wait::wait_for(
            Duration::from_secs(20),
            &|| "the device never connected".to_string(),
            &|| sees("ready"),
        );
        pane.shared.out_of_view.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(150));
        frames.store(0, Ordering::SeqCst);
        if !engine_held.is_zero() {
            std::thread::spawn(move || linecon_engine::stall_for_test(engine_held));
            std::thread::sleep(Duration::from_millis(100));
        }
        let start = Instant::now();
        go_tx.send(()).unwrap();
        let lines = sent_rx.recv_timeout(Duration::from_secs(20)).unwrap();
        // A frame is asked for once the last line is on the grid, however slow the machine.
        crate::test_wait::wait_for(
            patience,
            &|| {
                format!(
                    "no frame was asked for the last output (on the grid: {}, frames asked: {})",
                    sees("last line"),
                    frames.load(Ordering::SeqCst)
                )
            },
            &|| last_drawn.load(Ordering::SeqCst),
        );
        let asked = frames.load(Ordering::SeqCst);
        // One frame for each 50 ms at most, so about 12 for the 600 ms of output, plus the
        // first and the last. No lower bound: on a loaded machine the pump can be late and
        // read the whole stream at once, and one frame then covers it all.
        let allowed = start.elapsed().as_millis() / 50 + 3;
        assert!(
            asked as u128 <= allowed,
            "{asked} frames asked for, {allowed} allowed, while {lines} lines arrived out of view"
        );
    }

    /// A device that refuses the saved password and then drops the line must not be dialled
    /// again by the automatic reconnect: another try could lock the account.
    #[test]
    fn a_refused_telnet_password_is_not_sent_again_by_auto_reconnect() {
        use linecon_engine::settings::Settings;
        use std::io::{Read, Write};
        use std::sync::atomic::AtomicUsize;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let passwords = Arc::new(AtomicUsize::new(0));
        let (c, p) = (connections.clone(), passwords.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                c.fetch_add(1, Ordering::SeqCst);
                let (p, mut stream) = (p.clone(), stream.try_clone().map(|_| stream).unwrap());
                std::thread::spawn(move || {
                    let read_line = |stream: &mut std::net::TcpStream| {
                        let mut byte = [0u8; 1];
                        while stream.read(&mut byte).map(|n| n == 1).unwrap_or(false) {
                            if byte[0] == b'\r' {
                                return true;
                            }
                        }
                        false
                    };
                    let _ = stream.write_all(b"login: ");
                    if !read_line(&mut stream) {
                        return;
                    }
                    let _ = stream.write_all(b"\r\nPassword: ");
                    if !read_line(&mut stream) {
                        return;
                    }
                    p.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.write_all(b"\r\nLogin incorrect\r\nlogin: ");
                    std::thread::sleep(Duration::from_millis(300));
                    // Dropping the stream closes the line.
                });
            }
        });
        let spec = PaneSpec {
            cert_store: None,
            encoding: linecon_config::Encoding::Utf8,
            key_passphrase: None,
            telnet_login: Some(crate::telnet_login::TelnetLogin {
                user: "admin".into(),
                user_prompts: vec!["login:".into()],
                password_prompts: vec!["password:".into()],
                // Wall-clock, and not what this tests: a loaded machine can take far longer.
                timeout: Duration::from_secs(600),
            }),
            name: "console".into(),
            session_id: None,
            settings: Settings::raw("127.0.0.1", port),
            policy: AlgorithmPolicy::modern(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            copy_on_select: true,
            auto_reconnect: true,
            accept_weak: false,
            trust_new_host_keys: false,
            password: Some(Arc::new(|| {
                Some(zeroize::Zeroizing::new("wrong".to_string()))
            })),
        };
        let mut pane = Pane::new(spec, Arc::new(|| {}));
        crate::test_wait::wait_for(
            Duration::from_secs(20),
            &|| "the device never saw the password".to_string(),
            &|| passwords.load(Ordering::SeqCst) == 1,
        );
        crate::test_wait::wait_for(
            Duration::from_secs(20),
            &|| "the session never closed".to_string(),
            &|| matches!(pane.status(), Status::Closed { .. }),
        );
        // The first reconnect delay is a second. Give it more than that.
        let until = Instant::now() + Duration::from_millis(2500);
        while Instant::now() < until {
            pane.tick_reconnect();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(connections.load(Ordering::SeqCst), 1, "it dialled again");
        assert_eq!(
            passwords.load(Ordering::SeqCst),
            1,
            "it sent the password again"
        );
    }

    use linecon_engine::PromptField;

    fn prompt(text: &str, echo: bool) -> Prompt {
        Prompt {
            name: None,
            instruction: None,
            from_server: false,
            error: None,
            fields: vec![PromptField {
                text: text.to_string(),
                echo,
                hover: None,
            }],
        }
    }

    /// Windows says "already exists" when a plain file sits where the log folder's parent
    /// should be. The message must still say the folder is not a folder.
    #[test]
    fn a_file_in_the_log_path_is_called_not_a_folder_whatever_the_error_kind() {
        let base = std::env::temp_dir().join(format!("linecon-logpath-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let file = base.join("not-a-folder");
        std::fs::write(&file, b"").unwrap();
        let already = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
        let text = crate::log_writer::plain_log_error(&already, &file.join("logs"));
        let _ = std::fs::remove_dir_all(&base);
        assert!(text.contains("not a folder"), "{text}");
    }

    #[test]
    fn the_key_prompt_names_the_key_and_the_session_and_not_putty() {
        let p = key_prompt(
            "/home/sam/.ssh/keys/lab/id_ed25519_core",
            "core-sw1",
            "10.0.0.1",
            None,
        );
        let text = p.instruction.unwrap();
        assert!(text.contains("id_ed25519_core"), "{text}");
        assert!(!text.contains("/home/sam"), "{text}");
        assert!(
            text.contains("core-sw1") && text.contains("10.0.0.1"),
            "{text}"
        );
        assert!(
            !text.contains("PuTTY") && !text.contains("converted"),
            "{text}"
        );
        assert_eq!(p.fields[0].text, "Passphrase");
        // The full path is a hover away, not in the label.
        assert_eq!(
            p.fields[0].hover.as_deref(),
            Some("/home/sam/.ssh/keys/lab/id_ed25519_core")
        );
        assert!(p.error.is_none());
        let p = key_prompt("id", "core-sw1", "core-sw1", Some("nope"));
        assert_eq!(p.error.as_deref(), Some("nope"));
        assert!(!p.instruction.unwrap().contains("core-sw1 (core-sw1)"));
    }

    #[test]
    fn retry_rules() {
        // A device dropping a working connection is the case this is for.
        assert!(may_retry(
            true,
            true,
            true,
            Some("Network error: Connection reset")
        ));
        assert!(may_retry(true, false, false, None));
        // Typing exit ends an SSH session on purpose, whatever its status.
        assert!(!may_retry(true, true, false, None));
        // Never worked: bad address, wrong password, and so on.
        assert!(!may_retry(false, true, true, Some("Connection refused")));
        assert!(!may_retry(false, false, false, None));
        // The user said no.
        assert!(!may_retry(
            true,
            true,
            true,
            Some("User aborted at host key verification")
        ));
    }

    #[test]
    fn only_the_keys_own_prompt_gets_the_key_passphrase() {
        let key = prompt("Passphrase for key \"lab\": ", false);
        assert!(is_key_prompt(&key));
        assert!(!is_key_prompt(&prompt("admin@sw1's password: ", false)));
        assert!(!is_key_prompt(&prompt("Password: ", false)));
        assert!(!is_key_prompt(&prompt(
            "Passphrase for key \"lab\": ",
            true
        )));
        let mut from_server = key.clone();
        from_server.from_server = true;
        assert!(!is_key_prompt(&from_server));
        let mut two = key;
        two.fields.push(two.fields[0].clone());
        assert!(!is_key_prompt(&two));
    }

    #[test]
    fn answers_only_a_first_hidden_password_prompt() {
        let password = prompt("admin@sw1's password: ", false);
        assert!(auto_answer_kind(&password, false, false).is_some());
        assert!(auto_answer_kind(&prompt("Password: ", false), false, false).is_some());
        // A rejected password goes to the user rather than being retried.
        assert!(auto_answer_kind(&password, true, false).is_none());
        // A jump host's prompt must not get the target's password.
        assert!(auto_answer_kind(&password, false, true).is_none());
        assert!(auto_answer_kind(&prompt("login as: ", true), false, false).is_none());
        assert!(auto_answer_kind(&prompt("Passphrase for key: ", false), false, false).is_none());
        assert!(auto_answer_kind(&prompt("Verification code: ", false), false, false).is_none());
    }

    #[test]
    fn the_saved_password_is_looked_up_only_for_a_prompt_it_answers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let lookup: PasswordLookup = Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Some(Zeroizing::new("pw".to_string()))
        });
        let ask = |p: &Prompt, tried, proxy| saved_answers(p, tried, proxy, None, Some(&lookup));
        assert_eq!(
            ask(&prompt("Passphrase for key: ", false), false, false),
            None
        );
        assert_eq!(
            ask(&prompt("Verification code: ", false), false, false),
            None
        );
        let password = prompt("Password: ", false);
        assert_eq!(ask(&password, true, false), None);
        assert_eq!(ask(&password, false, true), None);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(ask(&password, false, false), Some(vec!["pw".to_string()]));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    fn two_field(user: &str, user_echo: bool, pw: &str) -> Prompt {
        let mut p = prompt(user, user_echo);
        p.fields.push(PromptField {
            text: pw.to_string(),
            echo: false,
            hover: None,
        });
        p
    }

    #[test]
    fn a_username_and_password_asked_together_get_the_saved_login() {
        let both = two_field("Username: ", true, "Password: ");
        let kind = auto_answer_kind(&both, false, false);
        assert_eq!(kind, Some(AutoAnswer::UserAndPassword));
        assert_eq!(
            kind.unwrap().answers(Some("admin"), "pw"),
            Some(vec!["admin".to_string(), "pw".to_string()])
        );
        // No username to give: the person answers.
        assert_eq!(kind.unwrap().answers(None, "pw"), None);
        assert_eq!(kind.unwrap().answers(Some(""), "pw"), None);
        // Once, and never through a jump host.
        assert_eq!(auto_answer_kind(&both, true, false), None);
        assert_eq!(auto_answer_kind(&both, false, true), None);
    }

    #[test]
    fn other_two_field_prompts_still_go_to_the_person() {
        for (a, a_echo, b) in [
            ("Verification code: ", true, "Password: "),
            ("Username: ", true, "Verification code: "),
            ("Username: ", false, "Password: "),
            ("New password: ", true, "Password: "),
        ] {
            let p = two_field(a, a_echo, b);
            assert_eq!(auto_answer_kind(&p, false, false), None, "{a} {b}");
        }
        let mut three = two_field("Username: ", true, "Password: ");
        three.fields.push(three.fields[1].clone());
        assert_eq!(auto_answer_kind(&three, false, false), None);
    }

    /// A telnet-over-TLS device with a throwaway self-signed certificate. Each connection
    /// that finishes the handshake gets a login and a password prompt, and the bytes it
    /// sends back are kept. Returns the port, those bytes and a count of handshakes.
    fn tls_device() -> (
        u16,
        Arc<Mutex<Vec<u8>>>,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::io::{Read, Write};
        let key = rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        params.subject_alt_names = vec![rcgen::SanType::IpAddress(
            std::net::Ipv4Addr::LOCALHOST.into(),
        )];
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(30);
        let cert = params.self_signed(&key).unwrap();
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
            )
            .unwrap(),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let got: Arc<Mutex<Vec<u8>>> = Arc::default();
        let handshakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (kept, counted) = (got.clone(), handshakes.clone());
        std::thread::spawn(move || {
            for sock in listener.incoming() {
                let Ok(sock) = sock else { continue };
                let (config, kept, counted) = (config.clone(), kept.clone(), counted.clone());
                std::thread::spawn(move || {
                    let Ok(conn) = rustls::ServerConnection::new(config) else {
                        return;
                    };
                    let mut tls = rustls::StreamOwned::new(conn, sock);
                    // Nothing is written until the client has finished the handshake, so a
                    // client that walked away from the certificate gets no prompt at all.
                    let mut say = |text: &[u8]| tls.write_all(text).and_then(|_| tls.flush());
                    if say(b"login: ").is_err() {
                        return;
                    }
                    counted.fetch_add(1, Ordering::SeqCst);
                    let mut line = Vec::new();
                    let mut byte = [0u8; 1];
                    let mut prompts = vec![&b"\r\nPassword: "[..], &b"\r\nWelcome\r\n"[..]];
                    prompts.reverse();
                    loop {
                        if tls.read(&mut byte).map(|n| n == 0).unwrap_or(true) {
                            return;
                        }
                        kept.lock().unwrap().push(byte[0]);
                        // Telnet option bytes are not typing; the answers end in a return.
                        if byte[0] == b'\r' {
                            line.clear();
                            match prompts.pop() {
                                Some(next) => {
                                    if tls.write_all(next).and_then(|_| tls.flush()).is_err() {
                                        return;
                                    }
                                }
                                None => return,
                            }
                        } else {
                            line.push(byte[0]);
                        }
                    }
                });
            }
        });
        (port, got, handshakes)
    }

    /// Ticks the pane until `done` holds, or fails with `why` once the engine has been idle
    /// for twenty seconds.
    fn drive(pane: &mut Pane, why: &dyn Fn() -> String, done: &dyn Fn(&Pane) -> bool) {
        // The engine thread is shared with every other test, so the wait is for twenty idle
        // seconds, not twenty seconds in all.
        let mut patience = crate::test_wait::Patience::new(Duration::from_secs(20));
        loop {
            pane.tick_reconnect();
            if done(pane) {
                return;
            }
            assert!(
                patience.left(),
                "{} (status {:?}, asking {})",
                why(),
                pane.status(),
                pane.shared.pending.lock().unwrap().is_some()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Sign-in over TLS: the user name and password go after their prompts, and only once the
    /// certificate has been trusted. A second connect over TLS signs in again.
    #[test]
    fn auto_sign_in_over_tls_waits_for_trust_and_works_again_on_reconnect() {
        // Other tests hold the shared engine thread, so PuTTY may not send its header in 5s.
        linecon_engine::relay::header_timeout_for_test(60);
        let (port, got, handshakes) = tls_device();
        let store: Arc<dyn linecon_engine::certs::CertStore> =
            Arc::new(linecon_engine::certs::MemoryCerts::default());
        let looked_up = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = looked_up.clone();
        let spec = PaneSpec {
            cert_store: Some(store),
            encoding: linecon_config::Encoding::Utf8,
            key_passphrase: None,
            telnet_login: Some(crate::telnet_login::TelnetLogin {
                user: "admin".into(),
                user_prompts: vec!["login:".into()],
                password_prompts: vec!["password:".into()],
                // Wall-clock, and not what this tests: a loaded machine can take far longer.
                timeout: Duration::from_secs(600),
            }),
            name: "tls".into(),
            session_id: None,
            settings: Settings::telnets("127.0.0.1", port),
            policy: AlgorithmPolicy::modern(),
            log: None,
            log_at_start: false,
            scrollback: 1000,
            copy_on_select: true,
            auto_reconnect: false,
            accept_weak: false,
            trust_new_host_keys: false,
            password: Some(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Some(zeroize::Zeroizing::new("s3cret".to_string()))
            })),
        };
        let mut pane = Pane::new(spec, Arc::new(|| {}));
        let said = |text: &str| String::from_utf8_lossy(&got.lock().unwrap()).contains(text);

        // The certificate is not known: the dial stops and asks, and nothing is sent.
        drive(
            &mut pane,
            &|| "the certificate was never asked about".to_string(),
            &|pane| matches!(*pane.shared.pending.lock().unwrap(), Some(Pending::Cert(_))),
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(got.lock().unwrap().is_empty(), "sent before trust");
        assert_eq!(handshakes.load(Ordering::SeqCst), 0, "a prompt was shown");
        assert_eq!(looked_up.load(Ordering::SeqCst), 0);

        pane.trust_certificate();
        drive(
            &mut pane,
            &|| format!("never signed in, got {:?}", got.lock().unwrap()),
            &|_| said("admin\r") && said("s3cret\r"),
        );
        assert_eq!(looked_up.load(Ordering::SeqCst), 1);

        // Connecting again: the certificate is remembered now, so it signs in with no question.
        let first = got.lock().unwrap().len();
        pane.connect();
        drive(
            &mut pane,
            &|| format!("never signed in again, got {:?}", got.lock().unwrap()),
            &|_| {
                let text = String::from_utf8_lossy(&got.lock().unwrap()[first..]).to_string();
                text.contains("admin\r") && text.contains("s3cret\r")
            },
        );
        assert!(pane.shared.pending.lock().unwrap().is_none());
        assert_eq!(looked_up.load(Ordering::SeqCst), 2);
    }
}

/// The terminal notice for an engine log line that says a port forward did not start, or
/// None for every other log line, which stay out of the terminal.
pub(crate) fn forward_failure_notice(line: &str) -> Option<String> {
    let line = line.trim();
    let failed =
        (line.starts_with("Local ") && line.contains("forwarding") && line.contains(" failed: "))
            || (line.starts_with("Remote port forwarding from ") && line.ends_with(" refused"))
            || line.starts_with("Failed to listen on port ")
            || line.starts_with("Service lookup failed for ");
    failed.then(|| {
        // Host names can come from an imported session, so nothing that could steer the
        // terminal gets through.
        let line: String = line.chars().filter(|c| !c.is_control()).collect();
        match line.strip_prefix("Remote port forwarding from ") {
            Some(rest) => format!(
                "\r\n[linecon0: the server refused port forward {}]\r\n",
                rest.trim_end_matches(" refused")
            ),
            None => format!("\r\n[linecon0: port forward failed: {line}]\r\n"),
        }
    })
}

#[cfg(test)]
mod forward_notice_tests {
    use super::forward_failure_notice as notice;

    #[test]
    fn a_local_forward_that_cannot_listen_is_reported() {
        let n = notice("Local port 8080 forwarding to 10.20.0.5:80 failed: Address already in use");
        assert!(n.unwrap().contains(
            "[linecon0: port forward failed: Local port 8080 forwarding to 10.20.0.5:80 failed: Address already in use]"
        ));
    }

    #[test]
    fn a_refused_remote_forward_is_reported() {
        let n = notice("Remote port forwarding from 9000 refused").unwrap();
        assert!(n.contains("[linecon0: the server refused port forward 9000]"));
    }

    #[test]
    fn control_characters_in_a_host_name_never_reach_the_terminal() {
        let n = notice("Local port 8080 forwarding to a\x1b[2Jb:80 failed: refused\x07").unwrap();
        let body = n
            .strip_prefix("\r\n")
            .unwrap()
            .strip_suffix("\r\n")
            .unwrap();
        assert!(!body.chars().any(char::is_control), "{body:?}");
        let r = notice("Remote port forwarding from \x1b[2J9000 refused").unwrap();
        let body = r
            .strip_prefix("\r\n")
            .unwrap()
            .strip_suffix("\r\n")
            .unwrap();
        assert!(!body.chars().any(char::is_control), "{body:?}");
    }

    #[test]
    fn other_log_lines_and_working_forwards_stay_out() {
        assert!(notice("Local port 8080 forwarding to 10.20.0.5:80").is_none());
        assert!(notice("Remote port forwarding from 9000 enabled").is_none());
        assert!(notice("Server version: SSH-2.0-OpenSSH").is_none());
    }
}
