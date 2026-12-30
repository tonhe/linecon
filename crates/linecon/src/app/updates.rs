//! Finding and installing new releases.

use super::*;

/// Where updating has got to. Work happens on a thread, reported through `update_rx`.
pub(super) enum UpdateState {
    Idle,
    Checking,
    Offered(update::Offer),
    Installing(update::Offer),
    Installed(update::Offer),
    /// Installed, with the card put away until the user asks for it again.
    Waiting(update::Offer),
    /// The install did not work. The card stays up so the user can try again.
    Failed(update::Offer, String),
}

/// An answer to the update notice.
#[derive(Clone)]
pub(super) enum UpdateChoice {
    Automatic(bool),
    Install(update::Offer),
    /// Opens the release page. The card stays when `close` is false.
    OpenPage {
        page: String,
        close: bool,
    },
    /// Opens the release notes for this version and leaves the card open.
    WhatsNew {
        version: String,
        page: String,
    },
    /// Startup checks stop offering this version.
    Skip(String),
    Dismiss,
    Restart,
    /// Puts the install card away while the download carries on.
    Hide,
    /// Stops the install before it replaces anything.
    Cancel,
}

/// How a button on the update notice is drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Weight {
    /// The usual choice, in the accent colour. One per notice.
    Main,
    Plain,
    /// A fallback, drawn as a link.
    Quiet,
}

pub(super) enum UpdateEvent {
    Checked {
        manual: bool,
        result: Result<Option<update::Offer>, String>,
    },
    /// How far an install has got. More follow.
    Progress(update::Progress),
    Installed(Result<(), String>),
}

/// A size in bytes as people read it on a download.
fn megabytes(bytes: u64) -> String {
    if bytes < 1_000_000 {
        format!("{} KB", bytes.div_ceil(1000))
    } else {
        format!("{} MB", (bytes + 500_000) / 1_000_000)
    }
}

/// What the program-wide settings are called where the user finds them.
const SETTINGS_PLACE: &str = if cfg!(target_os = "macos") {
    "Preferences"
} else {
    "Global settings"
};

/// How long the "Updated to" notice stays when nobody closes it.
const UPDATED_NOTICE_FOR: std::time::Duration = std::time::Duration::from_secs(20);

impl App {
    /// The version just updated to, while the notice saying so should show: the first start
    /// of a version newer than the one that ran here last. Development builds never say it.
    fn updated_to(&self) -> Option<&str> {
        if self.updated_closed {
            return None;
        }
        let last = update::Version::parse(self.last_run_version.as_deref()?)?;
        let now = update::Version::parse(&self.running_version)?;
        (now > last).then_some(&*self.running_version)
    }

    /// Looks for an update on a thread, unless something is already under way.
    pub(super) fn start_update_check(&mut self, manual: bool) {
        let Some(key) = self.update_key else { return };
        // The update is already here: show how to finish it rather than look again.
        if let UpdateState::Waiting(offer) = &self.update_state {
            if manual {
                self.update_state = UpdateState::Installed(offer.clone());
            }
            return;
        }
        // Asking again brings a hidden install card back. A cancelled one stays away.
        let cancelled = self.update_cancel.load(std::sync::atomic::Ordering::SeqCst);
        if manual && !cancelled && matches!(self.update_state, UpdateState::Installing(_)) {
            self.update_hidden = false;
        }
        if !matches!(self.update_state, UpdateState::Idle) {
            return;
        }
        self.update_state = UpdateState::Checking;
        if manual {
            self.info = Some("Looking for updates…".to_string());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let result = update::check_github(&key);
            let _ = tx.send(UpdateEvent::Checked { manual, result });
            if let Some(repaint) = repaint {
                repaint();
            }
        });
    }

    pub(super) fn start_update_install(&mut self, offer: update::Offer) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let repaint = self.repaint.clone();
        self.update_state = UpdateState::Installing(offer.clone());
        self.update_progress = None;
        self.update_hidden = false;
        self.update_cancel = Default::default();
        let cancel = self.update_cancel.clone();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let progress_repaint = repaint.clone();
            let mut report = move |progress| {
                let _ = progress_tx.send(UpdateEvent::Progress(progress));
                if let Some(repaint) = &progress_repaint {
                    repaint();
                }
            };
            let mut watch = update::Watch {
                cancel: &cancel,
                progress: &mut report,
            };
            let result = update::program_path()
                .map_err(|e| e.to_string())
                .and_then(|exe| update::install_watched(&offer, &exe, &mut watch));
            let _ = tx.send(UpdateEvent::Installed(result));
            if let Some(repaint) = repaint {
                repaint();
            }
        });
    }

    pub(super) fn poll_updates(&mut self) {
        if self.update_key.is_none() {
            return;
        }
        if !self.update_started && self.config.update_checks == Some(true) {
            self.update_started = true;
            self.start_update_check(false);
        }
        #[cfg(test)]
        if self.update_results_paused {
            return;
        }
        while let Some(event) = self.update_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            if let UpdateEvent::Progress(progress) = event {
                self.update_progress = Some(progress);
                continue;
            }
            self.update_rx = None;
            self.finish_update_step(event);
            return;
        }
    }

    pub(super) fn finish_update_step(&mut self, event: UpdateEvent) {
        let state = std::mem::replace(&mut self.update_state, UpdateState::Idle);
        match event {
            UpdateEvent::Checked { manual, result } => match result {
                // A version the user skipped waits for them to ask.
                Ok(Some(offer))
                    if !manual
                        && self.config.skipped_update.as_deref() == Some(&*offer.version) => {}
                Ok(Some(offer)) => {
                    if manual {
                        self.info = None;
                    }
                    self.update_state = UpdateState::Offered(offer);
                }
                Ok(None) if manual => {
                    self.info = Some(format!(
                        "linecon0 {} is the latest version.",
                        linecon_engine::VERSION
                    ));
                }
                // A startup check stays quiet: being offline is not the user's problem.
                Ok(None) => {}
                // A release that fails its signature is never quiet, though.
                Err(e) if manual || update::is_refusal(&e) => {
                    self.info = None;
                    self.error = Some(if update::is_refusal(&e) {
                        format!("An update was refused and nothing was changed: {e}.")
                    } else {
                        e
                    });
                }
                Err(_) => {}
            },
            UpdateEvent::Progress(progress) => {
                self.update_state = state;
                self.update_progress = Some(progress);
            }
            UpdateEvent::Installed(Ok(())) => {
                if let UpdateState::Installing(offer) = state {
                    self.update_state = UpdateState::Installed(offer);
                }
            }
            // Asked for, so not a failure. The offer comes back at the next check.
            UpdateEvent::Installed(Err(e)) if e == update::CANCELLED => {}
            UpdateEvent::Installed(Err(e)) => match state {
                UpdateState::Installing(offer) => {
                    let reason = e.trim().trim_end_matches('.');
                    let message = format!(
                        "linecon0 {} could not be installed: {reason}. Nothing was changed.",
                        offer.version
                    );
                    self.update_state = UpdateState::Failed(offer, message);
                }
                _ => self.error = Some(e),
            },
        }
    }

    /// Whether an installed update waits behind the "Restart to Update" marker.
    pub(super) fn update_waiting(&self) -> bool {
        matches!(self.update_state, UpdateState::Waiting(_))
    }

    /// What the update notice says, or `None` when there is nothing to show.
    fn update_notice(&self) -> Option<(String, String)> {
        self.update_key?;
        let closes = match self.panes.len() {
            0 => String::new(),
            1 => " Restarting closes your 1 open session.".to_string(),
            n => format!(" Restarting closes your {n} open sessions."),
        };
        if self.config.update_checks.is_none() {
            return Some((
                "Check for updates automatically?".to_string(),
                format!(
                    "linecon0 can ask GitHub for new releases when it starts. GitHub sees your IP \
                 address and this version number, and nothing else is sent. Nothing installs \
                 without you choosing to. You can change this later in {SETTINGS_PLACE}."
                ),
            ));
        }
        Some(match &self.update_state {
            UpdateState::Offered(offer) if offer.can_install => (
                format!("linecon0 {} is available", offer.version),
                format!(
                    "You are on {}. It is checked against a signature before it \
                     replaces anything.",
                    linecon_engine::VERSION
                ),
            ),
            UpdateState::Offered(offer) if offer.winget => (
                format!("linecon0 {} is available", offer.version),
                format!(
                    "You are on {}. winget installed this copy, so run \
                     `winget upgrade tonhe.linecon0` to update it. winget can take a few days to \
                     have it.",
                    linecon_engine::VERSION
                ),
            ),
            UpdateState::Offered(offer) => (
                format!("linecon0 {} is available", offer.version),
                "This one has to be installed by hand from the download page.".to_string(),
            ),
            UpdateState::Installing(_) if self.update_hidden => return None,
            UpdateState::Installing(offer) => {
                let step = match self.update_progress {
                    None => "Downloading".to_string(),
                    Some(update::Progress::Downloading {
                        done,
                        total: Some(total),
                    }) => format!("{} of {}", megabytes(done), megabytes(total)),
                    Some(update::Progress::Downloading { done, total: None }) => {
                        format!("{} downloaded", megabytes(done))
                    }
                    Some(update::Progress::Verifying) => "Verifying".to_string(),
                };
                (
                    format!("Installing linecon0 {}", offer.version),
                    format!("{step}. Your sessions keep running."),
                )
            }
            UpdateState::Installed(offer) => (
                format!("linecon0 {} is ready", offer.version),
                format!("It starts the next time you open linecon0.{closes}"),
            ),
            UpdateState::Failed(offer, message) => (
                format!("linecon0 {} was not installed", offer.version),
                message.clone(),
            ),
            // Quieter than any of the above, so it waits behind them.
            _ => (
                format!("Updated to linecon0 {}", self.updated_to()?),
                String::new(),
            ),
        })
    }

    /// The buttons the update notice offers, in reading order, with how each is drawn.
    pub(super) fn update_choices(&self) -> Vec<(&'static str, UpdateChoice, Weight)> {
        use Weight::{Main, Plain, Quiet};
        if self.config.update_checks.is_none() {
            return vec![
                ("Check automatically", UpdateChoice::Automatic(true), Main),
                ("Don't check", UpdateChoice::Automatic(false), Plain),
            ];
        }
        match &self.update_state {
            UpdateState::Offered(offer) => {
                // While Update is on offer the page is only a look, so the card stays.
                let page = UpdateChoice::OpenPage {
                    page: offer.page.clone(),
                    close: !offer.can_install,
                };
                let notes = UpdateChoice::WhatsNew {
                    version: offer.version.clone(),
                    page: offer.page.clone(),
                };
                let mut choices = Vec::new();
                if offer.winget {
                    // The download page would only lead to a second copy.
                    choices.push(("What's new", notes, Quiet));
                } else if offer.can_install {
                    choices.push(("Update", UpdateChoice::Install(offer.clone()), Main));
                    choices.push(("What's new", notes, Quiet));
                    choices.push(("Open download page", page, Quiet));
                } else {
                    choices.push(("Open download page", page, Main));
                    choices.push(("What's new", notes, Quiet));
                }
                choices.push((
                    "Skip this version",
                    UpdateChoice::Skip(offer.version.clone()),
                    Plain,
                ));
                choices.push(("Later", UpdateChoice::Dismiss, Plain));
                choices
            }
            UpdateState::Installing(_) => vec![
                ("Hide", UpdateChoice::Hide, Plain),
                ("Cancel", UpdateChoice::Cancel, Plain),
            ],
            UpdateState::Installed(_) => vec![
                ("Restart now", UpdateChoice::Restart, Main),
                ("Later", UpdateChoice::Dismiss, Plain),
            ],
            UpdateState::Failed(offer, _) => vec![
                ("Try again", UpdateChoice::Install(offer.clone()), Main),
                (
                    "Open download page",
                    UpdateChoice::OpenPage {
                        page: offer.page.clone(),
                        close: true,
                    },
                    Plain,
                ),
                ("Close", UpdateChoice::Dismiss, Plain),
            ],
            _ => match self.updated_to() {
                Some(version) => vec![
                    (
                        "What's new",
                        UpdateChoice::WhatsNew {
                            version: version.to_string(),
                            page: update::notes_page(version),
                        },
                        Quiet,
                    ),
                    ("Close", UpdateChoice::Dismiss, Plain),
                ],
                None => Vec::new(),
            },
        }
    }

    /// What the palette calls each of the notice's choices, in the same order, or nothing
    /// when no notice shows.
    pub(super) fn update_palette_names(&self) -> Vec<String> {
        if self.update_notice().is_none() {
            return Vec::new();
        }
        self.update_choices()
            .into_iter()
            .map(|(label, choice, _)| match choice {
                UpdateChoice::Automatic(true) => "Updates: check automatically".to_string(),
                UpdateChoice::Automatic(false) => "Updates: don't check".to_string(),
                UpdateChoice::Install(offer) => format!("Update to linecon0 {}", offer.version),
                UpdateChoice::OpenPage { .. } => "Open the download page".to_string(),
                UpdateChoice::WhatsNew { version, .. } => {
                    format!("Updates: what's new in linecon0 {version}")
                }
                UpdateChoice::Skip(version) => format!("Updates: skip linecon0 {version}"),
                UpdateChoice::Restart => "Restart to finish updating".to_string(),
                UpdateChoice::Dismiss => format!("Updates: {}", label.to_lowercase()),
                UpdateChoice::Hide => "Updates: hide the download".to_string(),
                UpdateChoice::Cancel => "Updates: cancel the update".to_string(),
            })
            .collect()
    }

    /// The first-run question and the update offer, as a strip across the top of the
    /// window in front, which pushes the terminal down rather than covering its output.
    /// They never take the keyboard, which may be in the middle of a session with a device:
    /// the palette lists their choices instead.
    pub(super) fn update_bar(&mut self, ui: &mut Ui, chrome: &Chrome) {
        if self.drawing != self.front() {
            return;
        }
        let Some((title, body)) = self.update_notice() else {
            return;
        };
        // The "Updated to" notice needs no answer and goes after a while.
        let quiet = matches!(
            self.update_state,
            UpdateState::Idle | UpdateState::Checking | UpdateState::Waiting(_)
        ) && self.config.update_checks.is_some();
        if quiet {
            let shown = *self
                .updated_shown
                .get_or_insert_with(std::time::Instant::now);
            let left = UPDATED_NOTICE_FOR.saturating_sub(shown.elapsed());
            if left.is_zero() {
                self.updated_closed = true;
                return;
            }
            ui.ctx().request_repaint_after(left);
        }
        let choices = self.update_choices();
        let installing = matches!(self.update_state, UpdateState::Installing(_))
            && self.config.update_checks.is_some();
        let mut choice = None;
        Panel::top(("linecon-update", self.drawing))
            .frame(
                Frame::new()
                    .fill(chrome.raised)
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| {
                // Named by its title, so a screen reader can say what the strip is.
                ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
                    node.set_role(egui::accesskit::Role::Region);
                    node.set_label(title.clone());
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    // Right to left, so the last button goes in first.
                    for (label, pick, weight) in choices.iter().rev() {
                        let clicked = match weight {
                            Weight::Main => ui.add(chrome.main_button(label)).clicked(),
                            Weight::Plain => ui.button(*label).clicked(),
                            Weight::Quiet => ui.link(*label).clicked(),
                        };
                        if clicked {
                            choice = Some(pick.clone());
                        }
                    }
                    if installing {
                        match self.update_progress {
                            Some(update::Progress::Downloading {
                                done,
                                total: Some(total),
                            }) if total > 0 => {
                                let part = done as f32 / total as f32;
                                ui.add(egui::ProgressBar::new(part).desired_width(160.0));
                            }
                            _ => {
                                ui.spinner();
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::top_down(Align::Min), |ui| {
                        ui.label(RichText::new(&title).strong());
                        if !body.is_empty() {
                            ui.label(RichText::new(&body).color(chrome.muted));
                        }
                    });
                });
            });
        if let Some(choice) = choice {
            let ctx = ui.ctx().clone();
            self.run_update_choice(&ctx, choice);
        }
    }

    pub(super) fn run_update_choice(&mut self, ctx: &egui::Context, choice: UpdateChoice) {
        match choice {
            UpdateChoice::Automatic(on) => {
                self.config.update_checks = Some(on);
                self.dirty = true;
            }
            UpdateChoice::Install(offer) => self.start_update_install(offer),
            UpdateChoice::OpenPage { page, close } => {
                ctx.open_url(egui::OpenUrl::new_tab(page));
                if close {
                    self.update_state = UpdateState::Idle;
                }
            }
            UpdateChoice::WhatsNew { page, .. } => ctx.open_url(egui::OpenUrl::new_tab(page)),
            UpdateChoice::Skip(version) => {
                self.config.skipped_update = Some(version);
                self.dirty = true;
                self.update_state = UpdateState::Idle;
            }
            UpdateChoice::Dismiss => {
                let state = std::mem::replace(&mut self.update_state, UpdateState::Idle);
                match state {
                    UpdateState::Installed(offer) => {
                        self.update_state = UpdateState::Waiting(offer);
                    }
                    UpdateState::Offered(_) | UpdateState::Failed(..) => {}
                    // Nothing else has a card, so this closed the "Updated to" notice. A
                    // check under way carries on.
                    other => {
                        self.update_state = other;
                        self.updated_closed = true;
                    }
                }
            }
            UpdateChoice::Hide => self.update_hidden = true,
            UpdateChoice::Cancel => {
                // The thread stops at its next chunk and reports back, and only then does
                // the state go back to idle. Should it already be past the last point it
                // can stop, the "is ready" card says so.
                self.update_cancel
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                self.update_hidden = true;
            }
            UpdateChoice::Restart => {
                // The new copy reads the file as soon as it starts.
                let saved = self.can_leave(overlays::Leave::Restart);
                if saved {
                    self.restart_after_update(ctx);
                }
            }
        }
    }
}
