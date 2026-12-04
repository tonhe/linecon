//! The macOS menu bar. Other platforms show their menus inside the window.

use crate::app::Command;

/// What each native menu item runs, by index.
#[cfg(target_os = "macos")]
pub(crate) static COMMANDS: std::sync::Mutex<Vec<Command>> = std::sync::Mutex::new(Vec::new());

#[cfg(target_os = "macos")]
mod platform {
    use muda::accelerator::Accelerator;
    use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};

    use super::*;

    static CHOSEN: std::sync::Mutex<Option<std::sync::mpsc::Receiver<MenuEvent>>> =
        std::sync::Mutex::new(None);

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
        for (index, (title, entries)) in columns.into_iter().enumerate() {
            let submenu = Submenu::new(title, true);
            for entry in entries {
                let _ = match entry {
                    None => submenu.append(&PredefinedMenuItem::separator()),
                    Some((label, keys, id)) => {
                        // A key the menu claims never reaches the window, so it runs once.
                        let keys = keys.and_then(|k| k.parse::<Accelerator>().ok());
                        submenu.append(&MenuItem::with_id(id.to_string(), label, true, keys))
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
        // The bar lasts as long as the program.
        std::mem::forget(menu);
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

    pub fn install(_wake: impl Fn() + Send + Sync + 'static, _passphrase: bool) {}

    pub fn take_chosen() -> Vec<Command> {
        Vec::new()
    }
}

pub use platform::{install, take_chosen};
