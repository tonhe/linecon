//! The palette and the questions that sit above everything else.

use super::*;

pub(super) struct PaletteItem {
    pub(super) label: String,
    pub(super) hint: String,
    /// For a session: its folders and then where it connects, so a long row can be cut
    /// from the left of the folders. Empty for a command.
    pub(super) path: String,
    pub(super) place: String,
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
}

impl App {
    pub(super) fn palette_items(&self) -> Vec<PaletteItem> {
        let mut items = vec![];
        let mut add = |label: &str, hint: &str, command: Command| {
            items.push(PaletteItem {
                label: label.to_string(),
                hint: hint.to_string(),
                path: String::new(),
                place: String::new(),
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
        if self.vault.lock().unwrap().uses_file() {
            add(
                "Change passphrase…",
                "for saved passwords",
                Command::ChangePassphrase,
            );
        }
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
                path: String::new(),
                place: String::new(),
                command: Command::RunSnippet(snippet.text.clone()),
            });
        }
        for theme in &self.themes {
            items.push(PaletteItem {
                label: format!("Theme: {}", theme.name),
                hint: String::new(),
                path: String::new(),
                place: String::new(),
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
            path: String::new(),
            place: String::new(),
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
        let measure = |ctx: &egui::Context, text: &str, font: &FontId| -> f32 {
            ctx.fonts_mut(|f| {
                f.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            })
        };
        let mut typed_into = false;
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
                        typed_into = response.changed();
                        if ui.input(|i| i.key_pressed(Key::Enter)) && !typed_into {
                            chosen = matches.get(selected).map(|i| i.command.clone());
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
                        egui::ScrollArea::vertical()
                            .max_height(340.0)
                            // Otherwise it starts at the size the last, shorter list left it.
                            .min_scrolled_height((matches.len() as f32 * 34.0).min(340.0))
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
                                    let room = rect.width() - 16.0;
                                    let name_full = measure(ctx, &item.label, &name_font);
                                    let place_full = measure(ctx, &item.hint, &place_font);
                                    let gap = 12.0;
                                    let (name, place) = if name_full + gap + place_full <= room {
                                        (item.label.clone(), item.hint.clone())
                                    } else {
                                        // The name first, kept whole while it fits; the place
                                        // keeps at least a little room to show the host.
                                        let name_room =
                                            name_full.min((room - gap - 120.0).max(room * 0.5));
                                        let name = ellipsize_end(&item.label, name_room, &|t| {
                                            measure(ctx, t, &name_font)
                                        });
                                        let left = room - measure(ctx, &name, &name_font) - gap;
                                        let place = if left < 24.0 {
                                            String::new()
                                        } else {
                                            fit_place(&item.path, &item.place, left, &|t| {
                                                measure(ctx, t, &place_font)
                                            })
                                        };
                                        (name, place)
                                    };
                                    let clip = ui.painter().with_clip_rect(rect);
                                    clip.text(
                                        rect.left_center() + vec2(8.0, 0.0),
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
                                    if is_selected {
                                        row.scroll_to_me(None);
                                    }
                                }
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
            self.picking_new_tab = false;
            ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("linecon-palette-input")));
        } else {
            self.palette = Some((query, selected));
        }
    }

    /// Opens the change passphrase dialog, or says why there is nothing to change yet.
    pub(super) fn ask_to_change_passphrase(&mut self) {
        let vault = self.vault.lock().unwrap();
        if !vault.uses_file() {
            return;
        }
        if vault.is_new() {
            drop(vault);
            self.info = Some(
                "There is no passphrase yet. One is chosen when the first password is saved."
                    .to_string(),
            );
            return;
        }
        drop(vault);
        self.change_passphrase = Some(ChangePassphrase::default());
    }

    pub(super) fn change_passphrase_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(mut change) = self.change_passphrase.take() else {
            return;
        };
        let mut close = false;
        if let Some(working) = &change.working {
            match working.try_recv() {
                Ok(Ok((opened, new))) => {
                    change.working = None;
                    match self.vault.lock().unwrap().change_passphrase(opened, new) {
                        Ok(()) => {
                            self.info =
                                Some("The passphrase for saved passwords was changed.".to_string());
                            close = true;
                        }
                        Err(e) => change.error = Some(e.to_string()),
                    }
                }
                Ok(Err(e)) => {
                    change.error = Some(e.to_string());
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
        let working = change.working.is_some();
        let mut submit = false;
        let first = egui::Id::unique("linecon-passphrase-current");
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("linecon-change-passphrase"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - 200.0, screen.top() + 90.0))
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
                    if !change.focused {
                        ui.memory_mut(|m| m.request_focus(first));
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
                            submit = ui.button("Change").clicked()
                                || ui.input(|i| i.key_pressed(Key::Enter));
                        }
                        close = close
                            || ui.button("Cancel").clicked()
                            || ui.input(|i| i.key_pressed(Key::Escape));
                    });
                });
            });
        if submit && !working && !close {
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
