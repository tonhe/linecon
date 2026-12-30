//! Opens folders with the system's file manager. Making the folder and looking at it can hang
//! for minutes on a network drive that has stopped answering, so both happen on a thread of
//! their own and the window opens the folder once the thread has answered.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
#[cfg(test)]
use std::sync::{Arc, Condvar, Mutex};

use super::App;

/// What there turned out to be to open.
pub(super) enum Found {
    Folder(PathBuf),
    /// A file in the folder, to be selected there.
    File(PathBuf),
    NotAFolder,
}

/// Makes the folder if it is missing. Only a folder is opened: a typed path that names a file
/// would otherwise be opened by whatever program handles that kind of file.
fn look(folder: &Path, file: Option<PathBuf>) -> Found {
    if let Some(file) = file.filter(|f| f.exists()) {
        return Found::File(file);
    }
    let _ = std::fs::create_dir_all(folder);
    if folder.is_dir() {
        Found::Folder(folder.to_path_buf())
    } else {
        Found::NotAFolder
    }
}

#[derive(Default)]
pub(super) struct FolderOpens {
    /// Folders asked for that the disk has not answered about yet.
    pub(super) waiting: Vec<(PathBuf, mpsc::Receiver<Found>)>,
    /// Tests look right after they act, so the disk is asked at once unless a test turns
    /// this on.
    #[cfg(test)]
    pub(super) in_background: bool,
    /// While true, no thread touches the disk.
    #[cfg(test)]
    pub(super) stalled: Arc<(Mutex<bool>, Condvar)>,
}

pub(super) fn still_waiting(folder: &Path) -> String {
    format!("Still waiting for {} to answer.", folder.display())
}

impl App {
    /// Opens `folder`, making it if it is missing.
    pub(super) fn open_folder(&mut self, folder: PathBuf) {
        self.open_folder_at(folder, None);
    }

    /// Opens `folder` with `file` selected in it, or the folder alone when the file is not
    /// there.
    pub(super) fn open_folder_at(&mut self, folder: PathBuf, file: Option<PathBuf>) {
        if self.folder_opens.waiting.iter().any(|(f, _)| *f == folder) {
            self.info = Some(still_waiting(&folder));
            return;
        }
        #[cfg(test)]
        if !self.folder_opens.in_background {
            let found = look(&folder, file);
            self.show_found(&folder, found);
            return;
        }
        #[cfg(test)]
        let stalled = self.folder_opens.stalled.clone();
        let (tx, rx) = mpsc::channel();
        let repaint = self.repaint.clone();
        let asked = folder.clone();
        let waited = self.waits.begin(still_waiting(&folder));
        let started = std::thread::Builder::new()
            .name("open-folder".into())
            .spawn(move || {
                #[cfg(test)]
                drop(
                    stalled
                        .1
                        .wait_while(stalled.0.lock().unwrap(), |stalled| *stalled),
                );
                let found = look(&asked, file);
                drop(waited);
                let _ = tx.send(found);
                if let Some(repaint) = repaint {
                    repaint();
                }
            });
        match started {
            Ok(_) => self.folder_opens.waiting.push((folder, rx)),
            Err(e) => self.error = Some(format!("Could not open {}: {e}", folder.display())),
        }
    }

    /// Opens the folders the disk has answered about since the last frame.
    pub(super) fn open_answered_folders(&mut self) {
        let mut answered = Vec::new();
        self.folder_opens
            .waiting
            .retain(|(folder, rx)| match rx.try_recv() {
                Ok(found) => {
                    answered.push((folder.clone(), found));
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => false,
            });
        for (folder, found) in answered {
            if self.info.as_ref() == Some(&still_waiting(&folder)) {
                self.info = None;
            }
            self.show_found(&folder, found);
        }
    }

    fn show_found(&mut self, folder: &Path, found: Found) {
        match found {
            Found::Folder(folder) => self.reveal(&folder),
            Found::File(file) => self.reveal_selecting(&file),
            Found::NotAFolder => {
                self.info = Some(format!("{} is not a folder.", folder.display()));
            }
        }
    }
}
