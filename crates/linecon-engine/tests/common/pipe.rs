//! Answering through a named pipe that stands in for a file that is slow to arrive.
//!
//! On macOS a reader can sleep for good when the only writer closes just as it goes to wait
//! for more. The next close wakes it. So these close the pipe again until nobody reads it.
#![allow(dead_code)]

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

/// Closes the pipe at `path` and returns once its readers have seen the end of it. Somebody
/// who only now opens it to read finds it empty.
#[track_caller]
pub fn hang_up(pipe: File, path: &Path) {
    drop(pipe);
    let start = Instant::now();
    loop {
        // Refused once nobody has it open to read.
        let again = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path);
        match again {
            Ok(again) => drop(again),
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => return,
            Err(e) => panic!("could not open {}: {e}", path.display()),
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{} is still being read",
            path.display()
        );
        std::thread::yield_now();
    }
}

/// Writes `contents` to the pipe at `path` and hangs up. Whoever opens `path` later finds an
/// ordinary file with the same contents.
#[track_caller]
pub fn answer(mut pipe: File, path: &Path, contents: &[u8]) {
    let (file, aside) = (path.with_extension("new"), path.with_extension("pipe"));
    std::fs::write(&file, contents).unwrap();
    // The pipe needs a name for as long as it is being closed.
    std::fs::hard_link(path, &aside).unwrap();
    std::fs::rename(&file, path).unwrap();
    // A reader may have given up.
    let _ = pipe.write_all(contents);
    hang_up(pipe, &aside);
    std::fs::remove_file(&aside).unwrap();
}
