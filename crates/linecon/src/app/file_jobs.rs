//! Reads and writes imported and exported files on threads of their own. A file on a network
//! drive that has stopped answering can hold a read or write for minutes, and the window
//! must not wait for it. Each action has its own thread, so one stuck file holds up no other.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use linecon_config::import::{self, ImportResult};
use linecon_config::Snippet;

use super::transfer::{short_name, IMPORTABLE};
use super::waits::Waited;
use super::PaneId;
use crate::themes::{self, Theme};

type Repaint = Arc<dyn Fn() + Send + Sync>;

/// What a file brought in turned out to hold.
pub(super) enum Found {
    /// A colour scheme, and how many changes the themes folder had seen when it was saved there.
    Theme(Theme, usize),
    /// The text of a linecon0 sessions export.
    Bundle(String),
    Snippets(Vec<Snippet>),
    Sessions(ImportResult),
}

/// One path of an import, read.
pub(super) struct Read {
    pub(super) path: PathBuf,
    /// What it holds, or what to say about it and whether nothing knew what the file was.
    pub(super) found: Result<Found, (String, bool)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Folder,
    /// Gone, or something that is neither.
    Neither,
}

impl Kind {
    pub(super) fn of(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(m) if m.is_file() => Self::File,
            Ok(m) if m.is_dir() => Self::Folder,
            _ => Self::Neither,
        }
    }
}

/// Files dropped on a file browser, and the remote folder it showed then.
pub(super) struct DroppedOnFiles {
    pub(super) pane: PaneId,
    pub(super) folder: String,
    pub(super) paths: Vec<(PathBuf, Kind)>,
}

/// What a thread did, for the window to act on.
pub(super) enum Done {
    Imported(Vec<Read>),
    SshConfig(Result<ImportResult, String>),
    /// What to say about an export: the notice, or the error.
    Exported(Result<String, String>),
    /// An imported colour scheme's files have the new name, or why they don't.
    ThemeRenamed {
        old: String,
        new: String,
        result: Result<(), String>,
    },
    /// An imported colour scheme's files are gone, or why they aren't.
    ThemeRemoved {
        name: String,
        result: Result<(), String>,
    },
    Dropped(DroppedOnFiles),
    /// Files held over the window, and whether each is a folder.
    Held(Vec<(PathBuf, bool)>),
}

/// A scheme renamed or removed.
struct Change {
    old: String,
    /// Nothing if it was removed.
    new: Option<String>,
}

/// The folder imported colour schemes are kept in.
#[derive(Clone, Default)]
pub(super) struct ThemesFolder {
    /// Held while the files change, so one change can't meet another.
    pub(super) held: Arc<Mutex<()>>,
    /// Every scheme renamed or removed so far, with its new name if it has one. An import can
    /// end long after its scheme was saved, and goes by what happened since.
    changes: Arc<Mutex<Vec<Change>>>,
}

impl ThemesFolder {
    /// Notes a change just made. The folder is still held.
    pub(super) fn changed(&self, name: &str, new: Option<&str>) {
        let change = Change {
            old: name.to_string(),
            new: new.map(str::to_string),
        };
        self.changes.lock().unwrap().push(change);
    }

    /// What a scheme saved after `seen` changes is called now. Nothing if it was removed.
    pub(super) fn name_now(&self, name: &str, seen: usize) -> Option<String> {
        let mut name = name.to_string();
        for Change { old, new } in &self.changes.lock().unwrap()[seen..] {
            if *old == name {
                name = new.clone()?;
            }
        }
        Some(name)
    }
}

/// An export or a change to the themes folder, counted as unfinished until this is dropped, even when its thread panics.
struct Writing(Arc<(Mutex<usize>, Condvar)>);

impl Writing {
    fn begin(count: &Arc<(Mutex<usize>, Condvar)>) -> Self {
        *count.0.lock().unwrap() += 1;
        Self(count.clone())
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        *self.0 .0.lock().unwrap() -= 1;
        self.0 .1.notify_all();
    }
}

pub(super) struct FileJobs {
    results: (mpsc::Sender<Done>, mpsc::Receiver<Done>),
    /// The newest export to each path. The next one to the same path waits for it, so the
    /// file ends up holding the last export asked for.
    exports: HashMap<PathBuf, JoinHandle<()>>,
    /// How many exports and changes to the themes folder are not finished yet.
    writing: Arc<(Mutex<usize>, Condvar)>,
    pub(super) themes_folder: ThemesFolder,
    /// Files held over the window: whether each is a folder, once the disk has said.
    pub(super) held: HashMap<PathBuf, Option<bool>>,
    /// Tests look right after they act, so jobs run at once unless a test turns this on.
    #[cfg(test)]
    pub(super) in_background: bool,
    /// While true, no job in the background touches the disk.
    #[cfg(test)]
    pub(super) stalled: Arc<(Mutex<bool>, Condvar)>,
    /// Jobs started whose result is not taken yet.
    #[cfg(test)]
    unanswered: usize,
}

impl Default for FileJobs {
    fn default() -> Self {
        Self {
            results: mpsc::channel(),
            exports: HashMap::new(),
            writing: Arc::default(),
            themes_folder: ThemesFolder::default(),
            held: HashMap::new(),
            #[cfg(test)]
            in_background: false,
            #[cfg(test)]
            stalled: Arc::default(),
            #[cfg(test)]
            unanswered: 0,
        }
    }
}

impl FileJobs {
    /// Runs `work` on its own thread. `take_done` gives back what it did.
    pub(super) fn start(
        &mut self,
        repaint: Repaint,
        waited: Option<Waited>,
        work: impl FnOnce() -> Done + Send + 'static,
    ) -> JoinHandle<()> {
        self.spawn(repaint, waited, None, None, work)
    }

    /// `waited` is dropped just before the result can be taken. `writing` is dropped once the
    /// result can be taken, so an export that is no longer counted has its outcome waiting.
    /// `folder` is held until then too.
    fn spawn(
        &mut self,
        repaint: Repaint,
        waited: Option<Waited>,
        writing: Option<Writing>,
        folder: Option<Arc<Mutex<()>>>,
        work: impl FnOnce() -> Done + Send + 'static,
    ) -> JoinHandle<()> {
        let tx = self.results.0.clone();
        #[cfg(test)]
        let stalled = self.stalled.clone();
        #[cfg(test)]
        {
            self.unanswered += 1;
        }
        std::thread::spawn(move || {
            let writing = writing;
            #[cfg(test)]
            drop(
                stalled
                    .1
                    .wait_while(stalled.0.lock().unwrap(), |stalled| *stalled),
            );
            let held = folder
                .as_ref()
                .map(|f| f.lock().unwrap_or_else(|e| e.into_inner()));
            let done = work();
            drop(waited);
            let _ = tx.send(done);
            drop(held);
            drop(writing);
            repaint();
        })
    }

    /// As `start`, for an export to `path`.
    pub(super) fn start_export(
        &mut self,
        repaint: Repaint,
        waited: Waited,
        path: &Path,
        work: impl FnOnce() -> Done + Send + 'static,
    ) {
        self.exports.retain(|_, thread| !thread.is_finished());
        let earlier = self.exports.remove(path);
        let writing = Writing::begin(&self.writing);
        let thread = self.spawn(repaint, Some(waited), Some(writing), None, move || {
            if let Some(earlier) = earlier {
                let _ = earlier.join();
            }
            work()
        });
        self.exports.insert(path.to_path_buf(), thread);
    }

    /// As `start`, for a change to the files in the themes folder. The folder is held until the
    /// result is sent, so a scheme imported meanwhile is added after it.
    pub(super) fn start_themes_change(
        &mut self,
        repaint: Repaint,
        work: impl FnOnce() -> Done + Send + 'static,
    ) {
        let writing = Writing::begin(&self.writing);
        self.spawn(
            repaint,
            None,
            Some(writing),
            Some(self.themes_folder.held.clone()),
            work,
        );
    }

    pub(super) fn take_done(&mut self) -> Option<Done> {
        let done = self.results.1.try_recv().ok()?;
        #[cfg(test)]
        {
            self.unanswered -= 1;
        }
        Some(done)
    }

    #[cfg(test)]
    pub(super) fn idle(&self) -> bool {
        self.unanswered == 0
    }

    /// Whether an export or a change to the themes folder is not finished. Once this is false,
    /// `take_done` gives back how each of them went.
    pub(super) fn unfinished(&self) -> bool {
        *self.writing.0.lock().unwrap() > 0
    }

    /// A file an export is still being written to.
    pub(super) fn export_under_way(&self) -> Option<&Path> {
        self.exports
            .iter()
            .find(|(_, thread)| !thread.is_finished())
            .map(|(path, _)| path.as_path())
    }

    /// Waits for what `unfinished` counts, for when the program is about to stop. False when
    /// some were not finished by `deadline`.
    pub(super) fn wait_unfinished(&self, deadline: Instant) -> bool {
        let limit = deadline.saturating_duration_since(Instant::now());
        let (count, finished) = &*self.writing;
        let (left, _) = finished
            .wait_timeout_while(count.lock().unwrap(), limit, |left| *left > 0)
            .unwrap();
        *left == 0
    }
}

/// Reads one file or folder to import. A colour scheme is also copied into `themes_dir`.
/// `folder` is held while it is.
pub(super) fn read_import(path: PathBuf, themes_dir: &Path, folder: &ThemesFolder) -> Read {
    // A file that breaks a reader is reported like any other that can't be read.
    let found =
        std::panic::catch_unwind(AssertUnwindSafe(|| read_found(&path, themes_dir, folder)))
            .unwrap_or_else(|_| {
                let name = short_name(&path);
                Err((
                    format!("Can't import {name}: the file could not be read"),
                    false,
                ))
            });
    Read { path, found }
}

fn read_found(
    path: &Path,
    themes_dir: &Path,
    folder: &ThemesFolder,
) -> Result<Found, (String, bool)> {
    let name = short_name(path);
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if matches!(extension.as_deref(), Some("itermcolors" | "json")) {
        return read_theme(path, themes_dir, folder)
            .map(|(theme, seen)| Found::Theme(theme, seen))
            .map_err(|e| {
                let message = format!("{name} is not a colour scheme linecon0 can read ({e}).");
                (message, false)
            });
    }
    let cannot = |e: String| (format!("Can't import {name}: {e}"), false);
    // A folder goes to import_path. A file is read within the import limit first.
    if path.is_file() {
        let data = import::read_limited(path).map_err(|e| cannot(e.to_string()))?;
        let text = import::decode_text(&data);
        if import::is_bundle(&text) {
            return Ok(Found::Bundle(text));
        }
        if let Some(snippets) = import::parse_snippets(&text) {
            return Ok(Found::Snippets(snippets));
        }
    }
    match import::import_path(path) {
        Ok(Some(result)) => Ok(Found::Sessions(result)),
        Ok(None) if path.is_dir() => Err((format!("Nothing to import in \"{name}\""), false)),
        Ok(None) => Err((format!("Can't import {name}. {IMPORTABLE}"), true)),
        Err(e) => Err(cannot(e)),
    }
}

/// Reads a colour scheme and keeps a copy of its file with the other imported ones. Also gives
/// how many changes the folder had seen by then.
fn read_theme(
    path: &Path,
    themes_dir: &Path,
    folder: &ThemesFolder,
) -> Result<(Theme, usize), String> {
    // Read once, and before the folder is held: the drive it is on may not answer.
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let data = themes::named_after_file(path, data);
    let theme = themes::parse_file(path, &data)?;
    let _held = folder.held.lock().unwrap_or_else(|e| e.into_inner());
    themes::save_to_dir(path, &data, themes_dir)?;
    let seen = folder.changes.lock().unwrap().len();
    Ok((theme, seen))
}

/// Reads the SSH config file at `path`.
pub(super) fn read_ssh_config(path: &Path) -> Result<ImportResult, String> {
    let data = import::read_limited(path).map_err(|e| format!("{}: {e}", path.display()))?;
    std::panic::catch_unwind(|| import::parse_ssh_config(&import::decode_text(&data)))
        .map_err(|_| format!("{}: the file could not be read", path.display()))
}
