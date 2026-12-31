//! The file browser: a worker thread doing blocking SFTP, and shared state the
//! window draws from.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use linecon_engine::settings::Settings;
use linecon_engine::sftp::{self, printable, Auth, DirEntry, Sftp};
use linecon_engine::{HostKeyPrompt, HostKeyVerdict, Prompt};

use zeroize::Zeroizing;

use crate::key_passphrases::Stamp;
use crate::openssh_keys::Prepared;
use crate::pane::{
    auto_answer_kind, is_key_prompt, key_prompt, PasswordLookup, Repaint, KEY_PASSPHRASE_WRONG,
};

/// A file name from the server, made safe to create locally. A hostile server
/// must not be able to write outside the downloads folder.
pub fn safe_local_name(name: &str) -> Option<String> {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim_end_matches([' ', '.']).to_string();
    if clean.is_empty() || clean.starts_with('.') && clean.chars().all(|c| c == '.') {
        return None;
    }
    if clean.contains('/') || clean.contains('\\') {
        return None;
    }
    if crate::device_names::is_windows_device(&clean) {
        return Some(format!("_{clean}"));
    }
    Some(clean)
}

/// `name`, then `name (1)`, `name (2)` and so on, keeping the extension.
fn numbered(name: &str) -> impl Iterator<Item = String> + '_ {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    std::iter::once(name.to_string()).chain((1..).map(move |n| format!("{stem} ({n}){extension}")))
}

/// Whether anything is at `path`, a link that leads nowhere included.
fn is_taken(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// A file being downloaded, and the name it gets once it is whole.
struct Unfinished {
    file: File,
    part: PathBuf,
    local: PathBuf,
}

impl Unfinished {
    /// Gives the whole file its name, or the next free one if something else took it since.
    /// If that fails the file stays under its `.part` name, and the error says so.
    fn finish(self, dir: &Path, name: &str) -> io::Result<PathBuf> {
        drop(self.file);
        name_finished(&self.part, self.local, dir, name).map_err(|e| {
            io::Error::other(format!(
                "The file was downloaded but couldn't be renamed. It's saved as {}. ({e})",
                self.part.display()
            ))
        })
    }
}

/// Moves `part` to `local`, or to the next of `name`'s numbered names that is free. If it
/// fails, `part` is still there.
fn name_finished(part: &Path, local: PathBuf, dir: &Path, name: &str) -> io::Result<PathBuf> {
    if !is_taken(&local) {
        std::fs::rename(part, &local)?;
        return Ok(local);
    }
    // Its own empty `.part` file holds the new name until the whole file has it.
    let next = start_file(dir, name)?;
    drop(next.file);
    let renamed = std::fs::rename(part, &next.local);
    let _ = std::fs::remove_file(&next.part);
    renamed.map(|()| next.local)
}

/// Starts a file in `dir` under the first of `name`'s numbered names that is free. The
/// `.part` file holds the name, so another tab or another linecon0 can't take it meanwhile.
fn start_file(dir: &Path, name: &str) -> io::Result<Unfinished> {
    for name in numbered(name) {
        let part = dir.join(format!("{name}.part"));
        let file = match File::create_new(&part) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        // Looked at only now that the name is held: a download that held it before has
        // its finished file in place.
        let local = dir.join(name);
        if !is_taken(&local) {
            return Ok(Unfinished { file, part, local });
        }
        drop(file);
        std::fs::remove_file(&part)?;
    }
    unreachable!("the numbers don't run out")
}

/// Makes a folder in `dir` under the first of `name`'s numbered names that is free.
fn start_folder(dir: &Path, name: &str) -> io::Result<PathBuf> {
    for name in numbered(name) {
        let local = dir.join(name);
        match std::fs::create_dir(&local) {
            Ok(()) => return Ok(local),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!("the numbers don't run out")
}

#[derive(Debug, Clone)]
pub enum Question {
    HostKey(HostKeyPrompt),
    Prompt(Prompt),
}

#[derive(Debug)]
enum Answer {
    HostKey(HostKeyVerdict),
    Prompt(Option<Vec<String>>),
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub name: String,
    pub done: u64,
    pub total: Option<u64>,
    /// True for an upload, false for a download.
    pub upload: bool,
    /// When the transfer began, for its speed.
    pub started: Option<Instant>,
}

#[derive(Default)]
pub struct State {
    pub connected: bool,
    pub path: String,
    pub entries: Vec<DirEntry>,
    pub busy: bool,
    /// What the command in flight is doing, in words.
    pub doing: Option<&'static str>,
    /// When the wait for the key file began, while it is being waited for.
    pub key_wait_began: Option<Instant>,
    pub error: Option<String>,
    /// Files a failed upload left part written, as remote path and warning. Kept until
    /// dismissed or uploaded whole, whatever else happens.
    pub incomplete: Vec<(String, String)>,
    pub info: Option<String>,
    /// The folder a finished download landed in, for "Show in folder".
    pub saved_dir: Option<PathBuf>,
    pub progress: Option<Progress>,
    /// How the last transfer ended, `true` for done, until its tab is looked at.
    pub transfer_result: Option<bool>,
    pub question: Option<Question>,
    /// Uploads held back because the device already has the file. Asked about one by one.
    pub would_replace: Vec<Replacement>,
}

/// An upload that would replace a file on the device.
#[derive(Clone, Debug, PartialEq)]
pub struct Replacement {
    pub local: PathBuf,
    pub remote: String,
}

enum Command {
    List(String),
    /// `into` is only looked at by the worker: it can be a network drive that has gone away.
    Download {
        remote: String,
        into: PathBuf,
        name: String,
    },
    DownloadFolder {
        remote: String,
        into: PathBuf,
        name: String,
    },
    Upload {
        local: PathBuf,
        remote: String,
        /// The person agreed to replace what is there.
        replace: bool,
    },
    Mkdir(String),
    Rename(String, String),
    Delete {
        path: String,
        is_dir: bool,
    },
}

impl Command {
    fn doing(&self) -> &'static str {
        match self {
            Self::List(_) => "Loading\u{2026}",
            Self::Download { .. } | Self::DownloadFolder { .. } => "Downloading\u{2026}",
            Self::Upload { .. } => "Uploading\u{2026}",
            Self::Mkdir(_) => "Making the folder\u{2026}",
            Self::Rename(..) => "Renaming\u{2026}",
            Self::Delete { .. } => "Deleting\u{2026}",
        }
    }
}

/// Handle owned by the window. Dropping it ends the worker and the connection.
pub struct SftpPane {
    pub state: Arc<Mutex<State>>,
    commands: Sender<Command>,
    answers: Sender<Answer>,
    cancel: Arc<AtomicBool>,
    /// Text being typed in the panel, kept with the panel.
    pub answer_text: Vec<String>,
    pub prompt_needs_focus: bool,
    pub new_folder: Option<String>,
    pub renaming: Option<(String, String)>,
    pub confirm_delete: Option<(String, bool)>,
    /// The host being browsed, shown when the panel has to ask for a login.
    pub host: String,
    /// The login's key file, for saying which one is being waited for.
    pub key_file: String,
    /// The session's name, for questions that say which device they are about.
    pub device: String,
    pub confirm_overwrite: Option<Replacement>,
    /// Closing was asked for while a transfer runs; waiting for the answer.
    pub confirm_close: bool,
    /// What the path box holds while it is being typed in.
    pub path_text: String,
    /// The row the keyboard is on, by name.
    pub selected: Option<String>,
    /// The file list was asked to take the keyboard (Focus Files).
    pub focus_list: bool,
    /// The pass in which "Cancel transfer" last had the keyboard.
    pub cancel_focused: Option<u64>,
    /// The pass in which something in the panel last had the keyboard.
    pub panel_focused: Option<u64>,
    /// The panel was last drawn without its file list, for want of a connection.
    pub list_gone: bool,
    /// The menu key was pressed: open the selected row's menu.
    pub menu_request: bool,
    /// Where a menu opened from the keyboard sits, and for which row.
    pub menu_at: Option<(String, egui::Pos2)>,
    /// A row to download to a folder the person picks: its name, and whether it is a folder.
    pub pick_folder: Option<(String, bool)>,
    /// The Upload button was pressed; the app opens the file chooser.
    pub pick_upload: bool,
    /// "Try again" was pressed on a connection that failed.
    pub retry: bool,
    /// A folder the panel asked the window to show in the file manager.
    pub reveal: Option<PathBuf>,
}

struct WindowAuth {
    state: Arc<Mutex<State>>,
    answers: Receiver<Answer>,
    repaint: Repaint,
    password: Option<PasswordLookup>,
    tried_password: bool,
    /// The login's key file.
    key_path: String,
    /// That file as it was just before it was read.
    key_stamp: Option<Stamp>,
    /// The passphrase saved for it with the login.
    key_passphrase: Option<PasswordLookup>,
    tried_key: bool,
    /// The passphrase that opened the key or was last typed for it: sent first when PuTTY
    /// asks, and kept for later tabs once the connection is made.
    key_candidate: Option<Zeroizing<String>>,
    host: String,
    username: Option<String>,
    through_proxy: bool,
    accept_weak: bool,
    trust_new_host_keys: bool,
}

impl WindowAuth {
    /// Waits for the user, or until `ended` says that the connection which asks is over.
    fn ask(
        &mut self,
        question: Question,
        ended: Option<&mut dyn FnMut() -> bool>,
    ) -> Option<Answer> {
        self.state.lock().unwrap().question = Some(question);
        (self.repaint)();
        let answer = match ended {
            None => self.answers.recv().ok(),
            Some(ended) => loop {
                match self.answers.recv_timeout(Duration::from_millis(100)) {
                    Ok(answer) => break Some(answer),
                    Err(RecvTimeoutError::Disconnected) => break None,
                    Err(RecvTimeoutError::Timeout) if ended() => break None,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            },
        };
        self.state.lock().unwrap().question = None;
        answer
    }

    /// Points the settings at a key PuTTY can read, converting an OpenSSH key as the terminal
    /// does. Asks for the passphrase when the key is protected and none known opens it.
    fn use_converted_key(&mut self, settings: &mut Settings) -> Result<(), String> {
        if self.key_path.is_empty() {
            return Ok(());
        }
        let path = self.key_path.clone();
        // Looking at the file, like reading it, waits for a slow drive.
        self.wait_for_key(true);
        let mut from_saved = false;
        self.key_stamp = crate::key_passphrases::stamp(&path);
        let mut passphrase = crate::key_passphrases::recall(&path, self.key_stamp);
        if passphrase.is_none() {
            passphrase = self.key_passphrase.as_ref().and_then(|lookup| lookup());
            from_saved = passphrase.is_some();
        }
        loop {
            self.wait_for_key(true);
            let prepared =
                crate::openssh_keys::prepare(&path, passphrase.as_deref().map(|p| p.as_str()));
            self.wait_for_key(false);
            let error = match prepared {
                Prepared::AsIs => return Ok(()),
                Prepared::Converted(out) => {
                    settings.set("PublicKeyFile", out.display().to_string());
                    // PuTTY asks for the converted key's passphrase, which is the same one.
                    self.key_candidate = passphrase;
                    return Ok(());
                }
                Prepared::NeedsPassphrase => None,
                Prepared::WrongPassphrase => {
                    crate::key_passphrases::forget(&path);
                    // A saved one that fails is not an error the user made just now.
                    (!std::mem::take(&mut from_saved)).then_some(KEY_PASSPHRASE_WRONG)
                }
                Prepared::Failed(reason) => return Err(reason),
            };
            let prompt = key_prompt(&path, &self.host, &self.host, error);
            // There is no connection yet.
            match self.ask(Question::Prompt(prompt), None) {
                Some(Answer::Prompt(Some(answers))) => {
                    passphrase = Some(Zeroizing::new(
                        answers.into_iter().next().unwrap_or_default(),
                    ));
                    // The file is read again, and may have changed while the question was open.
                    self.wait_for_key(true);
                    self.key_stamp = crate::key_passphrases::stamp(&path);
                }
                _ => return Err("no passphrase was given for the key".to_string()),
            }
        }
    }
}

impl WindowAuth {
    /// Marks the start or end of a wait for the key file, for the panel to say.
    fn wait_for_key(&self, waiting: bool) {
        let mut s = self.state.lock().unwrap();
        s.key_wait_began = waiting.then(|| s.key_wait_began.unwrap_or_else(Instant::now));
        drop(s);
        (self.repaint)();
    }
}

impl Auth for WindowAuth {
    fn host_key(
        &mut self,
        prompt: &HostKeyPrompt,
        ended: &mut dyn FnMut() -> bool,
    ) -> HostKeyVerdict {
        if self.trust_new_host_keys && prompt.is_new_host() {
            return HostKeyVerdict::AcceptAndStore;
        }
        match self.ask(Question::HostKey(prompt.clone()), Some(ended)) {
            Some(Answer::HostKey(verdict)) => verdict,
            _ => HostKeyVerdict::Reject,
        }
    }

    fn prompt(&mut self, prompt: &Prompt, ended: &mut dyn FnMut() -> bool) -> Option<Vec<String>> {
        // Text with no questions, as Arista sends at login: nothing to ask the user.
        if prompt.fields.is_empty() {
            return Some(Vec::new());
        }
        if let Some(kind) = auto_answer_kind(prompt, self.tried_password, self.through_proxy) {
            let saved = self.password.as_ref().and_then(|lookup| lookup());
            let answers = saved.and_then(|p| kind.answers(self.username.as_deref(), p.as_str()));
            if let Some(answers) = answers {
                self.tried_password = true;
                return Some(answers);
            }
        }
        // The passphrase that just opened the key for conversion, else the one from an
        // earlier tab, else the one saved with the login, sent once. Asked again, it no
        // longer opens the key, so the user is asked.
        let key_prompt = is_key_prompt(prompt);
        if key_prompt {
            if self.tried_key {
                crate::key_passphrases::forget(&self.key_path);
                self.key_candidate = None;
            } else {
                self.tried_key = true;
                let known = self
                    .key_candidate
                    .clone()
                    .or_else(|| crate::key_passphrases::recall(&self.key_path, self.key_stamp))
                    .or_else(|| self.key_passphrase.as_ref().and_then(|lookup| lookup()));
                if let Some(passphrase) = known {
                    let answer = vec![passphrase.to_string()];
                    self.key_candidate = Some(passphrase);
                    return Some(answer);
                }
            }
        }
        match self.ask(Question::Prompt(prompt.clone()), Some(ended)) {
            Some(Answer::Prompt(answers)) => {
                if key_prompt {
                    let typed = answers.as_ref().and_then(|a| a.first());
                    self.key_candidate = typed.map(|t| Zeroizing::new(t.clone()));
                }
                answers
            }
            _ => None,
        }
    }

    fn weak_crypto(&mut self, description: &str) -> bool {
        self.accept_weak || linecon_engine::negotiation::weak_is_acceptable(description)
    }
}

impl SftpPane {
    pub fn open(
        settings: Settings,
        password: Option<PasswordLookup>,
        key_passphrase: Option<PasswordLookup>,
        accept_weak: bool,
        trust_new_host_keys: bool,
        repaint: Repaint,
    ) -> Self {
        let state = Arc::new(Mutex::new(State {
            busy: true,
            ..Default::default()
        }));
        let (commands, command_rx) = mpsc::channel();
        let (answers, answer_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let host = settings.get("HostName").unwrap_or_default().to_string();
        let shown_host = host.clone();
        let key_file = settings
            .get("PublicKeyFile")
            .unwrap_or_default()
            .to_string();
        {
            let state = state.clone();
            let cancel = cancel.clone();
            let through_proxy = settings.get("ProxyHost").is_some();
            let username = settings.get("UserName").map(str::to_string);
            let key_path = settings
                .get("PublicKeyFile")
                .unwrap_or_default()
                .to_string();
            std::thread::spawn(move || {
                let mut auth = WindowAuth {
                    state: state.clone(),
                    answers: answer_rx,
                    repaint: repaint.clone(),
                    password,
                    tried_password: false,
                    key_path,
                    key_stamp: None,
                    key_passphrase,
                    tried_key: false,
                    key_candidate: None,
                    host,
                    username,
                    through_proxy,
                    accept_weak,
                    trust_new_host_keys,
                };
                worker(settings, &mut auth, command_rx, state, cancel, repaint);
            });
        }
        Self {
            state,
            commands,
            answers,
            cancel,
            answer_text: Vec::new(),
            prompt_needs_focus: true,
            new_folder: None,
            renaming: None,
            confirm_delete: None,
            host: shown_host,
            key_file,
            device: String::new(),
            confirm_overwrite: None,
            confirm_close: false,
            path_text: String::new(),
            selected: None,
            focus_list: false,
            cancel_focused: None,
            panel_focused: None,
            list_gone: false,
            menu_request: false,
            menu_at: None,
            pick_folder: None,
            pick_upload: false,
            retry: false,
            reveal: None,
        }
    }

    /// A pane showing a canned listing with no connection, for tests.
    #[cfg(test)]
    pub fn demo(path: &str, entries: Vec<DirEntry>) -> Self {
        let (commands, _) = mpsc::channel();
        let (answers, _) = mpsc::channel();
        let state = State {
            connected: true,
            path: path.to_string(),
            entries,
            ..Default::default()
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            commands,
            answers,
            cancel: Arc::new(AtomicBool::new(false)),
            answer_text: Vec::new(),
            prompt_needs_focus: true,
            new_folder: None,
            renaming: None,
            confirm_delete: None,
            host: String::new(),
            key_file: String::new(),
            device: String::new(),
            confirm_overwrite: None,
            confirm_close: false,
            path_text: String::new(),
            selected: None,
            focus_list: false,
            cancel_focused: None,
            panel_focused: None,
            list_gone: false,
            menu_request: false,
            menu_at: None,
            pick_folder: None,
            pick_upload: false,
            retry: false,
            reveal: None,
        }
    }

    /// A download or upload is running.
    pub fn transferring(&self) -> bool {
        self.state.lock().unwrap().progress.is_some()
    }

    fn send(&self, command: Command) {
        {
            let mut s = self.state.lock().unwrap();
            s.busy = true;
            s.doing = Some(command.doing());
        }
        let _ = self.commands.send(command);
    }

    pub fn list(&self, path: &str) {
        self.send(Command::List(path.to_string()));
    }

    pub fn current_path(&self) -> String {
        self.state.lock().unwrap().path.clone()
    }

    pub fn download(&self, name: &str, into: &Path) {
        let remote = sftp::join(&self.current_path(), name);
        match safe_local_name(name) {
            Some(name) => self.send(Command::Download {
                remote,
                into: into.to_path_buf(),
                name,
            }),
            None => {
                self.state.lock().unwrap().error =
                    Some(format!("Refused an unsafe file name: {}", printable(name)));
            }
        }
    }

    /// Fetches a folder and everything in it into a new folder of the same name.
    pub fn download_folder(&self, name: &str, into: &Path) {
        let remote = sftp::join(&self.current_path(), name);
        match safe_local_name(name) {
            Some(name) => self.send(Command::DownloadFolder {
                remote,
                into: into.to_path_buf(),
                name,
            }),
            None => {
                self.state.lock().unwrap().error =
                    Some(format!("Refused an unsafe file name: {}", printable(name)));
            }
        }
    }

    /// Where a local file goes in the folder being shown.
    fn remote_for(&self, local: &Path) -> Option<String> {
        let name = local.file_name()?.to_str()?;
        Some(sftp::join(&self.current_path(), name))
    }

    /// Uploads into the folder being shown. A file already there is left alone, and the
    /// panel asks about it.
    pub fn upload(&self, local: &Path) {
        let Some(remote) = self.remote_for(local) else {
            return;
        };
        self.send(Command::Upload {
            local: local.to_path_buf(),
            remote,
            replace: false,
        });
    }

    /// Uploads over the file the person agreed to replace.
    pub fn replace(&self, replacement: Replacement) {
        self.send(Command::Upload {
            local: replacement.local,
            remote: replacement.remote,
            replace: true,
        });
    }

    /// True if uploading this would replace a file already listed. The list can be old, so
    /// the upload looks again.
    pub fn would_overwrite(&self, local: &Path) -> bool {
        let Some(name) = local.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        self.state
            .lock()
            .unwrap()
            .entries
            .iter()
            .any(|e| e.name == name)
    }

    pub fn mkdir(&self, name: &str) {
        self.send(Command::Mkdir(sftp::join(&self.current_path(), name)));
    }

    pub fn rename(&self, from: &str, to: &str) {
        let dir = self.current_path();
        self.send(Command::Rename(
            sftp::join(&dir, from),
            sftp::join(&dir, to),
        ));
    }

    pub fn delete(&self, name: &str, is_dir: bool) {
        self.send(Command::Delete {
            path: sftp::join(&self.current_path(), name),
            is_dir,
        });
    }

    /// A question that cannot be undone is open. Nothing else opens a form until it is answered.
    pub fn question_pending(&self) -> bool {
        self.confirm_delete.is_some() || self.confirm_overwrite.is_some()
    }

    /// Closes the forms that can be abandoned without losing anything.
    fn clear_light_forms(&mut self) {
        self.new_folder = None;
        self.renaming = None;
    }

    /// One form at a time: opening one closes the others, except that a delete or replace
    /// question stays until answered and blocks the rest.
    pub fn open_new_folder(&mut self) {
        if !self.question_pending() {
            self.clear_light_forms();
            self.new_folder = Some(String::new());
        }
    }

    pub fn open_rename(&mut self, name: &str) {
        if !self.question_pending() {
            self.clear_light_forms();
            self.renaming = Some((name.to_string(), name.to_string()));
        }
    }

    pub fn ask_delete(&mut self, name: &str, is_dir: bool) {
        if !self.question_pending() {
            self.clear_light_forms();
            self.confirm_delete = Some((name.to_string(), is_dir));
        }
    }

    pub fn ask_overwrite(&mut self, local: PathBuf) {
        if let Some(remote) = self.remote_for(&local) {
            self.ask_replace(Replacement { local, remote });
        }
    }

    fn ask_replace(&mut self, replacement: Replacement) {
        if !self.question_pending() {
            self.clear_light_forms();
            self.confirm_overwrite = Some(replacement);
        }
    }

    /// Asks about the next upload that was held back, once no other question is open.
    pub fn ask_about_held_uploads(&mut self) {
        if self.question_pending() {
            return;
        }
        let next = {
            let mut s = self.state.lock().unwrap();
            (!s.would_replace.is_empty()).then(|| s.would_replace.remove(0))
        };
        if let Some(replacement) = next {
            self.ask_replace(replacement);
        }
    }

    pub fn cancel_transfer(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Whether "Cancel transfer" had the keyboard in the pass before `pass`, and forgets it.
    /// Not if the panel has been out of sight since: the terminal may have had it meanwhile.
    pub fn take_cancel_focus(&mut self, pass: u64) -> bool {
        self.cancel_focused.take().is_some_and(|at| at + 1 >= pass)
    }

    /// Whether the panel had the keyboard in the pass before `pass`, and forgets it.
    pub fn take_panel_focus(&mut self, pass: u64) -> bool {
        self.panel_focused.take().is_some_and(|at| at + 1 >= pass)
    }

    /// A cancel was asked for and the connection's thread may not have reached it yet.
    pub fn cancelling(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Takes the question off the panel at once, so it is answered only once however long
    /// the connection's thread takes to wake. False when nothing was being asked.
    fn take_question(&self) -> bool {
        self.state.lock().unwrap().question.take().is_some()
    }

    pub fn answer_host_key(&self, verdict: HostKeyVerdict) {
        if self.take_question() {
            let _ = self.answers.send(Answer::HostKey(verdict));
        }
    }

    pub fn answer_prompt(&mut self, answers: Option<Vec<String>>) {
        if self.take_question() {
            let _ = self.answers.send(Answer::Prompt(answers));
        }
        self.answer_text.clear();
        self.prompt_needs_focus = true;
    }
}

fn worker(
    mut settings: Settings,
    auth: &mut WindowAuth,
    commands: Receiver<Command>,
    state: Arc<Mutex<State>>,
    cancel: Arc<AtomicBool>,
    repaint: Repaint,
) {
    let fail = |message: String| {
        let mut s = state.lock().unwrap();
        s.error = Some(message);
        s.busy = false;
        s.progress = None;
        drop(s);
        repaint();
    };
    if let Err(e) = auth.use_converted_key(&mut settings) {
        return fail(format!("Could not open SFTP: {e}"));
    }
    let mut sftp = match Sftp::connect(&settings, auth) {
        Ok(sftp) => sftp,
        Err(e) => return fail(format!("Could not open SFTP: {e}")),
    };
    // The key opened, so later tabs on it need not ask.
    if let Some(passphrase) = auth.key_candidate.take() {
        crate::key_passphrases::remember(&auth.key_path, auth.key_stamp, &passphrase);
    }
    let home = sftp.real_path(".").unwrap_or_else(|_| "/".to_string());
    state.lock().unwrap().connected = true;
    if let Err(e) = refresh(&mut sftp, &state, &home) {
        fail(e.to_string());
        note_lost(&sftp, &state);
    }
    finish(&state, &repaint);

    while let Ok(command) = commands.recv() {
        cancel.store(false, Ordering::SeqCst);
        {
            let mut s = state.lock().unwrap();
            s.error = None;
            s.info = None;
            s.saved_dir = None;
        }
        let current = state.lock().unwrap().path.clone();
        let result: io::Result<Option<String>> = match command {
            Command::List(path) => refresh(&mut sftp, &state, &path).map(|()| None),
            Command::Download { remote, into, name } => download(
                &mut sftp, &remote, &into, &name, &state, &cancel, &repaint, None,
            )
            .map(|(local, size)| {
                state.lock().unwrap().saved_dir = Some(into);
                Some(saved_notice(&local, size))
            }),
            Command::DownloadFolder { remote, into, name } => download_folder(
                &mut sftp, &remote, &into, &name, &state, &cancel, &repaint,
            )
            .map(|(local, count)| {
                state.lock().unwrap().saved_dir = Some(local.clone());
                Some(saved_folder_notice(&local, count))
            }),
            Command::Upload {
                local,
                remote,
                replace,
            } => match (!replace).then(|| on_device(&mut sftp, &remote)) {
                Some(Err(e)) => Err(e),
                Some(Ok(true)) => {
                    let held = Replacement { local, remote };
                    state.lock().unwrap().would_replace.push(held);
                    // The list being shown is older than the file, so read it again.
                    refresh(&mut sftp, &state, &current).map(|()| None)
                }
                None | Some(Ok(false)) => {
                    let sent = upload(&mut sftp, &local, &remote, &state, &cancel, &repaint)
                        .map_err(|e| note_partial(&state, &remote, e));
                    if sent.is_ok() {
                        state
                            .lock()
                            .unwrap()
                            .incomplete
                            .retain(|(p, _)| *p != remote);
                    }
                    // Listed again however it went: a failed upload can change the folder too.
                    let listed = refresh(&mut sftp, &state, &current);
                    sent.and_then(|size| {
                        listed?;
                        Ok(Some(uploaded_notice(&remote, size)))
                    })
                }
            },
            Command::Mkdir(path) => sftp
                .mkdir(&path)
                .and_then(|()| refresh(&mut sftp, &state, &current))
                .map(|()| None),
            Command::Rename(from, to) => sftp
                .rename(&from, &to)
                .and_then(|()| refresh(&mut sftp, &state, &current))
                .map(|()| None),
            Command::Delete { path, is_dir } => {
                let removed = if is_dir {
                    sftp.remove_dir(&path)
                } else {
                    sftp.remove_file(&path)
                };
                removed
                    .and_then(|()| refresh(&mut sftp, &state, &current))
                    .map(|()| None)
            }
        };
        {
            let mut s = state.lock().unwrap();
            let was_transfer = s.progress.take().is_some();
            match result {
                Ok(info) => {
                    s.info = info;
                    if was_transfer {
                        s.transfer_result = Some(true);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    s.info = Some("Cancelled".to_string())
                }
                Err(e) => {
                    s.error = Some(e.to_string());
                    if was_transfer {
                        s.transfer_result = Some(false);
                    }
                }
            }
        }
        note_lost(&sftp, &state);
        finish(&state, &repaint);
    }
}

/// Keeps the warning about a half-written file apart from the error, which the next thing
/// to go wrong replaces. Returns the error without it.
fn note_partial(state: &Mutex<State>, remote: &str, error: io::Error) -> io::Error {
    let Some(partial) = error
        .get_ref()
        .and_then(|e| e.downcast_ref::<sftp::PartialUpload>())
    else {
        return error;
    };
    let mut s = state.lock().unwrap();
    s.incomplete.retain(|(p, _)| p != remote);
    s.incomplete.push((remote.to_string(), partial.left()));
    io::Error::other(partial.why.clone())
}

/// A dead connection is not one to keep using: say so, and let the panel offer to
/// connect again.
fn note_lost(sftp: &Sftp, state: &Mutex<State>) {
    if let Some(reason) = sftp.lost() {
        let mut s = state.lock().unwrap();
        s.connected = false;
        s.error = Some(format!("The connection was lost: {reason}"));
    }
}

/// The line under a running transfer's name, like `Downloading 393.2 MB of 1.9 GB (20%),
/// 4.1 MB/s, about 6 min left`. The speed waits for a second of data, and with no known total
/// there is no percent or time left.
pub fn progress_text(
    upload: bool,
    done: u64,
    total: Option<u64>,
    elapsed: std::time::Duration,
) -> String {
    let verb = if upload { "Uploading" } else { "Downloading" };
    let total = total.filter(|t| *t > 0);
    let mut text = match total {
        Some(t) => format!(
            "{verb} {} of {} ({}%)",
            human_size(done),
            human_size(t),
            (done.min(t) * 100 / t)
        ),
        None => format!("{verb} {}", human_size(done)),
    };
    let secs = elapsed.as_secs_f64();
    if secs >= 1.0 && done > 0 {
        let rate = done as f64 / secs;
        text.push_str(&format!(", {}/s", human_size(rate as u64)));
        if let Some(t) = total.filter(|t| *t > done) {
            let left = ((t - done) as f64 / rate).ceil() as u64;
            text.push_str(&format!(", about {} left", time_left(left)));
        }
    }
    text
}

fn time_left(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} s")
    } else if secs < 3600 {
        format!("{} min", secs.div_ceil(60))
    } else {
        format!("{} h {} min", secs / 3600, (secs % 3600).div_ceil(60) % 60)
    }
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn last_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy());
    printable(&name).into_owned()
}

/// "Saved name (25.0 MB) to Downloads": names, not paths, and a size a person can read.
fn saved_notice(local: &Path, size: u64) -> String {
    let place = local
        .parent()
        .map_or_else(String::new, |p| format!(" to {}", last_name(p)));
    format!("Saved {} ({}){place}", last_name(local), human_size(size))
}

fn saved_folder_notice(local: &Path, count: usize) -> String {
    let files = if count == 1 { "file" } else { "files" };
    format!("Saved {count} {files} to {}", last_name(local))
}

fn uploaded_notice(remote: &str, size: u64) -> String {
    let name = remote.rsplit('/').next().unwrap_or(remote);
    format!("Uploaded {} ({})", printable(name), human_size(size))
}

fn finish(state: &Mutex<State>, repaint: &Repaint) {
    state.lock().unwrap().busy = false;
    repaint();
}

fn refresh(sftp: &mut Sftp, state: &Mutex<State>, path: &str) -> io::Result<()> {
    let resolved = sftp.real_path(path)?;
    let entries = sftp.list(&resolved)?;
    let mut s = state.lock().unwrap();
    s.path = resolved;
    s.entries = entries;
    Ok(())
}

/// Fetches a file into `dir` as `file_name`, or numbered if that is taken. Returns where it
/// went and its size.
#[allow(clippy::too_many_arguments)]
fn download(
    sftp: &mut Sftp,
    remote: &str,
    dir: &Path,
    file_name: &str,
    state: &Mutex<State>,
    cancel: &AtomicBool,
    repaint: &Repaint,
    label: Option<String>,
) -> io::Result<(PathBuf, u64)> {
    let total = sftp.stat(remote)?.size;
    let name = label.unwrap_or_else(|| remote.rsplit('/').next().unwrap_or(remote).to_string());
    state.lock().unwrap().progress = Some(Progress {
        name,
        done: 0,
        total,
        upload: false,
        started: Some(std::time::Instant::now()),
    });
    // A partial file must never look like a finished one.
    let mut unfinished = start_file(dir, file_name)?;
    let mut done = 0u64;
    let result = sftp.download(remote, &mut |chunk: &[u8]| {
        unfinished.file.write_all(chunk)?;
        done += chunk.len() as u64;
        if let Some(progress) = state.lock().unwrap().progress.as_mut() {
            progress.done = done;
        }
        repaint();
        Ok(!cancel.load(Ordering::SeqCst))
    });
    match result {
        Ok(size) => Ok((unfinished.finish(dir, file_name)?, size)),
        Err(e) => {
            drop(unfinished.file);
            let _ = std::fs::remove_file(&unfinished.part);
            Err(e)
        }
    }
}

/// Folders nested deeper than this are not followed.
const MAX_FOLDER_DEPTH: usize = 16;

/// Lists a remote folder tree into local directories to make and files to
/// fetch. Links and special files are skipped, and a name that is not a plain
/// file name refuses the whole download before anything is written.
fn walk_remote(
    sftp: &mut Sftp,
    remote: &str,
    local: &Path,
    depth: usize,
    dirs: &mut Vec<PathBuf>,
    files: &mut Vec<(String, PathBuf)>,
) -> io::Result<()> {
    if depth > MAX_FOLDER_DEPTH {
        return Err(io::Error::other(format!(
            "{remote} is nested more than {MAX_FOLDER_DEPTH} folders deep"
        )));
    }
    dirs.push(local.to_path_buf());
    for item in plan_children(local, &sftp.list(remote)?)? {
        let path = sftp::join(remote, &item.remote_name);
        if item.is_dir {
            walk_remote(sftp, &path, &item.local, depth + 1, dirs, files)?;
        } else {
            files.push((path, item.local));
        }
    }
    Ok(())
}

fn download_folder(
    sftp: &mut Sftp,
    remote: &str,
    into: &Path,
    name: &str,
    state: &Mutex<State>,
    cancel: &AtomicBool,
    repaint: &Repaint,
) -> io::Result<(PathBuf, usize)> {
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    // Paths inside the folder, which is made once the whole tree is known to be fine.
    walk_remote(sftp, remote, Path::new(""), 0, &mut dirs, &mut files)?;
    std::fs::create_dir_all(into)?;
    let local = start_folder(into, name)?;
    for dir in &dirs {
        std::fs::create_dir_all(local.join(dir))?;
    }
    let count = files.len();
    for (n, (path, inside)) in files.iter().enumerate() {
        let name = path
            .strip_prefix(remote)
            .unwrap_or(path)
            .trim_start_matches('/');
        let label = format!("{name} ({} of {count})", n + 1);
        let target = local.join(inside);
        let dir = target.parent().unwrap_or(&local);
        let file_name = target.file_name().and_then(|n| n.to_str());
        download(
            sftp,
            path,
            dir,
            file_name.unwrap_or("download"),
            state,
            cancel,
            repaint,
            Some(label),
        )
        .map_err(|e| file_error(path, &e))?;
    }
    Ok((local, count))
}

/// Says which file of a folder download failed, keeping the kind so a cancel stays one.
fn file_error(path: &str, e: &io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", printable(path)))
}

/// One thing to fetch from a folder.
#[derive(Debug)]
struct TreeItem {
    remote_name: String,
    local: PathBuf,
    is_dir: bool,
}

/// Decides what to fetch from a listing: files and folders only (links and
/// special files are skipped), each with a local path inside `dest`. A name
/// that is not a plain file name refuses the whole download.
fn plan_children(dest: &Path, entries: &[DirEntry]) -> io::Result<Vec<TreeItem>> {
    let mut items = Vec::new();
    // Compared without case: on Windows and macOS "A" and "a" are one file, and numbering
    // them everywhere keeps the result the same on every system.
    let mut taken = std::collections::HashSet::new();
    for entry in entries {
        let mode = entry.attrs.permissions.map(|p| p & 0o170000);
        let is_dir = mode == Some(0o040000);
        if !is_dir && mode.is_some_and(|m| m != 0o100000) {
            continue;
        }
        let unsafe_name = entry.name.contains(['/', '\\']);
        let Some(local) = safe_local_name(&entry.name).filter(|_| !unsafe_name) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Refused an unsafe file name: {}", printable(&entry.name)),
            ));
        };
        let local = numbered_unless_taken(&local, &mut taken);
        items.push(TreeItem {
            remote_name: entry.name.clone(),
            local: dest.join(local),
            is_dir,
        });
    }
    Ok(items)
}

/// `name`, or `name (1)`, `name (2)` and so on, the way `numbered` does, for the first
/// one whose lower-case form is not in `taken`. The chosen name is added to `taken`.
fn numbered_unless_taken(name: &str, taken: &mut std::collections::HashSet<String>) -> String {
    let chosen = numbered(name)
        .find(|candidate| !taken.contains(&candidate.to_lowercase()))
        .expect("an unused name exists");
    taken.insert(chosen.to_lowercase());
    chosen
}

/// Whether the device has something by this name. A server that refuses to say counts as
/// yes: the cost of asking for no reason is one press.
fn on_device(sftp: &mut Sftp, remote: &str) -> io::Result<bool> {
    match sftp.stat(remote) {
        Err(e) => match e.kind() {
            io::ErrorKind::NotFound => Ok(false),
            io::ErrorKind::PermissionDenied | io::ErrorKind::Other => Ok(true),
            // The connection is gone or no longer makes sense.
            _ => Err(e),
        },
        Ok(_) => Ok(true),
    }
}

fn upload(
    sftp: &mut Sftp,
    local: &Path,
    remote: &str,
    state: &Mutex<State>,
    cancel: &AtomicBool,
    repaint: &Repaint,
) -> io::Result<u64> {
    let mut file = File::open(local)?;
    let total = file.metadata().ok().map(|m| m.len());
    let name = local
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    state.lock().unwrap().progress = Some(Progress {
        name,
        done: 0,
        total,
        upload: true,
        started: Some(std::time::Instant::now()),
    });
    let mut done = 0u64;
    sftp.upload(remote, &mut |buf: &mut [u8]| {
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let n = file.read(buf)?;
        done += n as u64;
        if let Some(progress) = state.lock().unwrap().progress.as_mut() {
            progress.done = done;
        }
        repaint();
        Ok(Some(n))
    })
}

/// A modification time (seconds since 1970, UTC) as `YYYY-MM-DD`.
pub fn shown_date(secs: u32) -> String {
    // Days since 1970 to a calendar date (the civil-from-days method).
    let z = i64::from(secs / 86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The name as a row shows it: folders end in a slash, so colour is not the only mark.
pub fn shown_name(entry: &DirEntry) -> String {
    let name = printable(&entry.name);
    if entry.attrs.is_dir() {
        format!("{name}/")
    } else {
        name.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_a_new_line_stays_on_one_line_in_download_messages() {
        let e = file_error("/tmp/a\nb", &io::Error::from(io::ErrorKind::Interrupted));
        assert!(e.to_string().starts_with("/tmp/a\\nb: "), "{e}");
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        let local = Path::new("/home/netops/a\nb/c\nd.bin");
        assert_eq!(saved_notice(local, 1), "Saved c\\nd.bin (1 B) to a\\nb");
        assert_eq!(saved_folder_notice(local, 1), "Saved 1 file to c\\nd.bin");
    }

    #[test]
    fn progress_text_gives_total_percent_speed_and_time_left() {
        use std::time::Duration;
        let mb = 1024 * 1024;
        let text = progress_text(false, 100 * mb, Some(400 * mb), Duration::from_secs(10));
        assert_eq!(
            text,
            "Downloading 100.0 MB of 400.0 MB (25%), 10.0 MB/s, about 30 s left"
        );
        let up = progress_text(true, 100 * mb, Some(400 * mb), Duration::from_secs(100));
        assert!(up.starts_with("Uploading "), "{up}");
        assert!(up.ends_with("about 5 min left"), "{up}");
    }

    #[test]
    fn progress_text_without_a_total_has_no_percent_or_time_left() {
        use std::time::Duration;
        let text = progress_text(false, 5 * 1024 * 1024, None, Duration::from_secs(5));
        assert_eq!(text, "Downloading 5.0 MB, 1.0 MB/s");
        assert_eq!(
            progress_text(false, 10, None, Duration::from_millis(200)),
            "Downloading 10 B"
        );
    }

    #[test]
    fn the_saved_notice_reads_the_size_and_names_the_places() {
        let text = saved_notice(Path::new("/home/a/Downloads/image (1).bin"), 26_214_400);
        assert_eq!(text, "Saved image (1).bin (25.0 MB) to Downloads");
        assert!(!text.contains("26214400") && !text.contains("/home"));
        assert_eq!(
            uploaded_notice("/var/tmp/image.bin", 26_214_400),
            "Uploaded image.bin (25.0 MB)"
        );
        assert_eq!(
            saved_folder_notice(Path::new("/home/a/Downloads/logs"), 1),
            "Saved 1 file to logs"
        );
    }
    #[cfg(unix)]
    use crate::test_sshd::{sshd_ports, start_sshd};
    use linecon_engine::PromptField;
    use zeroize::Zeroizing;

    /// A key file of its own, so the in-run copy of its passphrase is this test's alone.
    fn key_file(name: &str) -> String {
        let path = std::env::temp_dir().join(format!("linecon-sftp-{}-{name}", std::process::id()));
        std::fs::write(&path, "key").unwrap();
        path.display().to_string()
    }

    fn key_prompt(path: &str) -> Prompt {
        Prompt {
            name: None,
            instruction: None,
            from_server: false,
            error: None,
            fields: vec![PromptField {
                text: format!("Passphrase for key \"{path}\": "),
                echo: false,
                hover: None,
            }],
        }
    }

    /// The panel's auth with one typed answer already waiting, as if the user had
    /// answered the question it shows.
    fn window_auth(key_path: &str, saved: Option<&str>) -> WindowAuth {
        let (answers, answer_rx) = mpsc::channel();
        answers
            .send(Answer::Prompt(Some(vec!["typed".to_string()])))
            .unwrap();
        // Kept open so the waiting answer is the only one.
        std::mem::forget(answers);
        let saved = saved.map(|s| Zeroizing::new(s.to_string()));
        WindowAuth {
            state: Arc::default(),
            answers: answer_rx,
            repaint: Arc::new(|| {}),
            password: None,
            tried_password: false,
            key_path: key_path.to_string(),
            key_stamp: crate::key_passphrases::stamp(key_path),
            key_passphrase: saved.map(|s| -> PasswordLookup { Arc::new(move || Some(s.clone())) }),
            tried_key: false,
            key_candidate: None,
            host: String::new(),
            username: None,
            through_proxy: false,
            accept_weak: false,
            trust_new_host_keys: false,
        }
    }

    #[test]
    fn a_key_prompt_takes_the_passphrase_from_this_run_first_then_asks() {
        let path = key_file("run");
        crate::key_passphrases::remember(
            &path,
            crate::key_passphrases::stamp(&path),
            "from this run",
        );
        let mut auth = window_auth(&path, Some("saved"));
        let prompt = key_prompt(&path);
        assert_eq!(
            auth.prompt(&prompt, &mut || false),
            Some(vec!["from this run".to_string()])
        );
        assert_eq!(
            auth.prompt(&prompt, &mut || false),
            Some(vec!["typed".to_string()])
        );
        // It no longer opened the key, so it is not offered to the next tab.
        assert!(
            crate::key_passphrases::recall(&path, crate::key_passphrases::stamp(&path)).is_none()
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_key_prompt_takes_the_saved_passphrase_once_then_asks() {
        let path = key_file("saved");
        let mut auth = window_auth(&path, Some("saved"));
        let prompt = key_prompt(&path);
        assert_eq!(
            auth.prompt(&prompt, &mut || false),
            Some(vec!["saved".to_string()])
        );
        assert_eq!(
            auth.prompt(&prompt, &mut || false),
            Some(vec!["typed".to_string()])
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_key_prompt_with_nothing_saved_asks() {
        let path = key_file("none");
        let mut auth = window_auth(&path, None);
        assert_eq!(
            auth.prompt(&key_prompt(&path), &mut || false),
            Some(vec!["typed".to_string()])
        );
        let _ = std::fs::remove_file(path);
    }

    fn entry(name: &str, mode: u32) -> DirEntry {
        DirEntry {
            name: name.to_string(),
            attrs: sftp::Attrs {
                size: Some(1),
                permissions: Some(mode),
                modified: None,
            },
        }
    }

    #[test]
    fn folder_download_refuses_names_that_leave_the_folder() {
        let dest = Path::new("/home/u/Downloads/backups");
        for hostile in ["..", "a/b", "../x", "/etc/passwd", "a\\b"] {
            let err = plan_children(dest, &[entry(hostile, 0o100644)]).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{hostile:?}");
        }
        let items = plan_children(dest, &[entry("ok.txt", 0o100644)]).unwrap();
        assert_eq!(items[0].local, dest.join("ok.txt"));
    }

    #[test]
    fn names_that_differ_only_by_case_do_not_overwrite_each_other() {
        let dest = Path::new("/d");
        let items = plan_children(
            dest,
            &[
                entry("Notes.txt", 0o100644),
                entry("notes.TXT", 0o100644),
                entry("NOTES.txt", 0o100644),
                entry("Docs", 0o040755),
                entry("docs", 0o040755),
                entry("notes (1).txt", 0o100644),
            ],
        )
        .unwrap();
        let locals: Vec<_> = items.iter().map(|i| i.local.clone()).collect();
        assert_eq!(
            locals,
            vec![
                dest.join("Notes.txt"),
                dest.join("notes (1).TXT"),
                dest.join("NOTES (2).txt"),
                dest.join("Docs"),
                dest.join("docs (1)"),
                dest.join("notes (1) (1).txt"),
            ]
        );
    }

    #[test]
    fn folder_download_skips_links_and_other_non_files() {
        let dest = Path::new("/d");
        let items = plan_children(
            dest,
            &[
                entry("link", 0o120777),
                entry("sock", 0o140755),
                entry("sub", 0o040755),
                entry("f", 0o100644),
            ],
        )
        .unwrap();
        let names: Vec<_> = items.iter().map(|i| (i.is_dir, i.local.clone())).collect();
        assert_eq!(
            names,
            vec![(true, dest.join("sub")), (false, dest.join("f"))]
        );
    }

    #[test]
    fn server_names_cannot_escape_the_folder() {
        assert_eq!(safe_local_name("config.txt").as_deref(), Some("config.txt"));
        for hostile in [
            "../../etc/passwd",
            "..\\..\\boot.ini",
            "/etc/passwd",
            "a/b",
            "..",
            ".",
            "",
            "   ",
            "...",
        ] {
            assert_eq!(safe_local_name(hostile), None, "accepted {hostile:?}");
        }
        assert_eq!(safe_local_name("a:b*c").as_deref(), Some("a_b_c"));
        assert_eq!(safe_local_name("bad\nname").as_deref(), Some("bad_name"));
        assert_eq!(safe_local_name("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(safe_local_name("com1").as_deref(), Some("_com1"));
        assert_eq!(
            safe_local_name("console.log").as_deref(),
            Some("console.log")
        );
        assert_eq!(safe_local_name(".bashrc").as_deref(), Some(".bashrc"));
        for device in ["Aux .log", "CONIN$", "conout$.txt", "COM\u{b9}", "lpt9"] {
            assert_eq!(
                safe_local_name(device),
                Some(format!("_{device}")),
                "kept {device:?}"
            );
        }
    }

    #[test]
    fn modification_times_show_as_dates() {
        assert_eq!(shown_date(0), "1970-01-01");
        assert_eq!(shown_date(951_782_400), "2000-02-29");
        assert_eq!(shown_date(1_796_428_800), "2026-12-05");
    }

    #[test]
    fn existing_files_are_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("linecon-unused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let save = |name: &str| {
            let started = start_file(&dir, name).unwrap();
            started.finish(&dir, name).unwrap()
        };
        assert_eq!(save("a.bin"), dir.join("a.bin"));
        assert_eq!(save("a.bin"), dir.join("a (1).bin"));
        assert_eq!(save("a.bin"), dir.join("a (2).bin"));
        assert_eq!(save("noext"), dir.join("noext"));
        assert_eq!(save("noext"), dir.join("noext (1)"));
        assert_eq!(start_folder(&dir, "noext").unwrap(), dir.join("noext (2)"));
        assert_eq!(start_folder(&dir, "sub").unwrap(), dir.join("sub"));
        assert_eq!(start_folder(&dir, "sub").unwrap(), dir.join("sub (1)"));
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            8,
            "a file was left"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Something else can take the name while a download runs, the `.part` file of another
    /// download included.
    #[test]
    fn a_finished_download_replaces_nothing() {
        let dir = std::env::temp_dir().join(format!("linecon-finish-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut first = start_file(&dir, "a.bin.part").unwrap();
        first.file.write_all(b"first").unwrap();
        let mut second = start_file(&dir, "a.bin").unwrap();
        second.file.write_all(b"second").unwrap();
        let first = first.finish(&dir, "a.bin.part").unwrap();
        let second = second.finish(&dir, "a.bin").unwrap();
        assert_eq!(std::fs::read(first).unwrap(), b"first");
        assert_eq!(std::fs::read(second).unwrap(), b"second");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The whole file has arrived by then, so the message says where it is.
    #[test]
    fn a_download_that_cannot_get_its_name_says_where_the_file_is() {
        let dir = std::env::temp_dir().join(format!("linecon-nameless-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gone = dir.join("gone");
        let check = |started: Unfinished, dir: &Path, name: &str| {
            let mut started = started;
            started.file.write_all(b"whole").unwrap();
            let part = started.part.clone();
            let error = started.finish(dir, name).unwrap_err().to_string();
            assert!(error.contains("was downloaded"), "{error}");
            assert!(error.contains(&part.display().to_string()), "{error}");
            assert_eq!(std::fs::read(part).unwrap(), b"whole");
        };
        // The name is free, but the file can't be given it.
        let mut started = start_file(&dir, "a.bin").unwrap();
        started.local = gone.join("a.bin");
        check(started, &dir, "a.bin");
        // The name was taken meanwhile, and no other can be had.
        let started = start_file(&dir, "b.bin").unwrap();
        std::fs::write(&started.local, "other").unwrap();
        check(started, &gone, "b.bin");
        assert_eq!(std::fs::read(dir.join("b.bin")).unwrap(), b"other");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Windows and macOS see these as one name, so there the second is numbered.
    #[test]
    fn names_that_differ_only_in_case_are_both_kept() {
        let dir = std::env::temp_dir().join(format!("linecon-case-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut first = start_file(&dir, "Startup.cfg").unwrap();
        first.file.write_all(b"first").unwrap();
        let mut second = start_file(&dir, "startup.CFG").unwrap();
        second.file.write_all(b"second").unwrap();
        let first = first.finish(&dir, "Startup.cfg").unwrap();
        let second = second.finish(&dir, "startup.CFG").unwrap();
        let mut third = start_file(&dir, "STARTUP.cfg").unwrap();
        third.file.write_all(b"third").unwrap();
        let third = third.finish(&dir, "STARTUP.cfg").unwrap();
        assert_eq!(std::fs::read(first).unwrap(), b"first");
        assert_eq!(std::fs::read(second).unwrap(), b"second");
        assert_eq!(std::fs::read(third).unwrap(), b"third");
        let folder = start_folder(&dir, "Logs").unwrap();
        assert_ne!(start_folder(&dir, "logs").unwrap(), folder);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 5);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A name is held from the moment its download starts, and a finished file that happens
    /// to end in `.part` is not written over.
    #[test]
    fn a_running_download_holds_its_name() {
        let dir = std::env::temp_dir().join(format!("linecon-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = start_file(&dir, "a.bin").unwrap();
        let second = start_file(&dir, "a.bin").unwrap();
        assert_eq!(first.local, dir.join("a.bin"));
        assert_eq!(second.local, dir.join("a (1).bin"));
        assert_ne!(first.part, second.part);
        std::fs::write(dir.join("b.part"), "kept").unwrap();
        assert_eq!(start_file(&dir, "b").unwrap().local, dir.join("b (1)"));
        assert_eq!(std::fs::read(dir.join("b.part")).unwrap(), b"kept");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A drive can stop answering between the question and the key being read again.
    #[test]
    fn a_drive_that_stalls_after_the_passphrase_is_typed_is_still_named() {
        let dir = std::env::temp_dir().join(format!("linecon-sftp-{}-stall", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("id_ed25519").display().to_string();
        let made = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "right", "-f", &path])
            .status();
        if !made.is_ok_and(|status| status.success()) {
            eprintln!("SKIPPED: no ssh-keygen");
            return;
        }
        // Without somewhere to convert to, the key is left to PuTTY and never asked about.
        crate::openssh_keys::set_cache_dir(
            std::env::temp_dir().join(format!("linecon-sftp-{}-cache", std::process::id())),
        );
        let mut auth = window_auth(&path, None);
        // One wrong answer and then nobody, so the second question gives up.
        let (answers, taken) = mpsc::channel();
        answers
            .send(Answer::Prompt(Some(vec!["wrong".to_string()])))
            .unwrap();
        drop(answers);
        auth.answers = taken;
        // The drive stops answering while the question is on screen.
        let state = auth.state.clone();
        let stalled = path.clone();
        let once = std::sync::Once::new();
        auth.repaint = Arc::new(move || {
            if state.lock().unwrap().question.is_some() {
                once.call_once(|| {
                    let mut list = crate::key_passphrases::STALLED.lock().unwrap();
                    list.push(stalled.clone());
                });
            }
        });
        let state = auth.state.clone();
        let worker = std::thread::spawn(move || auth.use_converted_key(&mut Settings::new()));
        let is_stalled = || {
            let list = crate::key_passphrases::STALLED.lock().unwrap();
            list.contains(&path)
        };
        let started = std::time::Instant::now();
        let mut named = false;
        while !named && started.elapsed().as_secs() < 5 {
            named = is_stalled() && state.lock().unwrap().key_wait_began.is_some();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        crate::key_passphrases::STALLED
            .lock()
            .unwrap()
            .retain(|p| p != &path);
        assert!(worker.join().unwrap().is_err());
        assert!(named, "nothing says the key file is being waited for");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The panel stops showing a question the moment it is answered, before the connection's
    /// thread takes the answer, so a busy machine cannot have one question answered twice.
    #[test]
    fn an_answered_question_goes_at_once_and_is_answered_only_once() {
        let host_key = || {
            Question::HostKey(HostKeyPrompt {
                host: "10.20.0.2".into(),
                key_type: "ssh-ed25519".into(),
                key: "abc".into(),
                port: 22,
                description: String::new(),
                known_types: Vec::new(),
                changed: false,
                forgotten: false,
                unread: false,
            })
        };
        let mut pane = SftpPane::demo("/", Vec::new());
        let (answers, taken) = mpsc::channel();
        pane.answers = answers;

        pane.state.lock().unwrap().question = Some(Question::Prompt(key_prompt("k")));
        // Nothing takes the answer yet: the connection's thread is slow to wake.
        pane.answer_prompt(Some(vec!["one".to_string()]));
        assert!(pane.state.lock().unwrap().question.is_none(), "still asked");
        pane.answer_prompt(Some(vec!["two".to_string()]));
        assert_eq!(taken.try_iter().count(), 1, "answered twice");

        pane.state.lock().unwrap().question = Some(host_key());
        pane.answer_host_key(HostKeyVerdict::AcceptOnce);
        assert!(pane.state.lock().unwrap().question.is_none(), "still asked");
        pane.answer_host_key(HostKeyVerdict::AcceptOnce);
        assert_eq!(taken.try_iter().count(), 1, "answered twice");
    }

    #[cfg(unix)]
    #[test]
    fn a_port_something_else_holds_is_not_taken_for_sshd() {
        if !Path::new("/usr/sbin/sshd").exists() {
            eprintln!("SKIPPED: /usr/sbin/sshd is missing");
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("linecon-files-sshd-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let made = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(dir.join("host"))
            .status()
            .unwrap();
        assert!(made.success());
        let stranger = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let held = stranger.local_addr().unwrap().port();
        let (mut sshd, port) = start_sshd(&dir, std::iter::once(held).chain(sshd_ports()), "");
        let _ = sshd.kill();
        let _ = sshd.wait();
        let _ = std::fs::remove_dir_all(&dir);
        assert_ne!(port, held, "sshd cannot have a port that was already held");
    }

    /// An OpenSSH server of our own, reached through something that can hang up on us.
    #[cfg(unix)]
    struct HangUpServer {
        dir: PathBuf,
        sshd: std::process::Child,
        port: u16,
        hang_up: Receiver<std::net::TcpStream>,
    }

    #[cfg(unix)]
    impl Drop for HangUpServer {
        fn drop(&mut self) {
            let _ = self.sshd.kill();
            let _ = self.sshd.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(unix)]
    impl HangUpServer {
        fn start(name: &str) -> Option<Self> {
            use std::net::{TcpListener, TcpStream};
            const SSHD: &str = "/usr/sbin/sshd";
            if !Path::new(SSHD).exists() {
                assert!(
                    std::env::var_os("LINECON_REQUIRE_DOCKER").is_none(),
                    "{SSHD} is missing"
                );
                eprintln!("SKIPPED: {SSHD} is missing");
                return None;
            }
            let dir = std::env::temp_dir().join(format!(
                "linecon-files-hangup-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let made = std::process::Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(dir.join("host"))
                .status()
                .unwrap();
            assert!(made.success());
            let (sshd, sshd_port) = start_sshd(&dir, sshd_ports(), "");
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let (near_tx, hang_up) = mpsc::channel();
            let server = Self {
                dir,
                sshd,
                port,
                hang_up,
            };
            std::thread::spawn(move || {
                let (near, _) = listener.accept().unwrap();
                let far = TcpStream::connect(("127.0.0.1", sshd_port)).unwrap();
                near_tx.send(near.try_clone().unwrap()).unwrap();
                let (mut from, mut to) = (near.try_clone().unwrap(), far.try_clone().unwrap());
                std::thread::spawn(move || std::io::copy(&mut from, &mut to));
                let _ = std::io::copy(&mut &far, &mut &near);
            });
            Some(server)
        }

        fn browse(&self) -> SftpPane {
            let mut settings = Settings::ssh("127.0.0.1", self.port, "lab");
            settings.set("TryAgent", 0);
            SftpPane::open(settings, None, None, true, false, Arc::new(|| {}))
        }

        fn hang_up(&self) {
            let near = self
                .hang_up
                .recv_timeout(std::time::Duration::from_secs(20))
                .unwrap();
            near.shutdown(std::net::Shutdown::Both).unwrap();
        }
    }

    /// Waits until the panel is as `wanted` says, or fails saying `what` never came.
    #[cfg(unix)]
    fn wait_until(pane: &SftpPane, what: &str, wanted: impl Fn(&State) -> bool) {
        let mut patience = crate::test_wait::Patience::new(std::time::Duration::from_secs(10));
        loop {
            {
                let state = pane.state.lock().unwrap();
                if wanted(&state) {
                    return;
                }
                assert!(state.error.is_none(), "{what}: {:?}", state.error);
            }
            assert!(patience.left(), "{what}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    fn wait_for_the_end(pane: &SftpPane) {
        wait_until(pane, "the question outlived the connection", |s| {
            s.question.is_none() && s.error.is_some()
        });
        let state = pane.state.lock().unwrap();
        let error = state.error.as_deref().unwrap();
        assert!(
            error.contains("unexpectedly closed network connection"),
            "{error}"
        );
        assert!(!state.busy);
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_hangs_up_takes_its_host_key_question_away() {
        let Some(server) = HangUpServer::start("key") else {
            return;
        };
        let pane = server.browse();
        wait_until(&pane, "no host key question", |s| {
            matches!(s.question, Some(Question::HostKey(_)))
        });
        server.hang_up();
        wait_for_the_end(&pane);
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_hangs_up_takes_its_login_prompt_away() {
        let Some(server) = HangUpServer::start("login") else {
            return;
        };
        let pane = server.browse();
        wait_until(&pane, "no host key question", |s| {
            matches!(s.question, Some(Question::HostKey(_)))
        });
        pane.answer_host_key(HostKeyVerdict::AcceptOnce);
        wait_until(&pane, "no login prompt", |s| {
            matches!(s.question, Some(Question::Prompt(_)))
        });
        server.hang_up();
        wait_for_the_end(&pane);
    }
}
