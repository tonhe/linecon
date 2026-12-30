//! A busy or hung Pageant must not hold up the engine thread, which every session shares. These
//! tests stand in for Pageant, both its named pipe and its older window, and for the login that
//! asks it. The Unix agent has its tests in linecon-engine.
#![cfg(windows)]

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use linecon_putty_sys as sys;

const PATIENCE: Duration = Duration::from_secs(20);
/// How long the agent stays stuck, unless the test says otherwise.
const STUCK: Duration = Duration::from_secs(2);
/// More than the engine thread should ever be held up, on a slow machine too.
const HELD: Duration = Duration::from_millis(500);
/// The agent's answer to everything: a key list with no keys.
const ANSWER: [u8; 9] = [0, 0, 0, 5, 12, 0, 0, 0, 0];

type Handle = *mut c_void;

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit: c_int,
}

#[repr(C)]
struct WindowClass {
    style: u32,
    procedure: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
    class_extra: c_int,
    window_extra: c_int,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const c_char,
    name: *const c_char,
}

#[repr(C)]
struct Message {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
}

#[repr(C)]
struct CopyData {
    kind: usize,
    len: u32,
    data: *const c_char,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateNamedPipeA(
        name: *const c_char,
        open: u32,
        mode: u32,
        instances: u32,
        out_size: u32,
        in_size: u32,
        timeout: u32,
        security: *const SecurityAttributes,
    ) -> Handle;
    fn ConnectNamedPipe(pipe: Handle, overlapped: *mut c_void) -> c_int;
    fn GetLastError() -> u32;
    fn OpenFileMappingA(access: u32, inherit: c_int, name: *const c_char) -> Handle;
    fn MapViewOfFile(mapping: Handle, access: u32, high: u32, low: u32, len: usize) -> *mut c_void;
    fn UnmapViewOfFile(view: *const c_void) -> c_int;
    fn CloseHandle(handle: Handle) -> c_int;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassA(class: *const WindowClass) -> u16;
    fn CreateWindowExA(
        extended: u32,
        class: *const c_char,
        title: *const c_char,
        style: u32,
        x: c_int,
        y: c_int,
        width: c_int,
        height: c_int,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        param: *mut c_void,
    ) -> Handle;
    fn DestroyWindow(window: Handle) -> c_int;
    fn DefWindowProcA(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn PeekMessageA(message: *mut Message, window: Handle, min: u32, max: u32, how: u32) -> c_int;
    fn DispatchMessageA(message: *const Message) -> isize;
}

type Callback = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int);

extern "C" {
    fn linecon_agent_login_query(
        request: *mut c_void,
        out: *mut *mut c_void,
        len: *mut c_int,
        callback: Callback,
        ctx: *mut c_void,
    ) -> *mut c_void;
    fn linecon_agent_cancel(query: *mut c_void);
    fn linecon_agent_connect(plug: *mut c_void) -> *mut c_void;
    fn agent_named_pipe_name() -> *mut c_char;
    fn strbuf_new_for_agent_query() -> *mut c_void;
    fn strbuf_append(buf: *mut c_void, len: usize) -> *mut c_void;
    fn strbuf_free(buf: *mut c_void);
    fn make_private_security_descriptor(
        permissions: u32,
        descriptor: *mut *mut c_void,
        acl: *mut *mut c_void,
        error: *mut *mut c_char,
    ) -> bool;
    fn safefree(p: *mut c_void);
}

unsafe extern "C" fn on_event(_: *const sys::lc_event) -> usize {
    0
}

type Task = Box<dyn FnOnce() + Send>;
static TASKS: Mutex<Vec<Task>> = Mutex::new(Vec::new());

unsafe extern "C" fn on_drain(_: *mut c_void) {
    let tasks = std::mem::take(&mut *TASKS.lock().unwrap());
    for task in tasks {
        task();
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

unsafe extern "C" fn lookup_start(_: *mut c_void, _: u64, _: *const c_char, _: c_int) -> c_int {
    0
}

unsafe extern "C" fn lookup_cancel(_: *mut c_void, _: u64) {}

unsafe extern "C" fn key_read_start(
    _: *mut c_void,
    _: u64,
    _: *const c_char,
    read: *mut sys::lc_key_read,
) {
    sys::lc_key_read_free(read);
}

unsafe extern "C" fn key_read_cancel(_: *mut c_void, _: u64) {}

/// Runs something on the engine thread, and waits for it.
fn on_engine<T: Send + 'static>(task: impl FnOnce() -> T + Send + 'static) -> T {
    static ENGINE: OnceLock<()> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let (ready, started) = channel();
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
    let (tx, rx) = channel();
    TASKS.lock().unwrap().push(Box::new(move || {
        let _ = tx.send(task());
    }));
    unsafe { sys::lc_engine_wake() };
    rx.recv_timeout(PATIENCE)
        .expect("the engine did not answer")
}

/// There is one Pageant per user, so the tests take turns.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

/// One request for the key list.
struct Query {
    /// As an integer, to hand to the engine thread.
    id: usize,
    answer: Receiver<Option<Vec<u8>>>,
    /// How long asking held up the engine thread.
    held: Duration,
}

unsafe extern "C" fn answered(ctx: *mut c_void, reply: *mut c_void, len: c_int) {
    let tx = &*(ctx as *const Sender<Option<Vec<u8>>>);
    let data = (!reply.is_null())
        .then(|| std::slice::from_raw_parts(reply as *const u8, len as usize).to_vec());
    safefree(reply);
    let _ = tx.send(data);
}

fn ask() -> Query {
    let (tx, answer) = channel();
    // Left allocated, since a cancelled query may never use it.
    let ctx = Box::into_raw(Box::new(tx)) as usize;
    let (id, held) = on_engine(move || unsafe {
        let request = strbuf_new_for_agent_query();
        *(strbuf_append(request, 1) as *mut u8) = 11;
        let (mut out, mut len) = (null_mut(), 0);
        let start = Instant::now();
        let id =
            linecon_agent_login_query(request, &mut out, &mut len, answered, ctx as *mut c_void);
        let held = start.elapsed();
        strbuf_free(request);
        if id.is_null() {
            answered(ctx as *mut c_void, out, len);
        }
        (id as usize, held)
    });
    eprintln!("asking held up the engine thread for {held:?}");
    Query { id, answer, held }
}

impl Query {
    fn reply(&self) -> Option<Vec<u8>> {
        self.answer
            .recv_timeout(PATIENCE)
            .expect("the query never ended")
    }

    /// Gives it up, and says how long that held up the engine thread.
    fn cancel(self) -> Duration {
        on_engine(move || unsafe {
            let start = Instant::now();
            linecon_agent_cancel(self.id as *mut c_void);
            start.elapsed()
        })
    }
}

/// One instance of Pageant's pipe. Nothing is read from it until the test does.
struct Pipe(Handle);

unsafe impl Send for Pipe {}

impl Pipe {
    /// With no room to buffer, so that whoever writes waits for the reader. At most `instances`
    /// can exist, and others wait `patience` for one to come free.
    fn new(instances: u32, patience: Duration) -> Pipe {
        unsafe {
            let (mut descriptor, mut acl, mut error) = (null_mut(), null_mut(), null_mut());
            // Read and write, for this user only. PuTTY checks who owns the pipe.
            let made = make_private_security_descriptor(
                0xC000_0000,
                &mut descriptor,
                &mut acl,
                &mut error,
            );
            assert!(made, "{}", CStr::from_ptr(error).to_string_lossy());
            let security = SecurityAttributes {
                length: std::mem::size_of::<SecurityAttributes>() as u32,
                descriptor,
                inherit: 0,
            };
            let name = agent_named_pipe_name();
            // Both ways, as bytes, blocking.
            let pipe = CreateNamedPipeA(
                name,
                3,
                0,
                instances,
                0,
                0,
                patience.as_millis() as u32,
                &security,
            );
            safefree(name as *mut c_void);
            assert!(pipe as isize != -1, "no pipe: {}", GetLastError());
            Pipe(pipe)
        }
    }

    /// Waits for somebody to connect, reads a request and answers it a few bytes at a time.
    fn answer(self) {
        unsafe {
            // 535: somebody already has.
            let connected = ConnectNamedPipe(self.0, null_mut()) != 0 || GetLastError() == 535;
            assert!(connected, "nobody connected: {}", GetLastError());
            let mut pipe = File::from_raw_handle(self.0);
            let mut request = [0u8; 5];
            pipe.read_exact(&mut request).unwrap();
            assert_eq!(request, [0, 0, 0, 1, 11]);
            for part in ANSWER.chunks(3) {
                pipe.write_all(part).unwrap();
            }
            // Until the other side is done with it.
            let _ = pipe.read(&mut request);
        }
    }
}

unsafe extern "system" fn window_procedure(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    // WM_COPYDATA, naming the shared memory with the request.
    if message != 0x4A {
        return DefWindowProcA(window, message, wparam, lparam);
    }
    let data = &*(lparam as *const CopyData);
    let mapping = OpenFileMappingA(2, 0, data.data);
    if mapping.is_null() {
        return 0;
    }
    let view = MapViewOfFile(mapping, 2, 0, 0, 0);
    std::ptr::copy_nonoverlapping(ANSWER.as_ptr(), view as *mut u8, ANSWER.len());
    UnmapViewOfFile(view);
    CloseHandle(mapping);
    1
}

/// Pageant's window. It is hung until told to carry on.
struct Window {
    carry_on: Option<Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Window {
    /// Carries on by itself after `stuck`.
    fn hung(stuck: Duration) -> Window {
        let (carry_on, go) = channel::<()>();
        let (ready, made) = channel();
        let thread = std::thread::spawn(move || unsafe {
            let name = CString::new("Pageant").unwrap();
            let class = WindowClass {
                style: 0,
                procedure: window_procedure,
                class_extra: 0,
                window_extra: 0,
                instance: null_mut(),
                icon: null_mut(),
                cursor: null_mut(),
                background: null_mut(),
                menu: null(),
                name: name.as_ptr(),
            };
            // Fails the second time, when the class is already there.
            RegisterClassA(&class);
            let window = CreateWindowExA(
                0,
                name.as_ptr(),
                name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            assert!(!window.is_null(), "no window: {}", GetLastError());
            ready.send(()).unwrap();
            let _ = go.recv_timeout(stuck);
            // Now it answers, until the test lets go of it.
            let mut message = std::mem::zeroed();
            while go.try_recv() != Err(std::sync::mpsc::TryRecvError::Disconnected) {
                while PeekMessageA(&mut message, null_mut(), 0, 0, 1) != 0 {
                    DispatchMessageA(&message);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            DestroyWindow(window);
        });
        made.recv().unwrap();
        Window {
            carry_on: Some(carry_on),
            thread: Some(thread),
        }
    }

    fn carry_on(&self) {
        self.carry_on.as_ref().unwrap().send(()).unwrap();
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.carry_on = None;
        let _ = self.thread.take().unwrap().join();
    }
}

#[test]
fn a_query_with_no_agent_fails() {
    let _turn = turn();
    assert_eq!(ask().reply(), None);
}

#[test]
fn a_pipe_with_no_free_instance_holds_nobody_up() {
    let _turn = turn();
    let taken = Pipe::new(2, PATIENCE);
    let first = ask();
    std::thread::sleep(Duration::from_millis(200));
    let server = std::thread::spawn(|| {
        std::thread::sleep(STUCK);
        Pipe::new(2, PATIENCE).answer();
    });
    let second = ask();
    assert!(second.held < HELD, "held up for {:?}", second.held);
    assert_eq!(second.reply().as_deref(), Some(&ANSWER[..]));
    server.join().unwrap();
    taken.answer();
    assert_eq!(first.reply().as_deref(), Some(&ANSWER[..]));
}

#[test]
fn a_pipe_nobody_reads_holds_nobody_up() {
    let _turn = turn();
    let pipe = Pipe::new(1, PATIENCE);
    let server = std::thread::spawn(|| {
        std::thread::sleep(STUCK);
        pipe.answer();
    });
    let query = ask();
    assert!(query.held < HELD, "held up for {:?}", query.held);
    assert_eq!(query.reply().as_deref(), Some(&ANSWER[..]));
    server.join().unwrap();
}

#[test]
fn a_hung_window_holds_nobody_up() {
    let _turn = turn();
    let _window = Window::hung(STUCK);
    let query = ask();
    assert!(query.held < HELD, "held up for {:?}", query.held);
    assert_eq!(query.reply().as_deref(), Some(&ANSWER[..]));
}

#[test]
fn giving_up_on_a_hung_window_does_not_wait() {
    let _turn = turn();
    let window = Window::hung(PATIENCE);
    let held = ask().cancel();
    assert!(held < HELD, "held up for {held:?}");
    // One more than there are threads to ask on, so the last has to wait for its turn.
    let queries: Vec<Query> = (0..17).map(|_| ask()).collect();
    for query in &queries {
        assert!(query.held < HELD, "held up for {:?}", query.held);
    }
    window.carry_on();
    for query in queries {
        assert_eq!(query.reply().as_deref(), Some(&ANSWER[..]));
    }
}

#[test]
fn giving_up_on_a_pipe_nobody_reads_lets_go_of_it() {
    let _turn = turn();
    let pipe = Pipe::new(1, PATIENCE);
    let query = ask();
    std::thread::sleep(Duration::from_millis(200));
    let held = query.cancel();
    assert!(held < HELD, "held up for {held:?}");
    // Its end is closed, so there is nobody left to read from.
    let start = Instant::now();
    unsafe {
        let mut file = File::from_raw_handle(pipe.0);
        while file.read(&mut [0u8; 16]).is_ok_and(|n| n > 0) {
            assert!(start.elapsed() < PATIENCE);
        }
    }
}

#[test]
fn joining_a_forwarded_channel_to_a_busy_pipe_holds_nobody_up() {
    let _turn = turn();
    let pipe = Pipe::new(1, STUCK);
    let query = ask();
    std::thread::sleep(Duration::from_millis(200));
    let held = on_engine(|| unsafe {
        let start = Instant::now();
        // Left allocated. PuTTY sees that it failed, and asks one request at a time.
        assert!(!linecon_agent_connect(null_mut()).is_null());
        start.elapsed()
    });
    assert!(held < HELD, "held up for {held:?}");
    pipe.answer();
    assert_eq!(query.reply().as_deref(), Some(&ANSWER[..]));
}

/// Puts the usual time limits back.
struct Limits;

impl Limits {
    fn to_take_a_request(limit: Duration) -> Limits {
        let ticks = limit.as_millis() as c_int;
        on_engine(move || unsafe { sys::lc_agent_limits(ticks, 0, 0) });
        Limits
    }
}

impl Drop for Limits {
    fn drop(&mut self) {
        on_engine(|| unsafe { sys::lc_agent_limits(0, 0, 0) });
    }
}

#[test]
fn the_oldest_waiting_query_gets_the_next_free_thread() {
    let _turn = turn();
    let _limits = Limits::to_take_a_request(STUCK);
    // Only the first gets the pipe. The others wait for it, longer than this test looks.
    let pipe = Pipe::new(1, 4 * STUCK);
    let first = ask();
    std::thread::sleep(Duration::from_millis(200));
    // The rest of the threads.
    let stuck: Vec<Query> = (1..16).map(|_| ask()).collect();
    let older = ask();
    let newer = ask();
    first.cancel();
    // The one still without a thread runs out of time.
    assert_eq!(newer.reply(), None);
    assert!(
        older.answer.try_recv().is_err(),
        "the newer query went first"
    );
    older.cancel();
    for query in stuck {
        query.cancel();
    }
    unsafe { CloseHandle(pipe.0) };
}
