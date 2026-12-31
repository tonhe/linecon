//! The menus. One description, shown natively on macOS and inside the window elsewhere, as a
//! native menu on Linux would need GTK, and the program has to stay a single portable file.

use super::*;
use crate::style::scrolling_menu_below;

pub(super) const RELEASES: &str = "https://github.com/tonhe/linecon/releases";
pub(super) const ISSUES: &str = "https://github.com/tonhe/linecon/issues";
pub(super) const HELP: &str = "https://github.com/tonhe/linecon#readme";
/// The marker an installed update leaves once its card is put away. It brings the card back.
pub(crate) const RESTART_TO_UPDATE: &str = "Restart to Update";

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
    /// Ctrl and Shift on every platform, Ctrl being the real Control key on macOS too.
    CtrlShift(&'static str),
    Alt(&'static str),
    /// Alt and Shift together, which is how Windows Terminal moves a pane divider.
    AltShift(&'static str),
    /// Command and Alt together (Cmd+Option on macOS, Ctrl+Shift+Alt elsewhere).
    CommandAlt(&'static str),
    /// Command and Shift together (Cmd+Shift on macOS). Elsewhere Command already holds
    /// Shift, so it adds Alt instead: Ctrl+Shift+Alt.
    CommandShift(&'static str),
}

impl Chord {
    /// How the window's menus and the palette write it.
    pub(super) fn text(self) -> String {
        match self {
            Chord::Command(key) => shortcut(symbol_name(key)),
            Chord::Ctrl(key) if cfg!(target_os = "macos") => format!("⌃{key}"),
            Chord::Ctrl(key) => format!("Ctrl+{key}"),
            Chord::CtrlShift(key) if cfg!(target_os = "macos") => format!("⌃⇧{key}"),
            Chord::CtrlShift(key) => format!("Ctrl+Shift+{key}"),
            Chord::Alt(key) if cfg!(target_os = "macos") => format!("⌥{}", arrow_name(key)),
            Chord::Alt(key) => format!("Alt+{}", arrow_name(key)),
            Chord::AltShift(key) if cfg!(target_os = "macos") => format!("⌥⇧{}", arrow_name(key)),
            Chord::AltShift(key) => format!("Alt+Shift+{}", arrow_name(key)),
            Chord::CommandAlt(key) if cfg!(target_os = "macos") => format!("⌘⌥{}", arrow_name(key)),
            Chord::CommandAlt(key) => format!("Ctrl+Shift+Alt+{}", arrow_name(key)),
            Chord::CommandShift(key) if cfg!(target_os = "macos") => format!("⌘⇧{key}"),
            Chord::CommandShift(key) => format!("Ctrl+Shift+Alt+{key}"),
        }
    }

    pub(super) fn key(self) -> Option<Key> {
        match self {
            Chord::Command(key)
            | Chord::Ctrl(key)
            | Chord::CtrlShift(key)
            | Chord::Alt(key)
            | Chord::AltShift(key)
            | Chord::CommandAlt(key)
            | Chord::CommandShift(key) => Key::from_name(key),
        }
    }

    pub(super) fn modifiers(self) -> Modifiers {
        match self {
            Chord::Command(_) if cfg!(target_os = "macos") => Modifiers::MAC_CMD,
            Chord::Command(_) => Modifiers::CTRL | Modifiers::SHIFT,
            Chord::Ctrl(_) => Modifiers::CTRL,
            Chord::CtrlShift(_) => Modifiers::CTRL | Modifiers::SHIFT,
            Chord::Alt(_) => Modifiers::ALT,
            Chord::AltShift(_) => Modifiers::ALT | Modifiers::SHIFT,
            Chord::CommandAlt(_) if cfg!(target_os = "macos") => {
                Modifiers::MAC_CMD | Modifiers::ALT
            }
            Chord::CommandAlt(_) => Modifiers::CTRL | Modifiers::SHIFT | Modifiers::ALT,
            Chord::CommandShift(_) if cfg!(target_os = "macos") => {
                Modifiers::MAC_CMD | Modifiers::SHIFT
            }
            Chord::CommandShift(_) => Modifiers::CTRL | Modifiers::SHIFT | Modifiers::ALT,
        }
    }

    /// The same keys, spelled for the native menu.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn accelerator(self) -> String {
        match self {
            Chord::Command(key) => format!("Cmd+{}", accelerator_name(key)),
            Chord::Ctrl(key) => format!("Ctrl+{key}"),
            Chord::CtrlShift(key) => format!("Ctrl+Shift+{key}"),
            Chord::Alt(key) => format!("Alt+{key}"),
            Chord::AltShift(key) => format!("Alt+Shift+{key}"),
            Chord::CommandAlt(key) => format!("Cmd+Alt+{key}"),
            Chord::CommandShift(key) => format!("Cmd+Shift+{key}"),
        }
    }
}

/// Whether the events hold a press of `key` that is not an auto-repeat.
pub(super) fn has_fresh_press(events: &[egui::Event], key: Key) -> bool {
    events.iter().any(
        |e| matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, .. } if *k == key),
    )
}

/// How a key that is not a letter is written in a shortcut shown to people.
fn symbol_name(key: &str) -> &str {
    match key {
        "Plus" => "+",
        "Minus" => "-",
        other => other,
    }
}

/// The same keys as the native menu spells them.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn accelerator_name(key: &str) -> &str {
    match key {
        "Plus" => "=",
        other => symbol_name(other),
    }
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

/// Whether an item can carry a mark, so the native menu makes it a check item. Every
/// command `App::menu_checked` can mark has to be here.
pub(super) fn menu_checkable(command: &Command) -> bool {
    matches!(
        command,
        Command::ShowSessionsInSidebar
            | Command::ShowSessionsInWindow
            | Command::ToggleSidebar
            | Command::ToggleLogging
    )
}

/// Everything the menus offer. `None` is a separator. `passphrase` is true when saved
/// passwords are kept in the encrypted file, whose passphrase can be changed.
pub(super) fn menu_columns(updates: bool, passphrase: bool) -> Vec<MenuColumn> {
    let about = item("About linecon0", None, Command::About);
    let mut app = Vec::new();
    let mut help = vec![
        item("linecon0 Help", None, Command::OpenUrl(HELP)),
        item("Release Notes", None, Command::OpenUrl(RELEASES)),
        item("Report an Issue", None, Command::OpenUrl(ISSUES)),
    ];
    if cfg!(target_os = "macos") {
        app.push(about);
    } else {
        help.push(about);
    }
    if updates {
        app.push(item("Check for Updates…", None, Command::CheckForUpdates));
    }
    if !app.is_empty() {
        app.push(None);
    }
    // Current Macs call this item Settings; elsewhere it is named like the sidebar button and the palette entry.
    app.push(if cfg!(target_os = "macos") {
        item(
            "Settings…",
            Some(Chord::Command(",")),
            Command::GlobalSettings,
        )
    } else {
        item(
            "Global settings…",
            Some(Chord::Command(",")),
            Command::GlobalSettings,
        )
    });
    if passphrase {
        app.push(item("Change Passphrase…", None, Command::ChangePassphrase));
    }
    let mut file = vec![
        item("New Tab", Some(Chord::Command("T")), Command::NewTab),
        item("Reopen Last Sessions", None, Command::ReopenLastSessions),
        item(
            "Reopen Closed Tab",
            Some(Chord::CommandShift("T")),
            Command::ReopenClosedTab,
        ),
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
        item("Import\u{2026}", None, Command::ImportFiles),
        item("Import SSH Config\u{2026}", None, Command::ImportSshConfig),
        #[cfg(windows)]
        item(
            "Import PuTTY Sessions",
            None,
            Command::ImportRegistry { kitty: false },
        ),
        #[cfg(windows)]
        item(
            "Import KiTTY Sessions",
            None,
            Command::ImportRegistry { kitty: true },
        ),
        None,
        item("Close Pane", Some(Chord::Command("W")), Command::ClosePane),
    ];
    if !cfg!(target_os = "macos") {
        app.append(&mut file);
        file = app;
        file.push(None);
        file.push(item("Quit", Some(Chord::Command("Q")), Command::Quit));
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
            item("Select All", None, Command::SelectAll),
            None,
            item("Find…", Some(Chord::Command("F")), Command::Search),
            None,
            item("Clear Scrollback", None, Command::ClearScrollback),
            item(
                "Clear Screen and Scrollback",
                None,
                Command::ClearScreenAndScrollback,
            ),
            item(
                "Reset Terminal",
                Some(Chord::CommandAlt("R")),
                Command::ResetTerminal,
            ),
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
            item("Sidebar", Some(Chord::Command("B")), Command::ToggleSidebar),
            item(
                "Focus Sidebar",
                Some(Chord::Command("L")),
                Command::FocusSidebar,
            ),
            None,
            item(
                "Bigger Text",
                Some(Chord::Command("Plus")),
                Command::BiggerText,
            ),
            item(
                "Smaller Text",
                Some(Chord::Command("Minus")),
                Command::SmallerText,
            ),
            item(
                "Reset Text Size",
                Some(Chord::Command("0")),
                Command::ResetTextSize,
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
                "File Browser",
                Some(Chord::Command("S")),
                Command::ToggleFiles,
            ),
            item(
                "Focus Files",
                Some(Chord::Command("G")),
                Command::FocusFiles,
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
            item("Disconnect", None, Command::Disconnect),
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
            item("Move Pane to New Tab", None, Command::MovePaneToNewTab),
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
                "Previous Tab",
                Some(Chord::CtrlShift("Tab")),
                Command::PreviousTab,
            ),
            item(
                "Move Tab Left",
                Some(Chord::Command("PageUp")),
                Command::MoveTabLeft,
            ),
            item(
                "Move Tab Right",
                Some(Chord::Command("PageDown")),
                Command::MoveTabRight,
            ),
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
        "Window",
        vec![item(
            "Move Tab to New Window",
            None,
            Command::MoveTabToNewWindow,
        )],
    ));
    columns.push(("Help", help));
    columns
}

impl App {
    pub(super) fn menu_columns(&self) -> Vec<MenuColumn> {
        menu_columns(
            self.update_key.is_some(),
            self.vault.lock().unwrap().uses_file(),
        )
    }

    /// Whether a menu item does anything right now. The sidebar items do nothing while the
    /// sessions live in the separate window, the session items need an open session, and the
    /// file browser needs an SSH one.
    pub(super) fn menu_enabled(&self, command: &Command) -> bool {
        let pane = self.focused_pane().and_then(|id| self.panes.get(&id));
        match command {
            Command::ToggleSidebar | Command::FocusSidebar => !self.config.use_session_manager,
            Command::BiggerText | Command::SmallerText | Command::ResetTextSize => pane.is_some(),
            Command::Disconnect => {
                pane.is_some_and(|e| !matches!(e.pane.status(), Status::Closed { .. }))
            }
            Command::Reconnect
            | Command::SendBreak
            | Command::ClearScrollback
            | Command::ClearScreenAndScrollback
            | Command::ResetTerminal
            | Command::ToggleLogging
            | Command::OpenCurrentLog
            | Command::SplitRight
            | Command::SplitDown
            | Command::Search
            | Command::Copy
            | Command::SelectAll
            | Command::ClosePane => pane.is_some(),
            Command::NextTab | Command::PreviousTab => self.tabs().len() > 1,
            Command::NextPane | Command::PreviousPane => self.current_tab().is_some_and(|tab| {
                let mut ids = Vec::new();
                tab.layout.panes(&mut ids);
                ids.len() > 1
            }),
            Command::ToggleFiles | Command::FocusFiles => {
                pane.is_some_and(|e| e.pane.spec.settings.get("Protocol") == Some("ssh"))
            }
            Command::MovePaneToNewTab => self.current_tab().is_some_and(|tab| {
                let mut ids = Vec::new();
                tab.layout.panes(&mut ids);
                ids.len() > 1
            }),
            Command::ReopenLastSessions => self.reopen_offer_available(),
            Command::ReopenClosedTab => !self.closed_tabs.is_empty(),
            Command::MoveTabToNewWindow => self.tear_off_problem(self.current).is_none(),
            _ => true,
        }
    }

    /// Whether a menu item carries a mark: where the sessions are shown, whether the sidebar is
    /// open, whether the focused session is logged. A log still being opened counts, since the item
    /// stops that one too.
    pub(super) fn menu_checked(&self, command: &Command) -> bool {
        match command {
            Command::ShowSessionsInSidebar => !self.config.use_session_manager,
            Command::ShowSessionsInWindow => self.config.use_session_manager,
            Command::ToggleSidebar => self.sidebar_showing() && !self.config.use_session_manager,
            Command::ToggleLogging => self
                .focused_pane()
                .and_then(|id| self.panes.get(&id))
                .is_some_and(|e| e.pane.is_log_active()),
            _ => false,
        }
    }

    /// Which titles go on which row of the menu bar: all on one when they fit across
    /// `width`, and otherwise wrapped onto more rows so every menu stays inside the window.
    pub(super) fn menu_bar_rows(&self, ctx: &egui::Context, width: f32) -> Vec<Vec<usize>> {
        let style = ctx.global_style();
        let font = style
            .text_styles
            .get(&egui::TextStyle::Button)
            .cloned()
            .unwrap_or_default();
        let pad = style.spacing.button_padding.x * 2.0;
        let gap = style.spacing.item_spacing.x;
        let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
        let mut used = 0.0;
        for (index, (title, _)) in self.menu_columns().iter().enumerate() {
            let wide =
                ctx.fonts_mut(|f| {
                    f.layout_no_wrap(title.to_string(), font.clone(), egui::Color32::WHITE)
                })
                .size()
                .x + pad;
            let row = rows.last_mut().expect("one row");
            if !row.is_empty() && used + gap + wide > width {
                rows.push(vec![index]);
                used = wide;
            } else {
                used += if row.is_empty() { wide } else { gap + wide };
                row.push(index);
            }
        }
        rows
    }

    /// The menu row, where menus live inside the window. F10, or Alt pressed and released on
    /// its own, moves the keyboard to the first title; leaving the menus gives it back. With
    /// `f10_to_device` on, F10 in the terminal is left for the device.
    pub(super) fn menu_bar(&mut self, ui: &mut Ui, rows: &[Vec<usize>]) {
        let ctx = ui.ctx().clone();
        let tapped = ctx.input(|i| self.menu_keys.alt_tapped(&i.raw.events));
        let f10_for_device = self.config.f10_to_device
            && self
                .focused_pane()
                .is_some_and(|id| ctx.memory(|m| m.has_focus(terminal_id(id))));
        let summoned = (!f10_for_device && take_plain_key(&ctx, Key::F10)) || tapped;
        self.menu_keys_before_drawing(&ctx, summoned);

        let mut chosen = None;
        let columns = self.menu_columns();
        let tear_off_problem = self.tear_off_problem(self.current);
        let targets = self.menu_move_targets(self.current);
        let mut enter = self.menu_keys.enter;
        let mut submenu = None;
        let mut titles = Vec::new();
        let mut popups = Vec::new();
        let keyboard_only =
            self.menu_keys.active.is_some() && ctx.input(|i| i.pointer.delta() == egui::Vec2::ZERO);
        // egui's menu bar draws plain titles: no border or fill until hovered or open.
        for (row_number, row) in rows.iter().enumerate() {
            egui::MenuBar::new().ui(ui, |ui| {
                for &index in row {
                    let (title, entries) = &columns[index];
                    // Where the title was last frame: a menu can't open before its title is drawn.
                    let opener = (self.menu_keys.titles.get(titles.len()))
                        .and_then(|id| ctx.read_response(*id))
                        .map_or(ui.max_rect(), |title| title.interact_rect);
                    if keyboard_only {
                        forget_open_menu(ui);
                    }
                    let shown = ui.menu_button(*title, |ui| {
                        scrolling_menu_below(ui, opener, |ui| {
                            // Wide enough that a shortcut is pushed to the right edge, clear of its label.
                            ui.set_min_width(260.0);
                            let mut first = None;
                            for entry in entries {
                                match entry {
                                    None => {
                                        ui.separator();
                                    }
                                    Some(entry) => {
                                        let checked = self.menu_checked(&entry.command);
                                        let enabled = self.menu_enabled(&entry.command);
                                        let off = (entry.command == Command::MoveTabToNewWindow)
                                            .then_some(tear_off_problem)
                                            .flatten();
                                        let mut response = check_row(ui, entry, checked, enabled);
                                        if let Some(why) = off {
                                            response = response.on_disabled_hover_text(why);
                                        }
                                        if response.clicked() {
                                            chosen = Some(entry.command.clone());
                                            ui.close();
                                        }
                                        if enabled && first.is_none() {
                                            first = Some(response);
                                        }
                                    }
                                }
                            }
                            if *title == "Window" && !targets.is_empty() {
                                let shown = ui.menu_button("Move Tab to Window", |ui| {
                                    for (key, name) in &targets {
                                        if ui.button(name).clicked() {
                                            chosen = Some(Command::MoveTabToWindow(*key));
                                            ui.close();
                                        }
                                    }
                                });
                                submenu = Some((shown.response.id, shown.inner.is_some()));
                            }
                            // Opened from the keyboard: its first item takes the keyboard once the
                            // menu is really drawn (egui sizes a new popup invisibly first).
                            if enter == Some(index) && !ui.is_sizing_pass() {
                                match first {
                                    Some(first) if first.has_focus() => enter = None,
                                    Some(first) => first.request_focus(),
                                    None => enter = None,
                                }
                            }
                        })
                    });
                    let popup = egui::Popup::default_response_id(&shown.response);
                    // Enter on a focused title opens its menu: go on to the first item.
                    if shown.response.clicked()
                        && !ui.input(|i| i.pointer.any_click())
                        && egui::Popup::is_id_open(ui.ctx(), popup)
                    {
                        enter = Some(index);
                    }
                    titles.push(shown.response.id);
                    popups.push(popup);
                }
                if row_number + 1 == rows.len() && self.update_waiting() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.link(RESTART_TO_UPDATE).clicked() {
                            chosen = Some(Command::CheckForUpdates);
                        }
                    });
                }
            });
        }
        self.menu_keys.enter = enter;
        self.menu_keys.submenu = submenu;
        self.menu_keys.titles = titles;
        self.menu_keys.popups = popups;
        self.menu_keys_after_drawing(&ctx, chosen.is_some());
        if let Some(command) = chosen {
            spend_choosing_key(&ctx);
            self.run_command(&ctx, command);
        }
    }

    /// F10 or an Alt tap enters the menu row (or leaves it, when already there); on a title,
    /// Left and Right move between titles and Down opens the menu. In an open menu, however it
    /// was opened, Left and Right open the one beside it.
    fn menu_keys_before_drawing(&mut self, ctx: &egui::Context, summoned: bool) {
        let keys = &mut self.menu_keys;
        let focused = ctx.memory(|m| m.focused());
        if summoned {
            if let Some(back) = keys.active.take() {
                keys.enter = None;
                for popup in &keys.popups {
                    egui::Popup::close_id(ctx, *popup);
                }
                give_keyboard_back(ctx, back, focused);
            } else if let Some(first) = keys.titles.first() {
                keys.active = Some(focused);
                keys.last_focus = Some(*first);
                ctx.memory_mut(|m| m.request_focus(*first));
            }
            return;
        }
        let on_title = focused.and_then(|f| keys.titles.iter().position(|t| *t == f));
        let opened = keys
            .popups
            .iter()
            .position(|p| egui::Popup::is_id_open(ctx, *p));
        let Some(index) = on_title.or(opened) else {
            return;
        };
        let count = keys.titles.len();
        let open = opened.is_some();
        // egui opens an item's own menu on Right and leaves it on Left.
        let (left, right) = match keys.submenu {
            Some((item, _)) if on_title.is_none() && focused == Some(item) => (true, false),
            Some((_, true)) if on_title.is_none() => (false, false),
            _ => (true, true),
        };
        let step = if right && take_plain_key(ctx, Key::ArrowRight) {
            Some(1)
        } else if left && take_plain_key(ctx, Key::ArrowLeft) {
            Some(count - 1)
        } else {
            None
        };
        if let Some(step) = step {
            let next = (index + step) % count;
            ctx.memory_mut(|m| {
                m.move_focus(egui::FocusDirection::None);
                m.request_focus(keys.titles[next]);
            });
            // From one of a menu's items the keyboard goes on to an item, not to the title.
            let in_window = |f: &egui::Id| {
                ctx.read_response(*f)
                    .is_some_and(|r| r.layer_id.order == egui::Order::Background)
            };
            let outside = focused.filter(in_window);
            let on_item = on_title.is_none() && focused.is_some() && outside.is_none();
            keys.enter = on_item.then_some(next);
            if keys.active.is_none() {
                keys.active = Some(outside.filter(|_| on_title.is_none()));
            }
            keys.last_focus = Some(keys.titles[next]);
            if open {
                egui::Popup::open_id(ctx, keys.popups[next]);
            }
        } else if !open && take_plain_key(ctx, Key::ArrowDown) {
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            egui::Popup::open_id(ctx, keys.popups[index]);
            keys.enter = Some(index);
        }
    }

    /// Whether the keyboard is in the menu row or a menu opened from it.
    pub(super) fn menu_keys_active(&self) -> bool {
        self.menu_keys.active.is_some()
    }

    /// Once the keyboard leaves the menus, it goes back where it came from: on Esc, when a
    /// command is picked, or when the menu it was in closes. It stays wherever Tab or a click
    /// put it.
    fn menu_keys_after_drawing(&mut self, ctx: &egui::Context, chosen: bool) {
        let keys = &mut self.menu_keys;
        let Some(back) = keys.active else {
            return;
        };
        let focused = ctx.memory(|m| m.focused());
        let open = keys.popups.iter().any(|p| egui::Popup::is_id_open(ctx, *p));
        let on_title = focused.is_some_and(|f| keys.titles.contains(&f));
        if chosen || !(open || on_title) {
            keys.active = None;
            keys.enter = None;
            if chosen || focused.is_none() || focused == keys.last_focus {
                give_keyboard_back(ctx, back, focused);
            }
        }
        keys.last_focus = focused;
    }

    /// How a native menu item should look now, from the same answers the window's menus use.
    pub(crate) fn native_item_state(&self, command: &Command) -> crate::native_menu::ItemState {
        crate::native_menu::ItemState {
            enabled: self.menu_enabled(command),
            checked: self.menu_checked(command),
        }
    }

    /// The windows the Window menu offers to move `window`'s active tab to: none when it
    /// has no tab.
    fn menu_move_targets(&self, window: usize) -> Vec<(u64, String)> {
        if self.windows[window].tabs.is_empty() {
            Vec::new()
        } else {
            self.move_targets(window)
        }
    }

    /// Brings the native menus up to date with this frame's state. The menu bar acts on the
    /// window in front, so it lists the windows that one's tab can move to.
    pub(super) fn refresh_native_menu(&self) {
        crate::native_menu::refresh(
            |command| self.native_item_state(command),
            &self.menu_move_targets(self.front()),
            self.update_waiting(),
        );
    }

    /// Runs whatever was chosen from the native menus since the last frame.
    pub(super) fn poll_native_menu(&mut self, ctx: &egui::Context) {
        let mut commands = std::mem::take(&mut self.menu_waiting);
        commands.extend(crate::native_menu::take_chosen());
        self.run_menu_commands(ctx, commands);
    }

    /// The same while the window is hidden. The menu bar is still there on macOS, but nothing
    /// is drawn. Quit runs at once. Anything else needs the window, so the window in front
    /// opens again and its first frame runs the command.
    pub(super) fn poll_native_menu_while_hidden(&mut self, ctx: &egui::Context) {
        let (quit, others): (Vec<_>, Vec<_>) = crate::native_menu::take_chosen()
            .into_iter()
            .partition(|command| *command == Command::Quit);
        if !others.is_empty() {
            self.menu_waiting.extend(others);
            show_again(ctx, self.windows[self.front()].viewport());
        }
        if !quit.is_empty() {
            self.run_menu_commands(ctx, quit);
            self.show_leaving_question(ctx);
        }
    }

    /// Answers a close request that arrives while the window is hidden, such as Close on the
    /// taskbar.
    pub(super) fn window_close_request_while_hidden(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            self.window_close_request(ctx);
            self.show_leaving_question(ctx);
        }
    }

    /// Opens the main window, which draws the questions asked before quitting, if one waits.
    fn show_leaving_question(&self, ctx: &egui::Context) {
        if self.close_ask.is_some() || self.unsaved.is_some() {
            show_again(ctx, egui::ViewportId::ROOT);
        }
    }

    /// The native menu bar belongs to no window, so what it runs acts on the one in front.
    pub(super) fn run_menu_commands(&mut self, ctx: &egui::Context, commands: Vec<Command>) {
        if commands.is_empty() {
            return;
        }
        let drawn = self.current;
        self.current = self.front();
        for command in commands {
            self.run_command(ctx, command);
        }
        self.current = drawn.min(self.windows.len() - 1);
    }

    pub(super) fn about_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let id = egui::Id::unique("linecon-about");
        let seen = id.with("seen");
        if !self.about_open {
            ctx.data_mut(|d| d.remove_temp::<u64>(seen));
            return;
        }
        // Close is the only answer, so Enter means it as much as Escape does, unless the
        // keyboard is on Diagnostics, which Enter opens. The key that opened the dialog, Enter
        // on its menu item, is not an answer to it.
        let frame = ctx.cumulative_frame_nr();
        let opened_at = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(seen, || frame));
        let opened_now = opened_at == frame;
        let mut close = !opened_now && ctx.input(|i| i.key_pressed(Key::Escape));
        let mut enter = !opened_now && ctx.input(|i| i.key_pressed(Key::Enter));
        super::overlays::window_dialog(ctx, id)
            .frame(Frame::NONE)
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
                        let diagnostics = egui::CollapsingHeader::new("Diagnostics")
                            .default_open(false)
                            .show(ui, |ui| {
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
                            });
                        enter &= !diagnostics.header_response.has_focus();
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "MIT licensed, built on PuTTY by Simon Tatham and contributors. \
                                 Run linecon --licenses for every notice it carries.",
                            )
                            .color(chrome.muted),
                        );
                        ui.add_space(10.0);
                        if chrome.add_main_button(ui, "Close").clicked() {
                            close = true;
                        }
                    });
            });
        if close || enter {
            self.about_open = false;
        }
    }
}

/// Keyboard access to the menu row (Windows and Linux; macOS has its own menu bar).
#[derive(Default)]
pub(super) struct MenuKeys {
    /// The keyboard is in the menu row; it goes back to this widget (or nowhere) afterwards.
    active: Option<Option<egui::Id>>,
    /// Where the keyboard was at the end of the last frame while in the menus.
    last_focus: Option<egui::Id>,
    /// The menu opened from the keyboard whose first item still has to take the keyboard.
    enter: Option<usize>,
    /// Last frame's titles and their menus' popup ids, in order.
    pub(super) titles: Vec<egui::Id>,
    pub(super) popups: Vec<egui::Id>,
    /// The item in the open menu that has a menu of its own, and whether that is open too.
    submenu: Option<(egui::Id, bool)>,
    /// Alt went down on its own and nothing has happened since.
    alt_armed: bool,
    /// The modifiers held after the last event seen.
    modifiers: Modifiers,
}

impl MenuKeys {
    /// Whether Alt was pressed and released with no other key, text, click or scroll between,
    /// which is how Windows users reach a menu bar. Reads the raw events, which earlier code
    /// cannot have consumed.
    fn alt_tapped(&mut self, events: &[egui::Event]) -> bool {
        let mut tapped = false;
        for event in events {
            match event {
                // The system may report the same modifiers again; that changes nothing.
                egui::Event::ModifiersChanged(now) if *now == self.modifiers => {}
                egui::Event::ModifiersChanged(now) => {
                    if *now == Modifiers::ALT && !self.modifiers.any() {
                        self.alt_armed = true;
                    } else if !now.any() {
                        tapped |= self.alt_armed && self.modifiers == Modifiers::ALT;
                        self.alt_armed = false;
                    } else {
                        self.alt_armed = false;
                    }
                    self.modifiers = *now;
                }
                egui::Event::PointerMoved(_)
                | egui::Event::MouseMoved(_)
                | egui::Event::PointerGone => {}
                // Alt itself also arrives as a key, next to the change of modifiers.
                egui::Event::Key {
                    key: Key::AltLeft | Key::AltRight,
                    ..
                } => {}
                // Leaving the window reports Alt as released first. That was Alt+Tab.
                egui::Event::WindowFocused(false) => {
                    self.alt_armed = false;
                    tapped = false;
                }
                _ => self.alt_armed = false,
            }
        }
        tapped
    }
}

/// Makes egui forget which menu of this bar is open, until that menu is drawn again. While
/// one is open, egui opens any other title under the pointer, even when the pointer only
/// rests there and the menu was opened from the keyboard. The name is egui's own.
fn forget_open_menu(ui: &Ui) {
    let open = egui::containers::menu::find_menu_root(ui)
        .unique_id
        .with("egui_menu_bar_open_menu");
    ui.data_mut(|d| d.remove::<egui::Id>(open));
}

/// Takes a press of `key` with no modifier at all. egui's `consume_key` would also take it
/// with Shift or Alt held, and those combinations belong to the device or the file browser.
fn take_plain_key(ctx: &egui::Context, key: Key) -> bool {
    ctx.input_mut(|i| {
        let before = i.events.len();
        i.events.retain(|event| {
            !matches!(event, egui::Event::Key { key: k, pressed: true, modifiers, .. }
                if *k == key && modifiers.is_none())
        });
        i.events.len() != before
    })
}

/// Takes the Enter or Space that picked a menu item, so that what has the keyboard again in
/// the same frame does not act on it too.
fn spend_choosing_key(ctx: &egui::Context) {
    ctx.input_mut(|i| {
        i.events.retain(|event| match event {
            egui::Event::Key { key, pressed, .. } => {
                !*pressed || !matches!(key, Key::Enter | Key::Space)
            }
            egui::Event::Text(text) => text != " ",
            _ => true,
        });
    });
}

/// Gives the keyboard back to `back`, or takes it off the menus when it came from nowhere.
fn give_keyboard_back(ctx: &egui::Context, back: Option<egui::Id>, focused: Option<egui::Id>) {
    match back {
        Some(id) => ctx.memory_mut(|m| m.request_focus(id)),
        None => {
            if let Some(id) = focused {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
    }
}

/// One menu item. Every item leaves a gutter on the left so the labels line
/// up; an item that is on gets a check mark there. A filled row never means
/// "on" (it is only the hover highlight).
fn check_row(ui: &mut Ui, entry: &MenuEntry, checked: bool, enabled: bool) -> egui::Response {
    let salt = egui::IdSalt::new("menu-check-gutter");
    let side = ui.text_style_height(&egui::TextStyle::Button);
    let mut label = entry.label.to_string();
    let mut button = egui::Button::new((
        egui::Atom::custom(salt, egui::vec2(side, side)),
        entry.label,
    ))
    // The menu grows to fit its longest item, also beside a scroll bar.
    .wrap_mode(egui::TextWrapMode::Extend);
    if let Some(chord) = entry.shortcut {
        button = button.shortcut_text(chord.text());
        label = format!("{label} {}", chord.text());
    }
    let shown = ui.add_enabled_ui(enabled, |ui| button.atom_ui(ui)).inner;
    if checked {
        if let Some(rect) = shown.rect(salt) {
            let color = if enabled {
                ui.visuals().strong_text_color()
            } else {
                // Fainter than a shortcut, like the label beside it.
                let visuals = ui.visuals();
                visuals.text_color().gamma_multiply(visuals.weak_text_alpha)
            };
            paint_check(ui, rect, color);
        }
    }
    shown.response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, enabled, checked, label.clone())
    });
    shown.response
}

/// A check mark drawn from two strokes, so it needs no font glyph.
fn paint_check(ui: &Ui, rect: egui::Rect, color: egui::Color32) {
    let c = rect.center();
    let u = rect.height() * 0.28;
    let stroke = egui::Stroke::new(1.6, color);
    ui.painter().line_segment(
        [c + egui::vec2(-u, 0.0), c + egui::vec2(-u * 0.35, u * 0.7)],
        stroke,
    );
    ui.painter().line_segment(
        [
            c + egui::vec2(-u * 0.35, u * 0.7),
            c + egui::vec2(u, -u * 0.8),
        ],
        stroke,
    );
}

/// Opens a window that is minimized or covered, and gives it the keyboard.
pub(super) fn show_again(ctx: &egui::Context, viewport: egui::ViewportId) {
    let hidden = ctx.input(|i| {
        let info = i.raw.viewports.get(&viewport);
        info.and_then(egui::ViewportInfo::visible) == Some(false)
    });
    if hidden {
        ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chords() -> Vec<(&'static str, Chord)> {
        menu_columns(true, true)
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .flatten()
            .filter_map(|e| e.shortcut.map(|chord| (e.label, chord)))
            .collect()
    }

    #[test]
    fn no_menu_starts_or_ends_with_a_separator_or_has_two_together() {
        for (updates, passphrase) in [(false, false), (false, true), (true, false), (true, true)] {
            for (title, entries) in menu_columns(updates, passphrase) {
                let edges = [entries.first(), entries.last()];
                assert!(
                    edges.iter().flatten().all(|entry| entry.is_some()),
                    "{title} with updates {updates}"
                );
                assert!(
                    !entries
                        .windows(2)
                        .any(|pair| pair[0].is_none() && pair[1].is_none()),
                    "{title} with updates {updates}"
                );
            }
        }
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
        for (_, entries) in menu_columns(true, true) {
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
        assert!(chords.contains(&Chord::CtrlShift("Tab")));
        assert!(chords.contains(&Chord::Alt("ArrowRight")));
        assert!(chords.contains(&Chord::Alt("ArrowLeft")));
    }

    /// Ctrl+Shift+PageUp and PageDown off macOS, as browsers and terminals use.
    #[test]
    fn the_session_menu_moves_tabs() {
        let chords = chords();
        assert!(chords.contains(&("Move Tab Left", Chord::Command("PageUp"))));
        assert!(chords.contains(&("Move Tab Right", Chord::Command("PageDown"))));
    }

    fn file_column() -> Vec<MenuEntry> {
        menu_columns(true, true)
            .into_iter()
            .find(|(name, _)| *name == "File")
            .map(|(_, entries)| entries.into_iter().flatten().collect())
            .unwrap_or_default()
    }

    /// File opens a chooser for anything a drop could import, so import needs no drag (#232).
    #[test]
    fn the_file_menu_imports_from_a_file() {
        let file = file_column();
        assert!(
            file.iter()
                .any(|e| e.label == "Import\u{2026}" && e.command == Command::ImportFiles),
            "File has no Import\u{2026} item"
        );
        assert!(
            file.iter()
                .any(|e| e.label == "Import SSH Config\u{2026}"
                    && e.command == Command::ImportSshConfig),
            "the one-click SSH config item went"
        );
    }

    /// On Windows, File imports PuTTY and KiTTY sessions from the registry (#234).
    #[cfg(windows)]
    #[test]
    fn the_file_menu_imports_putty_and_kitty_sessions() {
        let file = file_column();
        for (label, kitty) in [
            ("Import PuTTY Sessions", false),
            ("Import KiTTY Sessions", true),
        ] {
            assert!(
                file.iter()
                    .any(|e| e.label == label && e.command == Command::ImportRegistry { kitty }),
                "{label} is missing"
            );
        }
    }

    /// Elsewhere there is no registry, so neither item is offered.
    #[cfg(not(windows))]
    #[test]
    fn the_file_menu_has_no_registry_imports_off_windows() {
        let file = file_column();
        for label in ["Import PuTTY Sessions", "Import KiTTY Sessions"] {
            assert!(!file.iter().any(|e| e.label == label), "{label} is offered");
        }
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

    fn column(name: &str) -> Vec<MenuEntry> {
        menu_columns(true, true)
            .into_iter()
            .find(|(n, _)| *n == name)
            .map(|(_, entries)| entries.into_iter().flatten().collect())
            .unwrap_or_default()
    }

    /// Off macOS About sits at the end of Help, as in other Windows and Linux apps.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn about_is_the_last_item_of_help_off_macos() {
        let help = column("Help");
        assert_eq!(help.last().map(|e| e.label), Some("About linecon0"));
        assert!(!column("File").iter().any(|e| e.command == Command::About));
    }

    /// An item that opens a chooser says so with an ellipsis.
    #[test]
    fn items_that_open_a_chooser_end_in_an_ellipsis() {
        for entry in column("File") {
            if matches!(
                entry.command,
                Command::ImportFiles | Command::ImportSshConfig | Command::ExportSessions { .. }
            ) {
                assert!(entry.label.ends_with('\u{2026}'), "{}", entry.label);
            }
        }
    }

    /// Quit shows a shortcut that works.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn quit_has_a_shortcut_off_macos() {
        let quit = column("File")
            .into_iter()
            .find(|e| e.command == Command::Quit);
        assert!(quit.is_some_and(|e| e.shortcut.is_some()));
    }
}
