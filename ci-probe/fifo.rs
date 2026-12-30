// A reader is in read() on a named pipe as the last writer closes. Does it always see the end?
// Usage: fifo <rounds>
use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
const O_NONBLOCK: i32 = 0x4;
#[cfg(target_os = "linux")]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(target_os = "macos")]
type Mode = u16;
#[cfg(target_os = "linux")]
type Mode = u32;
extern "C" {
    fn mkfifo(path: *const std::ffi::c_char, mode: Mode) -> i32;
}

struct Job {
    path: PathBuf,
    opened: Arc<AtomicBool>,
}

fn spin(nanos: u64) {
    let from = Instant::now();
    while from.elapsed() < Duration::from_nanos(nanos) {
        std::hint::spin_loop();
    }
}

/// Opens the writing end and closes it again. False when nobody has the pipe open for reading.
fn close_once_more(path: &Path) -> bool {
    OpenOptions::new().write(true).custom_flags(O_NONBLOCK).open(path).is_ok()
}

fn main() {
    let rounds: u64 = std::env::args().nth(1).unwrap().parse().unwrap();
    let dir = std::env::temp_dir().join(format!("fifo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bytes, until_read) in [
        ("empty, closed once", 0, false),
        ("one byte, closed once", 1, false),
        ("empty, closed until nobody reads", 0, true),
        ("one byte, closed until nobody reads", 1, true),
    ] {
        let (jobs, todo) = mpsc::channel::<Job>();
        let (sent, done) = mpsc::channel::<usize>();
        std::thread::spawn(move || {
            for job in todo {
                let mut pipe = std::fs::File::open(&job.path).unwrap();
                job.opened.store(true, SeqCst);
                let mut got = Vec::new();
                pipe.read_to_end(&mut got).unwrap();
                drop(pipe);
                if sent.send(got.len()).is_err() {
                    return;
                }
            }
        });
        let (mut stuck, mut woken, mut again) = (0, 0, 0u64);
        let from = Instant::now();
        let mut ran = 0;
        for n in 0..rounds {
            // Every sleeping reader costs 2 s, so each part gets four minutes at most.
            if from.elapsed() > Duration::from_secs(240) {
                break;
            }
            ran += 1;
            let path = dir.join("pipe");
            let c = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
            assert_eq!(unsafe { mkfifo(c.as_ptr(), 0o600) }, 0);
            let opened = Arc::new(AtomicBool::new(false));
            jobs.send(Job { path: path.clone(), opened: opened.clone() }).unwrap();
            let mut pipe = OpenOptions::new().write(true).open(&path).unwrap();
            while !opened.load(SeqCst) {
                std::hint::spin_loop();
            }
            // From before the reader is in read() to well after it sleeps there.
            spin(n % 200 * 50);
            pipe.write_all(&vec![b'\n'; bytes]).unwrap();
            drop(pipe);
            if until_read {
                let closing = Instant::now();
                while closing.elapsed() < Duration::from_secs(10) && close_once_more(&path) {
                    again += 1;
                    std::thread::yield_now();
                }
            }
            match done.recv_timeout(Duration::from_secs(2)) {
                Ok(len) => assert_eq!(len, bytes),
                Err(_) => {
                    stuck += 1;
                    // Nothing is sent, only one more close.
                    let reading = close_once_more(&path);
                    match done.recv_timeout(Duration::from_secs(5)) {
                        Ok(len) => {
                            assert_eq!(len, bytes);
                            woken += 1;
                        }
                        Err(_) => {
                            println!(
                                "{name}: round {n} still asleep after one more close, reader there: \
                                 {reading}, {stuck} asleep and {woken} woken so far"
                            );
                            std::process::exit(1);
                        }
                    }
                }
            }
            std::fs::remove_file(&path).unwrap();
        }
        println!(
            "{name}: {stuck} of {ran} readers asleep 2 s after the last close, {woken} of those \
             woke at one more close, {again} extra closes, {:?}",
            from.elapsed()
        );
    }
}
