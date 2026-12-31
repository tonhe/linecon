//! The palette and the questions that sit above everything else.

use super::transfer::PendingImport;
use super::*;

/// What the palette says beside a theme: whether it is light or dark.
fn theme_kind(theme: &crate::themes::Theme) -> String {
    if theme.light { "Light" } else { "Dark" }.to_string()
}

/// Another name a command goes by, which the palette also searches: Global settings was
/// Preferences in the menus.
fn also_known_as(command: &Command) -> &'static str {
    match command {
        Command::GlobalSettings => "preferences",
        _ => "",
    }
}

pub(super) struct PaletteItem {
    pub(super) label: String,
    pub(super) hint: String,
    /// For a session: its folders and then where it connects, so a long row can be cut
    /// from the left of the folders. Empty for a command.
    pub(super) path: String,
    pub(super) place: String,
    /// For a theme: its colours, drawn at the start of the row.
    pub(super) swatch: Option<[crate::themes::Rgb8; 6]>,
    pub(super) command: Command,
}

#[derive(Default)]
pub(super) struct Unlock {
    pub(super) passphrase: Zeroizing<String>,
    /// The passphrase typed a second time, asked for only when choosing a new one.
    pub(super) repeat: Zeroizing<String>,
    pub(super) error: Option<String>,
    /// Why the question appeared, and what Skip does. Empty falls back to a general line.
    pub(super) why: String,
    pub(super) skip_note: String,
    pub(super) then_open: Option<Id>,
    /// Asking whether to start again with no saved passwords.
    pub(super) confirm_reset: bool,
    /// Whether the passphrase field has been given the keyboard.
    pub(super) shown: bool,
    /// A secret waiting to be stored once the vault is open.
    pub(super) then_save: Option<ThenSave>,
    /// A saved secret waiting to be removed once the vault is open.
    pub(super) then_forget: Option<ThenForget>,
    /// Whether a passphrase is being chosen for a file that isn't there yet. Nothing until
    /// that is known.
    pub(super) is_new: Option<bool>,
    /// The answer to that on its way.
    pub(super) asking:
        Option<std::sync::mpsc::Receiver<Result<bool, linecon_config::secrets::SecretError>>>,
    /// The drive gave an error instead, and `error` says which.
    pub(super) look_failed: bool,
    /// The file being moved out of the way, to start again.
    pub(super) removing: bool,
    /// That worked, so the question goes away.
    pub(super) removed: bool,
    /// The vault file being opened. Deriving its key takes a deliberate second or so.
    pub(super) opening: Option<
        std::sync::mpsc::Receiver<
            Result<linecon_config::secrets::EncryptedFile, linecon_config::secrets::SecretError>,
        >,
    >,
}

/// A secret for a login, held until the vault is open: the login, the secret, and the pane
/// that should use it on reconnect.
pub(super) enum ThenSave {
    Password(Id, Zeroizing<String>, Option<PaneId>),
    KeyPassphrase(Id, Zeroizing<String>, Option<PaneId>),
}

/// A login's saved secret the user asked to forget while the vault was locked.
#[derive(Clone, Copy)]
pub(super) enum ThenForget {
    Password(Id),
    KeyPassphrase(Id),
}

/// The change passphrase dialog: the current passphrase, then the new one twice.
#[derive(Default)]
pub(super) struct ChangePassphrase {
    pub(super) current: Zeroizing<String>,
    pub(super) new: Zeroizing<String>,
    pub(super) repeat: Zeroizing<String>,
    pub(super) error: Option<String>,
    pub(super) focused: bool,
    /// The current passphrase being checked and the new key derived, both slow on purpose.
    pub(super) working: Option<
        std::sync::mpsc::Receiver<
            Result<
                (
                    linecon_config::secrets::EncryptedFile,
                    linecon_config::secrets::NewPassphrase,
                ),
                linecon_config::secrets::SecretError,
            >,
        >,
    >,
    /// The new passphrase being written to the file.
    pub(super) applying: bool,
    pub(super) done: bool,
}

const LOOKING_FOR_FILE: &str = "Looking for the saved passwords file\u{2026}";

/// What the unlock prompt says when opening the saved passwords fails.
pub(crate) fn unlock_error_text(e: &linecon_config::secrets::SecretError) -> String {
    use linecon_config::secrets::SecretError;
    match e {
        SecretError::BadPassphrase => "That passphrase is not right. Try again.".to_string(),
        SecretError::Corrupt(_) => {
            "The saved passwords file is damaged, so it cannot be opened.".to_string()
        }
        SecretError::Io(e) => format!("Could not read the saved passwords file: {e}."),
        SecretError::Unavailable(why) => format!("Saved passwords are not available: {why}."),
    }
}

impl Unlock {
    pub(super) fn because(why: impl Into<String>, skip_note: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            skip_note: skip_note.into(),
            ..Default::default()
        }
    }
}

fn menus_bottom_id() -> egui::Id {
    egui::Id::unique("linecon-menus-bottom")
}

/// Notes where the menu bar ends, for the dialogs that must stay clear of it. Not called on
/// macOS, where the menus are the system's own.
pub(super) fn set_menus_bottom(ctx: &egui::Context, bottom: f32) {
    ctx.data_mut(|d| d.insert_temp(menus_bottom_id(), bottom));
}

/// What is below the menu bar: the room a dialog for the whole window is centred in.
pub(super) fn below_menus(ctx: &egui::Context) -> egui::Rect {
    let screen = ctx.content_rect();
    let bottom = ctx.data(|d| d.get_temp::<f32>(menus_bottom_id()));
    screen.with_min_y(
        bottom
            .unwrap_or(screen.top())
            .clamp(screen.top(), screen.bottom()),
    )
}

/// A dialog that asks something. A key held down since before it opened must not answer it.
pub(super) fn window_dialog(ctx: &egui::Context, id: egui::Id) -> egui::Modal {
    ctx.input_mut(|i| {
        i.events.retain(|event| {
            !matches!(
                event,
                egui::Event::Key {
                    key: Key::Enter | Key::Space,
                    pressed: true,
                    repeat: true,
                    ..
                }
            )
        });
    });
    cover_window(ctx);
    window_sheet(ctx, id)
}

/// Notes that this frame has something over the window which takes the keyboard and gives it
/// back on closing.
fn cover_window(ctx: &egui::Context) {
    let asking = asking_id(ctx.viewport_id());
    ctx.data_mut(|d| d.insert_temp(asking, true));
}

fn asking_id(window: egui::ViewportId) -> egui::Id {
    egui::Id::unique(("linecon-dialog-drawn", window))
}

/// What a dialog or the palette takes the keyboard from in one window.
#[derive(Default)]
pub(super) struct UnderDialog {
    /// The control that had the keyboard, if it wasn't a terminal, and the terminal in front,
    /// before the dialog opened.
    control: Option<egui::Id>,
    pane: Option<PaneId>,
    /// A dialog or the palette is up, or egui still has a closed dialog in front.
    covered: bool,
}

impl UnderDialog {
    /// A session has taken the keyboard, so no control gets it back.
    pub(super) fn forget_control(&mut self) {
        self.control = None;
    }
}

/// A dialog for the whole window: centred in what is below the menu bar, never over it, with
/// the window dimmed behind it. Held keys repeat in it, as they must where text is typed, so
/// use `window_dialog` for one that asks something.
pub(super) fn window_sheet(ctx: &egui::Context, id: egui::Id) -> egui::Modal {
    // An anchored area is placed within the rectangle it is kept to.
    let area = egui::Modal::default_area(id)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .constrain_to(below_menus(ctx));
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<egui::Id>>(shown_dialogs_id())
            .push(id);
    });
    egui::Modal::new(id).area(area)
}

fn shown_dialogs_id() -> egui::Id {
    menus_bottom_id().with("shown dialogs")
}

/// A dialog is placed by its size in the pass before, so one that grows or shrinks would
/// show for a frame off centre and then jump. Such a pass is drawn again instead.
pub(super) fn settle_window_dialogs(ctx: &egui::Context) {
    let shown = ctx.data_mut(|d| d.remove_temp::<Vec<egui::Id>>(shown_dialogs_id()));
    let room = below_menus(ctx);
    for id in shown.unwrap_or_default() {
        let Some(rect) = ctx.memory(|m| m.area_rect(id)) else {
            continue;
        };
        let fits = rect.width() <= room.width() && rect.height() <= room.height();
        if fits && (rect.center() - room.center()).length() > 0.5 {
            ctx.request_discard("a dialog changed size");
        }
    }
}

impl App {
    /// Gives the keyboard back to the control that had it before a dialog or the palette
    /// opened, once it has closed. Called as a window's frame starts, before anything is drawn in it.
    ///
    /// The keyboard stays where the dialog's answer put it: on another control, or in a
    /// terminal that has come to the front.
    pub(super) fn keep_focus_under_dialogs(&mut self, ctx: &egui::Context) {
        let window = ctx.viewport_id();
        let drawn = ctx.data_mut(|d| d.remove_temp::<bool>(asking_id(window)));
        let pane = self.focused_pane();
        let focused = ctx.memory(|m| m.focused());
        let on_terminal = self.terminal_has_keyboard(ctx);
        // What a menu or the palette has focused is not what to go back to. The settings
        // sheet gives the keyboard back itself.
        let passing =
            self.menu_keys_active() || self.palette.is_some() || egui::Popup::is_any_open(ctx);
        let sheet = self.sheet_open;
        let moved = self.claim_keyboard.is_some() || sheet;
        let under = self.under_dialog.entry(window).or_default();
        if drawn.is_some() || under.covered {
            // egui keeps a closed dialog in front for one more frame, and nothing under it can
            // have the keyboard until then.
            under.covered = drawn.is_some() || ctx.memory(|m| m.top_modal_layer()).is_some();
            let elsewhere = drawn.is_none()
                && (ctx.input(|i| i.pointer.any_pressed())
                    || (!under.covered && focused.is_some()));
            if moved || elsewhere || pane != under.pane {
                under.control = None;
            }
            if under.covered {
                return;
            }
            let back = under.control.filter(|c| ctx.read_response(*c).is_some());
            if let Some(control) = back {
                ctx.memory_mut(|m| m.request_focus(control));
                if window == egui::ViewportId::ROOT {
                    // Not a move to the field, which would select what is in it.
                    self.last_focus = Some(control);
                }
                return;
            }
        }
        if !passing {
            under.control = focused.filter(|_| !sheet && !on_terminal);
            under.pane = pane;
        }
    }

    /// Whether a control is to get the keyboard back once the dialog in this window has
    /// closed. The terminal leaves the keyboard alone until then.
    pub(super) fn owes_keyboard(&self, ctx: &egui::Context) -> bool {
        self.under_dialog
            .get(&ctx.viewport_id())
            .is_some_and(|under| under.covered && under.control.is_some())
    }

    /// Called once a window's dialogs are drawn. With the last of them closed the keyboard is
    /// given back next frame, which nothing else may ask for.
    pub(super) fn settle_focus_under_dialogs(&self, ctx: &egui::Context) {
        let asking = asking_id(ctx.viewport_id());
        let drawn = ctx.data(|d| d.get_temp::<bool>(asking));
        if drawn.is_none() && self.owes_keyboard(ctx) {
            ctx.request_repaint();
        }
    }
}

/// The answer and Cancel of a yes-or-no question, at the right edge of the dialog in the
/// order the platform's users expect: the answer on the left and Cancel on the right on
/// Windows, Cancel on the left and the answer on the right on macOS and Linux. Cancel is the
/// main button, as every question asked this way is one where backing out is the safe choice.
pub(super) fn confirm_buttons(
    ui: &mut Ui,
    answer: egui::Button<'_>,
    cancel: &str,
    chrome: &Chrome,
) -> (egui::Response, egui::Response) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        // Added from the right edge inwards.
        if cfg!(windows) {
            let cancel = chrome.add_main_button(ui, cancel);
            (ui.add(answer), cancel)
        } else {
            let answer = ui.add(answer);
            (answer, chrome.add_main_button(ui, cancel))
        }
    })
    .inner
}

/// Only a live pane takes what is typed elsewhere. A pane at a login or other question is
/// left out, or a command would be typed into a password prompt. One still connecting would
/// hold what it is given and run it after login, long after it was typed. A disconnected one
/// sends nothing on, so it must not be counted.
pub(super) fn takes_broadcast(source: PaneId, id: PaneId, peer: &PaneEntry) -> bool {
    peer.broadcast
        && id != source
        && peer.pane.shared.pending.lock().unwrap().is_none()
        && *peer.pane.shared.status.lock().unwrap() == Status::Live
}

/// Whether the pane's session is down, so that what it is sent goes nowhere.
fn disconnected(entry: &PaneEntry) -> bool {
    matches!(entry.pane.status(), Status::Closed { .. })
}

impl App {
    fn is_connected(&self, id: PaneId) -> bool {
        self.panes
            .get(&id)
            .is_some_and(|e| matches!(e.pane.status(), Status::Live))
    }

    /// The panes a close would end: the tab holding `first`, or just the pane.
    fn panes_for(&self, ask: CloseAsk) -> Vec<PaneId> {
        match ask {
            CloseAsk::Quit => self.panes.keys().copied().collect(),
            CloseAsk::Pane(id) => vec![id],
            CloseAsk::Tab(first) => {
                let mut panes = Vec::new();
                for tab in self.windows.iter().flat_map(|w| &w.tabs) {
                    let mut found = Vec::new();
                    tab.layout.panes(&mut found);
                    if found.contains(&first) {
                        panes = found;
                    }
                }
                panes
            }
            CloseAsk::TabsAround { of, right_only } => self
                .tabs_around(of, right_only)
                .into_iter()
                .flatten()
                .collect(),
        }
    }

    /// The panes of each tab that `TabsAround` closes, tab by tab.
    fn tabs_around(&self, of: PaneId, right_only: bool) -> Vec<Vec<PaneId>> {
        let mut out = Vec::new();
        for window in &self.windows {
            let all: Vec<Vec<PaneId>> = window
                .tabs
                .iter()
                .map(|tab| {
                    let mut found = Vec::new();
                    tab.layout.panes(&mut found);
                    found
                })
                .collect();
            let Some(at) = all.iter().position(|panes| panes.contains(&of)) else {
                continue;
            };
            for (index, panes) in all.into_iter().enumerate() {
                if index != at && (!right_only || index > at) {
                    out.push(panes);
                }
            }
        }
        out
    }

    /// Closes at once when nothing connected would be lost, and asks first otherwise.
    pub(super) fn ask_to_close(&mut self, ctx: &egui::Context, ask: CloseAsk) {
        let connected = self
            .panes_for(ask)
            .into_iter()
            .filter(|id| self.is_connected(*id))
            .count();
        if connected == 0 || self.config.skip_close_confirm {
            self.do_close(ctx, ask);
        } else {
            self.close_ask = Some(ask);
        }
    }

    fn do_close(&mut self, ctx: &egui::Context, ask: CloseAsk) {
        match ask {
            CloseAsk::Quit => {
                if self.can_leave(Leave::Quit) {
                    self.finish_leaving(ctx, Leave::Quit);
                }
            }
            CloseAsk::Pane(id) => self.close_pane(id),
            CloseAsk::TabsAround { of, right_only } => {
                for tab in self.tabs_around(of, right_only) {
                    if let Some(first) = tab.first() {
                        self.remember_tab_holding(*first, false);
                    }
                    for id in tab {
                        self.close_pane(id);
                    }
                }
            }
            CloseAsk::Tab(first) => {
                self.remember_tab_holding(first, false);
                for id in self.panes_for(ask) {
                    self.close_pane(id);
                }
            }
        }
    }

    /// The window's own close button, Alt+F4 and the Dock's Quit all arrive as a close request.
    pub(super) fn window_close_request(&mut self, ctx: &egui::Context) {
        if self.quitting || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let connected = self
            .panes
            .keys()
            .filter(|id| self.is_connected(**id))
            .count();
        if connected > 0 && !self.config.skip_close_confirm {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_ask = Some(CloseAsk::Quit);
        } else if !self.can_leave(Leave::Quit) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    pub(super) fn close_ask_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(ask) = self.close_ask else {
            return;
        };
        let panes = self.panes_for(ask);
        let connected = panes.iter().filter(|id| self.is_connected(**id)).count();
        let sessions = |n: usize| {
            if n == 1 {
                "1 session is connected.".to_string()
            } else {
                format!("{n} sessions are connected.")
            }
        };
        let (question, answer) = match ask {
            CloseAsk::Quit => (format!("Quit linecon0? {}", sessions(connected)), "Quit"),
            CloseAsk::TabsAround { .. } => (
                format!("Close these tabs? {}", sessions(connected)),
                "Close",
            ),
            CloseAsk::Tab(_) if connected > 1 => {
                (format!("Close this tab? {}", sessions(connected)), "Close")
            }
            CloseAsk::Pane(_) | CloseAsk::Tab(_) => {
                let name = panes
                    .iter()
                    .find(|id| self.is_connected(**id))
                    .and_then(|id| self.panes.get(id))
                    .map(|e| e.pane.spec.name.clone())
                    .unwrap_or_default();
                (format!("Close {name}? The session is connected."), "Close")
            }
        };
        // Read first: the modal takes Escape for itself.
        let cancel_key = ctx.input(|i| i.key_pressed(Key::Escape));
        let skip_id = egui::Id::unique("linecon-close-skip");
        let mut skip = ctx.data(|d| d.get_temp::<bool>(skip_id)).unwrap_or(false);
        let mut confirmed = false;
        let mut cancelled = cancel_key;
        // The keyboard may still be in a terminal, which lets go of it while this is open.
        // A terminal had the keyboard when the question was asked.
        let from_terminal =
            ctx.memory(|m| m.focused().is_some()) && !self.other_widget_has_focus(ctx);
        window_dialog(ctx, egui::Id::unique("linecon-close-ask")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(RichText::new(question).size(15.0));
            ui.add_space(8.0);
            ui.checkbox(&mut skip, "Don't ask again");
            ui.label(
                RichText::new(
                    "Applies to quitting and to closing tabs and panes. Turn it back on in \
                     Settings, General.",
                )
                .size(12.0)
                .color(chrome.muted),
            );
            ui.add_space(8.0);
            let go = egui::Button::new(RichText::new(answer).color(chrome.danger));
            let (go, cancel) = confirm_buttons(ui, go, "Cancel", chrome);
            if go.clicked() {
                confirmed = true;
            }
            // Enter takes the harmless answer.
            if from_terminal || ui.memory(|m| m.focused().is_none()) {
                cancel.request_focus();
            }
            if cancel.clicked() {
                cancelled = true;
            }
        });
        ctx.data_mut(|d| d.insert_temp(skip_id, skip));
        if confirmed {
            if skip {
                self.config.skip_close_confirm = true;
                self.dirty = true;
            }
            self.close_ask = None;
            ctx.data_mut(|d| d.insert_temp(skip_id, false));
            self.do_close(ctx, ask);
        } else if cancelled {
            self.close_ask = None;
            ctx.data_mut(|d| d.insert_temp(skip_id, false));
        }
    }

    pub(super) fn palette_items(&self) -> Vec<PaletteItem> {
        let mut items = vec![];
        let mut add = |label: &str, hint: &str, command: Command| {
            items.push(PaletteItem {
                label: label.to_string(),
                hint: hint.to_string(),
                path: String::new(),
                place: String::new(),
                swatch: None,
                command,
            });
        };
        // An update notice takes no keys, so the palette is how the keyboard answers it.
        for (index, name) in self.update_palette_names().into_iter().enumerate() {
            add(&name, "", Command::AnswerUpdate(index));
        }
        add("Find or connect", &shortcut("K"), Command::FindConnection);
        add("New tab", &shortcut("T"), Command::NewTab);
        if self.reopen_offer_available() {
            add("Reopen last sessions", "", Command::ReopenLastSessions);
        }
        if !self.closed_tabs.is_empty() {
            add(
                "Reopen closed tab",
                &menus::Chord::CommandShift("T").text(),
                Command::ReopenClosedTab,
            );
        }
        add("Split right", &shortcut("D"), Command::SplitRight);
        add("Split down", &shortcut("E"), Command::SplitDown);
        add("Move pane to new tab", "", Command::MovePaneToNewTab);
        add("Close pane", &shortcut("W"), Command::ClosePane);
        add("Zoom pane", &shortcut("Z"), Command::ZoomPane);
        for (label, key, direction) in [
            ("left", "ArrowLeft", Direction::Left),
            ("right", "ArrowRight", Direction::Right),
            ("up", "ArrowUp", Direction::Up),
            ("down", "ArrowDown", Direction::Down),
        ] {
            add(
                &format!("Focus pane {label}"),
                &menus::Chord::CommandAlt(key).text(),
                Command::FocusPane(direction),
            );
        }
        add("Make panes equal", "", Command::MakePanesEqual);
        add(
            "Move divider right",
            &menus::Chord::AltShift("ArrowRight").text(),
            Command::MoveDivider(Direction::Right),
        );
        add(
            "Move divider left",
            &menus::Chord::AltShift("ArrowLeft").text(),
            Command::MoveDivider(Direction::Left),
        );
        add(
            "Move divider down",
            &menus::Chord::AltShift("ArrowDown").text(),
            Command::MoveDivider(Direction::Down),
        );
        add(
            "Move divider up",
            &menus::Chord::AltShift("ArrowUp").text(),
            Command::MoveDivider(Direction::Up),
        );
        add("Next tab", "Ctrl+Tab", Command::NextTab);
        add(
            "Previous tab",
            &menus::Chord::CtrlShift("Tab").text(),
            Command::PreviousTab,
        );
        add("Move tab left", &shortcut("PageUp"), Command::MoveTabLeft);
        add(
            "Move tab right",
            &shortcut("PageDown"),
            Command::MoveTabRight,
        );
        if self.tear_off_problem(self.current).is_none() {
            add("Move tab to new window", "", Command::MoveTabToNewWindow);
        }
        if !self.tabs().is_empty() {
            for (key, name) in self.move_targets(self.current) {
                add(
                    &format!("Move tab to window: {name}"),
                    "",
                    Command::MoveTabToWindow(key),
                );
            }
        }
        add("Session manager", &shortcut("O"), Command::SessionManager);
        if self.config.use_session_manager {
            add(
                "Use the sidebar instead of the session manager",
                "",
                Command::ToggleSessionManagerPreference,
            );
        } else {
            add("Toggle sidebar", &shortcut("B"), Command::ToggleSidebar);
            add("Focus sidebar", &shortcut("L"), Command::FocusSidebar);
            add(
                "Use the session manager instead of the sidebar",
                "removes the sidebar",
                Command::ToggleSessionManagerPreference,
            );
        }
        if self.update_key.is_some() {
            add("Check for updates", "", Command::CheckForUpdates);
            let toggle = if self.config.update_checks == Some(true) {
                "Stop checking for updates at startup"
            } else {
                "Check for updates at startup"
            };
            add(toggle, "", Command::ToggleUpdateChecks);
        }
        {
            let vault = self.vault.lock().unwrap();
            if vault.is_file_backed() && !vault.is_locked() {
                add(
                    "Lock saved passwords",
                    "connected sessions stay connected",
                    Command::LockPasswords,
                );
            }
        }
        add(
            "Find in scrollback (search)",
            &shortcut("F"),
            Command::Search,
        );
        add("Clear scrollback", "", Command::ClearScrollback);
        add(
            "Clear screen and scrollback",
            "",
            Command::ClearScreenAndScrollback,
        );
        add(
            "Reset terminal",
            &menus::Chord::CommandAlt("R").text(),
            Command::ResetTerminal,
        );
        add(
            "Bigger text",
            &menus::Chord::Command("Plus").text(),
            Command::BiggerText,
        );
        add(
            "Smaller text",
            &menus::Chord::Command("Minus").text(),
            Command::SmallerText,
        );
        add(
            "Reset text size",
            &menus::Chord::Command("0").text(),
            Command::ResetTextSize,
        );
        add("Reconnect", &shortcut("R"), Command::Reconnect);
        add("Disconnect", "", Command::Disconnect);
        let break_keys = shortcut("J");
        add("Send break", &break_keys, Command::SendBreak);
        add("File browser (SFTP)", &shortcut("S"), Command::ToggleFiles);
        add("Focus file browser", &shortcut("G"), Command::FocusFiles);
        let logging = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .is_some_and(|e| e.pane.is_log_active());
        if logging {
            add("Stop logging this pane", "", Command::ToggleLogging);
        } else {
            add("Start logging this pane", "", Command::ToggleLogging);
        }
        add("Open current log", "", Command::OpenCurrentLog);
        add("Open log folder", "", Command::OpenLogFolder);
        let server = if self.config.mcp_enabled {
            "Agent access: stop the server"
        } else {
            "Agent access: start the server"
        };
        let state = if self.config.mcp_enabled { "on" } else { "off" };
        add(server, state, Command::ToggleAgentServer);
        add("Agent access: show the log", "", Command::ShowAgentLog);
        if self.config.mcp_enabled {
            let level = self
                .focused_pane()
                .and_then(|id| self.panes.get(&id))
                .map_or(Access::None, |e| e.agent);
            for (name, access, what) in [
                ("none", Access::None, ""),
                ("read", Access::Read, ""),
                (
                    "ask",
                    Access::Ask,
                    "can propose commands for you to approve",
                ),
                (
                    "full control",
                    Access::Control,
                    "can type without asking, until it disconnects",
                ),
            ] {
                let hint = match (access == level, what.is_empty()) {
                    (true, true) => "current".to_string(),
                    (true, false) => format!("current, {what}"),
                    (false, _) => what.to_string(),
                };
                add(
                    &format!("Agent access for this pane: {name}"),
                    &hint,
                    Command::SetAgentAccess(access),
                );
            }
        }
        add(
            "Toggle broadcast for this pane",
            "",
            Command::ToggleBroadcast,
        );
        add("Broadcast to all panes", "", Command::BroadcastAll);
        add(
            "Settings for this session",
            &shortcut("I"),
            Command::SessionSettings,
        );
        add("Global settings", &shortcut(","), Command::GlobalSettings);
        if self.imported_prompt_skipped() {
            add(
                "Decrypt imported passwords",
                "skipped earlier",
                Command::DecryptImported,
            );
        }
        if self.vault.lock().unwrap().uses_file() {
            add(
                "Change passphrase…",
                "for saved passwords",
                Command::ChangePassphrase,
            );
        }
        let appearance_label = |name: &str, value: Appearance| {
            let in_use = if self.config.appearance == value {
                " (in use)"
            } else {
                ""
            };
            format!("Appearance: {name}{in_use}")
        };
        add(
            &appearance_label("follow theme", Appearance::Auto),
            "",
            Command::SetAppearance(Appearance::Auto),
        );
        add(
            &appearance_label("light", Appearance::Light),
            "",
            Command::SetAppearance(Appearance::Light),
        );
        add(
            &appearance_label("dark", Appearance::Dark),
            "",
            Command::SetAppearance(Appearance::Dark),
        );
        add(
            "Import from a file\u{2026}",
            "sessions, snippets or a colour scheme",
            Command::ImportFiles,
        );
        add(
            "Import ~/.ssh/config",
            "or drop session files here",
            Command::ImportSshConfig,
        );
        #[cfg(windows)]
        {
            add(
                "Import PuTTY sessions from the registry",
                "",
                Command::ImportRegistry { kitty: false },
            );
            add(
                "Import KiTTY sessions from the registry",
                "",
                Command::ImportRegistry { kitty: true },
            );
        }
        add(
            "Export all sessions",
            "folders and settings",
            Command::ExportSessions { with_logins: false },
        );
        add(
            "Export all sessions with logins",
            "usernames and key paths, never passwords",
            Command::ExportSessions { with_logins: true },
        );
        let scope = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .and_then(|e| e.pane.spec.session_id);
        if !self.config.snippets_for(scope).is_empty() {
            add(
                "Export snippets to a file",
                "share them by dropping it on a window",
                Command::ExportSnippets,
            );
        }
        for snippet in self.config.snippets_for(scope) {
            // A new snippet has no command yet, and running it would send a bare Enter.
            if snippet.text.is_empty() {
                continue;
            }
            items.push(PaletteItem {
                label: format!("Run: {}", snippet.name),
                hint: snippet
                    .text
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(40)
                    .collect(),
                path: String::new(),
                place: String::new(),
                swatch: None,
                command: Command::RunSnippet(snippet.text.clone()),
            });
        }
        let focused = self.snippet_scope();
        let session_theme = focused
            .and_then(|id| self.config.resolve(id))
            .map(|r| r.theme.value);
        let global_theme = self.config.resolve_root().theme.value;
        let mark = |name: &str, in_use: &Option<String>| {
            if in_use.as_deref() == Some(name) {
                " (in use)"
            } else {
                ""
            }
        };
        if let Some(id) = focused {
            for theme in &self.themes {
                items.push(PaletteItem {
                    label: format!(
                        "Theme for this session: {}{}",
                        theme.name,
                        mark(&theme.name, &session_theme)
                    ),
                    hint: theme_kind(theme),
                    path: String::new(),
                    place: String::new(),
                    swatch: Some(theme.swatch()),
                    command: Command::SetSessionTheme(id, theme.name.clone()),
                });
            }
        }
        let global_theme = Some(global_theme);
        for theme in &self.themes {
            items.push(PaletteItem {
                label: format!(
                    "Global theme: {}{}",
                    theme.name,
                    mark(&theme.name, &global_theme)
                ),
                hint: theme_kind(theme),
                path: String::new(),
                place: String::new(),
                swatch: Some(theme.swatch()),
                command: Command::SetTheme(theme.name.clone()),
            });
        }
        items.extend(self.connection_items());
        items
    }

    /// Every saved session, with where it lives so that can be searched too.
    pub(super) fn connection_items(&self) -> Vec<PaletteItem> {
        fn walk(nodes: &[Node], path: &str, items: &mut Vec<PaletteItem>) {
            for node in nodes {
                match node {
                    Node::Folder(f) => {
                        let nested = if path.is_empty() {
                            f.name.clone()
                        } else {
                            format!("{path} / {}", f.name)
                        };
                        walk(&f.children, &nested, items);
                    }
                    Node::Session(s) => {
                        let place = if s.target.protocol == Protocol::Serial {
                            &s.target.line
                        } else {
                            &s.target.host
                        };
                        items.push(PaletteItem {
                            label: s.name.clone(),
                            hint: if path.is_empty() {
                                place.clone()
                            } else {
                                format!("{path} \u{b7} {place}")
                            },
                            path: path.to_string(),
                            place: place.clone(),
                            swatch: None,
                            command: Command::Open(s.id),
                        });
                    }
                }
            }
        }
        let mut items = Vec::new();
        walk(&self.config.nodes, "", &mut items);
        items
    }

    pub(super) fn open_connection_finder(&mut self) {
        self.palette = Some((String::new(), 0));
        self.palette_connections_only = true;
    }

    pub(super) fn open_new_tab_picker(&mut self) {
        self.open_connection_finder();
        self.set_picking_new_tab(true);
    }

    pub(super) fn palette_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        // What the list last scrolled to show. It is forgotten while the palette is closed,
        // however it was closed, so the next opening starts at its highlight.
        let followed = egui::Id::unique("linecon-palette-followed");
        let Some((mut query, mut selected)) = self.palette.take() else {
            ctx.data_mut(|d| d.remove::<(bool, String, usize)>(followed));
            self.palette_enter_pending = false;
            return;
        };
        // An Enter held from the last frame acts now, on the list built from the text it
        // was typed with.
        let held_enter = std::mem::take(&mut self.palette_enter_pending);
        let connections_only = self.palette_connections_only;
        cover_window(ctx);
        let items = if connections_only {
            self.connection_items()
        } else {
            self.palette_items()
        };
        let lowered = query.to_lowercase();
        let typed = query.trim();
        // What was typed, as somewhere new to connect to. It sits below any saved match, so
        // Enter takes the session that was being searched for.
        let new_connection = (connections_only
            && !typed.contains(char::is_whitespace)
            && parse_quick_connect(typed).is_some())
        .then(|| PaletteItem {
            label: format!("Connect to {typed}"),
            hint: "new".to_string(),
            path: String::new(),
            place: String::new(),
            swatch: None,
            command: Command::QuickConnect(typed.to_string()),
        });
        let mut matches: Vec<&PaletteItem> = items
            .iter()
            .filter(|i| {
                lowered.split_whitespace().all(|w| {
                    i.label.to_lowercase().contains(w)
                        || i.hint.to_lowercase().contains(w)
                        || also_known_as(&i.command).contains(w)
                })
            })
            .collect();
        matches.extend(new_connection.as_ref());
        let mut chosen = None;
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            selected = (selected + 1).min(matches.len().saturating_sub(1));
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            selected = selected.saturating_sub(1);
        }
        selected = selected.min(matches.len().saturating_sub(1));
        let screen = ctx.content_rect();
        // Under the palette and over everything else, so a click outside it lands here and
        // not on whatever is below.
        let backdrop = egui::Area::new(egui::Id::unique("linecon-palette-backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.allocate_response(screen.size(), Sense::click())
            });
        if backdrop.inner.clicked() {
            close = true;
        }
        let mut typed_into = false;
        let mut held_enter_now = false;
        // In a small window the palette narrows, moves up (staying below the menu bar)
        // and keeps its list short enough to end inside the window.
        let menu_bar = if cfg!(target_os = "macos") { 0.0 } else { 26.0 };
        let width = 500.0_f32.min(screen.width() - 40.0).max(200.0);
        let top = screen.top() + (screen.height() * 0.18).clamp(menu_bar + 8.0, 70.0);
        let list_height = (screen.bottom() - top - 80.0).clamp(60.0, 340.0);
        egui::Area::new(egui::Id::unique("linecon-palette"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - width / 2.0 - 10.0, top))
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        let edit = TextEdit::singleline(&mut query)
                            .id(egui::Id::unique("linecon-palette-input"))
                            .hint_text(if connections_only {
                                "Search sessions, or type user@host to connect"
                            } else {
                                "Type a command or session name"
                            })
                            .desired_width(f32::INFINITY)
                            .frame(Frame::new());
                        let response = ui.add(edit);
                        response.request_focus();
                        typed_into = response.changed();
                        let enter = ui.input(|i| i.key_pressed(Key::Enter));
                        if held_enter || (enter && !typed_into) {
                            chosen = matches.get(selected).map(|i| i.command.clone());
                        } else if enter {
                            // The list above is from before this frame's typing. Keep the
                            // Enter for the next frame rather than act on the old list.
                            held_enter_now = true;
                        }
                        ui.separator();
                        if matches.is_empty() {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(if connections_only {
                                    "No saved session matches. Type user@host to connect."
                                } else {
                                    "No commands or sessions match"
                                })
                                .color(chrome.muted),
                            );
                            return;
                        }
                        let moved = ui.input(|i| {
                            i.events
                                .iter()
                                .any(|e| matches!(e, egui::Event::PointerMoved(_)))
                        });
                        // The list follows the highlight only when the highlight, the text
                        // or the kind of list changes, so the wheel can scroll it in between.
                        let now = (connections_only, query.clone(), selected);
                        let follow = ui.data(|d| d.get_temp(followed)) != Some(now);
                        egui::ScrollArea::vertical()
                            .max_height(list_height)
                            // Otherwise it starts at the size the last, shorter list left it.
                            .min_scrolled_height((matches.len() as f32 * 34.0).min(list_height))
                            .show(ui, |ui| {
                                for (index, item) in matches.iter().enumerate() {
                                    let (rect, row) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 28.0),
                                        Sense::click(),
                                    );
                                    // The mouse moves the one highlight, but only when it moves:
                                    // a list that scrolls under a still pointer keeps the choice.
                                    if moved && row.hovered() {
                                        selected = index;
                                    }
                                    let is_selected = index == selected;
                                    if is_selected {
                                        ui.painter().rect_filled(rect, 6, chrome.selected);
                                    }
                                    let name_font = FontId::proportional(13.5);
                                    let place_font = FontId::proportional(12.0);
                                    let cell = vec2(8.0, 12.0);
                                    let shift = item
                                        .swatch
                                        .map_or(0.0, |sw| cell.x * sw.len() as f32 + 8.0);
                                    let room = rect.width() - 16.0 - shift;
                                    let (name, place) = palette_row_text(
                                        item,
                                        room,
                                        &|t| text_width(ctx, t, &name_font),
                                        &|t| text_width(ctx, t, &place_font),
                                    );
                                    let clip = ui.painter().with_clip_rect(rect);
                                    if let Some(swatch) = item.swatch {
                                        let mut at = rect.left_center() + vec2(8.0, -cell.y / 2.0);
                                        for c in swatch {
                                            clip.rect_filled(
                                                egui::Rect::from_min_size(at, cell),
                                                0.0,
                                                Color32::from_rgb(c.0, c.1, c.2),
                                            );
                                            at.x += cell.x;
                                        }
                                    }
                                    clip.text(
                                        rect.left_center() + vec2(8.0 + shift, 0.0),
                                        Align2::LEFT_CENTER,
                                        &name,
                                        name_font,
                                        chrome.text,
                                    );
                                    clip.text(
                                        rect.right_center() - vec2(8.0, 0.0),
                                        Align2::RIGHT_CENTER,
                                        &place,
                                        place_font,
                                        chrome.muted,
                                    );
                                    row.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::Role::Button,
                                            true,
                                            &item.label,
                                        )
                                    });
                                    if name != item.label || place != item.hint {
                                        row.clone().on_hover_text(if item.hint.is_empty() {
                                            item.label.clone()
                                        } else {
                                            format!("{}\n{}", item.label, item.hint)
                                        });
                                    }
                                    if row.clicked() {
                                        chosen = Some(item.command.clone());
                                    }
                                    if is_selected && follow {
                                        row.scroll_to_me(None);
                                    }
                                }
                            });
                        ui.data_mut(|d| {
                            d.insert_temp(followed, (connections_only, query.clone(), selected))
                        });
                    });
            });
        // Any edit to the text puts the highlight back on the first match.
        if typed_into {
            selected = 0;
        }
        if let Some(command) = chosen {
            self.run_command(ctx, command);
            close = true;
        }
        if close {
            self.set_picking_new_tab(false);
            ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("linecon-palette-input")));
        } else {
            self.palette = Some((query, selected));
            if held_enter_now {
                self.palette_enter_pending = true;
                ctx.request_repaint();
            }
        }
    }

    /// Opens the change passphrase dialog, or says why there is nothing to change yet. The
    /// file is looked for first, which can take a while on a slow drive.
    pub(super) fn ask_to_change_passphrase(&mut self) {
        if !self.vault.lock().unwrap().uses_file() {
            return;
        }
        self.change_passphrase_asked = Some((Instant::now(), self.ask_whether_new()));
        self.check_change_passphrase();
    }

    /// Opens the dialog once the file has been looked for.
    pub(super) fn check_change_passphrase(&mut self) {
        use std::sync::mpsc::TryRecvError;
        // One question at a time.
        if self.unlock.is_some() {
            return;
        }
        let Some((_, asked)) = &self.change_passphrase_asked else {
            return;
        };
        let is_new = match asked.try_recv() {
            Ok(looked) => looked,
            Err(TryRecvError::Empty) => return,
            // The dialog finds out by itself.
            Err(TryRecvError::Disconnected) => Ok(false),
        };
        self.change_passphrase_asked = None;
        if !self.vault.lock().unwrap().uses_file() {
            return;
        }
        match is_new {
            Ok(true) => {
                self.info = Some(
                    "There is no passphrase yet. One is chosen when the first password is saved."
                        .to_string(),
                );
            }
            Ok(false) => self.change_passphrase = Some(ChangePassphrase::default()),
            Err(e) => self.error = Some(unlock_error_text(&e)),
        }
    }

    /// Whether the change passphrase dialog says that it is still looking for the file. It opens
    /// for that, since opening only once a slow drive has answered would take the keyboard
    /// from whatever is being typed by then.
    pub(super) fn passphrase_file_awaited(&self) -> bool {
        self.unlock.is_none()
            && self
                .change_passphrase_asked
                .as_ref()
                .is_some_and(|(since, _)| since.elapsed() >= SHOW_AFTER)
    }

    fn passphrase_file_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        if let Some((since, _)) = &self.change_passphrase_asked {
            if let Some(due) = SHOW_AFTER.checked_sub(since.elapsed()) {
                ctx.request_repaint_after(due);
            }
        }
        if !self.passphrase_file_awaited() {
            return;
        }
        // Read first, as the modal takes Escape for itself.
        let mut cancel = ctx.input(|i| i.key_pressed(Key::Escape));
        window_dialog(ctx, egui::Id::unique("linecon-change-passphrase"))
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(380.0);
                        ui.label(RichText::new("Change passphrase").size(15.0));
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(LOOKING_FOR_FILE).color(chrome.muted));
                            cancel |= ui.button("Cancel").clicked();
                        });
                    });
            });
        if cancel {
            self.change_passphrase_asked = None;
        }
    }

    pub(super) fn change_passphrase_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        self.passphrase_file_overlay(ctx, chrome);
        let Some(mut change) = self.change_passphrase.take() else {
            return;
        };
        let mut close = change.done;
        if let Some(working) = &change.working {
            match working.try_recv() {
                Ok(Ok((opened, new))) => {
                    change.working = None;
                    change.applying = true;
                    self.apply_new_passphrase(opened, new);
                }
                Ok(Err(e)) => {
                    change.error = Some(unlock_error_text(&e));
                    change.current.clear();
                    change.working = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    change.error = Some("Could not change the passphrase.".to_string());
                    change.working = None;
                }
            }
        }
        let working = change.working.is_some() || change.applying;
        let mut submit = false;
        window_dialog(ctx, egui::Id::unique("linecon-change-passphrase"))
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                Frame::popup(ui.style()).fill(chrome.raised).inner_margin(Margin::same(14)).show(ui, |ui| {
                    ui.set_width(380.0);
                    ui.label(RichText::new("Change passphrase").size(15.0));
                    ui.label(RichText::new(
                        "Saved passwords stay as they are. The new passphrase cannot be recovered if forgotten.",
                    ).color(chrome.muted));
                    let fields: [(&str, &str, &mut Zeroizing<String>); 3] = [
                        ("Current passphrase", "linecon-passphrase-current", &mut change.current),
                        ("New passphrase", "linecon-passphrase-new", &mut change.new),
                        ("New passphrase again", "linecon-passphrase-repeat", &mut change.repeat),
                    ];
                    for (name, id, text) in fields {
                        let label = ui.label(name).id;
                        let edit = TextEdit::singleline(&mut **text)
                            .password(true)
                            .id(egui::Id::unique(id))
                            .desired_width(f32::INFINITY);
                        ui.add_enabled(!working, edit).labelled_by(label);
                    }
                    // The keyboard goes to the field to fill in next, on opening and after a
                    // mistake, and comes back to it from nowhere. Tab leaves nothing focused
                    // for a moment on its way to the next one.
                    let nowhere = ui.memory(|m| m.focused().is_none())
                        && !ui.input(|i| i.key_pressed(Key::Tab));
                    if !working && (!change.focused || nowhere) {
                        let next = if change.current.is_empty() {
                            "linecon-passphrase-current"
                        } else if change.new.is_empty() {
                            "linecon-passphrase-new"
                        } else if change.repeat.is_empty() {
                            "linecon-passphrase-repeat"
                        } else {
                            "linecon-passphrase-current"
                        };
                        ui.memory_mut(|m| m.request_focus(egui::Id::unique(next)));
                        change.focused = true;
                    }
                    if let Some(error) = &change.error {
                        ui.label(RichText::new(error).color(chrome.danger));
                    }
                    ui.horizontal(|ui| {
                        if working {
                            ui.spinner();
                            ui.label(RichText::new("Changing…").color(chrome.muted));
                        } else {
                            submit = chrome.add_main_button(ui, "Change").clicked()
                                || ui.input(|i| i.key_pressed(Key::Enter));
                        }
                        close = close
                            || ui.button("Cancel").clicked()
                            || ui.input(|i| i.key_pressed(Key::Escape));
                    });
                });
            });
        if submit && !working && !close {
            change.focused = false;
            if change.current.is_empty() {
                change.error = Some("Type the current passphrase.".to_string());
            } else if change.new.is_empty() {
                change.error = Some("Type a new passphrase.".to_string());
            } else if *change.new != *change.repeat {
                change.error = Some("The new passphrases do not match.".to_string());
                change.repeat.clear();
            } else {
                // Off this thread, so the window keeps drawing while the keys are derived.
                let file = self.vault.lock().unwrap().file().to_path_buf();
                let current = change.current.clone();
                let new = change.new.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                let repaint = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(
                        linecon_config::secrets::EncryptedFile::prepare_passphrase_change(
                            &file, &current, &new,
                        ),
                    );
                    repaint.request_repaint();
                });
                change.working = Some(rx);
                change.error = None;
                // Whoever moves to Cancel meanwhile stays there when the answer comes.
                change.focused = true;
            }
        }
        if close {
            ctx.memory_mut(|m| {
                for id in [
                    "linecon-passphrase-current",
                    "linecon-passphrase-new",
                    "linecon-passphrase-repeat",
                ] {
                    m.surrender_focus(egui::Id::unique(id));
                }
            });
        } else {
            self.change_passphrase = Some(change);
        }
    }

    pub(super) fn unlock_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(mut unlock) = self.unlock.take() else {
            return;
        };
        let mut submit = false;
        let mut cancel = unlock.removed;
        if let Some(opening) = &unlock.opening {
            match opening.try_recv() {
                Ok(Ok(file)) => {
                    self.vault.lock().unwrap().unlock_with(file);
                    unlock.opening = None;
                    cancel = true;
                }
                Ok(Err(e)) => {
                    unlock.error = Some(unlock_error_text(&e));
                    unlock.passphrase.clear();
                    unlock.repeat.clear();
                    unlock.opening = None;
                    // The file may have come or gone.
                    unlock.asking = Some(self.ask_whether_new());
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    unlock.error = Some("Could not open saved passwords.".to_string());
                    unlock.opening = None;
                }
            }
        }
        if unlock.is_new.is_none() && unlock.asking.is_none() && !unlock.look_failed {
            unlock.asking = Some(self.ask_whether_new());
        }
        if let Some(asking) = &unlock.asking {
            match asking.try_recv() {
                Ok(Ok(is_new)) => {
                    unlock.is_new = Some(is_new);
                    unlock.look_failed = false;
                    unlock.asking = None;
                }
                Ok(Err(e)) => {
                    unlock.is_new = None;
                    unlock.asking = None;
                    unlock.look_failed = true;
                    unlock.error = Some(unlock_error_text(&e));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
                // Opening it says what is wrong.
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    unlock.is_new.get_or_insert(false);
                    unlock.asking = None;
                }
            }
        }
        let is_new = unlock.is_new == Some(true);
        let working = unlock.opening.is_some();
        let saved_count = self
            .config
            .identities
            .iter()
            .map(|i| usize::from(i.has_password) + usize::from(i.has_key_passphrase))
            .sum::<usize>();
        let mut reset = false;
        window_dialog(ctx, egui::Id::unique("linecon-unlock"))
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                Frame::popup(ui.style()).fill(chrome.raised).inner_margin(Margin::same(14)).show(ui, |ui| {
                    ui.set_width(380.0);
                    if unlock.confirm_reset {
                        ui.label(RichText::new("Start again with no saved passwords?").size(15.0));
                        ui.label(
                            RichText::new(
                                "The passphrase cannot be recovered. This removes all "
                                    .to_string()
                                    + &format!(
                                        "{saved_count} saved password{}. Sessions and logins are kept. The old file is kept under a new name.",
                                        if saved_count == 1 { "" } else { "s" }
                                    ),
                            )
                            .color(chrome.muted),
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            reset = ui.button("Remove saved passwords").clicked();
                            if chrome.add_main_button(ui, "Back").clicked()
                                || ui.input(|i| i.key_pressed(Key::Escape))
                            {
                                unlock.confirm_reset = false;
                            }
                        });
                        return;
                    }
                    let heading = match unlock.is_new {
                        Some(true) => "Choose a passphrase",
                        Some(false) => "Unlock saved passwords",
                        // There may be no passphrase to enter yet.
                        None => "Saved passwords",
                    };
                    ui.label(RichText::new(heading).size(15.0));
                    if is_new {
                        ui.label(RichText::new(
                            "Saved passwords are encrypted with this. It cannot be recovered if forgotten.",
                        ).color(chrome.muted));
                    } else if unlock.is_new.is_some() || !unlock.why.is_empty() {
                        let why = if unlock.why.is_empty() {
                            "Saved passwords are locked until you enter the passphrase."
                        } else {
                            unlock.why.as_str()
                        };
                        ui.label(RichText::new(why).color(chrome.muted));
                    }
                    if unlock.look_failed {
                        if let Some(error) = &unlock.error {
                            ui.label(RichText::new(error).color(chrome.danger));
                        }
                        ui.horizontal(|ui| {
                            if chrome.add_main_button(ui, "Try again").clicked() {
                                unlock.look_failed = false;
                                unlock.error = None;
                            }
                            cancel = cancel
                                || ui.button("Skip").clicked()
                                || ui.input(|i| i.key_pressed(Key::Escape));
                        });
                        if !unlock.skip_note.is_empty() {
                            ui.label(RichText::new(&unlock.skip_note).color(chrome.muted));
                        }
                        return;
                    }
                    // Nothing can be typed until it's known which passphrase is asked for.
                    let waiting = if unlock.removing {
                        Some("Removing saved passwords\u{2026}")
                    } else if unlock.is_new.is_none() {
                        Some(LOOKING_FOR_FILE)
                    } else {
                        None
                    };
                    if let Some(waiting) = waiting {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(waiting).color(chrome.muted));
                            cancel = cancel
                                || ui.button("Skip").clicked()
                                || ui.input(|i| i.key_pressed(Key::Escape));
                        });
                        if !unlock.skip_note.is_empty() {
                            ui.label(RichText::new(&unlock.skip_note).color(chrome.muted));
                        }
                        return;
                    }
                    let label = ui.label("Passphrase").id;
                    let response = secret_edit(
                        ui,
                        &mut unlock.passphrase,
                        egui::Id::unique("linecon-unlock-input"),
                        !working,
                    )
                    .labelled_by(label);
                    let repeat = is_new.then(|| {
                        let label = ui.label("Type it again").id;
                        secret_edit(
                            ui,
                            &mut unlock.repeat,
                            egui::Id::unique("linecon-unlock-repeat"),
                            !working,
                        )
                        .labelled_by(label)
                    });
                    // Enter in a field answers. On a button or the link it does only what
                    // that says.
                    let in_field = [Some(&response), repeat.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|r| r.has_focus() || r.lost_focus());
                    // The keyboard starts in the field, and comes back to it from nowhere.
                    // Tab leaves nothing focused for a moment on its way to the next one.
                    let nowhere = ui.memory(|m| m.focused().is_none())
                        && !ui.input(|i| i.key_pressed(Key::Tab));
                    if !working && (!unlock.shown || nowhere) {
                        response.request_focus();
                        unlock.shown = true;
                    }
                    let differ = is_new && *unlock.passphrase != *unlock.repeat;
                    if differ && !unlock.repeat.is_empty() {
                        ui.label(
                            RichText::new("The two passphrases differ.").color(chrome.muted),
                        );
                    }
                    if let Some(error) = &unlock.error {
                        ui.label(RichText::new(error).color(chrome.danger));
                    }
                    if !is_new
                        && !working
                        && unlock.error.is_some()
                        && ui
                            .link(RichText::new("Forgot the passphrase?").color(chrome.muted))
                            .clicked()
                    {
                        unlock.confirm_reset = true;
                    }
                    ui.horizontal(|ui| {
                        if working {
                            ui.spinner();
                            ui.label(RichText::new("Unlocking…").color(chrome.muted));
                        } else {
                            let ready = !unlock.passphrase.is_empty() && !differ;
                            let name = if is_new { "Set passphrase" } else { "Unlock" };
                            let unlock_button = ui.add_enabled(ready, chrome.main_button(name));
                            crate::style::mark_main(ui, &unlock_button);
                            submit = unlock_button.clicked()
                                || (ready && in_field && ui.input(|i| i.key_pressed(Key::Enter)));
                        }
                        cancel = cancel
                            || ui.button("Skip").clicked()
                            || ui.input(|i| i.key_pressed(Key::Escape));
                    });
                    let skip_note = if !unlock.skip_note.is_empty() {
                        unlock.skip_note.as_str()
                    } else if is_new {
                        "Skip saves no passwords. You are asked for them when you connect."
                    } else {
                        "Skip leaves saved passwords locked."
                    };
                    ui.label(RichText::new(skip_note).color(chrome.muted));
                });
            });
        let read_only = self.passwords_read_only().filter(|_| reset);
        if let Some(why) = read_only {
            // The file holds the passwords of logins this window may not know about.
            unlock.confirm_reset = false;
            unlock.error = Some(format!("Saved passwords were not removed, because {why}."));
        } else if reset && self.secrets.busy() {
            // Done now, it could leave the password in a new file.
            unlock.confirm_reset = false;
            unlock.error = Some("A password is still being saved. Try again shortly.".to_string());
        } else if reset {
            self.remove_secrets_file();
            unlock.confirm_reset = false;
            unlock.error = None;
            unlock.removing = true;
        }
        let mistyped = is_new && *unlock.passphrase != *unlock.repeat;
        if submit && !working && !unlock.passphrase.is_empty() && !mistyped {
            // Off this thread, so the window keeps drawing while the key is derived.
            let repaint = ctx.clone();
            let opening = self.open_secrets_file(
                unlock.passphrase.clone(),
                is_new,
                Arc::new(move || repaint.request_repaint()),
            );
            unlock.opening = Some(opening);
            unlock.error = None;
        }
        if cancel {
            ctx.memory_mut(|m| {
                m.surrender_focus(egui::Id::unique("linecon-unlock-input"));
                m.surrender_focus(egui::Id::unique("linecon-unlock-repeat"));
            });
            if self.secret_focus.is_some() {
                ctx.request_repaint();
            }
            let unlocked = !self.vault.lock().unwrap().is_locked();
            if unlocked {
                self.remove_leftover_secrets();
                if let Some(what) = unlock.then_forget.take() {
                    self.forget_secret(what);
                }
            }
            match unlock.then_save.take() {
                Some(ThenSave::Password(identity, password, pane)) => {
                    if unlocked {
                        self.save_password(identity, password, pane);
                    } else {
                        self.info = Some("The password was not saved.".to_string());
                    }
                }
                Some(ThenSave::KeyPassphrase(identity, passphrase, pane)) => {
                    if unlocked {
                        self.save_key_passphrase(identity, passphrase, pane);
                    } else {
                        self.info = Some("The key passphrase was not saved.".to_string());
                    }
                }
                None => {}
            }
            // Skipping still opens the session; the device's prompt is the fallback.
            if let Some(id) = unlock.then_open {
                if let Some(session) = self.config.session(id).cloned() {
                    let spec = self.spec_for(&session.name, Some(id), &session.target, "");
                    self.open_in_new_tab(spec);
                }
            }
        } else {
            self.unlock = Some(unlock);
        }
    }

    /// Other panes in the broadcast group that would take what is typed now.
    pub(super) fn broadcast_peers(&self, source: PaneId) -> impl Iterator<Item = &PaneEntry> {
        self.panes
            .iter()
            .filter_map(move |(id, peer)| takes_broadcast(source, *id, peer).then_some(peer))
    }

    /// The panes a broadcast from `source` also reaches.
    fn broadcast_peer_ids(&self, source: PaneId) -> Vec<PaneId> {
        self.panes
            .iter()
            .filter(|(id, peer)| takes_broadcast(source, **id, peer))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Asks what to do with sessions an earlier import of the same file already added.
    pub(super) fn import_again_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let names: Vec<&str> = match self.pending_import.front() {
            Some(PendingImport::Found(result, existing)) => existing
                .iter()
                .map(|&i| result.sessions[i].name.as_str())
                .collect(),
            Some(PendingImport::Export { here, .. }) => here.iter().map(String::as_str).collect(),
            None => return,
        };
        let list = match names.as_slice() {
            [one] => format!("{one} is"),
            [a, b] => format!("{a} and {b} are"),
            [a, b, rest @ ..] => format!("{a}, {b} and {} more are", rest.len()),
            [] => String::new(),
        };
        let again = if names.len() == 1 { "it" } else { "them" };
        let question = format!("{list} already here. Import {again} again?");
        // Read first: the modal takes Escape for itself.
        let cancel_key = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut decision = None;
        window_dialog(ctx, egui::Id::unique("linecon-import-again")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new(question).size(15.0));
            ui.add_space(4.0);
            ui.label(
                RichText::new("Nothing is deleted or changed either way.").color(chrome.muted),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let skip = ui.button("Skip existing");
                // Enter takes the answer that adds no copies.
                if ui.memory(|m| m.focused().is_none()) {
                    skip.request_focus();
                }
                if skip.clicked() {
                    decision = Some(true);
                }
                if ui.button("Import as copies").clicked() {
                    decision = Some(false);
                }
                if ui.button("Cancel").clicked() || cancel_key {
                    decision = None;
                    self.pending_import.pop_front();
                }
            });
        });
        let Some(skip_existing) = decision else {
            return;
        };
        // What the files picked with this one did, and why one failed, stay up after the answer.
        let earlier = self.error.take();
        let done = self.info.take();
        self.answer_pending_import(skip_existing);
        let notices: Vec<String> = done.into_iter().chain(self.info.take()).collect();
        self.info = transfer::join_notices(&notices);
        if self.error.is_none() {
            self.error = earlier;
        }
    }

    fn answer_pending_import(&mut self, skip_existing: bool) {
        let (mut result, existing) = match self.pending_import.pop_front() {
            Some(PendingImport::Found(result, existing)) => (result, existing),
            Some(PendingImport::Export { text, .. }) => {
                self.answer_bundle(&text, skip_existing);
                return;
            }
            None => return,
        };
        if skip_existing {
            let n = existing.len();
            let mut index = 0;
            result.sessions.retain(|_| {
                index += 1;
                !existing.contains(&(index - 1))
            });
            self.complete_import(result, n);
        } else {
            self.complete_import(result, 0);
        }
    }

    pub(super) fn paste_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        self.paste_job_tick(ctx, chrome);
        let Some((id, text)) = self.paste_confirm.clone() else {
            return;
        };
        let mut decision = None;
        let rows = keys::paste_preview_lines(&text);
        let lines = match rows.len() {
            1 => "1 line".to_string(),
            n => format!("{n} lines"),
        };
        let reason = keys::paste_reason(&text);
        let target = self
            .panes
            .get(&id)
            .map(|e| e.pane.spec.name.clone())
            .unwrap_or_default();
        // With broadcast on, the same text goes to these panes too.
        let others: Vec<String> = if self.panes.get(&id).is_some_and(|e| e.broadcast) {
            self.broadcast_peers(id)
                .map(|e| e.pane.spec.name.clone())
                .collect()
        } else {
            Vec::new()
        };
        let down = self.panes.get(&id).is_some_and(disconnected);
        let nowhere = down && others.is_empty();
        let heading = match (down, others.len()) {
            (false, 0) => format!("Paste {lines} into {target}?"),
            (false, 1) => format!("Paste {lines} into {target} and 1 other pane?"),
            (false, n) => format!("Paste {lines} into {target} and {n} other panes?"),
            (true, 0) => format!("{target} is disconnected. This paste goes nowhere."),
            (true, 1) => format!("{target} is disconnected. Paste {lines} into 1 other pane?"),
            (true, n) => {
                format!("{target} is disconnected. Paste {lines} into {n} other panes?")
            }
        };
        window_dialog(ctx, egui::Id::unique("linecon-paste"))
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(460.0);
                        let mut title = RichText::new(heading).size(15.0);
                        if down || !others.is_empty() {
                            title = title.color(chrome.warning);
                        }
                        ui.label(title);
                        if !others.is_empty() {
                            ui.label(RichText::new(others.join(", ")).color(chrome.warning));
                        }
                        if let Some(reason) = reason {
                            ui.label(RichText::new(reason).color(chrome.text));
                        }
                        ui.add_space(4.0);
                        // One row per line, numbered, scrolling sideways rather than wrapping,
                        // so a long line can't pass for several commands.
                        let width = rows.len().to_string().len();
                        egui::ScrollArea::both()
                            .max_height(220.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                for (n, row) in rows.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("{:>width$}", n + 1))
                                                .monospace()
                                                .size(12.0)
                                                .color(chrome.muted),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(row)
                                                    .monospace()
                                                    .size(12.0)
                                                    .color(chrome.text),
                                            )
                                            .extend(),
                                        );
                                    });
                                }
                            });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let yes = if nowhere { "OK" } else { "Paste" };
                            if chrome.add_main_button(ui, yes).clicked()
                                || ui.input(|i| i.key_pressed(Key::Enter))
                            {
                                decision = Some(!nowhere);
                            }
                            if !nowhere && ui.button("Cancel").clicked()
                                || ui.input(|i| i.key_pressed(Key::Escape))
                            {
                                decision = Some(false);
                            }
                        });
                    });
            });
        if let Some(paste) = decision {
            self.paste_confirm = None;
            if paste {
                self.send_paste(ctx, id, &text);
            }
        }
    }
}

/// One pane's part of a line, and which of the pane's connections it was pasted into.
type PasteLine = (PaneId, u64, Vec<u8>);

/// A paste sent a line at a time, so a slow device can keep up.
pub(super) struct PasteJob {
    /// What goes out at each step: one line for each pane it is going to.
    steps: std::collections::VecDeque<Vec<PasteLine>>,
    total: usize,
    delay: std::time::Duration,
    pub(super) due: std::time::Instant,
}

impl App {
    /// Sends a confirmed paste to the pane, and to its broadcast peers. With a pause set in
    /// the settings, a paste of several lines goes a line at a time instead.
    fn send_paste(&mut self, ctx: &egui::Context, id: PaneId, text: &str) {
        let Some(entry) = self.panes.get(&id) else {
            return;
        };
        let mut targets = Vec::new();
        if !disconnected(entry) {
            targets.push(id);
        }
        // Goes everywhere a single line would have gone.
        if entry.broadcast {
            targets.extend(self.broadcast_peer_ids(id));
        }
        let resolved = entry
            .pane
            .spec
            .session_id
            .and_then(|s| self.config.resolve(s))
            .unwrap_or_else(|| self.config.resolve_root());
        let delay = std::time::Duration::from_millis(u64::from(resolved.paste_delay_ms.value));
        let normalised = text.replace("\r\n", "\r").replace('\n', "\r");
        let lines: Vec<&str> = normalised.split_inclusive('\r').collect();
        let mut steps: Vec<Vec<PasteLine>> = Vec::new();
        for (n, line) in lines.iter().enumerate() {
            let mut step = Vec::new();
            for target in &targets {
                let Some(e) = self.panes.get(target) else {
                    continue;
                };
                let mode = e.pane.shared.core.lock().unwrap().mode();
                let connection = e.pane.connection();
                if delay.is_zero()
                    || lines.len() < 2
                    || mode.contains(alacritty_terminal::term::TermMode::BRACKETED_PASTE)
                {
                    // One piece: the device is told it is a paste, or there is nothing to space.
                    if n == 0 {
                        step.push((*target, connection, keys::encode_paste(text, mode)));
                    }
                } else {
                    step.push((*target, connection, line.as_bytes().to_vec()));
                }
            }
            if !step.is_empty() {
                steps.push(step);
            }
        }
        let mut steps: std::collections::VecDeque<_> = steps.into();
        // A paste already going out keeps its place: this one follows it, in the same box.
        if let Some(job) = &mut self.paste_job {
            job.total += steps.len();
            job.steps.append(&mut steps);
            return;
        }
        // The first line goes now.
        if let Some(first) = steps.pop_front() {
            self.send_paste_step(first);
        }
        if !steps.is_empty() {
            self.paste_job = Some(PasteJob {
                total: steps.len() + 1,
                steps,
                delay,
                due: std::time::Instant::now() + delay,
            });
            ctx.request_repaint_after(delay);
        }
    }

    /// The pane a part of a paste can still go to. A pane that has dropped, or has connected
    /// again since the paste was made, gets no more of it: the rest was not meant for the new
    /// session.
    fn paste_target(&self, (target, connection, _): &PasteLine) -> Option<&PaneEntry> {
        self.panes
            .get(target)
            .filter(|e| e.pane.connection() == *connection && !disconnected(e))
    }

    /// Sends one line of a paste.
    fn send_paste_step(&self, step: Vec<PasteLine>) {
        for line in step {
            if let Some(e) = self.paste_target(&line) {
                e.pane.send(&line.2);
            }
        }
    }

    /// Sends the next line of a paste in progress when it is due, and shows how far it is
    /// with a way to stop it.
    fn paste_job_tick(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(job) = &mut self.paste_job else {
            return;
        };
        let now = std::time::Instant::now();
        if now >= job.due {
            job.due = now + job.delay;
            if let Some(step) = job.steps.pop_front() {
                self.send_paste_step(step);
            }
        }
        let Some(job) = &self.paste_job else {
            return;
        };
        let mut left = job.steps.iter().flatten();
        if !left.any(|line| self.paste_target(line).is_some()) {
            self.paste_job = None;
            return;
        }
        let done = job.total - job.steps.len();
        let total = job.total;
        let left = job.due.saturating_duration_since(now);
        ctx.request_repaint_after(left);
        let mut stop = false;
        egui::Area::new(egui::Id::unique("linecon-paste-progress"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -12.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(format!("Pasting: line {done} of {total}"));
                            if ui.button("Stop").clicked() {
                                stop = true;
                            }
                        });
                    });
            });
        if stop {
            self.paste_job = None;
        }
    }
}

impl App {
    pub(super) fn restart_after_update(&mut self, ctx: &egui::Context) {
        let started = update::program_path().and_then(|exe| update::restart(&exe));
        match started {
            Ok(()) => {
                self.quitting = true;
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close)
            }
            // The update is in place either way: only the automatic start failed.
            Err(e) => {
                self.error = Some(format!(
                    "Updated, but could not start the new version ({e}). Close linecon0 \
                     and open it again to finish."
                ))
            }
        }
    }

    pub(super) fn unsaved_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(mut ask) = self.unsaved.take() else {
            return;
        };
        let reason = if self.held_elsewhere {
            "Another linecon0 window has the settings open, so this one cannot save them"
                .to_string()
        } else if self.config_error.is_some() {
            "The settings file could not be read when linecon0 started, so nothing from this \
             run is saved to it"
                .to_string()
        } else {
            self.save_error
                .as_deref()
                .map(|e| e.trim_start_matches("Could not save settings, retrying: "))
                .unwrap_or("the settings file could not be written")
                .to_string()
        };
        ask.check_copy();
        // Read first: the modal takes Escape for itself.
        let stay_key = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut keep_open = true;
        let mut quit_anyway = false;
        let mut try_again = false;
        let mut save_copy = false;
        window_dialog(ctx, egui::Id::unique("linecon-unsaved")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new("Your latest changes could not be saved").size(15.0));
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{reason}.")).color(chrome.muted));
            ui.add_space(8.0);
            ui.label("Save a copy somewhere that works:");
            ui.add(
                egui::TextEdit::singleline(&mut ask.copy_path)
                    .desired_width(f32::INFINITY)
                    .hint_text("Path of the file to write"),
            );
            if let Some(note) = &ask.note {
                ui.label(RichText::new(note).color(chrome.muted));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let again = ui.button("Try again");
                if ui.memory(|m| m.focused().is_none()) {
                    again.request_focus();
                }
                try_again = again.clicked();
                let copy = egui::Button::new("Save a copy");
                save_copy = ui.add_enabled(!ask.is_copying(), copy).clicked();
                let quit =
                    egui::Button::new(RichText::new(ask.leave.anyway()).color(chrome.danger));
                quit_anyway = ui.add(quit).clicked();
                if ui.button("Cancel").clicked() || stay_key {
                    keep_open = false;
                }
            });
        });
        if save_copy {
            let repaint = self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}));
            ask.save_copy(&self.config, repaint);
        }
        if try_again {
            self.try_leaving_again(ask);
            return;
        }
        if quit_anyway {
            self.leave_anyway(ctx, ask.leave);
            return;
        }
        if keep_open {
            self.unsaved = Some(ask);
        }
    }
}

/// `text` cut to fit `max` with an ellipsis at the end.
fn ellipsize_end(text: &str, max: f32, measure: &dyn Fn(&str) -> f32) -> String {
    if measure(text) <= max {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = chars.len();
    while keep > 0 {
        keep -= 1;
        let cut: String = chars[..keep].iter().collect::<String>() + "\u{2026}";
        if measure(&cut) <= max {
            return cut;
        }
    }
    "\u{2026}".to_string()
}

/// A session's place (folders, then host or port) shortened to `max`: the folders go from the
/// left, so the host stays readable; only if that is not enough is the end cut.
fn fit_place(path: &str, host: &str, max: f32, measure: &dyn Fn(&str) -> f32) -> String {
    let join = |folders: &str| {
        if folders.is_empty() {
            host.to_string()
        } else {
            format!("{folders} \u{b7} {host}")
        }
    };
    let full = join(path);
    if measure(&full) <= max || path.is_empty() {
        return ellipsize_end(&full, max, measure);
    }
    let parts: Vec<&str> = path.split(" / ").collect();
    for skip in 1..=parts.len() {
        let rest = parts[skip..].join(" / ");
        let folders = if rest.is_empty() {
            "\u{2026}".to_string()
        } else {
            format!("\u{2026} / {rest}")
        };
        let candidate = join(&folders);
        if measure(&candidate) <= max {
            return candidate;
        }
    }
    ellipsize_end(&join("\u{2026}"), max, measure)
}

#[cfg(test)]
pub(crate) fn fit_place_for_test(
    path: &str,
    host: &str,
    max: f32,
    measure: &dyn Fn(&str) -> f32,
) -> String {
    fit_place(path, host, max, measure)
}

/// How wide `text` is on one line in `font`.
pub(super) fn text_width(ctx: &egui::Context, text: &str, font: &FontId) -> f32 {
    ctx.fonts_mut(|f| {
        f.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
            .size()
            .x
    })
}

/// What a palette row shows in the room it has: the name, kept whole while it can be, and
/// the hint or place, cut with an ellipsis when it does not fit beside it.
pub(super) fn palette_row_text(
    item: &PaletteItem,
    room: f32,
    name_width: &dyn Fn(&str) -> f32,
    place_width: &dyn Fn(&str) -> f32,
) -> (String, String) {
    let gap = 12.0;
    let name_full = name_width(&item.label);
    let place_full = place_width(&item.hint);
    if name_full + gap + place_full <= room {
        return (item.label.clone(), item.hint.clone());
    }
    // The name first, kept whole while it fits; the place keeps at least a little room to
    // show the host.
    let name_room = name_full.min((room - gap - 120.0).max(room * 0.5));
    let name = ellipsize_end(&item.label, name_room, name_width);
    let left = room - name_width(&name) - gap;
    let place = if left < 24.0 {
        String::new()
    } else if item.place.is_empty() && item.path.is_empty() {
        // A command's hint.
        ellipsize_end(&item.hint, left, place_width)
    } else {
        fit_place(&item.path, &item.place, left, place_width)
    };
    (name, place)
}

#[cfg(test)]
mod row_tests {
    use super::*;

    #[test]
    fn a_long_hint_is_cut_beside_a_whole_label() {
        let item = PaletteItem {
            label: "Agent access for this pane: full control".into(),
            hint: "can type without asking, until it disconnects".into(),
            path: String::new(),
            place: String::new(),
            swatch: None,
            command: Command::SetAgentAccess(crate::mcp::Access::Control),
        };
        let width = |t: &str| t.chars().count() as f32 * 7.0;
        let (name, place) = palette_row_text(&item, 560.0, &width, &width);
        assert_eq!(name, item.label);
        assert!(!place.is_empty(), "the hint should still show, cut short");
        assert!(place.ends_with('\u{2026}'), "{place}");
        assert!(width(&name) + 12.0 + width(&place) <= 560.0);
    }
}
