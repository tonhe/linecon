//! The system's file and folder choosers. Each runs on a thread of its own so the window keeps
//! drawing. The folder one starts in can be on a drive that takes seconds to answer, so it is
//! looked at there too, and the window says so meanwhile.

use std::path::PathBuf;
use std::sync::mpsc;

use super::folder_open::still_waiting;
use super::App;

#[cfg(test)]
#[derive(Default)]
pub(super) struct Choosers {
    /// Tests have no dialog to show, so nothing is started unless a test turns this on.
    pub(super) in_background: bool,
    /// While true, no thread touches the disk.
    pub(super) stalled: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

/// A chooser that starts in `start`, or where the system likes when there is none.
pub(super) fn dialog(title: &str, start: Option<PathBuf>) -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new().set_title(title);
    match start {
        Some(start) => dialog.set_directory(start),
        None => dialog,
    }
}

impl App {
    /// Runs `show` with the first of `starts` that is a folder. Its answer arrives on the
    /// channel, which closes without one when the chooser is cancelled.
    pub(super) fn open_chooser<T: Send + 'static>(
        &mut self,
        starts: Vec<PathBuf>,
        show: impl FnOnce(Option<PathBuf>) -> Option<T> + Send + 'static,
    ) -> Option<mpsc::Receiver<T>> {
        #[cfg(test)]
        if !self.choosers.in_background {
            return None;
        }
        #[cfg(test)]
        let stalled = self.choosers.stalled.clone();
        let waited = starts
            .first()
            .map(|start| self.waits.begin(still_waiting(start)));
        let ctx = self.frame_ctx.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            #[cfg(test)]
            drop(
                stalled
                    .1
                    .wait_while(stalled.0.lock().unwrap(), |stalled| *stalled),
            );
            let start = starts.into_iter().find(|start| start.is_dir());
            drop(waited);
            // The notice goes away as the dialog opens.
            if let Some(ctx) = &ctx {
                ctx.request_repaint();
            }
            let picked = if cfg!(test) { None } else { show(start) };
            if let Some(picked) = picked {
                let _ = tx.send(picked);
            }
            drop(tx);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
        Some(rx)
    }
}
