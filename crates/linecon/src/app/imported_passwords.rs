//! Saved passwords arriving from another tool.

use super::*;

pub(super) type DecryptedPasswords = linecon_config::securecrt_crypto::Decrypted<Id>;

pub(super) type PasswordChannel = (
    std::sync::mpsc::Sender<DecryptedPasswords>,
    std::sync::mpsc::Receiver<DecryptedPasswords>,
);

/// Passwords imported from another tool, on their way from encrypted to the secret store.
#[derive(Default)]
pub(super) struct ImportedPasswords {
    pub(super) channel: Option<PasswordChannel>,
    pub(super) running: usize,
    /// Decrypted and waiting for the secret store to be open.
    pub(super) ready: Vec<(Id, Zeroizing<String>)>,
    pub(super) asked_to_unlock: bool,
    pub(super) unreadable: usize,
    pub(super) saved: usize,
    /// Waiting for the passphrase these were encrypted with.
    pub(super) locked: Vec<linecon_config::securecrt_crypto::PendingPassword<Id>>,
    pub(super) passphrase: Zeroizing<String>,
    pub(super) wrong_passphrase: bool,
    pub(super) tried_passphrase: bool,
    /// The file the passwords came from, when they came from one.
    pub(super) file: Option<String>,
    /// How many passwords are being tried with the passphrase just typed.
    pub(super) checking: usize,
    /// Skipped for now. The prompt can be brought back until the app closes.
    pub(super) dismissed: bool,
    /// The field had the keyboard on the last frame drawn.
    pub(super) keyboard: bool,
}

/// "1 imported password was skipped. That session will ask." and its plural.
fn unsaved_notice(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 imported password was {what}. That session will ask.")
    } else {
        format!("{n} imported passwords were {what}. Those sessions will ask.")
    }
}

fn saved_notice(n: usize) -> String {
    if n == 1 {
        "Saved 1 imported password.".to_string()
    } else {
        format!("Saved {n} imported passwords.")
    }
}

/// What the passphrase prompt says is waiting, naming the file when it is known.
fn protected_text(count: usize, file: Option<&str>) -> String {
    let what = match (count, file) {
        (1, Some(f)) => format!("1 password from {f} is"),
        (n, Some(f)) => format!("{n} passwords from {f} are"),
        (1, None) => "1 imported password is".to_string(),
        (n, None) => format!("{n} imported passwords are"),
    };
    format!(
        "{what} protected by the passphrase set in SecureCRT. It is used once here and is not saved."
    )
}

/// Whether the prompt for the SecureCRT passphrase should be on screen.
pub(super) fn prompt_wanted(state: &ImportedPasswords) -> bool {
    !state.dismissed
        && ((!state.locked.is_empty() && state.running == 0)
            || (state.checking > 0 && state.running > 0))
}

impl App {
    /// Salted passwords take a moment each, so this happens away from the window.
    pub(super) fn decrypt_imported_passwords(
        &mut self,
        passwords: Vec<linecon_config::securecrt_crypto::PendingPassword<Id>>,
        passphrase: Zeroizing<String>,
    ) {
        if passwords.is_empty() {
            return;
        }
        let state = &mut self.imported_passwords;
        let (tx, _) = state.channel.get_or_insert_with(std::sync::mpsc::channel);
        let tx = tx.clone();
        state.running += 1;
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let outcome = linecon_config::securecrt_crypto::decrypt_all(passwords, &passphrase);
            let _ = tx.send(outcome);
            if let Some(repaint) = repaint {
                repaint();
            }
        });
    }

    /// Moves decrypted passwords into the secret store, opening it first if it needs that.
    pub(super) fn poll_imported_passwords(&mut self) {
        let state = &mut self.imported_passwords;
        if let Some((_, rx)) = &state.channel {
            while let Ok(outcome) = rx.try_recv() {
                state.running -= 1;
                state.ready.extend(outcome.opened);
                state.unreadable += outcome.unreadable;
                state.wrong_passphrase = state.tried_passphrase && !outcome.locked.is_empty();
                if !outcome.locked.is_empty() {
                    state.dismissed = false;
                }
                state.locked.extend(outcome.locked);
            }
        }
        if state.running == 0 {
            state.checking = 0;
        }
        if state.ready.is_empty() {
            self.report_imported_passwords();
            return;
        }
        if let Some(why) = self.passwords_read_only() {
            let dropped = self.imported_passwords.ready.len();
            self.imported_passwords.ready.clear();
            self.error = Some(format!(
                "{} This is because {why}.",
                unsaved_notice(dropped, "not saved")
            ));
            return;
        }
        if self.vault.lock().unwrap().is_locked() {
            if !self.imported_passwords.asked_to_unlock {
                self.imported_passwords.asked_to_unlock = true;
                self.unlock = Some(Unlock::because(
                    "The imported sessions came with passwords to save.",
                    "Skip keeps them out, and those sessions will ask for the password.",
                ));
            } else if self.unlock.is_none() {
                let dropped = self.imported_passwords.ready.len();
                self.imported_passwords.ready.clear();
                self.imported_passwords.asked_to_unlock = false;
                self.info = Some(unsaved_notice(dropped, "not saved"));
            }
            return;
        }
        self.imported_passwords.asked_to_unlock = false;
        for (identity, password) in std::mem::take(&mut self.imported_passwords.ready) {
            let Some(key) = self.config.identity(identity).map(|i| i.secret_key()) else {
                continue;
            };
            let saved = self.vault.lock().unwrap().set(&key, &password);
            match saved {
                Ok(()) => {
                    if let Some(entry) = self.config.identity_mut(identity) {
                        entry.has_password = true;
                    }
                    self.dirty = true;
                    self.imported_passwords.saved += 1;
                }
                Err(e) => self.error = Some(format!("Could not save a password: {e}")),
            }
        }
        self.report_imported_passwords();
    }

    /// Says how the passwords went once they are all dealt with.
    pub(super) fn report_imported_passwords(&mut self) {
        let state = &mut self.imported_passwords;
        if state.running > 0
            || !state.ready.is_empty()
            || (!state.locked.is_empty() && !state.dismissed)
        {
            return;
        }
        let (saved, unreadable) = (state.saved, state.unreadable);
        if saved == 0 && unreadable == 0 {
            return;
        }
        state.saved = 0;
        state.unreadable = 0;
        state.tried_passphrase = false;
        let mut message = saved_notice(saved);
        if unreadable > 0 {
            message.push_str(&format!(
                " {unreadable} were in an older format, so those sessions will ask."
            ));
        }
        self.info = Some(message);
    }

    /// Brings back the passphrase prompt after it was skipped.
    pub(super) fn ask_for_imported_passphrase_again(&mut self) {
        let state = &mut self.imported_passwords;
        if state.locked.is_empty() {
            return;
        }
        state.dismissed = false;
        state.wrong_passphrase = false;
    }

    /// True when a skipped prompt can still be brought back.
    pub(super) fn imported_prompt_skipped(&self) -> bool {
        self.imported_passwords.dismissed && !self.imported_passwords.locked.is_empty()
    }

    /// Asks for the passphrase set in SecureCRT, when its passwords will not open without one.
    pub(super) fn imported_passphrase_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        if self.unlock.is_some() || !prompt_wanted(&self.imported_passwords) {
            self.imported_passwords.keyboard = false;
            return;
        }
        let state = &mut self.imported_passwords;
        let checking = state.checking > 0;
        let count = if checking {
            state.checking
        } else {
            state.locked.len()
        };
        let mut decision = None;
        let input_id = egui::Id::unique("linecon-import-passphrase-input");
        // Whether the field had the keyboard on the last frame. egui takes focus away from a
        // field on Esc before the frame is drawn, so this has to be remembered. Esc is for the
        // prompt only then. A menu or the palette closing on that Esc owned it, not the prompt.
        let had_keyboard = state.keyboard;
        super::overlays::window_dialog(ctx, egui::Id::unique("linecon-import-passphrase"))
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(400.0);
                        let title = ui
                            .label(RichText::new("SecureCRT configuration passphrase").size(15.0));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(protected_text(count, state.file.as_deref()))
                                .color(chrome.muted),
                        );
                        ui.add_space(8.0);
                        let input = secret_edit(ui, &mut state.passphrase, input_id, !checking)
                            .labelled_by(title.id);
                        // Take the keyboard only when nothing else has it, so a menu or the
                        // palette opened over the prompt keeps its own Esc and Enter.
                        if !checking && ctx.memory(|m| m.focused().is_none()) {
                            input.request_focus();
                        }
                        if input.changed() {
                            state.wrong_passphrase = false;
                        }
                        state.keyboard = input.has_focus();
                        let typed = !state.passphrase.is_empty();
                        if state.wrong_passphrase && !checking {
                            ui.label(
                                RichText::new("\u{26a0} That passphrase does not open them.")
                                    .color(chrome.danger),
                            );
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if checking {
                                ui.spinner();
                                ui.label(
                                    RichText::new(format!(
                                        "Checking {}\u{2026}",
                                        transfer::counted(count, "password")
                                    ))
                                    .color(chrome.muted),
                                );
                            }
                            let decrypt =
                                ui.add_enabled(typed && !checking, chrome.main_button("Decrypt"));
                            crate::style::mark_main(ui, &decrypt);
                            if decrypt.clicked()
                                || (typed
                                    && !checking
                                    && input.lost_focus()
                                    && ui.input(|i| i.key_pressed(Key::Enter)))
                            {
                                decision = Some(true);
                            }
                            let skip = ui.add_enabled(!checking, egui::Button::new("Skip"));
                            if skip.clicked()
                                || (!checking
                                    && had_keyboard
                                    && ui.input(|i| i.key_pressed(Key::Escape)))
                            {
                                decision = Some(false);
                            }
                        });
                    });
            });
        match decision {
            Some(true) => {
                let locked = std::mem::take(&mut state.locked);
                let passphrase = std::mem::take(&mut state.passphrase);
                state.tried_passphrase = true;
                state.wrong_passphrase = false;
                state.checking = locked.len();
                self.decrypt_imported_passwords(locked, passphrase);
            }
            Some(false) => {
                state.dismissed = true;
                state.passphrase = Zeroizing::new(String::new());
                state.wrong_passphrase = false;
                state.tried_passphrase = false;
                self.info = Some(unsaved_notice(count, "skipped"));
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_password_reads_in_the_singular() {
        assert_eq!(
            unsaved_notice(1, "skipped"),
            "1 imported password was skipped. That session will ask."
        );
        assert_eq!(
            unsaved_notice(1, "not saved"),
            "1 imported password was not saved. That session will ask."
        );
        assert_eq!(saved_notice(1), "Saved 1 imported password.");
        assert_eq!(saved_notice(2), "Saved 2 imported passwords.");
    }
}
