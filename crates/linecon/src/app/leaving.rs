//! Quitting, or restarting after an update, once every change is saved. The window keeps
//! drawing meanwhile, since the drive or the password store can take long to answer.

use super::*;
use std::sync::mpsc;

/// A save that takes no longer than this is not worth a message.
const SHOW_AFTER: Duration = Duration::from_millis(500);

/// What the program was about to do when it found changes that are not saved yet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Leave {
    Quit,
    Restart,
}

impl Leave {
    fn verb(self) -> &'static str {
        match self {
            Self::Quit => "quits",
            Self::Restart => "restarts",
        }
    }

    pub(super) fn anyway(self) -> &'static str {
        match self {
            Self::Quit => "Quit anyway",
            Self::Restart => "Restart anyway",
        }
    }
}

/// Waiting for the last changes to be saved before the program stops.
pub(super) struct Leaving {
    leave: Leave,
    since: Instant,
    /// Whether the settings have been sent to be saved since the wait began. Only a failure
    /// after that is asked about.
    tried: bool,
    /// The question whose Try again began this wait.
    again: Option<UnsavedAsk>,
    /// Whether a hidden window has been opened again for the dialog.
    brought_up: bool,
}

/// The question shown when leaving would lose changes that could not be written.
pub(super) struct UnsavedAsk {
    pub(super) leave: Leave,
    pub(super) copy_path: String,
    pub(super) note: Option<String>,
    /// A copy being written, and where to.
    copying: Option<(PathBuf, mpsc::Receiver<Result<(), String>>)>,
}

impl UnsavedAsk {
    fn new(leave: Leave) -> Self {
        let copy_path = directories::UserDirs::new()
            .map(|d| d.home_dir().to_path_buf())
            .unwrap_or_default()
            .join("linecon0-settings.toml")
            .display()
            .to_string();
        Self {
            leave,
            copy_path,
            note: None,
            copying: None,
        }
    }

    pub(super) fn is_copying(&self) -> bool {
        self.copying.is_some()
    }

    /// Writes a copy of the settings on its own thread, since that place can be slow too.
    pub(super) fn save_copy(&mut self, config: &Config, repaint: Repaint) {
        let path = PathBuf::from(self.copy_path.trim());
        let text = match linecon_config::encode(config) {
            Ok(text) => text,
            Err(e) => {
                self.note = Some(format!("Could not save the copy: {e}."));
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        let to = path.clone();
        let started = std::thread::Builder::new()
            .name("settings-copy".into())
            .spawn(move || {
                let _ = tx.send(saver::write(&to, &text));
                repaint();
            });
        match started {
            Ok(_) => {
                self.note = Some(format!("Saving a copy to {}\u{2026}", path.display()));
                self.copying = Some((path, rx));
            }
            Err(e) => self.note = Some(format!("Could not save the copy: {e}.")),
        }
    }

    /// Takes in how the copy went.
    pub(super) fn check_copy(&mut self) {
        let Some((path, rx)) = &self.copying else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("the writer stopped".to_string()),
        };
        self.note = Some(match result {
            Ok(()) => format!("Saved a copy to {}.", path.display()),
            Err(e) => format!("Could not save the copy: {e}."),
        });
        self.copying = None;
    }
}

impl App {
    /// Whether everything is saved, so the program can stop now. When it is not, this starts
    /// saving and returns false, and the program leaves by itself once that is done.
    pub(super) fn can_leave(&mut self, leave: Leave) -> bool {
        self.leave_unsaved = false;
        match &mut self.leaving {
            Some(leaving) => leaving.leave = leave,
            None => {
                let again = self.unsaved.take();
                self.leaving = Some(Leaving {
                    leave,
                    since: Instant::now(),
                    tried: false,
                    again,
                    brought_up: false,
                });
            }
        }
        let saved = self.all_saved();
        if saved {
            self.leaving = None;
        }
        self.leaving_unanswered = !saved;
        saved
    }

    /// The question's Try again.
    pub(super) fn try_leaving_again(&mut self, mut ask: UnsavedAsk) {
        ask.note = Some("Still could not save.".to_string());
        self.leaving = Some(Leaving {
            leave: ask.leave,
            since: Instant::now(),
            tried: false,
            again: Some(ask),
            brought_up: false,
        });
        self.leaving_unanswered = true;
    }

    /// Leaves once everything is saved. Run every frame, and while the window is hidden.
    pub(super) fn continue_leaving(&mut self, ctx: &egui::Context) {
        if self.leaving.is_some() {
            if self.all_saved() {
                if let Some(leaving) = self.leaving.take() {
                    self.leaving_unanswered = false;
                    self.finish_leaving(ctx, leaving.leave);
                }
            } else if self.leaving.is_some() {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        self.show_the_wait(ctx);
    }

    /// Opens the main window, if it is hidden, once the wait has something to show there. That
    /// is its dialog, and then the question or the error that ended it.
    fn show_the_wait(&mut self, ctx: &egui::Context) {
        let shown = self.leaving_shown();
        let news = match &mut self.leaving {
            Some(leaving) => shown && !std::mem::replace(&mut leaving.brought_up, shown),
            None => std::mem::take(&mut self.leaving_unanswered),
        };
        if news {
            menus::show_again(ctx, egui::ViewportId::ROOT);
        }
    }

    /// Takes the wait one step further. A save that fails ends it with a question, and an
    /// export or a change to a colour scheme that fails ends it with the error.
    fn all_saved(&mut self) -> bool {
        self.check_saved();
        // Asked before the results are taken, so none can arrive in between unseen.
        let unfinished = self.file_jobs.unfinished();
        self.take_file_jobs();
        if self.leaving.is_none() {
            return false;
        }
        // The settings say which logins have a saved password, so those come first.
        if self.secrets.pending() || self.saver.in_flight() {
            return false;
        }
        if !self.dirty {
            return !unfinished;
        }
        let can_save = self.can_save();
        let Some(leaving) = &mut self.leaving else {
            return false;
        };
        if !can_save || (leaving.tried && self.last_failed_save.is_some()) {
            self.ask_about_unsaved();
        } else {
            // Not the first time round, this is a change made during the wait.
            leaving.tried = true;
            self.save_now_or_retry();
        }
        false
    }

    fn ask_about_unsaved(&mut self) {
        if let Some(leaving) = self.leaving.take() {
            let ask = leaving
                .again
                .unwrap_or_else(|| UnsavedAsk::new(leaving.leave));
            self.unsaved = Some(UnsavedAsk {
                leave: leaving.leave,
                ..ask
            });
        }
    }

    pub(super) fn finish_leaving(&mut self, ctx: &egui::Context, leave: Leave) {
        match leave {
            Leave::Quit => {
                self.quitting = true;
                // The main window, even when asked from another one: closing it quits.
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            }
            Leave::Restart => self.restart_after_update(ctx),
        }
    }

    /// Stops without the changes that are not saved, because the person said so.
    pub(super) fn leave_anyway(&mut self, ctx: &egui::Context, leave: Leave) {
        self.leave_unsaved = true;
        self.finish_leaving(ctx, leave);
    }

    /// Whether the wait to quit has gone on for long enough to show its dialog.
    pub(super) fn leaving_shown(&self) -> bool {
        self.leaving
            .as_ref()
            .is_some_and(|leaving| leaving.since.elapsed() >= SHOW_AFTER)
    }

    pub(super) fn leaving_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(leaving) = self.leaving.as_ref().filter(|_| self.leaving_shown()) else {
            return;
        };
        let leave = leaving.leave;
        let waiting_for = if self.secrets.pending() {
            "Waiting for the saved passwords to be stored.".to_string()
        } else if let (false, Some(file)) = (
            self.dirty || self.saver.in_flight(),
            self.file_jobs.export_under_way(),
        ) {
            format!("Waiting for the export to {} to finish.", file.display())
        } else if let (false, Some((name, change))) =
            (self.dirty || self.saver.in_flight(), &self.theme_change)
        {
            format!(
                "Waiting for the colour scheme {name} to be {}.",
                change.done()
            )
        } else {
            let file = self.location.config_file();
            format!("Waiting for {} to be written.", file.display())
        };
        // Read first: the modal takes Escape for itself.
        let mut stay = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut anyway = false;
        window_dialog(ctx, egui::Id::unique("linecon-leaving")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new("Saving your changes").size(15.0));
            ui.add_space(4.0);
            ui.label(RichText::new(waiting_for).color(chrome.muted));
            let then = format!("linecon0 {} when that is done.", leave.verb());
            ui.label(RichText::new(then).color(chrome.muted));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let cancel = ui.button("Cancel");
                if ui.memory(|m| m.focused().is_none()) {
                    cancel.request_focus();
                }
                stay |= cancel.clicked();
                let quit = egui::Button::new(RichText::new(leave.anyway()).color(chrome.danger));
                anyway = ui.add(quit).clicked();
            });
        });
        if stay {
            self.leaving = None;
        } else if anyway {
            self.leaving = None;
            self.leave_anyway(ctx, leave);
        }
    }
}
