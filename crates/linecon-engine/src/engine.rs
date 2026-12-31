use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;
use zeroize::Zeroizing;

use linecon_putty_sys as sys;

use crate::hostkeys::{HostKeyLookup, HostKeyStore, MemoryHostKeys};
use crate::key_lookup;
use crate::key_save::{self, Question};
use crate::settings::Settings;

/// Something a session reports. Sensitive prompt answers never appear here.
#[derive(Debug)]
pub enum Event {
    Output {
        data: Vec<u8>,
        stderr: bool,
    },
    /// Authentication finished and the session is live.
    Started,
    /// Input can now be sent without being held back.
    SendOk,
    /// The backend wants the local side to echo and/or line-edit.
    EchoEdit {
        echo: bool,
        edit: bool,
    },
    /// Answer with [`Session::answer_prompt`] or [`Session::cancel_prompt`].
    Prompt(Prompt),
    /// Answer with [`Session::answer_hostkey`]. Silence means no connection.
    HostKey(HostKeyPrompt),
    /// A primitive below the warning line was chosen.
    /// Answer with [`Session::answer_weak`].
    WeakCrypto {
        description: String,
    },
    /// A line from PuTTY's event log.
    Log(String),
    /// The connection failed; `Closed` follows.
    Fatal(String),
    Closed {
        /// PuTTY also gives an SSH connection that failed one, 128.
        exit_code: Option<i32>,
        reason: Option<String>,
        /// SSH only: the network or the server went away after the login. Not set when the
        /// remote command ended, the server said goodbye, or the user or PuTTY gave up.
        dropped: bool,
    },
}

#[derive(Debug, Clone)]
pub struct PromptField {
    pub text: String,
    pub echo: bool,
    /// Longer detail shown when the label is hovered, such as a full file path.
    pub hover: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Prompt {
    pub name: Option<String>,
    pub instruction: Option<String>,
    pub from_server: bool,
    /// Why the last answer was not accepted, drawn as an error under the field.
    pub error: Option<String>,
    pub fields: Vec<PromptField>,
}

#[derive(Debug, Clone)]
pub struct HostKeyPrompt {
    /// The host the key belongs to, as the engine looked it up: the jump host's name when it
    /// is the jump host being asked about.
    pub host: String,
    pub key_type: String,
    pub key: String,
    pub port: i32,
    pub description: String,
    /// Other key types already remembered for this host. If there are any, this is not a
    /// new host: something is offering a key it has not used before, which is also what a
    /// machine in the middle would do.
    pub known_types: Vec<String>,
    /// A different key is remembered for this host and key type.
    pub changed: bool,
    /// A key for this host was forgotten on purpose, so this one is asked about even where a
    /// new host would not be.
    pub forgotten: bool,
    /// The remembered keys could not be read, so there may be one for this host after all. It is
    /// asked about even where a new host would not be.
    pub unread: bool,
}

impl HostKeyPrompt {
    /// Nothing at all is remembered for this host, so there is nothing to contradict, and
    /// no key for it was forgotten. Never so when the remembered keys could not be read.
    pub fn is_new_host(&self) -> bool {
        !self.changed && !self.forgotten && !self.unread && self.known_types.is_empty()
    }

    /// The fingerprint line of the description, or the key type if it has none.
    pub fn fingerprint(&self) -> &str {
        self.description
            .lines()
            .map(str::trim)
            .find(|line| line.contains("SHA256:"))
            .unwrap_or(&self.key_type)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyVerdict {
    Reject,
    AcceptOnce,
    AcceptAndStore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    Break,
    Eof,
    Ping,
    Rekey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// PuTTY refused to start the backend, with its reason.
    Backend(String),
    /// The settings cannot be handed to PuTTY as they are.
    Rejected(String),
    /// Telnet over TLS: the user has to decide about the server's certificate first.
    Certificate(crate::tls::CertDecision),
    EngineUnavailable,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Backend(reason) => write!(f, "unable to open connection: {reason}"),
            OpenError::Rejected(reason) => write!(f, "unable to open connection: {reason}"),
            OpenError::Certificate(_) => write!(f, "the server's certificate needs a decision"),
            OpenError::EngineUnavailable => write!(f, "the protocol engine is not running"),
        }
    }
}

impl std::error::Error for OpenError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecvError {
    Timeout,
    Disconnected,
}

type Command = Box<dyn FnOnce(&mut EngineState) + Send>;

/// An event on its way to the session's owner, with the number of the question if it is
/// `Event::HostKey`.
type Queued = (Event, c_int);

struct SessionShared {
    id: u64,
    events: Sender<Queued>,
    backlog: AtomicUsize,
}

struct EngineShared {
    queue: Mutex<VecDeque<Command>>,
}

#[derive(Default)]
struct EngineState {
    sessions: Vec<(u64, *mut sys::lc_session, *const SessionShared)>,
}

impl EngineState {
    fn find(&self, id: u64) -> Option<*mut sys::lc_session> {
        self.sessions.iter().find(|s| s.0 == id).map(|s| s.1)
    }

    /// Goes on with a connection whose host key turned out to be known, and asks about it
    /// otherwise. Does nothing if the connection has ended since.
    fn key_looked_up(&mut self, id: u64, question: c_int, known: bool, prompt: HostKeyPrompt) {
        let Some(&(_, session, shared)) = self.sessions.iter().find(|s| s.0 == id) else {
            return;
        };
        // Both live until the session is taken out of `sessions`, on this thread.
        unsafe {
            if sys::lc_session_hostkey_checked(session, question, known as c_int) != 0 {
                let _ = (*shared).events.send((Event::HostKey(prompt), question));
            }
        }
    }
}

static ENGINE: OnceLock<Arc<EngineShared>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static HOSTKEYS: OnceLock<RwLock<Arc<dyn HostKeyStore>>> = OnceLock::new();

fn hostkeys() -> &'static RwLock<Arc<dyn HostKeyStore>> {
    HOSTKEYS.get_or_init(|| RwLock::new(Arc::new(MemoryHostKeys::default())))
}

pub(crate) fn current_hostkey_store() -> Arc<dyn HostKeyStore> {
    hostkeys().read().unwrap().clone()
}

/// Replaces the store consulted for every SSH host key from now on.
pub fn set_hostkey_store(store: Arc<dyn HostKeyStore>) {
    *hostkeys().write().unwrap() = store;
}

unsafe fn opt_string(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

unsafe extern "C" fn on_event(ev: *const sys::lc_event) -> usize {
    let ev = &*ev;
    let shared = &*(ev.user as *const SessionShared);
    let event = match ev.kind {
        sys::LC_EV_OUTPUT => {
            let data = std::slice::from_raw_parts(ev.data, ev.len).to_vec();
            let backlog = shared.backlog.fetch_add(ev.len, Ordering::SeqCst) + ev.len;
            let output = Event::Output {
                data,
                stderr: ev.arg != 0,
            };
            let _ = shared.events.send((output, 0));
            return backlog;
        }
        sys::LC_EV_STARTED => Event::Started,
        sys::LC_EV_SENDOK => Event::SendOk,
        sys::LC_EV_ECHOEDIT => Event::EchoEdit {
            echo: ev.arg & 1 != 0,
            edit: ev.arg & 2 != 0,
        },
        sys::LC_EV_PROMPT => {
            let mut fields = Vec::with_capacity(ev.n_prompts);
            for i in 0..ev.n_prompts {
                fields.push(PromptField {
                    text: opt_string(*ev.prompt_text.add(i)).unwrap_or_default(),
                    echo: *ev.prompt_echo.add(i) != 0,
                    hover: None,
                });
            }
            Event::Prompt(Prompt {
                name: opt_string(ev.str1),
                instruction: opt_string(ev.text),
                from_server: ev.arg != 0,
                error: None,
                fields,
            })
        }
        sys::LC_EV_HOSTKEY => {
            let prompt = HostKeyPrompt {
                host: opt_string(ev.host).unwrap_or_default(),
                key_type: opt_string(ev.str1).unwrap_or_default(),
                key: opt_string(ev.str2).unwrap_or_default(),
                port: ev.arg,
                description: opt_string(ev.text).unwrap_or_default(),
                known_types: Vec::new(),
                changed: false,
                forgotten: false,
                unread: false,
            };
            // Only memory was asked so far. The connection waits while the file is read, and
            // the user is asked if the key isn't there either.
            let (id, question) = (shared.id, ev.question);
            key_lookup::look_up(prompt, move |known, prompt| {
                post(Box::new(move |state| {
                    state.key_looked_up(id, question, known, prompt)
                }));
            });
            return 0;
        }
        sys::LC_EV_WEAK_CRYPTO => Event::WeakCrypto {
            description: opt_string(ev.text).unwrap_or_default(),
        },
        sys::LC_EV_LOG => Event::Log(opt_string(ev.text).unwrap_or_default()),
        sys::LC_EV_FATAL => Event::Fatal(opt_string(ev.text).unwrap_or_default()),
        sys::LC_EV_CLOSED => Event::Closed {
            // PuTTY reports INT_MAX for a connection lost with no exit status.
            exit_code: (ev.arg >= 0 && ev.arg != i32::MAX).then_some(ev.arg),
            reason: opt_string(ev.text),
            dropped: ev.dropped != 0,
        },
        _ => return 0,
    };
    let _ = shared.events.send((event, ev.question));
    0
}

unsafe extern "C" fn on_drain(ctx: *mut c_void) {
    let state = &mut *(ctx as *mut EngineState);
    let Some(engine) = ENGINE.get() else { return };
    loop {
        let Some(cmd) = engine.queue.lock().unwrap().pop_front() else {
            break;
        };
        cmd(state);
    }
}

unsafe extern "C" fn hostkey_check(
    _ctx: *mut c_void,
    host: *const c_char,
    port: c_int,
    keytype: *const c_char,
    key: *const c_char,
) -> c_int {
    let host = CStr::from_ptr(host).to_string_lossy();
    let keytype = CStr::from_ptr(keytype).to_string_lossy();
    let key = CStr::from_ptr(key).to_string_lossy();
    let store = current_hostkey_store();
    // Every session waits for this answer. `on_event` looks further if it is no match.
    match store.recall(&host, port, &keytype, &key) {
        HostKeyLookup::Match => 0,
        HostKeyLookup::Unknown => 1,
        HostKeyLookup::Changed => 2,
    }
}

unsafe extern "C" fn hostkey_store(
    _ctx: *mut c_void,
    host: *const c_char,
    port: c_int,
    keytype: *const c_char,
    key: *const c_char,
) {
    let host = CStr::from_ptr(host).to_string_lossy();
    let keytype = CStr::from_ptr(keytype).to_string_lossy();
    let key = CStr::from_ptr(key).to_string_lossy();
    let store = current_hostkey_store();
    store.store(&host, port, &keytype, &key);
}

unsafe extern "C" fn lookup_start(
    _ctx: *mut c_void,
    id: u64,
    host: *const c_char,
    family: c_int,
) -> c_int {
    crate::lookup::start(id, CStr::from_ptr(host).to_owned(), family) as c_int
}

unsafe extern "C" fn lookup_cancel(_ctx: *mut c_void, id: u64) {
    crate::lookup::cancel(id);
}

unsafe extern "C" fn key_read_start(
    _ctx: *mut c_void,
    id: u64,
    path: *const c_char,
    read: *mut sys::lc_key_read,
) {
    crate::key_read::start_for_login(id, CStr::from_ptr(path), read);
}

unsafe extern "C" fn key_read_cancel(_ctx: *mut c_void, id: u64) {
    crate::key_read::cancel_for_login(id);
}

fn engine() -> &'static Arc<EngineShared> {
    ENGINE.get_or_init(|| {
        let shared = Arc::new(EngineShared {
            queue: Mutex::new(VecDeque::new()),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("putty-engine".into())
            .spawn(move || {
                // Only ever touched from this thread, in `on_drain`.
                let state = Box::into_raw(Box::<EngineState>::default());
                let callbacks = sys::lc_callbacks {
                    on_event,
                    on_drain,
                    hostkey_check,
                    hostkey_store,
                    lookup_start,
                    lookup_cancel,
                    key_read_start,
                    key_read_cancel,
                    ctx: state as *mut c_void,
                };
                let status = unsafe { sys::lc_engine_init(&callbacks) };
                assert_eq!(status, 0, "engine wake primitive could not be created");
                let _ = ready_tx.send(());
                unsafe { sys::lc_engine_run() };
            })
            .expect("could not start the engine thread");
        ready_rx.recv().expect("engine thread died during startup");
        shared
    })
}

/// Runs something on the engine thread that needs none of its state.
pub(crate) fn run_on_engine(task: impl FnOnce() + Send + 'static) {
    post(Box::new(move |_| task()));
}

fn post(cmd: Command) {
    let engine = engine();
    engine.queue.lock().unwrap().push_back(cmd);
    unsafe { sys::lc_engine_wake() };
}

/// What a key file needs before PuTTY can use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFormat {
    /// PuTTY's own format, or something it will explain the problem with itself.
    Usable,
    OpenSsh {
        encrypted: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyConvertError {
    WrongPassphrase,
    Failed(String),
}

fn on_engine<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    post(Box::new(move |_| {
        let _ = tx.send(work());
    }));
    rx.recv().ok()
}

/// Whether PuTTY's random pool is set up. For tests.
#[doc(hidden)]
pub fn random_pool_live() -> bool {
    on_engine(|| unsafe { sys::lc_random_pool_live() } != 0).unwrap_or(false)
}

/// Holds the engine thread for `time`, as a slow key job does. For tests.
#[doc(hidden)]
pub fn stall_for_test(time: Duration) {
    let _ = on_engine(move || std::thread::sleep(time));
}

/// How long the SSH agent may take to accept a request, to list its keys and to do anything
/// else. `None` goes back to the usual limits. For tests.
#[doc(hidden)]
pub fn agent_limits_for_test(limits: Option<[Duration; 3]>) {
    let [send, list, answer] = limits
        .unwrap_or_default()
        .map(|limit| limit.as_millis() as c_int);
    on_engine(move || unsafe { sys::lc_agent_limits(send, list, answer) });
}

/// How long anything waits for a key file. None for the usual time. For tests.
#[doc(hidden)]
pub fn key_read_limit_for_test(limit: Option<Duration>) {
    crate::key_read::set_test_limit(limit);
    let ms = limit.map_or(0, |limit| limit.as_millis() as c_int);
    let _ = on_engine(move || unsafe { sys::lc_key_read_limit(ms) });
}

/// How many key files are in memory, or on their way there. For tests.
#[doc(hidden)]
pub fn key_reads_held() -> usize {
    unsafe { sys::lc_key_reads_held() as usize }
}

/// Says whether this key file is one PuTTY has to have converted. Waits for the file, so not
/// for a thread that anything else depends on.
pub fn key_format(path: &str) -> KeyFormat {
    let Ok(path) = CString::new(path) else {
        return KeyFormat::Usable;
    };
    // PuTTY says what is wrong with a file that does not arrive when the login asks for it.
    let Some(read) = crate::key_read::read(path) else {
        return KeyFormat::Usable;
    };
    let status = on_engine(move || unsafe { sys::lc_key_openssh_status(read.as_ptr()) });
    match status {
        Some(1) => KeyFormat::OpenSsh { encrypted: false },
        Some(2) => KeyFormat::OpenSsh { encrypted: true },
        _ => KeyFormat::Usable,
    }
}

/// Writes an OpenSSH key out in PuTTY's format, protected by the same passphrase. Waits for the
/// file as `key_format` does.
pub fn convert_key(path: &str, passphrase: &str, out: &str) -> Result<(), KeyConvertError> {
    let text = |s: &str| {
        CString::new(s).map_err(|_| KeyConvertError::Failed("a NUL byte in a path".to_string()))
    };
    let (path, out) = (text(path)?, text(out)?);
    let passphrase =
        Zeroizing::new(CString::new(passphrase).map_err(|_| KeyConvertError::WrongPassphrase)?);
    let read = crate::key_read::read(path)
        .ok_or_else(|| KeyConvertError::Failed("reading the file took too long".to_string()))?;
    // Only drawing the salt and building PuTTY's shared tables need the engine thread. The
    // slow part, decrypting the key and hashing the passphrase for the new file, runs here so
    // no session waits on it. That needs the curve patch in vendor/patches.
    let Some(salt) = on_engine(|| {
        let mut salt = [0u8; sys::LC_KEY_SALT_LEN];
        unsafe { sys::lc_key_convert_prepare(salt.as_mut_ptr()) };
        salt
    }) else {
        return Err(KeyConvertError::Failed(
            "the protocol engine is not running".to_string(),
        ));
    };
    let result = unsafe {
        let mut error: *mut c_char = std::ptr::null_mut();
        let status = sys::lc_key_convert(
            read.as_ptr(),
            passphrase.as_ptr(),
            out.as_ptr(),
            salt.as_ptr(),
            &mut error,
        );
        let message = opt_string(error);
        if !error.is_null() {
            sys::lc_free_string(error);
        }
        (status, message)
    };
    match result {
        (0, _) => Ok(()),
        (1, _) => Err(KeyConvertError::WrongPassphrase),
        (_, message) => {
            Err(KeyConvertError::Failed(message.unwrap_or_else(|| {
                "this key could not be read".to_string()
            })))
        }
    }
}

/// An open session. Dropping it closes the connection.
pub struct Session {
    id: u64,
    shared: Arc<SessionShared>,
    events: Mutex<Receiver<Queued>>,
    /// The last host key question handed out: the one an answer is for.
    question: Mutex<Option<Arc<Question>>>,
    /// Telnet over TLS: the loopback relay PuTTY is connected through. Kept for the life of
    /// the session.
    _relay: Option<crate::relay::Relay>,
}

impl Session {
    /// Starts a `telnets` session: connects over TLS, decides about the certificate with
    /// `trust`, and hands PuTTY's telnet backend an authenticated loopback relay.
    ///
    /// Returns `OpenError::Certificate` when the user has to decide first; nothing but the
    /// handshake has been sent then. The proxy keys exist only in the copy of the settings made
    /// here, so the caller's settings (and anything saved from them) never hold the token.
    pub fn open_telnets(
        settings: &Settings,
        trust: &crate::tls::TrustParams,
    ) -> Result<Session, OpenError> {
        if settings.get("Protocol") != Some("telnets") {
            return Err(OpenError::Rejected("this is not a telnets session".into()));
        }
        // A jump host would carry the TLS bytes in the clear to the jump host's own side, and
        // the proxy keys below would replace it.
        if settings.get("ProxyHost").is_some() || settings.get("ProxyMethod").is_some() {
            return Err(OpenError::Rejected(
                "telnet over TLS cannot go through a jump host or proxy".into(),
            ));
        }
        let host = settings
            .get("HostName")
            .ok_or_else(|| OpenError::Rejected("no host to connect to".into()))?;
        let port = settings
            .get("PortNumber")
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(992);
        let tls = crate::tls::connect(host, port, trust).map_err(|e| match e {
            crate::tls::TlsError::Decision(d) => OpenError::Certificate(d),
            crate::tls::TlsError::Failed(why) => OpenError::Rejected(why),
        })?;
        let relay = crate::relay::Relay::start(tls)
            .map_err(|e| OpenError::Rejected(format!("could not start the TLS relay: {e}")))?;
        // The launch copy only. These keys are never written to a session file.
        let mut launch = settings.clone();
        launch
            .set("Protocol", "telnet")
            .set("ProxyMethod", 3)
            .set("ProxyHost", "127.0.0.1")
            .set("ProxyPort", relay.port)
            .set("ProxyUsername", crate::relay::PROXY_USER)
            .set("ProxyPassword", relay.token())
            .set("ProxyLocalhost", 1)
            .set("ProxyExcludeList", "")
            .set("ProxyDNS", 2);
        let mut session = Self::open_plain(&launch)?;
        session._relay = Some(relay);
        Ok(session)
    }

    /// Starts a connection. Failures that happen later arrive as events.
    pub fn open(settings: &Settings) -> Result<Session, OpenError> {
        // PuTTY has no `telnets`; handing it over would connect some other way. The TLS relay
        // rewrites the protocol before it gets here.
        if settings.get("Protocol") == Some("telnets") {
            return Err(OpenError::Rejected(
                "telnet over TLS is not available yet".into(),
            ));
        }
        Self::open_plain(settings)
    }

    fn open_plain(settings: &Settings) -> Result<Session, OpenError> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (events_tx, events) = mpsc::channel();
        let shared = Arc::new(SessionShared {
            id,
            events: events_tx,
            backlog: AtomicUsize::new(0),
        });
        #[cfg(feature = "test-hooks")]
        if crate::own_servers::session_refused(settings) {
            return Ok(Session {
                id,
                shared,
                events: Mutex::new(events),
                question: Mutex::new(None),
                _relay: None,
            });
        }
        let (reply_tx, reply_rx) = mpsc::channel();

        // Dropping a setting could leave out the host it connects to, so this is an error.
        let pairs = settings
            .iter()
            .map(|(k, v)| match (CString::new(k), CString::new(v)) {
                (Ok(k), Ok(v)) => Ok((k, v)),
                _ => Err(OpenError::Rejected(format!(
                    "the setting {k} has a NUL byte in it"
                ))),
            })
            .collect::<Result<Vec<(CString, CString)>, OpenError>>()?;
        key_lookup::refresh();
        let raw_user = Arc::into_raw(shared.clone());
        let user_addr = raw_user as usize;

        post(Box::new(move |state| {
            let user = user_addr as *const SessionShared;
            let settings: Vec<sys::lc_setting> = pairs
                .iter()
                .map(|(k, v)| sys::lc_setting {
                    key: k.as_ptr(),
                    value: v.as_ptr(),
                })
                .collect();
            let mut error: *mut c_char = std::ptr::null_mut();
            let session = unsafe {
                sys::lc_session_open(
                    settings.as_ptr(),
                    settings.len(),
                    user as *mut c_void,
                    &mut error,
                )
            };
            if session.is_null() {
                let message = unsafe { opt_string(error) }.unwrap_or_default();
                unsafe {
                    sys::lc_free_string(error);
                    drop(Arc::from_raw(user));
                }
                let _ = reply_tx.send(Err(OpenError::Backend(message)));
            } else {
                state.sessions.push((id, session, user));
                let _ = reply_tx.send(Ok(()));
            }
        }));

        reply_rx
            .recv()
            .map_err(|_| OpenError::EngineUnavailable)??;
        Ok(Session {
            id,
            shared,
            events: Mutex::new(events),
            question: Mutex::new(None),
            _relay: None,
        })
    }

    fn command(&self, f: impl FnOnce(*mut sys::lc_session) + Send + 'static) {
        let id = self.id;
        post(Box::new(move |state| {
            if let Some(session) = state.find(id) {
                f(session);
            }
        }));
    }

    fn account(&self, event: &Event, question: c_int) {
        if let Event::HostKey(prompt) = event {
            *self.question.lock().unwrap() = Some(Arc::new(Question {
                number: question,
                host: prompt.host.clone(),
                port: prompt.port,
                key_type: prompt.key_type.clone(),
                key: prompt.key.clone(),
                withdrawn: AtomicBool::new(false),
            }));
        }
        let Event::Output { data, .. } = event else {
            return;
        };
        let backlog = self.shared.backlog.fetch_sub(data.len(), Ordering::SeqCst) - data.len();
        // Only worth a trip to the engine once a burst has drained.
        if backlog == 0 {
            self.command(|s| unsafe { sys::lc_session_unthrottle(s, 0) });
        }
    }

    /// Waits for the next event.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Event, RecvError> {
        let events = self.events.lock().unwrap();
        match events.recv_timeout(timeout) {
            Ok((event, question)) => {
                self.account(&event, question);
                Ok(event)
            }
            Err(RecvTimeoutError::Timeout) => Err(RecvError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(RecvError::Disconnected),
        }
    }

    /// Returns the next event if one is ready.
    pub fn try_recv(&self) -> Result<Event, RecvError> {
        let events = self.events.lock().unwrap();
        match events.try_recv() {
            Ok((event, question)) => {
                self.account(&event, question);
                Ok(event)
            }
            Err(TryRecvError::Empty) => Err(RecvError::Timeout),
            Err(TryRecvError::Disconnected) => Err(RecvError::Disconnected),
        }
    }

    /// Sends bytes to the peer, holding them until the backend is ready.
    pub fn send(&self, data: &[u8]) {
        let data = data.to_vec();
        self.command(move |s| unsafe {
            sys::lc_session_send(s, data.as_ptr() as *const c_void, data.len())
        });
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        self.command(move |s| unsafe { sys::lc_session_size(s, cols as c_int, rows as c_int) });
    }

    /// Sends a protocol special, such as a serial or Telnet break.
    pub fn special(&self, special: Special) {
        let code = match special {
            Special::Break => sys::LC_SPECIAL_BREAK,
            Special::Eof => sys::LC_SPECIAL_EOF,
            Special::Ping => sys::LC_SPECIAL_PING,
            Special::Rekey => sys::LC_SPECIAL_REKEY,
        };
        self.command(move |s| unsafe {
            sys::lc_session_special(s, code, 0);
        });
    }

    pub fn answer_prompt(&self, answers: &[&str]) {
        // A NUL cannot be sent. Cancelling says so, where sending something else would use up
        // a login attempt on a password nobody typed.
        let Some(answers) = answers
            .iter()
            .map(|a| CString::new(*a).ok().map(Zeroizing::new))
            .collect::<Option<Vec<_>>>()
        else {
            self.cancel_prompt();
            return;
        };
        self.command(move |s| {
            let pointers: Vec<*const c_char> = answers.iter().map(|a| a.as_ptr()).collect();
            unsafe { sys::lc_session_answer_prompt(s, pointers.as_ptr(), pointers.len()) };
        });
    }

    pub fn cancel_prompt(&self) {
        self.command(|s| unsafe { sys::lc_session_cancel_prompt(s) });
    }

    pub fn answer_hostkey(&self, verdict: HostKeyVerdict) {
        // Nothing was asked yet, or nobody has seen the question.
        let Some(question) = self.question.lock().unwrap().clone() else {
            return;
        };
        let verdict = match verdict {
            HostKeyVerdict::Reject => 0,
            HostKeyVerdict::AcceptOnce => 1,
            HostKeyVerdict::AcceptAndStore => 2,
        };
        if verdict == 0 {
            question.withdrawn.store(true, Ordering::SeqCst);
        }
        let id = self.id;
        self.command(move |s| {
            let number = question.number;
            if unsafe { sys::lc_session_answer_hostkey(s, number, verdict) } == 0 {
                return;
            }
            // The connection goes on once the key is saved. Until then only it waits.
            key_save::save(question, move || {
                post(Box::new(move |state| {
                    if let Some(session) = state.find(id) {
                        unsafe { sys::lc_session_hostkey_saved(session, number) };
                    }
                }));
            });
        });
    }

    pub fn answer_weak(&self, accept: bool) {
        self.command(move |s| unsafe { sys::lc_session_answer_weak(s, accept as c_int) });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(question) = self.question.lock().unwrap().take() {
            question.withdrawn.store(true, Ordering::SeqCst);
        }
        let id = self.id;
        post(Box::new(move |state| {
            if let Some(pos) = state.sessions.iter().position(|s| s.0 == id) {
                let (_, session, user) = state.sessions.remove(pos);
                unsafe {
                    sys::lc_session_close(session);
                    drop(Arc::from_raw(user));
                }
            }
        }));
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};

    const GREETING: &[u8] = b"SSH-2.0-test\r\n";
    const GREETING_1: &[u8] = b"SSH-1.5-test\n";
    /// SSH_MSG_IGNORE with an empty string, before any keys are agreed.
    const PACKET: [u8; 16] = [0, 0, 0, 12, 6, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    fn connect(listener: &TcpListener, ssh1: bool) -> (Session, TcpStream) {
        let mut settings = Settings::new();
        settings.set("Protocol", "ssh");
        settings.set("HostName", "127.0.0.1");
        let port = listener.local_addr().unwrap().port().to_string();
        settings.set("PortNumber", port);
        if ssh1 {
            settings.set("SshProt", 0);
        }
        let session = Session::open(&settings).unwrap();
        let (server, _) = listener.accept().unwrap();
        (session, server)
    }

    /// Reads what the client has sent: closing with it unread sends a reset rather than an end.
    fn drain(server: &mut TcpStream) {
        server
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut buf = [0u8; 4096];
        while matches!(server.read(&mut buf), Ok(n) if n > 0) {}
    }

    /// Each server says its last words and hangs up while the engine is held, so the engine
    /// finds both waiting. With `greet_first` the greetings have been handled by then.
    fn every_close_is_reported(sessions: usize, greet_first: bool, last_words: &[u8]) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ssh1 = last_words.starts_with(GREETING_1);
        let mut pairs: Vec<_> = (0..sessions).map(|_| connect(&listener, ssh1)).collect();
        for (_, server) in &mut pairs {
            if greet_first {
                server.write_all(GREETING).unwrap();
            }
            drain(server);
        }

        let (held_tx, held_rx) = mpsc::channel();
        post(Box::new(move |_| {
            held_tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(500));
        }));
        held_rx.recv().unwrap();
        for (_, server) in &mut pairs {
            server.write_all(last_words).unwrap();
            server.shutdown(Shutdown::Write).unwrap();
        }

        for (at, (session, _server)) in pairs.iter().enumerate() {
            let mut log = String::new();
            loop {
                match session.recv_timeout(Duration::from_secs(10)) {
                    Ok(Event::Closed { .. }) => break,
                    Ok(Event::Log(line)) => log += &line,
                    Ok(_) => {}
                    Err(e) => panic!("session {at} of {sessions} was never reported closed: {e:?}"),
                }
            }
            assert_eq!(log.contains("SSH protocol version 1"), ssh1, "{log}");
        }
    }

    #[test]
    fn a_close_that_arrives_with_the_last_packet_is_reported() {
        for sessions in [2, 3, 8] {
            every_close_is_reported(sessions, true, &PACKET);
        }
    }

    #[test]
    fn a_server_that_greets_and_hangs_up_at_once_is_reported() {
        for sessions in [1, 2, 8] {
            every_close_is_reported(sessions, false, GREETING);
            let mut both = GREETING.to_vec();
            both.extend_from_slice(&PACKET);
            every_close_is_reported(sessions, false, &both);
        }
    }

    #[test]
    fn an_ssh1_server_that_greets_and_hangs_up_at_once_is_reported() {
        for sessions in [1, 2, 8] {
            every_close_is_reported(sessions, false, GREETING_1);
        }
    }
}
