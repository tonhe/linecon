//! Saves and removes passwords on their own thread. A system store can take seconds to
//! answer, or wait for the user to unlock it, which would stall the window.

use super::overlays::ThenForget;
use super::*;
#[cfg(test)]
use crate::session_log::gate;
use linecon_config::secrets::{is_there, EncryptedFile, NewPassphrase, OpenStore, SecretError};
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::sync::{mpsc, Condvar};

/// What to do once a write is done.
pub(super) enum After {
    Password {
        login: Id,
        /// One of a batch, which is reported all at once.
        imported: bool,
    },
    KeyPassphrase {
        login: Id,
        /// The key file it opens. By the time it is saved the login may have another.
        key_file: String,
    },
    Forgot(ThenForget),
    PassphraseChanged,
    /// The encrypted file was moved out of the way.
    FileSetAside,
    Nothing,
}

enum Work {
    Set(OpenStore, String, Zeroizing<String>),
    Remove(OpenStore, String),
    RemoveIfThere(OpenStore, Vec<String>),
    ChangePassphrase(Arc<Mutex<Vault>>, Box<(EncryptedFile, NewPassphrase)>),
    Open {
        file: PathBuf,
        passphrase: Zeroizing<String>,
        /// Whether to make the file. One that should be there is never made anew, since its
        /// passphrase was typed only once.
        is_new: bool,
        answer: mpsc::Sender<Result<EncryptedFile, SecretError>>,
    },
    /// Whether a passphrase is still to be chosen, as no file is there.
    IsNew(PathBuf, mpsc::Sender<Result<bool, SecretError>>),
    SetAside(PathBuf),
}

/// What a finished write leaves for the window to take in.
enum Outcome {
    Done,
    /// The file, opened by changing its passphrase.
    Opened(EncryptedFile),
    /// Where the file is now.
    Moved(PathBuf),
}

impl Work {
    fn run(self) -> Result<Outcome, SecretError> {
        match self {
            Work::Set(store, key, value) => store.set(&key, &value)?,
            Work::Remove(store, key) => store.remove(&key)?,
            Work::RemoveIfThere(store, keys) => {
                for key in keys {
                    if store.get(&key).is_some() {
                        let _ = store.remove(&key);
                    }
                }
            }
            Work::ChangePassphrase(vault, change) => {
                let store = vault.lock().unwrap().opened();
                let (opened, new) = *change;
                let opened =
                    linecon_config::secrets::change_passphrase(store.as_ref(), opened, new)?;
                return Ok(opened.map_or(Outcome::Done, Outcome::Opened));
            }
            Work::Open {
                file,
                passphrase,
                is_new,
                answer,
            } => {
                let there = if is_new { Ok(true) } else { is_there(&file) };
                let opened = match there {
                    Ok(true) => EncryptedFile::open(&file, &passphrase),
                    Ok(false) => Err(SecretError::Unavailable("their file is missing".into())),
                    Err(e) => Err(e),
                };
                let _ = answer.send(opened);
            }
            Work::IsNew(file, answer) => {
                #[cfg(test)]
                gate::pass(&file, gate::Step::Look).map_err(SecretError::Io)?;
                let _ = answer.send(is_there(&file).map(|there| !there));
            }
            Work::SetAside(file) => {
                #[cfg(test)]
                gate::pass(&file, gate::Step::Move).map_err(SecretError::Io)?;
                return linecon_config::secrets::set_aside(&file).map(Outcome::Moved);
            }
        }
        Ok(Outcome::Done)
    }
}

struct Job {
    number: u64,
    work: Work,
    /// Nothing for a read, which nobody has to wait for when leaving.
    after: Option<(Option<String>, After)>,
    repaint: Repaint,
}

struct Done {
    number: u64,
    key: Option<String>,
    after: After,
    result: Result<Outcome, String>,
}

/// The newest write asked for under a key. Kept until the window has taken in its result.
struct Newest {
    number: u64,
    /// Nothing for a removal.
    value: Option<Zeroizing<String>>,
    /// A removal whose login already says it has no secret.
    quiet: bool,
}

#[derive(Default)]
struct State {
    waiting: usize,
    newest: HashMap<String, Newest>,
    done: VecDeque<Done>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    idle: Condvar,
}

impl Shared {
    fn run(&self, job: Job) {
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| job.work.run()))
            .unwrap_or_else(|_| {
                Err(SecretError::Unavailable(
                    "it stopped unexpectedly".to_string(),
                ))
            })
            .map_err(|e| e.to_string());
        if let Some((key, after)) = job.after {
            let mut state = self.state.lock().unwrap();
            state.done.push_back(Done {
                number: job.number,
                key,
                after,
                result,
            });
            state.waiting -= 1;
            if state.waiting == 0 {
                self.idle.notify_all();
            }
        }
        (job.repaint)();
    }
}

#[derive(Default)]
pub(super) struct SavedSecrets {
    jobs: Option<mpsc::Sender<Job>>,
    shared: Arc<Shared>,
    sent: u64,
    /// The newest write when waiting for the store ran out of time. It isn't waited for again.
    gave_up: u64,
    /// Off, each frame of a test waits for the store, so a test can look straight after it.
    #[cfg(test)]
    pub(super) in_background: bool,
}

impl SavedSecrets {
    fn send(&mut self, work: Work, after: Option<(Option<String>, After)>, repaint: Repaint) {
        self.sent += 1;
        if let Some((key, after)) = &after {
            let mut state = self.shared.state.lock().unwrap();
            state.waiting += 1;
            if let Some(key) = key {
                let value = match &work {
                    Work::Set(_, _, value) => Some(value.clone()),
                    _ => None,
                };
                let newest = Newest {
                    number: self.sent,
                    value,
                    quiet: matches!(after, After::Nothing),
                };
                state.newest.insert(key.clone(), newest);
            }
        }
        let job = Job {
            number: self.sent,
            work,
            after,
            repaint,
        };
        let shared = &self.shared;
        let jobs = self.jobs.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Job>();
            let shared = shared.clone();
            // It finishes what it was given before it ends.
            std::thread::Builder::new()
                .name("saved-secrets".into())
                .spawn(move || rx.into_iter().for_each(|job| shared.run(job)))
                .expect("could not start the thread that saves passwords");
            tx
        });
        jobs.send(job)
            .expect("the thread that saves passwords outlives its sender");
    }

    /// True while a new secret for this key is on its way to the store.
    pub(super) fn saving(&self, key: &str) -> bool {
        let state = self.shared.state.lock().unwrap();
        state.newest.get(key).is_some_and(|n| n.value.is_some())
    }

    /// True while a secret is on its way in or out, or its result has not been taken in.
    pub(super) fn unsettled(&self) -> bool {
        !self.shared.state.lock().unwrap().newest.is_empty()
    }

    pub(super) fn busy(&self) -> bool {
        self.shared.state.lock().unwrap().waiting > 0
    }

    /// Whether something is still being saved that has not been given up on.
    pub(super) fn pending(&self) -> bool {
        self.sent > self.gave_up && self.busy()
    }

    /// Waits for every write asked for so far. False when time ran out.
    fn wait(&self, deadline: Instant) -> bool {
        let state = self.shared.state.lock().unwrap();
        let limit = deadline.saturating_duration_since(Instant::now());
        let (state, _) = self
            .shared
            .idle
            .wait_timeout_while(state, limit, |s| s.waiting > 0)
            .unwrap();
        state.waiting == 0
    }

    #[cfg(test)]
    pub(super) fn wait_for_test(&self) {
        assert!(self.wait(Instant::now() + Duration::from_secs(20)));
    }

    /// The next result, and the write asked for since under the same key, if any.
    fn next_done(&self) -> Option<(Done, Option<Newer>)> {
        let mut state = self.shared.state.lock().unwrap();
        let done = state.done.pop_front()?;
        let mut newer = None;
        if let Some(key) = &done.key {
            match state.newest.get(key) {
                Some(n) if n.number > done.number => newer = Some(Newer { quiet: n.quiet }),
                _ => {
                    state.newest.remove(key);
                }
            }
        }
        Some((done, newer))
    }
}

struct Newer {
    /// A removal whose login already says it has no secret.
    quiet: bool,
}

impl App {
    fn repaint_or_nothing(&self) -> Repaint {
        self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}))
    }

    /// Looks a secret up in the store, holding no lock another session or the window needs.
    /// One still being saved is found, and one still being removed is not.
    pub(super) fn secret_lookup(&self, key: String) -> crate::pane::PasswordLookup {
        let vault = self.vault.clone();
        let shared = self.secrets.shared.clone();
        Arc::new(move || {
            let store = vault.lock().unwrap().opened()?;
            let newest = shared
                .state
                .lock()
                .unwrap()
                .newest
                .get(&key)
                .map(|n| n.value.clone());
            newest.unwrap_or_else(|| store.get(&key))
        })
    }

    /// Asks for a secret to be stored. The vault must be open. Does nothing while saved
    /// passwords must stay as they are, which callers check first so they can say so.
    pub(super) fn store_secret(&mut self, key: String, value: Zeroizing<String>, after: After) {
        if self.passwords_read_only().is_some() {
            return;
        }
        let Some(store) = self.vault.lock().unwrap().opened() else {
            return;
        };
        let repaint = self.repaint_or_nothing();
        let work = Work::Set(store, key.clone(), value);
        self.secrets.send(work, Some((Some(key), after)), repaint);
    }

    /// Like `store_secret`, does nothing while saved passwords must stay as they are.
    fn remove_secret(&mut self, key: String, after: After) {
        if self.passwords_read_only().is_some() {
            return;
        }
        let Some(store) = self.vault.lock().unwrap().opened() else {
            // Removed once saved passwords are unlocked.
            if !self.stale_key_passphrases.contains(&key) {
                self.stale_key_passphrases.push(key);
            }
            return;
        };
        let repaint = self.repaint_or_nothing();
        let work = Work::Remove(store, key.clone());
        self.secrets.send(work, Some((Some(key), after)), repaint);
    }

    /// Removes a secret its login no longer uses.
    pub(super) fn drop_secret(&mut self, key: String) {
        self.remove_secret(key, After::Nothing);
    }

    /// Removes a login's saved password or key passphrase. The vault must be open.
    pub(super) fn forget_secret(&mut self, what: ThenForget) {
        if let Some(why) = self.passwords_read_only() {
            self.error = Some(format!("The saved secret was not removed, because {why}."));
            return;
        }
        let (ThenForget::Password(id) | ThenForget::KeyPassphrase(id)) = what;
        let Some(identity) = self.config.identity(id) else {
            return;
        };
        let key = match what {
            ThenForget::Password(_) => identity.secret_key(),
            ThenForget::KeyPassphrase(_) => {
                crate::key_passphrases::forget(&identity.key_file);
                identity.key_passphrase_secret_key()
            }
        };
        self.remove_secret(key, After::Forgot(what));
    }

    /// Removes what could not be removed while locked. Every way of opening saved passwords
    /// does this, before anything new is saved under the same names.
    pub(super) fn remove_leftover_secrets(&mut self) {
        for key in std::mem::take(&mut self.stale_key_passphrases) {
            self.drop_secret(key);
        }
        self.remove_unused_key_passphrases();
    }

    /// A key passphrase stays in the vault only while its login still uses it. One can be
    /// left behind when the key file changed while locked and the app quit before an unlock.
    fn remove_unused_key_passphrases(&mut self) {
        if self.passwords_read_only().is_some() {
            return;
        }
        let Some(store) = self.vault.lock().unwrap().opened() else {
            return;
        };
        let unused: Vec<String> = self
            .config
            .identities
            .iter()
            .filter(|i| !i.has_key_passphrase)
            .map(|i| i.key_passphrase_secret_key())
            .filter(|key| !self.secrets.saving(key))
            .collect();
        let repaint = self.repaint_or_nothing();
        let work = Work::RemoveIfThere(store, unused);
        self.secrets
            .send(work, Some((None, After::Nothing)), repaint);
    }

    /// Opens the encrypted file in its turn, so it holds what was still being saved to it.
    pub(super) fn open_secrets_file(
        &mut self,
        passphrase: Zeroizing<String>,
        is_new: bool,
        repaint: Repaint,
    ) -> mpsc::Receiver<Result<EncryptedFile, SecretError>> {
        let file = self.vault.lock().unwrap().file().to_path_buf();
        let (answer, rx) = mpsc::channel();
        let work = Work::Open {
            file,
            passphrase,
            is_new,
            answer,
        };
        self.secrets.send(work, None, repaint);
        rx
    }

    /// Finds out whether a passphrase is still to be chosen. That looks at the drive, which
    /// may not answer.
    pub(super) fn ask_whether_new(&mut self) -> mpsc::Receiver<Result<bool, SecretError>> {
        let file = self.vault.lock().unwrap().file().to_path_buf();
        let repaint = self.repaint_or_nothing();
        let (tx, rx) = mpsc::channel();
        self.secrets.send(Work::IsNew(file, tx), None, repaint);
        #[cfg(test)]
        if !self.secrets.in_background {
            let (tx, now) = mpsc::channel();
            tx.send(rx.recv_timeout(Duration::from_secs(20)).unwrap())
                .unwrap();
            return now;
        }
        rx
    }

    /// Moves the encrypted file out of the way, for a forgotten passphrase.
    pub(super) fn remove_secrets_file(&mut self) {
        let file = self.vault.lock().unwrap().file().to_path_buf();
        let repaint = self.repaint_or_nothing();
        let after = Some((None, After::FileSetAside));
        self.secrets.send(Work::SetAside(file), after, repaint);
    }

    pub(super) fn apply_new_passphrase(&mut self, opened: EncryptedFile, new: NewPassphrase) {
        let repaint = self.repaint_or_nothing();
        let work = Work::ChangePassphrase(self.vault.clone(), Box::new((opened, new)));
        self.secrets
            .send(work, Some((None, After::PassphraseChanged)), repaint);
    }

    /// Takes in how the writes went.
    pub(super) fn check_secrets(&mut self) {
        while let Some((done, newer)) = self.secrets.next_done() {
            match done.after {
                After::Password { login, imported } => {
                    self.password_saved(login, imported, done.key, newer, done.result.err())
                }
                After::KeyPassphrase { login, key_file } => {
                    self.key_passphrase_saved(login, &key_file, done.key, newer, done.result.err())
                }
                After::Forgot(what) => self.secret_forgotten(what, done.result.err()),
                After::PassphraseChanged => self.passphrase_changed(done.result),
                After::FileSetAside => self.secrets_file_removed(done.result),
                After::Nothing => {}
            }
        }
    }

    fn password_saved(
        &mut self,
        login: Id,
        imported: bool,
        key: Option<String>,
        newer: Option<Newer>,
        error: Option<String>,
    ) {
        if imported {
            self.imported_passwords.saving -= 1;
        }
        if let Some(e) = error {
            let what = if imported { "a" } else { "the" };
            self.error = Some(format!("Could not save {what} password: {e}"));
            return;
        }
        if newer.as_ref().is_some_and(|n| n.quiet) {
            return;
        }
        let Some(entry) = self.config.identity_mut(login) else {
            // Its login was removed meanwhile.
            if let (Some(key), None) = (key, newer) {
                self.drop_secret(key);
            }
            return;
        };
        entry.has_password = true;
        self.dirty = true;
        if imported {
            self.imported_passwords.saved += 1;
        } else {
            self.info = Some("Saved the login for this session.".to_string());
        }
    }

    fn key_passphrase_saved(
        &mut self,
        login: Id,
        key_file: &str,
        key: Option<String>,
        newer: Option<Newer>,
        error: Option<String>,
    ) {
        if let Some(e) = error {
            self.error = Some(format!("Could not save the passphrase: {e}"));
            return;
        }
        if newer.as_ref().is_some_and(|n| n.quiet) {
            return;
        }
        match self.config.identity_mut(login) {
            Some(entry) if entry.key_file == key_file => entry.has_key_passphrase = true,
            _ => {
                // Its login was removed or given another key file meanwhile.
                if let (Some(key), None) = (key, newer) {
                    self.drop_secret(key);
                }
                return;
            }
        }
        self.dirty = true;
        self.info = Some("Saved the key passphrase for this login.".to_string());
    }

    fn secret_forgotten(&mut self, what: ThenForget, error: Option<String>) {
        if let Some(e) = error {
            self.error = Some(format!("Could not remove the saved secret: {e}"));
            return;
        }
        // One saved since says so again once it is stored.
        let (ThenForget::Password(id) | ThenForget::KeyPassphrase(id)) = what;
        if let Some(login) = self.config.identity_mut(id) {
            match what {
                ThenForget::Password(_) => login.has_password = false,
                ThenForget::KeyPassphrase(_) => login.has_key_passphrase = false,
            }
            self.dirty = true;
        }
    }

    fn passphrase_changed(&mut self, result: Result<Outcome, String>) {
        let result = result.map(|opened| {
            if let Outcome::Opened(opened) = opened {
                self.vault.lock().unwrap().unlock_with(opened);
                self.remove_leftover_secrets();
            }
        });
        let dialog = self.change_passphrase.as_mut().filter(|c| c.applying);
        match result {
            Ok(()) => {
                if let Some(change) = dialog {
                    change.applying = false;
                    change.done = true;
                }
                self.info = Some("The passphrase for saved passwords was changed.".to_string());
            }
            Err(e) => match dialog {
                Some(change) => {
                    change.applying = false;
                    change.error = Some(e);
                }
                None => self.error = Some(format!("Could not change the passphrase: {e}")),
            },
        }
    }

    fn secrets_file_removed(&mut self, result: Result<Outcome, String>) {
        let dialog = self.unlock.as_mut().filter(|u| u.removing);
        match result {
            Ok(outcome) => {
                if let Some(unlock) = dialog {
                    unlock.removed = true;
                }
                for identity in &mut self.config.identities {
                    identity.has_password = false;
                    identity.has_key_passphrase = false;
                }
                // The file holding them is gone, so there is nothing left to remove.
                self.stale_key_passphrases.clear();
                self.dirty = true;
                let name = match &outcome {
                    Outcome::Moved(to) => to.file_name().unwrap_or_default().to_string_lossy(),
                    _ => Default::default(),
                };
                self.info = Some(format!(
                    "Saved passwords removed. The old file is kept as {name}."
                ));
            }
            Err(e) => {
                let why = format!("Could not move the file aside: {e}");
                match dialog {
                    Some(unlock) => {
                        unlock.removing = false;
                        unlock.error = Some(why);
                    }
                    None => self.error = Some(format!("Saved passwords were not removed. {why}")),
                }
            }
        }
    }

    /// Waits for what is still being saved, for when the program is about to stop. A store
    /// that never answers does not keep it from stopping.
    pub(super) fn finish_secrets(&mut self, deadline: Instant) {
        if self.secrets.sent > self.secrets.gave_up {
            // Taking in a result can ask for a removal.
            while self.secrets.busy() {
                if !self.secrets.wait(deadline) {
                    self.secrets.gave_up = self.secrets.sent;
                    break;
                }
                self.check_secrets();
            }
        }
        self.check_secrets();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_passwords_file_that_cannot_be_read_is_not_called_missing() {
        let dir = std::env::temp_dir().join(format!("linecon-open-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("secrets.bin");
        std::os::unix::fs::symlink(&file, &file).unwrap();
        let (answer, opened) = mpsc::channel();
        let work = Work::Open {
            file,
            passphrase: Zeroizing::new("right".to_string()),
            is_new: false,
            answer,
        };
        assert!(work.run().is_ok());
        let error = opened.recv().unwrap().err();
        assert!(matches!(error, Some(SecretError::Io(_))), "{error:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
