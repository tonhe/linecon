//! The windows tabs live in. There is one for now, the main window; tearing a tab off
//! into a window of its own builds on this list.

use super::*;

/// One window's tabs. Window 0 is the main window and always exists.
pub(super) struct TabWindow {
    pub(super) tabs: Vec<Tab>,
    pub(super) active_tab: usize,
    /// A new tab that has not been given a connection yet. It only becomes a real tab once
    /// something is chosen, so closing it leaves nothing behind.
    pub(super) picking_new_tab: bool,
}

impl TabWindow {
    pub(super) fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active_tab: 0,
            picking_new_tab: false,
        }
    }
}

/// A tab being dragged by its label.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TabDrag {
    /// The window it is dragged from, and its place there.
    pub(super) window: usize,
    pub(super) tab: usize,
    /// Where it would land if let go now.
    pub(super) target: DropTarget,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DropTarget {
    /// Between two tabs of a window's tab row: `slot` is the place it would take.
    Row { window: usize, slot: usize },
    /// Nowhere it would move to.
    Nothing,
}

impl App {
    /// The window being drawn, or between frames the one in front.
    pub(super) fn window(&self) -> &TabWindow {
        &self.windows[self.current]
    }

    pub(super) fn window_mut(&mut self) -> &mut TabWindow {
        &mut self.windows[self.current]
    }

    pub(super) fn tabs(&self) -> &Vec<Tab> {
        &self.window().tabs
    }

    pub(super) fn tabs_mut(&mut self) -> &mut Vec<Tab> {
        &mut self.window_mut().tabs
    }

    pub(super) fn active_tab(&self) -> usize {
        self.window().active_tab
    }

    pub(super) fn set_active_tab(&mut self, index: usize) {
        self.window_mut().active_tab = index;
    }

    /// The tab in front in the current window.
    pub(super) fn current_tab(&self) -> Option<&Tab> {
        self.tabs().get(self.active_tab())
    }

    pub(super) fn current_tab_mut(&mut self) -> Option<&mut Tab> {
        let index = self.active_tab();
        self.tabs_mut().get_mut(index)
    }

    pub(super) fn picking_new_tab(&self) -> bool {
        self.window().picking_new_tab
    }

    pub(super) fn set_picking_new_tab(&mut self, on: bool) {
        self.window_mut().picking_new_tab = on;
    }

    /// Whether extra windows can open. Off when drawn without a GPU, which shows one
    /// window only (never on macOS).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn set_multi_window(&mut self, on: bool) {
        self.multi_window = on;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use linecon_config::Mode;

    fn app() -> App {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        App::new(ConfigLocation {
            mode: Mode::Portable,
            dir: std::env::temp_dir().join(format!("linecon-windows-{}-{n}", std::process::id())),
        })
    }

    #[test]
    fn a_new_app_has_one_empty_main_window() {
        let app = app();
        assert_eq!(app.windows.len(), 1);
        assert_eq!(app.current, 0);
        assert!(app.tabs().is_empty());
        assert!(!app.picking_new_tab());
        assert!(app.multi_window);
    }

    #[test]
    fn tabs_open_in_the_main_window_and_accessors_follow_current() {
        let mut app = app();
        app.add_demo_tab("one", None, b"first");
        app.add_demo_tab("two", None, b"second");
        assert_eq!(app.windows[0].tabs.len(), 2);
        assert_eq!(app.tabs().len(), 2);
        assert_eq!(app.active_tab(), 1);
        assert_eq!(app.windows[0].active_tab, 1);
        app.set_active_tab(0);
        assert_eq!(app.windows[0].active_tab, 0);
        let focused = app.windows[0].tabs[0].focused;
        assert_eq!(app.focused_pane(), Some(focused));
        app.assert_tabs_consistent();
    }

    #[test]
    fn the_new_tab_picker_belongs_to_the_window() {
        let mut app = app();
        app.set_picking_new_tab(true);
        assert!(app.windows[0].picking_new_tab);
    }

    #[test]
    fn without_a_gpu_only_one_window_is_allowed() {
        let mut app = app();
        app.set_multi_window(false);
        assert!(!app.multi_window);
    }
}
