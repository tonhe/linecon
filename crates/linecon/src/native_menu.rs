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
    }

    /// Installs the menu bar. It has to be called on the main thread, once the app exists.
    /// `wake` draws a frame: a shortcut taken by the menu is no input the window would see,
    /// and nothing else would run the command until the keys came up.
    pub fn install(wake: impl Fn() + Send + Sync + 'static) {
        let (chosen, receiver) = std::sync::mpsc::channel();
        *CHOSEN.lock().unwrap() = Some(receiver);
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = chosen.send(event);
            wake();
        }));
        let columns = crate::app::native_menu_items(crate::app::has_update_key());
        let menu = Menu::new();
        let mut items = Vec::new();
        for (index, (title, entries)) in columns.into_iter().enumerate() {
            let submenu = Submenu::new(title, true);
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
            if index == 0 {
                let _ = submenu.append(&PredefinedMenuItem::separator());
                let _ = submenu.append(&PredefinedMenuItem::hide(None));
                let _ = submenu.append(&PredefinedMenuItem::hide_others(None));
                let _ = submenu.append(&PredefinedMenuItem::show_all(None));
                let _ = submenu.append(&PredefinedMenuItem::separator());
                let _ = submenu.append(&PredefinedMenuItem::quit(None));
            }
            let _ = menu.append(&submenu);
        }
        menu.init_for_nsapp();
        ITEMS.with(|cell| *cell.borrow_mut() = items);
        // The bar lasts as long as the program.
        std::mem::forget(menu);
    }

    /// Brings every item up to date, touching only those whose state changed.
    pub fn refresh(state: impl Fn(&Command) -> ItemState) {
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

    pub fn take_chosen() -> Vec<Command> {
        let commands = COMMANDS.lock().unwrap();
        let mut chosen = Vec::new();
        if let Some(receiver) = CHOSEN.lock().unwrap().as_ref() {
            while let Ok(event) = receiver.try_recv() {
                let index = event.id().0.parse::<usize>().ok();
                if let Some(command) = index.and_then(|i| commands.get(i)) {
                    chosen.push(command.clone());
                }
            }
        }
        chosen
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::*;

    pub fn install(_wake: impl Fn() + Send + Sync + 'static) {}

    pub fn refresh(_state: impl Fn(&Command) -> ItemState) {}

    pub fn take_chosen() -> Vec<Command> {
        Vec::new()
    }
}

pub use platform::{install, refresh, take_chosen};
