//! The socket a remote forward gets while its host name is looked up. These tests stand in for
//! the host program, so they decide when a lookup finishes and with what. No name server is
//! asked: an answer is made by "looking up" an address.
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::ptr::{null, null_mut};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;

use linecon_putty_sys as sys;

const ANY: c_int = 0;
const IPV4: c_int = 1;
const IPV6: c_int = 2;
const PATIENCE: Duration = Duration::from_secs(20);
/// How long to watch for something that must not happen.
const QUIET: Duration = Duration::from_millis(300);

#[repr(C)]
struct Socket {
    vt: *const SocketVtable,
}

#[repr(C)]
struct SocketVtable {
    plug: unsafe extern "C" fn(*mut Socket, *mut Plug) -> *mut Plug,
    close: unsafe extern "C" fn(*mut Socket),
    write: unsafe extern "C" fn(*mut Socket, *const c_void, usize) -> usize,
    write_oob: unsafe extern "C" fn(*mut Socket, *const c_void, usize) -> usize,
    write_eof: unsafe extern "C" fn(*mut Socket),
    set_frozen: unsafe extern "C" fn(*mut Socket, bool),
    socket_error: unsafe extern "C" fn(*mut Socket) -> *const c_char,
    endpoint_info: unsafe extern "C" fn(*mut Socket, bool) -> *mut c_void,
}

#[repr(C)]
struct PlugVtable {
    log: unsafe extern "C" fn(
        *mut Plug,
        *mut Socket,
        c_int,
        *mut c_void,
        c_int,
        *const c_char,
        c_int,
    ),
    closing: unsafe extern "C" fn(*mut Plug, c_int, *const c_char),
    receive: unsafe extern "C" fn(*mut Plug, c_int, *const c_char, usize),
    sent: unsafe extern "C" fn(*mut Plug, usize),
    accepting: unsafe extern "C" fn(*mut Plug, *const c_void, *const c_void) -> c_int,
}

#[repr(C)]
struct Plug {
    vt: *const PlugVtable,
    events: mpsc::Sender<Event>,
    /// Closed from inside `closing`, as PuTTY's forwarding code does.
    close_on_error: *mut Socket,
}

#[derive(Debug, PartialEq)]
enum Event {
    Closing(Option<String>),
    Received(Vec<u8>),
    Sent(usize),
}

// PuTTY only sees a pointer to the plug and never looks past its table.
#[allow(improper_ctypes)]
extern "C" {
    fn linecon_pf_lookup(
        host: *const c_char,
        port: c_int,
        canonical: *mut *mut c_char,
        conf: *mut c_void,
        family: c_int,
        logctx: *mut c_void,
        reason: *const c_char,
    ) -> *mut c_void;
    fn linecon_pf_connect(
        addr: *mut c_void,
        host: *const c_char,
        port: c_int,
        privport: bool,
        oobinline: bool,
        nodelay: bool,
        keepalive: bool,
        plug: *mut Plug,
        conf: *mut c_void,
        itr: *mut c_void,
    ) -> *mut Socket;
    fn conf_new() -> *mut c_void;
    fn conf_free(conf: *mut c_void);
    fn load_open_settings(settings: *mut c_void, conf: *mut c_void);
    fn lc_settings_from_kv(settings: *const sys::lc_setting, n: usize) -> *mut c_void;
    fn lc_settings_free(settings: *mut c_void);
    fn safefree(p: *mut c_void);
}

unsafe extern "C" fn plug_log(
    _: *mut Plug,
    _: *mut Socket,
    _: c_int,
    _: *mut c_void,
    _: c_int,
    _: *const c_char,
    _: c_int,
) {
}

unsafe extern "C" fn plug_closing(plug: *mut Plug, _: c_int, error: *const c_char) {
    let error = (!error.is_null()).then(|| text(error));
    let _ = (*plug).events.send(Event::Closing(error));
    let socket = std::mem::replace(&mut (*plug).close_on_error, null_mut());
    if !socket.is_null() {
        ((*(*socket).vt).close)(socket);
    }
}

unsafe extern "C" fn plug_receive(plug: *mut Plug, _: c_int, data: *const c_char, len: usize) {
    let data = std::slice::from_raw_parts(data as *const u8, len).to_vec();
    let _ = (*plug).events.send(Event::Received(data));
}

unsafe extern "C" fn plug_sent(plug: *mut Plug, backlog: usize) {
    let _ = (*plug).events.send(Event::Sent(backlog));
}

unsafe extern "C" fn plug_accepting(_: *mut Plug, _: *const c_void, _: *const c_void) -> c_int {
    1
}

static PLUG_VT: PlugVtable = PlugVtable {
    log: plug_log,
    closing: plug_closing,
    receive: plug_receive,
    sent: plug_sent,
    accepting: plug_accepting,
};

unsafe fn text(s: *const c_char) -> String {
    CStr::from_ptr(s).to_string_lossy().into_owned()
}

type Task = Box<dyn FnOnce() + Send>;
static TASKS: Mutex<VecDeque<Task>> = Mutex::new(VecDeque::new());
/// Every lookup asked for: its id, host name and address family.
static STARTED: Mutex<Vec<(u64, String, c_int)>> = Mutex::new(Vec::new());
static CANCELLED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

unsafe extern "C" fn on_event(_: *const sys::lc_event) -> usize {
    0
}

unsafe extern "C" fn on_drain(_: *mut c_void) {
    loop {
        let task = TASKS.lock().unwrap().pop_front();
        match task {
            Some(task) => task(),
            None => return,
        }
    }
}

unsafe extern "C" fn hostkey_check(
    _: *mut c_void,
    _: *const c_char,
    _: c_int,
    _: *const c_char,
    _: *const c_char,
) -> c_int {
    1
}

unsafe extern "C" fn hostkey_store(
    _: *mut c_void,
    _: *const c_char,
    _: c_int,
    _: *const c_char,
    _: *const c_char,
) {
}

unsafe extern "C" fn lookup_start(
    _: *mut c_void,
    id: u64,
    host: *const c_char,
    family: c_int,
) -> c_int {
    let host = text(host);
    let room = host != "no-room.test";
    STARTED.lock().unwrap().push((id, host, family));
    room as c_int
}

unsafe extern "C" fn lookup_cancel(_: *mut c_void, id: u64) {
    CANCELLED.lock().unwrap().push(id);
}

unsafe extern "C" fn key_read_start(
    _: *mut c_void,
    _: u64,
    _: *const c_char,
    read: *mut sys::lc_key_read,
) {
    sys::lc_key_read_free(read);
}

unsafe extern "C" fn key_read_cancel(_: *mut c_void, _: u64) {}

/// Runs something on the engine thread, which every test shares, and waits for it.
fn on_engine<T: Send + 'static>(task: impl FnOnce() -> T + Send + 'static) -> T {
    static ENGINE: OnceLock<()> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let (ready, started) = mpsc::channel();
        std::thread::spawn(move || unsafe {
            let callbacks = sys::lc_callbacks {
                on_event,
                on_drain,
                hostkey_check,
                hostkey_store,
                lookup_start,
                lookup_cancel,
                key_read_start,
                key_read_cancel,
                ctx: null_mut(),
            };
            assert_eq!(sys::lc_engine_init(&callbacks), 0);
            ready.send(()).unwrap();
            sys::lc_engine_run();
        });
        started.recv().unwrap();
    });
    let (tx, rx) = mpsc::channel();
    TASKS.lock().unwrap().push_back(Box::new(move || {
        let _ = tx.send(task());
    }));
    unsafe { sys::lc_engine_wake() };
    rx.recv_timeout(PATIENCE)
        .expect("the engine did not answer")
}

/// The lookup asked for under this name, if there was one. Each test uses its own names.
fn lookup_of(host: &str) -> Option<(u64, c_int)> {
    let started = STARTED.lock().unwrap();
    started
        .iter()
        .find(|(_, name, _)| name == host)
        .map(|(id, _, family)| (*id, *family))
}

/// Finishes a lookup as if the name stood for this address.
fn answer(id: u64, address: &str, family: c_int) {
    let address = CString::new(address).unwrap();
    on_engine(move || unsafe {
        sys::lc_lookup_done(id, sys::lc_lookup_run(address.as_ptr(), family))
    });
}

/// A forward's connection, as PuTTY's forwarding code holds it.
struct Forward {
    /// As an integer, to hand to the engine thread. 0 once closed.
    socket: usize,
    plug: usize,
    events: mpsc::Receiver<Event>,
}

impl Forward {
    fn open(host: &str, port: u16, family: c_int, settings: &[(&str, String)]) -> Forward {
        let (tx, events) = mpsc::channel();
        let host = CString::new(host).unwrap();
        let settings: Vec<(CString, CString)> = settings
            .iter()
            .map(|(k, v)| (CString::new(*k).unwrap(), CString::new(v.as_str()).unwrap()))
            .collect();
        let (socket, plug) = on_engine(move || unsafe {
            let plug = Box::into_raw(Box::new(Plug {
                vt: &PLUG_VT,
                events: tx,
                close_on_error: null_mut(),
            }));
            let kv: Vec<sys::lc_setting> = settings
                .iter()
                .map(|(k, v)| sys::lc_setting {
                    key: k.as_ptr(),
                    value: v.as_ptr(),
                })
                .collect();
            let loaded = lc_settings_from_kv(kv.as_ptr(), kv.len());
            let conf = conf_new();
            load_open_settings(loaded, conf);
            lc_settings_free(loaded);
            let port = port as c_int;
            let mut canonical = null_mut();
            let addr = linecon_pf_lookup(
                host.as_ptr(),
                port,
                &mut canonical,
                conf,
                family,
                null_mut(),
                null(),
            );
            let socket = linecon_pf_connect(
                addr,
                canonical,
                port,
                false,
                true,
                false,
                false,
                plug,
                conf,
                null_mut(),
            );
            safefree(canonical as *mut c_void);
            // The session can go before the lookup ends, and takes its settings along.
            conf_free(conf);
            (socket as usize, plug as usize)
        });
        Forward {
            socket,
            plug,
            events,
        }
    }

    fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(*mut Socket, &SocketVtable) -> T + Send + 'static,
    ) -> T {
        let socket = self.socket;
        assert_ne!(socket, 0, "already closed");
        on_engine(move || {
            let socket = socket as *mut Socket;
            f(socket, unsafe { &*(*socket).vt })
        })
    }

    fn write(&self, data: &'static [u8]) -> usize {
        self.with(move |s, vt| unsafe { (vt.write)(s, data.as_ptr() as *const c_void, data.len()) })
    }

    fn write_eof(&self) {
        self.with(|s, vt| unsafe { (vt.write_eof)(s) })
    }

    fn set_frozen(&self, frozen: bool) {
        self.with(move |s, vt| unsafe { (vt.set_frozen)(s, frozen) })
    }

    fn error(&self) -> Option<String> {
        self.with(|s, vt| unsafe {
            let error = (vt.socket_error)(s);
            (!error.is_null()).then(|| text(error))
        })
    }

    fn close(&mut self) {
        self.with(|s, vt| unsafe { (vt.close)(s) });
        self.socket = 0;
    }

    /// From now on an error closes the socket from inside the plug.
    fn close_on_error(&mut self) {
        let (plug, socket) = (self.plug, std::mem::take(&mut self.socket));
        on_engine(move || unsafe {
            (*(plug as *mut Plug)).close_on_error = socket as *mut Socket;
        });
    }

    fn event(&self) -> Event {
        self.events
            .recv_timeout(PATIENCE)
            .expect("nothing happened")
    }

    /// Everything the other end sent, once it has closed the connection. How many pieces it comes
    /// in is up to the system. macOS reports urgent data on any connection the other end has
    /// closed, and PuTTY then reads one byte at a time.
    fn received_until_closed(&self) -> String {
        let mut got = Vec::new();
        loop {
            match self.event() {
                Event::Received(data) => got.extend(data),
                Event::Closing(None) => return String::from_utf8(got).unwrap(),
                other => panic!("after {got:?}: {other:?}"),
            }
        }
    }

    fn assert_quiet(&self) {
        if let Ok(event) = self.events.recv_timeout(QUIET) {
            panic!("this should not have happened: {event:?}");
        }
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        if self.socket != 0 {
            self.close();
        }
        let plug = self.plug;
        on_engine(move || unsafe { drop(Box::from_raw(plug as *mut Plug)) });
    }
}

/// A port nothing listens on. The system only hands out high ones, so unlike a port that was
/// just freed, no other test can be given it.
const REFUSED_PORT: u16 = 1;

fn listen() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

fn accept(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + PATIENCE;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(PATIENCE)).unwrap();
                return stream;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(std::time::Instant::now() < deadline, "nobody connected");
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

#[test]
fn data_and_eof_sent_before_the_answer_arrive_in_order() {
    let (listener, port) = listen();
    let forward = Forward::open("order.test", port, ANY, &[]);
    let (id, _) = lookup_of("order.test").expect("no lookup was started");
    assert_eq!(forward.write(b"one "), 4, "the backlog is what waits");
    assert_eq!(forward.write(b"two "), 8);
    assert_eq!(forward.write(b"three"), 13);
    forward.write_eof();
    forward.assert_quiet();
    answer(id, "127.0.0.1", ANY);

    let mut got = String::new();
    accept(&listener).read_to_string(&mut got).unwrap();
    assert_eq!(got, "one two three");
    assert!(matches!(forward.event(), Event::Sent(_)));
}

#[test]
fn what_is_sent_after_the_answer_follows_what_was_sent_before() {
    let (listener, port) = listen();
    let forward = Forward::open("after.test", port, ANY, &[]);
    let (id, _) = lookup_of("after.test").expect("no lookup was started");
    forward.write(b"before ");
    answer(id, "127.0.0.1", ANY);
    forward.write(b"after");
    forward.write_eof();

    let mut got = String::new();
    accept(&listener).read_to_string(&mut got).unwrap();
    assert_eq!(got, "before after");
}

#[test]
fn a_socket_closed_during_the_lookup_ignores_the_answer() {
    let (listener, port) = listen();
    let mut forward = Forward::open("closed.test", port, ANY, &[]);
    let (id, _) = lookup_of("closed.test").expect("no lookup was started");
    forward.write(b"never sent");
    forward.close();
    assert!(
        CANCELLED.lock().unwrap().contains(&id),
        "the lookup was not given up"
    );
    answer(id, "127.0.0.1", ANY);
    forward.assert_quiet();
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err(), "it connected all the same");
}

#[test]
fn frozen_before_the_answer_stays_frozen_until_thawed() {
    let (listener, port) = listen();
    let forward = Forward::open("frozen.test", port, ANY, &[]);
    let (id, _) = lookup_of("frozen.test").expect("no lookup was started");
    forward.set_frozen(true);
    answer(id, "127.0.0.1", ANY);
    let mut server = accept(&listener);
    server.write_all(b"hello").unwrap();
    forward.assert_quiet();
    forward.set_frozen(false);
    drop(server);
    assert_eq!(forward.received_until_closed(), "hello");
}

#[test]
fn thawed_before_the_answer_is_not_frozen() {
    let (listener, port) = listen();
    let forward = Forward::open("thawed.test", port, ANY, &[]);
    let (id, _) = lookup_of("thawed.test").expect("no lookup was started");
    forward.set_frozen(true);
    forward.set_frozen(false);
    answer(id, "127.0.0.1", ANY);
    accept(&listener).write_all(b"hello").unwrap();
    assert_eq!(forward.received_until_closed(), "hello");
}

/// An IPv4 address asked for as IPv6, which no resolver has to be asked about.
fn answer_not_found(id: u64) {
    answer(id, "127.0.0.1", IPV6);
}

#[test]
fn a_failed_lookup_closes_with_its_error() {
    let forward = Forward::open("missing.test", 9, ANY, &[]);
    let (id, _) = lookup_of("missing.test").expect("no lookup was started");
    forward.write(b"lost");
    answer_not_found(id);
    match forward.event() {
        Event::Closing(Some(error)) => assert!(!error.is_empty()),
        other => panic!("expected an error, got {other:?}"),
    }
    assert_eq!(forward.write(b"too late"), 0);
    forward.write_eof();
    forward.set_frozen(true);
    forward.assert_quiet();
}

#[test]
fn a_failed_lookup_can_close_the_socket_from_the_plug() {
    let mut forward = Forward::open("missing-closed.test", 9, ANY, &[]);
    let (id, _) = lookup_of("missing-closed.test").expect("no lookup was started");
    forward.write(b"lost");
    forward.close_on_error();
    answer_not_found(id);
    assert!(matches!(forward.event(), Event::Closing(Some(_))));
    forward.assert_quiet();
}

#[test]
fn a_refused_connection_closes_with_its_error() {
    let mut forward = Forward::open("refused.test", REFUSED_PORT, ANY, &[]);
    let (id, _) = lookup_of("refused.test").expect("no lookup was started");
    forward.close_on_error();
    answer(id, "127.0.0.1", ANY);
    assert!(matches!(forward.event(), Event::Closing(Some(_))));
}

#[test]
fn no_room_for_a_lookup_is_an_error_at_once() {
    let forward = Forward::open("no-room.test", 9, ANY, &[]);
    assert_eq!(
        forward.error().as_deref(),
        Some("Too many host names are being looked up at once")
    );
}

#[test]
fn the_address_family_is_passed_on() {
    for (host, family) in [("any.test", ANY), ("v4.test", IPV4), ("v6.test", IPV6)] {
        let _forward = Forward::open(host, 9, family, &[]);
        assert_eq!(lookup_of(host).map(|(_, family)| family), Some(family));
    }
}

#[test]
fn an_address_needs_no_lookup() {
    let (listener, port) = listen();
    let forward = Forward::open("127.0.0.1", port, ANY, &[]);
    forward.write(b"direct");
    forward.write_eof();
    let mut got = String::new();
    accept(&listener).read_to_string(&mut got).unwrap();
    assert_eq!(got, "direct");
    for host in ["::1", "[::1]", "fe80::1%1"] {
        let _forward = Forward::open(host, 9, ANY, &[]);
    }
    for host in ["127.0.0.1", "::1", "[::1]", "fe80::1%1"] {
        assert_eq!(lookup_of(host), None, "{host} was looked up");
    }
}

#[test]
fn a_proxy_is_given_the_name() {
    let (listener, port) = listen();
    let settings = [
        ("ProxyMethod", "3".to_string()), // HTTP
        ("ProxyHost", "127.0.0.1".to_string()),
        ("ProxyPort", port.to_string()),
    ];
    let _forward = Forward::open("proxied.test", 4321, ANY, &settings);
    let mut got = [0; 26];
    accept(&listener).read_exact(&mut got).unwrap();
    assert_eq!(&got, b"CONNECT proxied.test:4321 ");
    assert_eq!(lookup_of("proxied.test"), None);
}
