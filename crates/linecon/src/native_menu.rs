//! The macOS menu bar. Other platforms show their menus inside the window.

use crate::app::Command;

/// What each native menu item runs, by index.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) static COMMANDS: std::sync::Mutex<Vec<Command>> = std::sync::Mutex::new(Vec::new());

/// How a native menu item looks: whether it can be chosen, and whether it carries a mark.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ItemState {
    pub enabled: bool,
    pub checked: bool,
}

/// The id of the native item that moves the active tab to the window with this key.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn move_id(key: u64) -> String {
    format!("{MOVE_PREFIX}{key}")
}

/// The id of the item that heads the app menu while an installed update waits. It shows
/// the ready card again, as Check for Updates does then.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) const RESTART_ID: &str = "restart-to-update";

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MOVE_PREFIX: &str = "move-tab-to-";

/// What the native item with this id runs: a number is an index into `commands`, and a
/// `move-tab-to-` id moves the active tab to that window.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn command_for(id: &str, commands: &[Command]) -> Option<Command> {
    if id == RESTART_ID {
        return Some(Command::CheckForUpdates);
    }
    if let Some(key) = id.strip_prefix(MOVE_PREFIX) {
        return key.parse().ok().map(Command::MoveTabToWindow);
    }
    id.parse::<usize>()
        .ok()
        .and_then(|index| commands.get(index))
        .cloned()
}

thread_local! {
    // What `Move Tab to Window` lists now, by window key and name. The menu belongs to the
    // main thread, which draws every frame.
    static MOVES: std::cell::RefCell<Vec<(u64, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    // Whether the app menu starts with "Restart to Update".
    static RESTART: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the app menu starts with "Restart to Update" now.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn shown_restart() -> bool {
    RESTART.with(|shown| shown.get())
}

/// What the `Move Tab to Window` submenu lists now.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn shown_moves() -> Vec<(u64, String)> {
    MOVES.with(|moves| moves.borrow().clone())
}

/// Brings the menu bar up to date: each item's state, the windows the active tab can move
/// to, and whether an installed update waits for a restart. The last two change the menu
/// only when they change.
pub fn refresh(state: impl Fn(&Command) -> ItemState, moves: &[(u64, String)], restart: bool) {
    platform::refresh_items(state);
    if RESTART.with(|shown| shown.replace(restart)) != restart {
        platform::show_restart(restart);
    }
    let changed = MOVES.with(|shown| {
        let mut shown = shown.borrow_mut();
        let changed = shown.as_slice() != moves;
        if changed {
            *shown = moves.to_vec();
        }
        changed
    });
    if changed {
        platform::show_moves(moves);
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::cell::RefCell;

    use muda::accelerator::Accelerator;
    use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};

    use super::*;

    static CHOSEN: std::sync::Mutex<Option<std::sync::mpsc::Receiver<MenuEvent>>> =
        std::sync::Mutex::new(None);

    /// A menu item kept so its state can change.
    enum Item {
        Plain(MenuItem),
        Check(CheckMenuItem),
    }

    thread_local! {
        // muda's items belong to the main thread, which both builds and updates them. Each
        // is kept with whether it is enabled now, so an unchanged one is left alone.
        static ITEMS: RefCell<Vec<(Item, bool)>> = const { RefCell::new(Vec::new()) };
        // The Window menu's `Move Tab to Window` submenu, refilled as windows come and go.
        static MOVE_MENU: RefCell<Option<Submenu>> = const { RefCell::new(None) };
        // The app menu, which "Restart to Update" heads while an update waits.
        static APP_MENU: RefCell<Option<Submenu>> = const { RefCell::new(None) };
    }

    /// Installs the menu bar. It has to be called on the main thread, once the app exists.
    /// `wake` draws a frame: a shortcut taken by the menu is no input the window would see,
    /// and nothing else would run the command until the keys came up.
    /// `passphrase` offers to change the passphrase of the encrypted password file.
    pub fn install(wake: impl Fn() + Send + Sync + 'static, passphrase: bool) {
        let (chosen, receiver) = std::sync::mpsc::channel();
        *CHOSEN.lock().unwrap() = Some(receiver);
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = chosen.send(event);
            wake();
        }));
        let columns = crate::app::native_menu_items(crate::app::has_update_key(), passphrase);
        let menu = Menu::new();
        let mut items = Vec::new();
        let mut quit = None;
        let mut window_menu = None;
        for (index, (title, entries)) in columns.into_iter().enumerate() {
            let submenu = Submenu::new(title, true);
            if title == "Window" {
                // macOS's own window items, as in other Mac programs. Cmd+M is no shortcut of
                // the app's, so the menu taking it costs the session nothing.
                let _ = submenu.append(&PredefinedMenuItem::minimize(None));
                let _ = submenu.append(&PredefinedMenuItem::maximize(None));
                let _ = submenu.append(&PredefinedMenuItem::separator());
            }
            for entry in entries {
                let _ = match entry {
                    None => submenu.append(&PredefinedMenuItem::separator()),
                    Some(entry) => {
                        // A key the menu claims never reaches the window, so it runs once.
                        let keys = entry.keys.and_then(|k| k.parse::<Accelerator>().ok());
                        let id = entry.index.to_string();
                        let item = if entry.check {
                            Item::Check(CheckMenuItem::with_id(id, entry.label, true, false, keys))
                        } else {
                            Item::Plain(MenuItem::with_id(id, entry.label, true, keys))
                        };
                        let added = match &item {
                            Item::Plain(item) => submenu.append(item),
                            Item::Check(item) => submenu.append(item),
                        };
                        // Items are numbered in the order they were listed.
                        debug_assert_eq!(items.len(), entry.index);
                        items.push((item, true));
                        added
                    }
                };
            }
            if title == "Window" {
                // Empty until a second window opens.
                let moves = Submenu::new("Move Tab to Window", false);
                let _ = submenu.append(&moves);
                MOVE_MENU.with(|cell| *cell.borrow_mut() = Some(moves));
                let _ = submenu.append(&PredefinedMenuItem::separator());
                let _ = submenu.append(&PredefinedMenuItem::bring_all_to_front(None));
                window_menu = Some(submenu.clone());
            }
            if title == "View" {
                // AppKit names it Enter or Exit Full Screen as the window is.
                let _ = submenu.append(&PredefinedMenuItem::separator());
                let _ = submenu.append(&PredefinedMenuItem::fullscreen(Some("Enter Full Screen")));
            }
            if index == 0 {
                APP_MENU.with(|cell| *cell.borrow_mut() = Some(submenu.clone()));
                let _ = submenu.append(&PredefinedMenuItem::separator());
                let _ = submenu.append(&PredefinedMenuItem::hide(None));
                let _ = submenu.append(&PredefinedMenuItem::hide_others(None));
                let _ = submenu.append(&PredefinedMenuItem::show_all(None));
                let _ = submenu.append(&PredefinedMenuItem::separator());
                // The stock Quit item ends the program at once, past the question asked
                // while a session is connected, so Quit runs the app's own command.
                let mut commands = COMMANDS.lock().unwrap();
                let item = MenuItem::with_id(
                    commands.len().to_string(),
                    "Quit linecon0",
                    true,
                    "Cmd+Q".parse::<Accelerator>().ok(),
                );
                commands.push(Command::Quit);
                let _ = submenu.append(&item);
                quit = Some(item);
            }
            let _ = menu.append(&submenu);
        }
        // Listed last, as its command is, so items and commands stay in step.
        if let Some(item) = quit {
            items.push((Item::Plain(item), true));
        }
        menu.init_for_nsapp();
        // macOS lists the open windows under it, and only once the bar is installed.
        if let Some(window_menu) = window_menu {
            window_menu.set_as_windows_menu_for_nsapp();
        }
        ITEMS.with(|cell| *cell.borrow_mut() = items);
        // The bar lasts as long as the program.
        std::mem::forget(menu);
    }

    /// Brings every item up to date, touching only those whose state changed.
    pub fn refresh_items(state: impl Fn(&Command) -> ItemState) {
        let commands = COMMANDS.lock().unwrap();
        ITEMS.with(|cell| {
            for (command, (item, enabled)) in commands.iter().zip(cell.borrow_mut().iter_mut()) {
                let now = state(command);
                if now.enabled != *enabled {
                    match item {
                        Item::Plain(item) => item.set_enabled(now.enabled),
                        Item::Check(item) => item.set_enabled(now.enabled),
                    }
                    *enabled = now.enabled;
                }
                // muda flips a check item's mark itself when it is clicked, so ask the item
                // what it shows rather than trusting what was set last.
                if let Item::Check(item) = item {
                    if item.is_checked() != now.checked {
                        item.set_checked(now.checked);
                    }
                }
            }
        });
    }

    /// Lists `moves` in the `Move Tab to Window` submenu, greyed out when there are none.
    pub fn show_moves(moves: &[(u64, String)]) {
        MOVE_MENU.with(|cell| {
            let Some(menu) = cell.borrow().clone() else {
                return;
            };
            while menu.remove_at(0).is_some() {}
            for (key, name) in moves {
                let _ = menu.append(&MenuItem::with_id(move_id(*key), name, true, None));
            }
            menu.set_enabled(!moves.is_empty());
        });
    }

    /// Puts "Restart to Update" and a separator at the head of the app menu, or takes
    /// them away.
    pub fn show_restart(shown: bool) {
        APP_MENU.with(|cell| {
            let Some(menu) = cell.borrow().clone() else {
                return;
            };
            if shown {
                let item = MenuItem::with_id(RESTART_ID, crate::app::RESTART_TO_UPDATE, true, None);
                let _ = menu.insert(&item, 0);
                let _ = menu.insert(&PredefinedMenuItem::separator(), 1);
            } else {
                menu.remove_at(0);
                menu.remove_at(0);
            }
        });
    }

    pub fn take_chosen() -> Vec<Command> {
        let commands = COMMANDS.lock().unwrap();
        let mut chosen = Vec::new();
        if let Some(receiver) = CHOSEN.lock().unwrap().as_ref() {
            while let Ok(event) = receiver.try_recv() {
                if let Some(command) = command_for(&event.id().0, &commands) {
                    chosen.push(command);
                }
            }
        }
        chosen
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::*;

    pub fn install(_wake: impl Fn() + Send + Sync + 'static, _passphrase: bool) {}

    pub fn refresh_items(_state: impl Fn(&Command) -> ItemState) {}

    pub fn show_moves(_moves: &[(u64, String)]) {}

    pub fn show_restart(_shown: bool) {}

    pub fn take_chosen() -> Vec<Command> {
        Vec::new()
    }
}

pub use platform::install;

/// What was chosen from the menu bar since the last call.
pub fn take_chosen() -> Vec<Command> {
    let chosen = platform::take_chosen();
    #[cfg(test)]
    let chosen = chosen
        .into_iter()
        .chain(CHOSEN_IN_TEST.with(|chosen| chosen.take()))
        .collect();
    chosen
}

#[cfg(test)]
thread_local! {
    static CHOSEN_IN_TEST: std::cell::RefCell<Vec<Command>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// As if `command` were chosen from the menu bar.
#[cfg(test)]
pub(crate) fn choose_for_test(command: Command) {
    CHOSEN_IN_TEST.with(|chosen| chosen.borrow_mut().push(command));
}
