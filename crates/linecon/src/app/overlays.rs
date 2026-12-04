//! The palette and the questions that sit above everything else.

use super::*;

pub(super) struct PaletteItem {
    pub(super) label: String,
    pub(super) hint: String,
    pub(super) command: Command,
}

#[derive(Default)]
pub(super) struct Unlock {
    pub(super) passphrase: Zeroizing<String>,
    pub(super) error: Option<String>,
    pub(super) then_open: Option<Id>,
    /// A password waiting to be stored once the vault is open.
    pub(super) then_save: Option<(Id, Zeroizing<String>, Option<PaneId>)>,
    /// The vault file being opened. Deriving its key takes a deliberate second or so.
    pub(super) opening: Option<
        std::sync::mpsc::Receiver<
            Result<linecon_config::secrets::EncryptedFile, linecon_config::secrets::SecretError>,
        >,
    >,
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
                for tab in &self.tabs {
                    let mut found = Vec::new();
                    tab.layout.panes(&mut found);
                    if found.contains(&first) {
                        panes = found;
                    }
                }
                panes
            }
        }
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
            CloseAsk::Tab(_) => {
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
        egui::Modal::new(egui::Id::unique("linecon-close-ask")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(RichText::new(question).size(15.0));
            ui.add_space(8.0);
            ui.checkbox(&mut skip, "Don't ask again");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let go = egui::Button::new(RichText::new(answer).color(chrome.danger));
                if ui.add(go).clicked() {
                    confirmed = true;
                }
                let cancel = ui.button("Cancel");
                // Enter takes the harmless answer.
                if ui.memory(|m| m.focused().is_none()) {
                    cancel.request_focus();
                }
                if cancel.clicked() {
                    cancelled = true;
                }
            });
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
                command,
            });
        };
        add("Find or connect", &shortcut("K"), Command::FindConnection);
        add("New tab", &shortcut("T"), Command::NewTab);
        add("Split right", &shortcut("D"), Command::SplitRight);
        add("Split down", &shortcut("E"), Command::SplitDown);
        add("Close pane", &shortcut("W"), Command::ClosePane);
        add("Next tab", "Ctrl+Tab", Command::NextTab);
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
        add("Search scrollback", &shortcut("F"), Command::Search);
        add("Reconnect", &shortcut("R"), Command::Reconnect);
        add("Send break", "console", Command::SendBreak);
        add("File browser (SFTP)", &shortcut("S"), Command::ToggleFiles);
        let logging = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .is_some_and(|e| e.pane.is_logging());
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
        add(server, "MCP, off by default", Command::ToggleAgentServer);
        if self.config.mcp_enabled {
            add(
                "Agent access for this pane: none",
                "",
                Command::SetAgentAccess(Access::None),
            );
            add(
                "Agent access for this pane: read",
                "",
                Command::SetAgentAccess(Access::Read),
            );
            add(
                "Agent access for this pane: ask",
                "can propose commands for you to approve",
                Command::SetAgentAccess(Access::Ask),
            );
            add(
                "Agent access for this pane: full control",
                "can type without asking, until it disconnects",
                Command::SetAgentAccess(Access::Control),
            );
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
        add(
            "Appearance: follow theme",
            "",
            Command::SetAppearance(Appearance::Auto),
        );
        add(
            "Appearance: light",
            "",
            Command::SetAppearance(Appearance::Light),
        );
        add(
            "Appearance: dark",
            "",
            Command::SetAppearance(Appearance::Dark),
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
        add(
            "Export snippets to a file",
            "share them by dropping it on a window",
            Command::ExportSnippets,
        );
        let scope = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .and_then(|e| e.pane.spec.session_id);
        for snippet in self.config.snippets_for(scope) {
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
                command: Command::RunSnippet(snippet.text.clone()),
            });
        }
        for theme in &self.themes {
            items.push(PaletteItem {
                label: format!("Theme: {}", theme.name),
                hint: String::new(),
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
        self.picking_new_tab = true;
    }

    pub(super) fn palette_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some((mut query, mut selected)) = self.palette.take() else {
            return;
        };
        let connections_only = self.palette_connections_only;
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
            command: Command::QuickConnect(typed.to_string()),
        });
        let mut matches: Vec<&PaletteItem> = items
            .iter()
            .filter(|i| {
                lowered.split_whitespace().all(|w| {
                    i.label.to_lowercase().contains(w) || i.hint.to_lowercase().contains(w)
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
        egui::Area::new(egui::Id::unique("linecon-palette"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - 260.0, screen.top() + 70.0))
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(500.0);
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
                        if ui.input(|i| i.key_pressed(Key::Enter)) {
                            chosen = matches.get(selected).map(|i| i.command.clone());
                        }
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height(340.0)
                            // Otherwise it starts at the size the last, shorter list left it.
                            .min_scrolled_height((matches.len() as f32 * 34.0).min(340.0))
                            .show(ui, |ui| {
                                for (index, item) in matches.iter().enumerate() {
                                    let is_selected = index == selected;
                                    let (rect, row) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 28.0),
                                        Sense::click(),
                                    );
                                    if is_selected || row.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            6,
                                            if is_selected {
                                                chrome.selected
                                            } else {
                                                chrome.hover
                                            },
                                        );
                                    }
                                    ui.painter().text(
                                        rect.left_center() + vec2(8.0, 0.0),
                                        Align2::LEFT_CENTER,
                                        &item.label,
                                        FontId::proportional(13.5),
                                        chrome.text,
                                    );
                                    ui.painter().text(
                                        rect.right_center() - vec2(8.0, 0.0),
                                        Align2::RIGHT_CENTER,
                                        &item.hint,
                                        FontId::proportional(12.0),
                                        chrome.muted,
                                    );
                                    row.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::Role::Button,
                                            true,
                                            &item.label,
                                        )
                                    });
                                    if row.clicked() {
                                        chosen = Some(item.command.clone());
                                    }
                                    if is_selected {
                                        row.scroll_to_me(None);
                                    }
                                }
                            });
                    });
            });
        if let Some(command) = chosen {
            self.run_command(ctx, command);
            close = true;
        }
        if close {
            self.picking_new_tab = false;
            ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("linecon-palette-input")));
        } else {
            self.palette = Some((query, selected));
        }
    }

    pub(super) fn unlock_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(mut unlock) = self.unlock.take() else {
            return;
        };
        let is_new = self.vault.lock().unwrap().is_new();
        let mut submit = false;
        let mut cancel = false;
        if let Some(opening) = &unlock.opening {
            match opening.try_recv() {
                Ok(Ok(file)) => {
                    self.vault.lock().unwrap().unlock_with(file);
                    unlock.opening = None;
                    cancel = true;
                }
                Ok(Err(e)) => {
                    unlock.error = Some(e.to_string());
                    unlock.passphrase.clear();
                    unlock.opening = None;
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
        let working = unlock.opening.is_some();
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("linecon-unlock"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - 200.0, screen.top() + 90.0))
            .show(ctx, |ui| {
                Frame::popup(ui.style()).fill(chrome.raised).inner_margin(Margin::same(14)).show(ui, |ui| {
                    ui.set_width(380.0);
                    let heading = if is_new { "Choose a passphrase" } else { "Unlock saved passwords" };
                    let label = ui.label(RichText::new(heading).size(15.0)).id;
                    if is_new {
                        ui.label(RichText::new(
                            "Saved passwords are encrypted with this. It cannot be recovered if forgotten.",
                        ).color(chrome.muted));
                    }
                    let edit = TextEdit::singleline(&mut *unlock.passphrase)
                        .password(true)
                        .id(egui::Id::unique("linecon-unlock-input"))
                        .desired_width(f32::INFINITY);
                    let response = ui.add_enabled(!working, edit).labelled_by(label);
                    if !working {
                        response.request_focus();
                    }
                    if let Some(error) = &unlock.error {
                        ui.label(RichText::new(error).color(chrome.danger));
                    }
                    ui.horizontal(|ui| {
                        if working {
                            ui.spinner();
                            ui.label(RichText::new("Unlocking…").color(chrome.muted));
                        } else {
                            submit = ui.button("Unlock").clicked()
                                || ui.input(|i| i.key_pressed(Key::Enter));
                        }
                        cancel = cancel
                            || ui.button("Skip").clicked()
                            || ui.input(|i| i.key_pressed(Key::Escape));
                    });
                });
            });
        if submit && !working && !unlock.passphrase.is_empty() {
            // Off this thread, so the window keeps drawing while the key is derived.
            let file = self.vault.lock().unwrap().file().to_path_buf();
            let passphrase = unlock.passphrase.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            let repaint = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(linecon_config::secrets::EncryptedFile::open(
                    &file,
                    &passphrase,
                ));
                repaint.request_repaint();
            });
            unlock.opening = Some(rx);
            unlock.error = None;
        }
        if cancel {
            ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("linecon-unlock-input")));
            let unlocked = !self.vault.lock().unwrap().is_locked();
            if let Some((identity, password, pane)) = unlock.then_save.take() {
                if unlocked {
                    self.save_password(identity, password, pane);
                } else {
                    self.info = Some("The password was not saved.".to_string());
                }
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

    /// Other panes in the broadcast group, leaving out any at a login or other question,
    /// where a command would be typed into a password prompt.
    pub(super) fn broadcast_peers(&self, source: PaneId) -> impl Iterator<Item = &PaneEntry> {
        self.panes.iter().filter_map(move |(id, peer)| {
            let ready = peer.broadcast
                && *id != source
                && peer.pane.shared.pending.lock().unwrap().is_none();
            ready.then_some(peer)
        })
    }

    pub(super) fn paste_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some((id, text)) = self.paste_confirm.clone() else {
            return;
        };
        let mut decision = None;
        let lines = text.lines().count();
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("linecon-paste"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - 240.0, screen.top() + 90.0))
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(460.0);
                        ui.label(RichText::new(format!("Paste {lines} lines?")).size(15.0));
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .max_height(220.0)
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(&text)
                                        .monospace()
                                        .size(12.0)
                                        .color(chrome.muted),
                                );
                            });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Paste").clicked()
                                || ui.input(|i| i.key_pressed(Key::Enter))
                            {
                                decision = Some(true);
                            }
                            if ui.button("Cancel").clicked()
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
                if let Some(entry) = self.panes.get(&id) {
                    let mode = entry.pane.shared.core.lock().unwrap().mode();
                    entry.pane.send(&keys::encode_paste(&text, mode));
                    // Goes everywhere a single line would have gone.
                    if entry.broadcast {
                        for peer in self.broadcast_peers(id) {
                            let mode = peer.pane.shared.core.lock().unwrap().mode();
                            peer.pane.send(&keys::encode_paste(&text, mode));
                        }
                    }
                }
            }
        }
    }
}

/// What the program was about to do when the settings turned out not to be saved.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Leave {
    Quit,
    Restart,
}

/// The question shown when leaving would lose changes that could not be written.
pub(super) struct UnsavedAsk {
    leave: Leave,
    pub(super) copy_path: String,
    note: Option<String>,
}

impl App {
    /// Whether the settings are safe on disk. Tries once more first. When they are not, asks
    /// what to do and returns false, and the caller stops.
    pub(super) fn can_leave(&mut self, leave: Leave) -> bool {
        self.save_now();
        if !self.dirty {
            return true;
        }
        if self.unsaved.is_none() {
            let copy_path = directories::UserDirs::new()
                .map(|d| d.home_dir().to_path_buf())
                .unwrap_or_default()
                .join("linecon0-settings.toml")
                .display()
                .to_string();
            self.unsaved = Some(UnsavedAsk {
                leave,
                copy_path,
                note: None,
            });
        }
        false
    }

    pub(super) fn restart_after_update(&mut self, ctx: &egui::Context) {
        let started = update::program_path().and_then(|exe| update::restart(&exe));
        match started {
            Ok(()) => {
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close)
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

    fn finish_leaving(&mut self, ctx: &egui::Context, leave: Leave) {
        match leave {
            Leave::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Leave::Restart => self.restart_after_update(ctx),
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
        // Read first: the modal takes Escape for itself.
        let stay_key = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut keep_open = true;
        let mut quit_anyway = false;
        let mut try_again = false;
        let mut save_copy = false;
        egui::Modal::new(egui::Id::unique("linecon-unsaved")).show(ctx, |ui| {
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
                save_copy = ui.button("Save a copy").clicked();
                let quit = egui::Button::new(RichText::new("Quit anyway").color(chrome.danger));
                quit_anyway = ui.add(quit).clicked();
                if ui.button("Cancel").clicked() || stay_key {
                    keep_open = false;
                }
            });
        });
        if save_copy {
            let path = std::path::PathBuf::from(ask.copy_path.trim());
            ask.note = Some(match linecon_config::save(&path, &self.config) {
                Ok(()) => format!("Saved a copy to {}.", path.display()),
                Err(e) => format!("Could not save the copy: {e}."),
            });
        }
        if try_again {
            self.last_failed_save = None;
            self.save_now();
            if !self.dirty {
                self.finish_leaving(ctx, ask.leave);
                return;
            }
            ask.note = Some("Still could not save.".to_string());
        }
        if quit_anyway {
            self.finish_leaving(ctx, ask.leave);
            return;
        }
        if keep_open {
            self.unsaved = Some(ask);
        }
    }
}
