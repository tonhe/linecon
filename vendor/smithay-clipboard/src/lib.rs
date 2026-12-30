//! Smithay Clipboard
//!
//! Provides access to the Wayland clipboard for gui applications. The user
//! should have surface around.

#![deny(clippy::all, clippy::if_not_else, clippy::enum_glob_use)]
use std::ffi::c_void;
use std::io::Result;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use sctk::reexports::calloop::channel::{self, Sender};
use sctk::reexports::client::Connection;
use sctk::reexports::client::backend::Backend;

mod mime;
mod state;
mod worker;

/// How long a load waits for the program that owns the selection, in total.
const LOAD_LIMIT: Duration = Duration::from_secs(4);

/// Access to a Wayland clipboard.
pub struct Clipboard {
    request_sender: Sender<worker::Command>,
    request_receiver: Receiver<worker::Reply>,
    /// The load the caller is waiting for, or 0 for none.
    wanted: Arc<AtomicU64>,
    /// The number of the last load.
    last_load: AtomicU64,
    clipboard_thread: Option<std::thread::JoinHandle<()>>,
}

impl Clipboard {
    /// Creates new clipboard which will be running on its own thread with its
    /// own event queue to handle clipboard requests.
    ///
    /// # Safety
    ///
    /// `display` must be a valid `*mut wl_display` pointer, and it must remain
    /// valid for as long as `Clipboard` object is alive.
    pub unsafe fn new(display: *mut c_void) -> Self {
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let connection = Connection::from_backend(backend);

        // Create channel to send data to clipboard thread.
        let (request_sender, rx_chan) = channel::channel();
        // Create channel to get data from the clipboard thread.
        let (clipboard_reply_sender, request_receiver) = mpsc::channel();

        let name = String::from("smithay-clipboard");
        let wanted = Arc::new(AtomicU64::new(0));
        let clipboard_thread =
            worker::spawn(name, connection, rx_chan, clipboard_reply_sender, wanted.clone());

        Self {
            request_receiver,
            request_sender,
            wanted,
            last_load: AtomicU64::new(0),
            clipboard_thread,
        }
    }

    /// Asks the worker for a selection and waits for its reply, for `LOAD_LIMIT` at most.
    ///
    /// A program that owns the selection and doesn't answer in time counts as having nothing on
    /// it. Its answer is thrown away if it comes later.
    fn request(&self, command: fn(u64) -> worker::Command) -> Result<String> {
        let load = self.last_load.fetch_add(1, Ordering::Relaxed) + 1;
        self.wanted.store(load, Ordering::Release);
        let _ = self.request_sender.send(command(load));

        let deadline = Instant::now() + LOAD_LIMIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.request_receiver.recv_timeout(left) {
                Ok((answered, reply)) if answered == load => return reply,
                // The reply to a load that was given up on.
                Ok(_) => {},
                Err(RecvTimeoutError::Timeout) => {
                    self.wanted.store(0, Ordering::Release);
                    return Ok(String::new());
                },
                // The clipboard thread is dead, however we shouldn't crash downstream, so
                // propogating an error.
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(std::io::Error::other("clipboard is dead."));
                },
            }
        }
    }

    /// Load clipboard data.
    ///
    /// Loads content from a clipboard on a last observed seat.
    pub fn load(&self) -> Result<String> {
        self.request(worker::Command::Load)
    }

    /// Store to a clipboard.
    ///
    /// Stores to a clipboard on a last observed seat.
    pub fn store<T: Into<String>>(&self, text: T) {
        let request = worker::Command::Store(text.into());
        let _ = self.request_sender.send(request);
    }

    /// Load primary clipboard data.
    ///
    /// Loads content from a  primary clipboard on a last observed seat.
    pub fn load_primary(&self) -> Result<String> {
        self.request(worker::Command::LoadPrimary)
    }

    /// Store to a primary clipboard.
    ///
    /// Stores to a primary clipboard on a last observed seat.
    pub fn store_primary<T: Into<String>>(&self, text: T) {
        let request = worker::Command::StorePrimary(text.into());
        let _ = self.request_sender.send(request);
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // Shutdown smithay-clipboard.
        let _ = self.request_sender.send(worker::Command::Exit);
        if let Some(clipboard_thread) = self.clipboard_thread.take() {
            let _ = clipboard_thread.join();
        }
    }
}
