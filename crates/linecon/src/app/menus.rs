//! The menus. One description, shown natively on macOS and inside the window elsewhere, as a
//! native menu on Linux would need GTK, and the program has to stay a single portable file.

use super::*;

pub(super) const RELEASES: &str = "https://github.com/tonhe/linecon/releases";
pub(super) const ISSUES: &str = "https://github.com/tonhe/linecon/issues";
pub(super) const HELP: &str = "https://github.com/tonhe/linecon#readme";

#[derive(Clone)]
pub(super) struct MenuEntry {
    pub(super) label: &'static str,
    pub(super) shortcut: Option<Chord>,
    pub(super) command: Command,
}

/// A key combination. The menus are the only list of them: the window's key handling reads
/// the same entries, so nothing can have a shortcut that its menu item does not show.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Chord {
    /// Cmd on macOS, Ctrl+Shift elsewhere, since plain Ctrl belongs to the device.
    Command(&'static str),
    Ctrl(&'static str),
    Alt(&'static str),
    /// Alt and Shift together, which is how Windows Terminal moves a pane divider.
    AltShift(&'static str),
    /// Command and Alt together (Cmd+Option on macOS, Ctrl+Shift+Alt elsewhere).
    CommandAlt(&'static str),
}

impl Chord {
    /// How the window's menus and the palette write it.
    pub(super) fn text(self) -> String {
        match self {
            Chord::Command(key) => shortcut(key),
            Chord::Ctrl(key) if cfg!(target_os = "macos") => format!("⌃{key}"),
            Chord::Ctrl(key) => format!("Ctrl+{key}"),
            Chord::Alt(key) if cfg!(target_os = "macos") => format!("⌥{}", arrow_name(key)),
            Chord::Alt(key) => format!("Alt+{}", arrow_name(key)),
            Chord::AltShift(key) if cfg!(target_os = "macos") => format!("⌥⇧{}", arrow_name(key)),
            Chord::AltShift(key) => format!("Alt+Shift+{}", arrow_name(key)),
            Chord::CommandAlt(key) if cfg!(target_os = "macos") => format!("⌘⌥{}", arrow_name(key)),
            Chord::CommandAlt(key) => format!("Ctrl+Shift+Alt+{}", arrow_name(key)),
        }
    }

    pub(super) fn key(self) -> Option<Key> {
        match self {
            Chord::Command(key)
            | Chord::Ctrl(key)
            | Chord::Alt(key)
            | Chord::AltShift(key)
            | Chord::CommandAlt(key) => Key::from_name(key),
        }
    }

    pub(super) fn modifiers(self) -> Modifiers {
        match self {
            Chord::Command(_) if cfg!(target_os = "macos") => Modifiers::MAC_CMD,
            Chord::Command(_) => Modifiers::CTRL | Modifiers::SHIFT,
            Chord::Ctrl(_) => Modifiers::CTRL,
            Chord::Alt(_) => Modifiers::ALT,
            Chord::AltShift(_) => Modifiers::ALT | Modifiers::SHIFT,
            Chord::CommandAlt(_) if cfg!(target_os = "macos") => {
                Modifiers::MAC_CMD | Modifiers::ALT
            }
            Chord::CommandAlt(_) => Modifiers::CTRL | Modifiers::SHIFT | Modifiers::ALT,
        }
    }

    /// The same keys, spelled for the native menu.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn accelerator(self) -> String {
        match self {
            Chord::Command(key) => format!("Cmd+{key}"),
            Chord::Ctrl(key) => format!("Ctrl+{key}"),
            Chord::Alt(key) => format!("Alt+{key}"),
            Chord::AltShift(key) => format!("Alt+Shift+{key}"),
            Chord::CommandAlt(key) => format!("Cmd+Alt+{key}"),
        }
    }
}

/// Whether the events hold a press of `key` that is not an auto-repeat.
pub(super) fn has_fresh_press(events: &[egui::Event], key: Key) -> bool {
    events.iter().any(
        |e| matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, .. } if *k == key),
    )
}

fn arrow_name(key: &str) -> &str {
    key.strip_prefix("Arrow").unwrap_or(key)
}

/// Copy and paste have to reach text fields, and those only hear the keys themselves. A menu
/// taking the keys would swallow them, so these two name their shortcut without claiming it.
/// Send Break does the same: a native key equivalent repeats while held, and the window's own
/// key handling can tell a repeat from a press.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn window_handles_keys(command: &Command) -> bool {
    matches!(command, Command::Copy | Command::Paste | Command::SendBreak)
}

pub(super) type MenuColumn = (&'static str, Vec<Option<MenuEntry>>);

fn item(label: &'static str, shortcut: Option<Chord>, command: Command) -> Option<MenuEntry> {
    Some(MenuEntry {
        label,
        shortcut,
        command,
    })
}

/// Everything the menus offer. `None` is a separator.
pub(super) fn menu_columns(updates: bool) -> Vec<MenuColumn> {
    let mut app = vec![item("About linecon0", None, Command::About)];
    if updates {
        app.push(item("Check for Updates…", None, Command::CheckForUpdates));
    }
    app.push(None);
    app.push(item(
        "Preferences…",
        Some(Chord::Command(",")),
        Command::GlobalSettings,
    ));
    let mut file = vec![
        item("New Tab", Some(Chord::Command("T")), Command::NewTab),
        item(
            "Find or Connect…",
            Some(Chord::Command("K")),
            Command::FindConnection,
        ),
        None,
        item(
            "Export Sessions…",
            None,
            Command::ExportSessions { with_logins: false },
        ),
        item("Import SSH Config", None, Command::ImportSshConfig),
        None,
        item("Close Pane", Some(Chord::Command("W")), Command::ClosePane),
    ];
    if !cfg!(target_os = "macos") {
        app.append(&mut file);
        file = app;
        file.push(None);
        file.push(item("Quit", None, Command::Quit));
        app = Vec::new();
    }
    let mut columns: Vec<MenuColumn> = Vec::new();
    if cfg!(target_os = "macos") {
        columns.push(("linecon0", app));
    }
    columns.push(("File", file));
    columns.push((
        "Edit",
        vec![
            item("Copy", Some(Chord::Command("C")), Command::Copy),
            item("Paste", Some(Chord::Command("V")), Command::Paste),
        ],
    ));
    columns.push((
        "View",
        vec![
            item(
                "Session Manager",
                Some(Chord::Command("O")),
                Command::SessionManager,
            ),
            item(
                "Toggle Sidebar",
                Some(Chord::Command("B")),
                Command::ToggleSidebar,
            ),
            item(
                "Focus Sidebar",
                Some(Chord::Command("L")),
                Command::FocusSidebar,
            ),
            None,
            item("Sessions in Sidebar", None, Command::ShowSessionsInSidebar),
            item(
                "Sessions in Separate Window",
                None,
                Command::ShowSessionsInWindow,
            ),
            None,
            item(
                "Command Palette…",
                Some(Chord::Command("P")),
                Command::OpenPalette,
            ),
            None,
            item(
                "Search Scrollback",
                Some(Chord::Command("F")),
                Command::Search,
            ),
            item(
                "File Browser",
                Some(Chord::Command("S")),
                Command::ToggleFiles,
            ),
            item(
                "Session Settings",
                Some(Chord::Command("I")),
                Command::SessionSettings,
            ),
        ],
    ));
    columns.push((
        "Session",
        vec![
            item("Reconnect", Some(Chord::Command("R")), Command::Reconnect),
            item("Send Break", Some(Chord::Command("J")), Command::SendBreak),
            None,
            item("Log Session", None, Command::ToggleLogging),
            item("Open Current Log", None, Command::OpenCurrentLog),
            item("Open Log Folder", None, Command::OpenLogFolder),
            None,
            item(
                "Split Right",
                Some(Chord::Command("D")),
                Command::SplitRight,
            ),
            item("Split Down", Some(Chord::Command("E")), Command::SplitDown),
            None,
            item("Make Panes Equal", None, Command::MakePanesEqual),
            item(
                "Move Divider Right",
                Some(Chord::AltShift("ArrowRight")),
                Command::MoveDivider(Direction::Right),
            ),
            item(
                "Move Divider Left",
                Some(Chord::AltShift("ArrowLeft")),
                Command::MoveDivider(Direction::Left),
            ),
            item(
                "Move Divider Down",
                Some(Chord::AltShift("ArrowDown")),
                Command::MoveDivider(Direction::Down),
            ),
            item(
                "Move Divider Up",
                Some(Chord::AltShift("ArrowUp")),
                Command::MoveDivider(Direction::Up),
            ),
            None,
            item("Zoom Pane", Some(Chord::Command("Z")), Command::ZoomPane),
            item(
                "Focus Pane Left",
                Some(Chord::CommandAlt("ArrowLeft")),
                Command::FocusPane(Direction::Left),
            ),
            item(
                "Focus Pane Right",
                Some(Chord::CommandAlt("ArrowRight")),
                Command::FocusPane(Direction::Right),
            ),
            item(
                "Focus Pane Up",
                Some(Chord::CommandAlt("ArrowUp")),
                Command::FocusPane(Direction::Up),
            ),
            item(
                "Focus Pane Down",
                Some(Chord::CommandAlt("ArrowDown")),
                Command::FocusPane(Direction::Down),
            ),
            None,
            item("Next Tab", Some(Chord::Ctrl("Tab")), Command::NextTab),
            item(
                "Next Pane",
                Some(Chord::Alt("ArrowRight")),
                Command::NextPane,
            ),
            item(
                "Previous Pane",
                Some(Chord::Alt("ArrowLeft")),
                Command::PreviousPane,
            ),
        ],
    ));
    columns.push((
        "Help",
        vec![
            item("linecon0 Help", None, Command::OpenUrl(HELP)),
            item("Release Notes", None, Command::OpenUrl(RELEASES)),
            item("Report an Issue", None, Command::OpenUrl(ISSUES)),
        ],
    ));
    columns
}

impl App {
    /// Whether a menu item does anything right now. The sidebar items do nothing while the
    /// sessions live in the separate window, the session items need an open session, and the
    /// file browser needs an SSH one.
    pub(super) fn menu_enabled(&self, command: &Command) -> bool {
        let pane = self.focused_pane().and_then(|id| self.panes.get(&id));
        match command {
            Command::ToggleSidebar | Command::FocusSidebar => !self.config.use_session_manager,
            Command::Reconnect
            | Command::SendBreak
            | Command::ToggleLogging
            | Command::OpenCurrentLog
            | Command::SplitRight
            | Command::SplitDown
            | Command::NextPane
            | Command::PreviousPane
            | Command::Search
            | Command::ClosePane => pane.is_some(),
            Command::ToggleFiles => {
                pane.is_some_and(|e| e.pane.spec.settings.get("Protocol") == Some("ssh"))
            }
            _ => true,
        }
    }

    /// Whether a menu item carries a mark: the place the sessions are shown.
    pub(super) fn menu_checked(&self, command: &Command) -> bool {
        match command {
            Command::ShowSessionsInSidebar => !self.config.use_session_manager,
            Command::ShowSessionsInWindow => self.config.use_session_manager,
            _ => false,
        }
    }

    /// The menu row, where menus live inside the window.
    pub(super) fn menu_bar(&mut self, ui: &mut Ui) {
        let mut chosen = None;
        let columns = menu_columns(self.update_key.is_some());
        ui.horizontal_centered(|ui| {
            for (title, entries) in &columns {
                ui.menu_button(*title, |ui| {
                    for entry in entries {
                        match entry {
                            None => {
                                ui.separator();
                            }
                            Some(entry) => {
                                let checked = self.menu_checked(&entry.command);
                                let mut button = egui::Button::selectable(checked, entry.label);
                                if let Some(chord) = entry.shortcut {
                                    button = button.shortcut_text(chord.text());
                                }
                                let enabled = self.menu_enabled(&entry.command);
                                if ui.add_enabled(enabled, button).clicked() {
                                    chosen = Some(entry.command.clone());
                                    ui.close();
                                }
                            }
                        }
                    }
                });
            }
        });
        if let Some(command) = chosen {
            let ctx = ui.ctx().clone();
            self.run_command(&ctx, command);
        }
    }

    /// Runs whatever was chosen from the native menus since the last frame.
    pub(super) fn poll_native_menu(&mut self, ctx: &egui::Context) {
        for command in crate::native_menu::take_chosen() {
            self.run_command(ctx, command);
        }
    }

    pub(super) fn about_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        if !self.about_open {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("linecon-about"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - 190.0, screen.top() + 110.0))
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(16))
                    .show(ui, |ui| {
                        ui.set_width(350.0);
                        ui.label(RichText::new("linecon0").size(20.0));
                        ui.add_space(6.0);
                        ui.label(format!("By {AUTHOR}"));
                        ui.label(format!(
                            "Version {} (PuTTY {})",
                            linecon_engine::VERSION,
                            linecon_engine::PUTTY_COMMIT
                        ));
                        if !self.renderer_info.is_empty() {
                            ui.label(RichText::new(&self.renderer_info).color(chrome.muted));
                        }
                        ui.label(
                            RichText::new(format!(
                                "Drawing {} frames a second, {:.1} ms each to build",
                                self.frame_stats.per_second, self.frame_stats.build_ms
                            ))
                            .color(chrome.muted),
                        );
                        if !self.frame_stats.causes.is_empty() {
                            ui.label(
                                RichText::new(&self.frame_stats.causes)
                                    .size(11.0)
                                    .color(chrome.muted),
                            );
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "MIT licensed, built on PuTTY by Simon Tatham and contributors. \
                                 Run linecon --licenses for every notice it carries.",
                            )
                            .color(chrome.muted),
                        );
                        ui.add_space(10.0);
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
            });
        if close {
            self.about_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chords() -> Vec<(&'static str, Chord)> {
        menu_columns(true)
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .flatten()
            .filter_map(|e| e.shortcut.map(|chord| (e.label, chord)))
            .collect()
    }

    #[test]
    fn every_shortcut_is_a_real_key_used_once() {
        let chords = chords();
        for (index, (label, chord)) in chords.iter().enumerate() {
            assert!(chord.key().is_some(), "{label}");
            let same = |(_, other): &(&str, Chord)| other == chord;
            assert!(!chords[..index].iter().any(same), "{label}");
        }
    }

    /// A label that joins two things with a slash reads badly.
    #[test]
    fn no_menu_label_joins_two_names_with_a_slash() {
        for (_, entries) in menu_columns(true) {
            for entry in entries.into_iter().flatten() {
                assert!(!entry.label.contains(" / "), "{}", entry.label);
            }
        }
    }

    /// Everything the window has always answered to is still there.
    #[test]
    fn the_menus_name_every_shortcut() {
        let chords: Vec<Chord> = chords().into_iter().map(|(_, chord)| chord).collect();
        for key in [
            ",", "B", "C", "D", "E", "F", "I", "J", "K", "L", "O", "P", "R", "S", "T", "V", "W",
        ] {
            assert!(chords.contains(&Chord::Command(key)), "{key}");
        }
        assert!(chords.contains(&Chord::Ctrl("Tab")));
        assert!(chords.contains(&Chord::Alt("ArrowRight")));
        assert!(chords.contains(&Chord::Alt("ArrowLeft")));
    }

    fn press(repeat: bool) -> egui::Event {
        egui::Event::Key {
            key: Key::J,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: Modifiers::CTRL | Modifiers::SHIFT,
        }
    }

    /// A held Send Break key sends one break, not a stream.
    #[test]
    fn a_repeated_key_is_not_a_fresh_press() {
        assert!(has_fresh_press(&[press(false)], Key::J));
        assert!(!has_fresh_press(&[press(true)], Key::J));
        assert!(!has_fresh_press(&[], Key::J));
        assert!(!has_fresh_press(&[press(false)], Key::K));
    }

    #[test]
    fn native_menus_leave_copy_and_paste_to_the_window() {
        assert!(window_handles_keys(&Command::Copy));
        assert!(window_handles_keys(&Command::Paste));
        assert!(window_handles_keys(&Command::SendBreak));
        assert!(!window_handles_keys(&Command::SessionSettings));
    }
}
