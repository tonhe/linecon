//! Remembering what was typed at a login.

use super::*;

pub(super) const QUICK_FOLDER: &str = "Quick sessions";

pub(super) const QUICK_LIMIT: usize = 25;

#[derive(Default)]
pub(super) struct PendingLogin {
    pub(super) username: Option<String>,
    pub(super) password: Option<Zeroizing<String>>,
}

impl App {
    /// Keeps a login the user asked to remember, once the device has accepted it.
    /// A rejected password must never be what gets saved.
    pub(super) fn commit_logins(&mut self) {
        let connected: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(_, e)| e.quick && e.pane.status() == Status::Live)
            .map(|(id, _)| *id)
            .collect();
        for id in connected {
            self.save_quick_session(id);
        }
        let ready: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(_, e)| e.pending_login.is_some() && e.pane.status() == Status::Live)
            .map(|(id, _)| *id)
            .collect();
        for id in ready {
            self.commit_login(id);
        }
        let keys: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(_, e)| e.pending_key_passphrase.is_some() && e.pane.status() == Status::Live)
            .map(|(id, _)| *id)
            .collect();
        for id in keys {
            self.commit_key_passphrase(id);
        }
        for entry in self.panes.values_mut() {
            if matches!(entry.pane.status(), Status::Closed { .. }) {
                entry.pending_login = None;
                entry.remember_login = false;
                entry.pending_key_passphrase = None;
                entry.remember_key = false;
                entry.stale_key_ticked = false;
            }
        }
    }

    /// Saves a key passphrase the user asked to remember, now that it opened the key.
    fn commit_key_passphrase(&mut self, pane: PaneId) {
        let Some(entry) = self.panes.get_mut(&pane) else {
            return;
        };
        let Some(passphrase) = entry.pending_key_passphrase.take() else {
            return;
        };
        entry.remember_key = false;
        entry.stale_key_ticked = false;
        let identity = entry.pane.spec.session_id.and_then(|session| {
            self.config
                .resolve(session)
                .and_then(|r| r.identity(&self.config).map(|i| i.id))
        });
        if let Some(identity) = identity {
            self.save_key_passphrase(identity, passphrase, Some(pane));
        }
    }

    /// Files a connection that worked under "Quick sessions", most recent first.
    /// Connecting again to the same place reuses its entry. Only the newest are
    /// kept there, unless still open; dragging one elsewhere keeps it for good.
    pub(super) fn save_quick_session(&mut self, pane: PaneId) -> Option<Id> {
        let entry = self.panes.get_mut(&pane)?;
        entry.quick = false;
        let settings = entry.pane.spec.settings.clone();
        let protocol = match settings.get("Protocol") {
            Some("telnet") => Protocol::Telnet,
            Some("telnets") => Protocol::Telnets,
            Some("raw") => Protocol::Raw,
            Some("serial") => Protocol::Serial,
            _ => Protocol::Ssh,
        };
        let port = settings
            .get("PortNumber")
            .and_then(|p| p.parse().ok())
            .filter(|p| *p != protocol.default_port());
        let target = Target {
            protocol,
            host: settings.get("HostName").unwrap_or_default().to_string(),
            port,
            line: settings.get("SerialLine").unwrap_or_default().to_string(),
        };
        let username = settings.get("UserName").unwrap_or_default().to_string();

        let folder = self.config.nodes.iter().find_map(|n| match n {
            Node::Folder(f) if f.name == QUICK_FOLDER => Some(f.id),
            _ => None,
        });
        let folder = match folder {
            Some(id) => id,
            None => self.config.add_folder(None, QUICK_FOLDER)?,
        };
        let same_place = |n: &Node| match n {
            Node::Session(s) if s.target == target => {
                let user = self
                    .config
                    .resolve(s.id)
                    .and_then(|r| r.identity(&self.config).map(|i| i.username.clone()));
                (user.unwrap_or_default() == username).then_some(s.id)
            }
            _ => None,
        };
        let existing = match self.config.find(folder) {
            Some(Node::Folder(f)) => f.children.iter().find_map(same_place),
            _ => None,
        };
        let session = match existing {
            Some(id) => id,
            None => {
                let place = if protocol == Protocol::Serial {
                    target.line.clone()
                } else {
                    target.host.clone()
                };
                let name = if username.is_empty() {
                    place
                } else {
                    format!("{username}@{place}")
                };
                let id = self.config.add_session(Some(folder), &name, target)?;
                if !username.is_empty() {
                    let found = self
                        .config
                        .identities
                        .iter()
                        // Never one with a saved password: "admin" on one device says nothing
                        // about the password on another, and it would be sent there.
                        .find(|i| {
                            i.username == username && i.key_file.is_empty() && !i.has_password
                        })
                        .map(|i| i.id);
                    let identity =
                        found.unwrap_or_else(|| self.config.add_identity(&username, &username));
                    if let Some(o) = self.config.overrides_mut(id) {
                        o.identity = Some(identity);
                    }
                }
                id
            }
        };
        self.config.move_node(session, Some(folder), 0);

        let open: HashSet<Id> = self
            .panes
            .values()
            .filter_map(|e| e.pane.spec.session_id)
            .collect();
        if let Some(Node::Folder(f)) = self.config.find(folder) {
            let extra: Vec<Id> = f
                .children
                .iter()
                .filter(|n| matches!(n, Node::Session(_)))
                .skip(QUICK_LIMIT)
                .map(Node::id)
                .filter(|id| !open.contains(id) && *id != session)
                .collect();
            for id in extra {
                self.config.remove(id);
            }
        }
        if let Some(entry) = self.panes.get_mut(&pane) {
            entry.pane.spec.session_id = Some(session);
        }
        self.dirty = true;
        Some(session)
    }

    pub(super) fn commit_login(&mut self, pane: PaneId) {
        let Some(entry) = self.panes.get_mut(&pane) else {
            return;
        };
        let Some(login) = entry.pending_login.take() else {
            return;
        };
        entry.remember_login = false;
        let settings = entry.pane.spec.settings.clone();
        let existing_session = entry.pane.spec.session_id;
        let username = login
            .username
            .or_else(|| settings.get("UserName").map(str::to_string))
            .unwrap_or_default();

        // A quick connection has nothing to attach a login to, so it becomes a session.
        let session = existing_session.or_else(|| self.save_quick_session(pane));
        let Some(session) = session else { return };

        let current = self
            .config
            .resolve(session)
            .and_then(|r| r.identity(&self.config).map(|i| i.id));
        let saving_password = login.password.is_some();
        // A password is saved for this session. It only goes on an existing login if
        // nothing else uses that login, or it would be sent to those devices too.
        let reusable = current.filter(|id| {
            let same_user = self
                .config
                .identity(*id)
                .is_some_and(|i| i.username == username || username.is_empty());
            // Inherited means every other session under that folder uses it too.
            let own = self
                .config
                .session(session)
                .is_some_and(|s| s.settings.identity == Some(*id));
            same_user && (!saving_password || (own && self.config.login_users(*id) <= 1))
        });
        let identity = reusable.unwrap_or_else(|| {
            let host = self
                .config
                .session(session)
                .map(|s| s.target.host.clone())
                .unwrap_or_default();
            let label = match (username.is_empty(), host.is_empty()) {
                (true, _) => "New login".to_string(),
                (false, true) => username.clone(),
                (false, false) => format!("{username}@{host}"),
            };
            let id = self.config.add_identity(&label, &username);
            if let Some(o) = self.config.overrides_mut(session) {
                o.identity = Some(id);
            }
            id
        });
        self.dirty = true;
        if let Some(entry) = self.panes.get_mut(&pane) {
            entry.pane.spec.session_id = Some(session);
        }
        match login.password {
            Some(password) => self.save_password(identity, password, Some(pane)),
            None => self.info = Some("Saved the username for this session.".to_string()),
        }
    }

    /// Why saved passwords must be left as they are, or `None` when they can change. A
    /// password is stored under its login's number. A window that cannot save its settings
    /// gives out numbers that the settings file can already use for another login, so what it
    /// stored or removed could be that login's password.
    pub(super) fn passwords_read_only(&self) -> Option<&'static str> {
        if self.reload_waiting {
            Some("this window has to read the settings again first")
        } else if self.held_elsewhere {
            Some("another linecon0 window has the settings open")
        } else if self.config_error.is_some() {
            Some("the settings file could not be read")
        } else {
            None
        }
    }

    /// Stores a password, asking for the vault's passphrase first if it is locked.
    pub(super) fn save_password(
        &mut self,
        identity: Id,
        password: Zeroizing<String>,
        pane: Option<PaneId>,
    ) {
        if let Some(why) = self.passwords_read_only() {
            self.error = Some(format!("The password was not saved, because {why}."));
            return;
        }
        if self.vault.lock().unwrap().is_locked() {
            self.unlock = Some(Unlock {
                then_save: Some(ThenSave::Password(identity, password, pane)),
                ..Unlock::because(
                    "The passphrase is needed to store this password.",
                    "Skip leaves the password unsaved.",
                )
            });
            return;
        }
        let Some(key) = self.config.identity(identity).map(|i| i.secret_key()) else {
            return;
        };
        let result = self.vault.lock().unwrap().set(&key, &password);
        match result {
            Ok(()) => {
                if let Some(i) = self.config.identity_mut(identity) {
                    i.has_password = true;
                }
                self.dirty = true;
                // Reconnecting this pane should use what was just saved.
                if let Some(entry) = pane.and_then(|p| self.panes.get_mut(&p)) {
                    let vault = self.vault.clone();
                    entry.pane.spec.password =
                        Some(Arc::new(move || vault.lock().unwrap().get(&key)));
                }
                self.info = Some("Saved the login for this session.".to_string());
            }
            Err(e) => self.error = Some(format!("Could not save the password: {e}")),
        }
    }

    /// Stores a login's key passphrase, asking for the vault's passphrase first
    /// if it is locked.
    pub(super) fn save_key_passphrase(
        &mut self,
        identity: Id,
        passphrase: Zeroizing<String>,
        pane: Option<PaneId>,
    ) {
        if let Some(why) = self.passwords_read_only() {
            self.error = Some(format!("The key passphrase was not saved, because {why}."));
            return;
        }
        if self.vault.lock().unwrap().is_locked() {
            self.unlock = Some(Unlock {
                then_save: Some(ThenSave::KeyPassphrase(identity, passphrase, pane)),
                ..Unlock::because(
                    "The passphrase is needed to store this key passphrase.",
                    "Skip leaves the key passphrase unsaved.",
                )
            });
            return;
        }
        let Some(key) = self
            .config
            .identity(identity)
            .filter(|i| !i.key_file.is_empty())
            .map(|i| i.key_passphrase_secret_key())
        else {
            return;
        };
        let result = self.vault.lock().unwrap().set(&key, &passphrase);
        match result {
            Ok(()) => {
                if let Some(i) = self.config.identity_mut(identity) {
                    i.has_key_passphrase = true;
                }
                self.dirty = true;
                if let Some(entry) = pane.and_then(|p| self.panes.get_mut(&p)) {
                    let vault = self.vault.clone();
                    entry.pane.spec.key_passphrase =
                        Some(Arc::new(move || vault.lock().unwrap().get(&key)));
                }
                self.info = Some("Saved the key passphrase for this login.".to_string());
            }
            Err(e) => self.error = Some(format!("Could not save the passphrase: {e}")),
        }
    }
}

/// What is wrong with the file a login names as its key, if anything. The path is kept as typed
/// either way, since the file may be on a drive that is not mounted right now.
pub(super) fn key_file_problem(path: &str) -> Option<&'static str> {
    use std::io::Read;
    let expanded = linecon_config::expand_home(
        path,
        directories::BaseDirs::new().as_ref().map(|d| d.home_dir()),
    );
    let path = expanded.as_str();
    if path.trim().is_empty() {
        return None;
    }
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some("No file at this path."),
        Err(_) => return Some("This file can't be read."),
    };
    if file.metadata().is_ok_and(|m| m.is_dir()) {
        return Some("No file at this path.");
    }
    let mut head = Vec::new();
    if file.by_ref().take(4096).read_to_end(&mut head).is_err() {
        return Some("This file can't be read.");
    }
    let head = String::from_utf8_lossy(&head);
    let looks_like_key = head.trim_start().starts_with("PuTTY-User-Key-File-")
        || (head.contains("-----BEGIN ") && head.contains("PRIVATE KEY-----"));
    (!looks_like_key).then_some("This doesn't look like a .ppk or OpenSSH private key.")
}

#[cfg(test)]
mod key_check_tests {
    use super::key_file_problem;

    #[test]
    fn a_key_in_the_home_folder_is_found_through_a_leading_tilde() {
        let Some(home) = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()) else {
            return;
        };
        let name = format!(".linecon-keycheck-{}", std::process::id());
        let file = home.join(&name);
        std::fs::write(&file, "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n").unwrap();
        let found = key_file_problem(&format!("~/{name}"));
        let _ = std::fs::remove_file(&file);
        assert_eq!(found, None);
    }
}
