//! The windows tabs live in: the main window, and any a tab was moved out to.

use super::*;
use egui::{Pos2, Vec2};

/// How long the bell flashes a pane.
const BELL_FLASH: Duration = Duration::from_millis(150);
/// A stream of bells flashes once in this long.
const BELL_GAP: Duration = Duration::from_secs(1);
/// A stream of watched words sends at most one system notification for a session this often.
const NOTIFY_GAP: Duration = Duration::from_secs(10);
/// The least width the terminal keeps when the file browser is open.
const MIN_TERMINAL_WIDTH: f32 = 200.0;

/// One window's tabs. Window 0 is the main window and always exists.
pub(super) struct TabWindow {
    /// Names the window's viewport. Never reused, so a closed window's place and size do
    /// not come back on a new one.
    pub(super) key: u64,
    pub(super) tabs: Vec<Tab>,
    pub(super) active_tab: usize,
    /// A new tab that has not been given a connection yet. It only becomes a real tab once
    /// something is chosen, so closing it leaves nothing behind.
    pub(super) picking_new_tab: bool,
    /// When it was last the window in front: the highest of these is in front now.
    pub(super) front_seen: u64,
    /// Where to open it, in screen points, when known.
    pub(super) place: Option<Pos2>,
    /// The size it opens at: its source window's.
    pub(super) size: Vec2,
    /// Asked to come to the front until it has.
    pub(super) wants_focus: bool,
    /// Where its contents were last drawn, in its own points.
    pub(super) last_rect: Option<Rect>,
    /// Where it is on screen, in points, when the platform says. Never known on Wayland, nor
    /// for a window drawn inside the main one.
    pub(super) screen: Option<Rect>,
    /// Each tab's place on its tab row when last drawn, in its own points. Empty with no row.
    pub(super) row: Vec<Rect>,
    /// Each pane of the tab in front and its place when last drawn, in its own points.
    pub(super) panes: Vec<(PaneId, Rect)>,
    /// Points added to the terminal text size in this window for this run. Never saved.
    pub(super) text_delta: i16,
}

impl TabWindow {
    pub(super) fn new(key: u64) -> Self {
        Self {
            key,
            tabs: Vec::new(),
            active_tab: 0,
            picking_new_tab: false,
            front_seen: 0,
            place: None,
            size: DEFAULT_SIZE,
            wants_focus: false,
            last_rect: None,
            screen: None,
            row: Vec::new(),
            panes: Vec::new(),
            text_delta: 0,
        }
    }

    pub(super) fn viewport(&self) -> egui::ViewportId {
        if self.key == 0 {
            egui::ViewportId::ROOT
        } else {
            egui::ViewportId::from_hash_of(("linecon-tabs", self.key))
        }
    }
}

/// A side of a pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    /// Whether a tab put on this side sits above or below the pane, rather than beside it.
    pub(super) fn vertical(self) -> bool {
        matches!(self, Side::Top | Side::Bottom)
    }

    /// Whether a tab put on this side comes first, left of or above the pane.
    pub(super) fn first(self) -> bool {
        matches!(self, Side::Left | Side::Top)
    }

    /// The part of `rect` a tab put on this side would take.
    pub(super) fn half(self, rect: Rect) -> Rect {
        let mut half = rect;
        match self {
            Side::Left => half.max.x = rect.center().x,
            Side::Right => half.min.x = rect.center().x,
            Side::Top => half.max.y = rect.center().y,
            Side::Bottom => half.min.y = rect.center().y,
        }
        half
    }
}

/// A tab being dragged by its label.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TabDrag {
    /// The window it is dragged from, and its place there.
    pub(super) window: usize,
    pub(super) tab: usize,
    /// Where the pointer held the tab, from the tab's corner.
    pub(super) grab: Vec2,
    /// The pointer's last place in the source window, kept for when it leaves the window.
    pub(super) last_pos: Option<Pos2>,
    /// Where it would land if let go now.
    pub(super) target: DropTarget,
    /// Set by tests, which have no screen positions: the target stays as set, and the tab is
    /// let go when this turns `Some(true)`. `None` for a real drag.
    pub(super) pinned: Option<bool>,
    /// A pane of the tab held by the handle on its top edge, not the whole tab: the drop
    /// moves only that pane, out of its split.
    pub(super) pane: Option<PaneId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DropTarget {
    /// Between two tabs of a window's tab row: `slot` is the place it would take.
    Row { window: usize, slot: usize },
    /// Near one side of a pane in a window: the tab's panes go on that side of it.
    PaneEdge {
        window: usize,
        pane: PaneId,
        side: Side,
    },
    /// Outside its window: into a new window of its own, with its corner at `at` when the
    /// screen position is known.
    NewWindow { at: Option<Pos2> },
    /// Nowhere it would move to.
    Nothing,
}

/// Why a tab cannot move to a new window, as its menu item says.
pub(super) const NEEDS_GPU: &str = "Needs the GPU window";
pub(super) const ONLY_TAB: &str = "Only tab in this window";

/// An extra window's size when drawn inside the main window, where there is no GPU window
/// to give it one of its own.
const EMBEDDED_SIZE: Vec2 = vec2(420.0, 260.0);

/// A new window's size when its source window's is not known.
const DEFAULT_SIZE: Vec2 = vec2(900.0, 600.0);

/// Whether a press landed in this window, and not on something drawn over it.
pub(super) fn pressed_in(ui: &Ui) -> bool {
    ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(ui.max_rect())
}

/// Whether the operating system just put this window in front.
pub(super) fn focus_gained(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        i.events
            .iter()
            .any(|e| matches!(e, egui::Event::WindowFocused(true)))
    })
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

    /// Tabs in every window, so moving between windows changes nothing.
    pub(super) fn tab_total(&self) -> usize {
        self.windows.iter().map(|w| w.tabs.len()).sum()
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

    /// The window in front, the one last focused or clicked.
    pub(super) fn front(&self) -> usize {
        let mut front = 0;
        for (index, window) in self.windows.iter().enumerate() {
            if window.front_seen > self.windows[front].front_seen {
                front = index;
            }
        }
        front
    }

    pub(super) fn bring_to_front(&mut self, index: usize) {
        if index != self.front() {
            self.front_clock += 1;
            self.windows[index].front_seen = self.front_clock;
        }
    }

    /// Panes not on screen in the window in front draw their output less often: hidden
    /// tabs, and every pane of the windows behind it.
    pub(super) fn mark_out_of_view(&mut self) {
        let mut in_view = Vec::new();
        let front = &self.windows[self.front()];
        if let Some(tab) = front.tabs.get(front.active_tab) {
            tab.layout.panes(&mut in_view);
        }
        for (id, entry) in &self.panes {
            entry
                .pane
                .shared
                .out_of_view
                .store(!in_view.contains(id), std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// What a device's bell does: a short flash on its pane and, when the pane is out of
    /// sight, a mark on its tab and a request for the user's attention. A stream of bells
    /// flashes and asks at most once every `BELL_GAP`.
    pub(super) fn ring_bells(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let front = self.front();
        // Unknown counts as in front: a window drawn inside the main one is never told.
        // Read from the main window's list of windows: it is refreshed while every window is
        // hidden, when another window's own input is not.
        let viewport = self.windows[front].viewport();
        let front_focused = ctx.input_for(egui::ViewportId::ROOT, |i| {
            i.raw
                .viewports
                .get(&viewport)
                .is_none_or(|info| info.focused != Some(false) && info.visible() != Some(false))
        });
        // Each pane's window, and whether that window is showing it.
        let mut places = HashMap::new();
        for (index, window) in self.windows.iter().enumerate() {
            for (tab_index, tab) in window.tabs.iter().enumerate() {
                let mut ids = Vec::new();
                tab.layout.panes(&mut ids);
                let zoom = tab.zoom();
                for id in ids {
                    // A zoomed pane covers the rest of its split.
                    let shown = tab_index == window.active_tab && zoom.is_none_or(|z| z == id);
                    places.insert(id, (index, shown));
                }
            }
        }
        let mut attention = Vec::new();
        for (id, entry) in &mut self.panes {
            let rang = entry
                .pane
                .shared
                .bell
                .swap(false, std::sync::atomic::Ordering::Relaxed);
            let Some(&(window, shown)) = places.get(id) else {
                continue;
            };
            let seen = shown && window == front && front_focused;
            // The words to watch for, from the settings the pane follows. Looked up twice a
            // second at most: resolving the settings for every pane on every frame is waste,
            // and a change in settings reaches the pane well within a second.
            if watch_lookup_due(entry.watch_checked, now) {
                entry.watch_checked = Some(now);
                let resolved = entry
                    .pane
                    .spec
                    .session_id
                    .and_then(|s| self.config.resolve(s))
                    .unwrap_or_else(|| self.config.resolve_root());
                let words = if resolved.notify_words.value {
                    crate::highlight::watched_words(&resolved.highlight_words.value)
                } else {
                    Vec::new()
                };
                entry.notify_system = resolved.notify_words.value && resolved.notify_system.value;
                let mut watch = entry.pane.shared.watch.lock().unwrap();
                if *watch != words {
                    *watch = words;
                }
            }
            let hit = entry
                .pane
                .shared
                .watch_hit
                .swap(false, std::sync::atomic::Ordering::Relaxed);
            if hit && !seen {
                entry.bell_unseen = true;
                if !attention.contains(&window) {
                    attention.push(window);
                }
                if entry.notify_system
                    && entry
                        .notify_last
                        .is_none_or(|last| now - last >= NOTIFY_GAP)
                {
                    entry.notify_last = Some(now);
                    self.word_notices += 1;
                    #[cfg(not(test))]
                    crate::notify::word_seen(&entry.pane.spec.name);
                }
            }
            if seen {
                entry.bell_unseen = false;
            }
            let visual = self.config.bell == Bell::Visual;
            if !rang || !(visual || self.config.bell_sound) {
                continue;
            }
            if visual && !seen {
                entry.bell_unseen = true;
            }
            if entry.bell_last.is_some_and(|last| now - last < BELL_GAP) {
                continue;
            }
            entry.bell_last = Some(now);
            if self.config.bell_sound {
                self.bell_sounds += 1;
                #[cfg(not(test))]
                crate::bell_sound::play();
            }
            if !visual {
                continue;
            }
            entry.bell_flash = Some(now + BELL_FLASH);
            ctx.request_repaint_after_for(BELL_FLASH, self.windows[window].viewport());
            if !seen && !attention.contains(&window) {
                attention.push(window);
            }
        }
        for window in attention {
            ctx.send_viewport_cmd_to(
                self.windows[window].viewport(),
                egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational),
            );
        }
    }

    /// Why a tab of `window` cannot move to a new window, if it cannot.
    pub(super) fn tear_off_problem(&self, window: usize) -> Option<&'static str> {
        if !self.multi_window {
            Some(NEEDS_GPU)
        } else if self.windows.get(window).is_none_or(|w| w.tabs.len() < 2) {
            Some(ONLY_TAB)
        } else {
            None
        }
    }

    /// Moves a tab, panes and all, into a new window, which comes to the front. `at` is where
    /// to open it on screen, when known. Returns the new window, or `None` when the tab cannot
    /// move (see `tear_off_problem`).
    pub(super) fn tear_off(&mut self, src: usize, tab: usize, at: Option<Pos2>) -> Option<usize> {
        if self.tear_off_problem(src).is_some() || tab >= self.windows[src].tabs.len() {
            return None;
        }
        let source = &mut self.windows[src];
        let size = source.last_rect.map_or(DEFAULT_SIZE, |r| r.size());
        let moved = source.tabs.remove(tab);
        if source.active_tab > tab || source.active_tab >= source.tabs.len() {
            source.active_tab = source.active_tab.saturating_sub(1);
        }
        self.next_window_key += 1;
        let mut window = TabWindow::new(self.next_window_key);
        window.tabs.push(moved);
        window.place = at;
        window.size = size;
        window.wants_focus = true;
        self.windows.push(window);
        let index = self.windows.len() - 1;
        self.bring_to_front(index);
        self.current = index;
        Some(index)
    }

    /// Moves a tab, panes and all, into another open window at `slot` of its row, where it
    /// becomes the active tab and its window comes to the front. An extra window left empty
    /// closes at the end of the frame; the main window stays open, empty. Returns whether the
    /// tab moved.
    pub(super) fn move_tab_to_window(
        &mut self,
        src: usize,
        tab: usize,
        dst: usize,
        slot: usize,
    ) -> bool {
        if src == dst
            || dst >= self.windows.len()
            || self.windows.get(src).is_none_or(|w| tab >= w.tabs.len())
        {
            return false;
        }
        let source = &mut self.windows[src];
        let moved = source.tabs.remove(tab);
        if source.active_tab > tab || source.active_tab >= source.tabs.len() {
            source.active_tab = source.active_tab.saturating_sub(1);
        }
        let target = &mut self.windows[dst];
        let slot = slot.min(target.tabs.len());
        target.tabs.insert(slot, moved);
        target.active_tab = slot;
        target.picking_new_tab = false;
        target.wants_focus = true;
        self.bring_to_front(dst);
        self.current = dst;
        true
    }

    /// Puts a tab's panes on one side of `pane`, splitting it, and closes the tab. The tab
    /// that held `pane` becomes the active tab, with the moved tab's pane focused, and its
    /// window comes to the front. Returns whether anything moved: a tab cannot split one of
    /// its own panes.
    pub(super) fn split_with_tab(
        &mut self,
        src: usize,
        tab: usize,
        dst: usize,
        pane: PaneId,
        side: Side,
    ) -> bool {
        let holds = |tab: &Tab| {
            let mut panes = Vec::new();
            tab.layout.panes(&mut panes);
            panes.contains(&pane)
        };
        let Some(moving) = self.windows.get(src).and_then(|w| w.tabs.get(tab)) else {
            return false;
        };
        if holds(moving)
            || !self
                .windows
                .get(dst)
                .is_some_and(|w| w.tabs.iter().any(holds))
        {
            return false;
        }
        let source = &mut self.windows[src];
        let moved = source.tabs.remove(tab);
        if source.active_tab > tab || source.active_tab >= source.tabs.len() {
            source.active_tab = source.active_tab.saturating_sub(1);
        }
        let target = &mut self.windows[dst];
        let index = target.tabs.iter().position(holds).expect("checked above");
        let into = &mut target.tabs[index];
        into.layout
            .put_beside(pane, &moved.layout, side.vertical(), side.first());
        into.focused = moved.focused;
        target.active_tab = index;
        target.picking_new_tab = false;
        target.wants_focus = true;
        self.bring_to_front(dst);
        self.current = dst;
        true
    }

    /// Moves a pane out of a split into a tab of its own, right after the tab it was in,
    /// which comes to the front. The pane itself is untouched, so its session stays
    /// connected. Returns whether anything moved: a pane alone in its tab has nowhere to go.
    pub(super) fn break_pane(&mut self, pane: PaneId) -> bool {
        let found = self.windows.iter().enumerate().find_map(|(w, window)| {
            window
                .tabs
                .iter()
                .position(|tab| {
                    let mut ids = Vec::new();
                    tab.layout.panes(&mut ids);
                    ids.len() > 1 && ids.contains(&pane)
                })
                .map(|t| (w, t))
        });
        let Some((w, t)) = found else {
            return false;
        };
        let window = &mut self.windows[w];
        let tab = &mut window.tabs[t];
        let heir = tab.layout.heir(pane);
        if !tab.layout.remove(pane) {
            return false;
        }
        if tab.focused == pane {
            tab.focused = heir.expect("a pane left in the split");
        }
        if tab.zoomed == Some(pane) {
            tab.zoomed = None;
        }
        window.tabs.insert(
            t + 1,
            Tab {
                layout: Layout::Leaf(pane),
                focused: pane,
                zoomed: None,
            },
        );
        window.active_tab = t + 1;
        window.picking_new_tab = false;
        self.bring_to_front(w);
        self.current = w;
        self.claim_keyboard = Some(pane);
        self.claim_fresh = true;
        true
    }

    /// The pane of `window` with `point` (in that window's points) in its outer quarter, and
    /// the side it is near. Never a pane of the tab being dragged, or the pane, when one pane
    /// of it is.
    pub(super) fn pane_edge(
        &self,
        window: usize,
        point: Pos2,
        drag: &TabDrag,
    ) -> Option<(PaneId, Side)> {
        let target = self.windows.get(window)?;
        let mut own = Vec::new();
        if drag.window == window {
            match drag.pane {
                // A pane held by its handle can go beside the panes it was split with.
                Some(pane) => own.push(pane),
                None => {
                    if let Some(tab) = target.tabs.get(drag.tab) {
                        tab.layout.panes(&mut own);
                    }
                }
            }
        }
        let &(pane, rect) = target
            .panes
            .iter()
            .find(|(pane, rect)| !own.contains(pane) && rect.contains(point))?;
        let x = (point.x - rect.left()) / rect.width().max(1.0);
        let y = (point.y - rect.top()) / rect.height().max(1.0);
        let (near, side) = [
            (x, Side::Left),
            (1.0 - x, Side::Right),
            (y, Side::Top),
            (1.0 - y, Side::Bottom),
        ]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
        (near < 0.25).then_some((pane, side))
    }

    /// What each window is called in the menus that move a tab to it: `main window` for the
    /// main one, else its active tab's name, with ` (2)` and on for later windows of the same
    /// name.
    pub(super) fn window_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::with_capacity(self.windows.len());
        for (index, window) in self.windows.iter().enumerate() {
            let base = if index == 0 {
                "main window".to_owned()
            } else {
                window
                    .tabs
                    .get(window.active_tab)
                    .map(|tab| self.tab_title(tab))
                    .unwrap_or_default()
            };
            let mut name = base.clone();
            let mut count = 1;
            while names.contains(&name) {
                count += 1;
                name = format!("{base} ({count})");
            }
            names.push(name);
        }
        names
    }

    /// The windows a tab of `window` can move to, by key and name, in window order.
    pub(super) fn move_targets(&self, window: usize) -> Vec<(u64, String)> {
        self.window_names()
            .into_iter()
            .enumerate()
            .filter(|(index, _)| *index != window)
            .map(|(index, name)| (self.windows[index].key, name))
            .collect()
    }

    /// The window other than `source` under `point` on screen, `Some(None)` for none. Where
    /// windows overlap, the one in front most recently. `None` when any window's place is not
    /// known, as then a window that looks free may be covered by one that is not counted.
    pub(super) fn window_under(&self, source: usize, point: Pos2) -> Option<Option<usize>> {
        let mut under: Option<usize> = None;
        for (index, window) in self.windows.iter().enumerate() {
            let screen = window.screen?;
            if index != source
                && screen.contains(point)
                && under.is_none_or(|u| window.front_seen > self.windows[u].front_seen)
            {
                under = Some(index);
            }
        }
        Some(under)
    }

    /// Closes extra windows left with no tabs. The main window always stays.
    pub(super) fn drop_empty_windows(&mut self) {
        let before = self.windows.len();
        let mut index = 0;
        self.windows.retain(|window| {
            index += 1;
            index == 1 || !window.tabs.is_empty() || window.picking_new_tab
        });
        if self.windows.len() != before {
            // Window numbers after a closed one have shifted.
            self.tab_drag = None;
            self.current = self.front();
        }
    }

    /// What an extra window is called: its active tab, and the app.
    pub(super) fn window_title(&self, index: usize) -> String {
        let window = &self.windows[index];
        match window.tabs.get(window.active_tab) {
            Some(tab) => format!("{} - linecon0", self.tab_title(tab)),
            None => "linecon0".to_owned(),
        }
    }

    /// Gives the main window the title an extra window gets: its active tab, and the app.
    pub(super) fn name_main_window(&mut self, ctx: &egui::Context) {
        let title = self.window_title(0);
        if title != self.main_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.main_title = title;
        }
    }

    /// Panes in the tab in front are in view, so whatever they printed is no longer news.
    fn mark_front_tab_seen(&mut self) {
        let mut ids = Vec::new();
        if let Some(tab) = self.current_tab() {
            tab.layout.panes(&mut ids);
        }
        for id in ids {
            if let Some(entry) = self.panes.get_mut(&id) {
                entry.seen_fed = entry.pane.shared.core.lock().unwrap().fed;
            }
        }
    }

    /// Has a pane of this tab printed since the tab was last in front?
    pub(super) fn tab_has_new_output(&self, tab: &Tab) -> bool {
        let mut ids = Vec::new();
        tab.layout.panes(&mut ids);
        ids.iter().any(|id| {
            self.panes
                .get(id)
                .is_some_and(|e| e.pane.shared.core.lock().unwrap().fed != e.seen_fed)
        })
    }

    /// A file transfer running (or just ended) in a pane of this tab, as the words its tab
    /// shows: see `transfer_words`.
    pub(super) fn tab_transfer(&self, tab: &Tab) -> Option<String> {
        let mut ids = Vec::new();
        tab.layout.panes(&mut ids);
        ids.iter()
            .find_map(|id| transfer_words(self.panes.get(id)?.sftp.as_ref()?))
    }

    /// A tab's name: what the device calls itself, else the session's name.
    pub(super) fn tab_title(&self, tab: &Tab) -> String {
        let Some(entry) = self.panes.get(&tab.focused) else {
            return String::new();
        };
        let title = entry.pane.shared.title.lock().unwrap().clone();
        if title.is_empty() {
            entry.pane.spec.name.clone()
        } else {
            title
        }
    }

    /// What every window shows below its own chrome: the files panel, the tab row and the
    /// active tab. `tab_row` puts the row up even for a single tab.
    pub(super) fn window_body(
        &mut self,
        ui: &mut Ui,
        chrome: &Chrome,
        background: Color32,
        tab_row: bool,
    ) {
        if self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .is_some_and(|e| e.sftp.is_some())
        {
            // The terminal keeps a usable width: the panel narrows first, even below its
            // usual minimum, when the window is small.
            let most = (ui.available_width() - MIN_TERMINAL_WIDTH).clamp(120.0, 600.0);
            Panel::right("files")
                .resizable(true)
                .default_size(320.0_f32.min(most))
                .size_range(240.0_f32.min(most)..=most)
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::same(12)),
                )
                .show(ui, |ui| self.files_panel(ui, chrome));
        }
        self.mark_front_tab_seen();
        if !tab_row {
            self.window_mut().row.clear();
        }
        if tab_row {
            Panel::top("tabs")
                .exact_size(34.0)
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::symmetric(8, 4)),
                )
                .show(ui, |ui| self.tab_bar(ui, chrome));
        }
        self.update_bar(ui, chrome);

        self.window_mut().panes.clear();
        let central = ui.available_rect_before_wrap();
        ui.painter()
            .rect_filled(central, CornerRadius::ZERO, background);
        if self.tabs().is_empty() || self.picking_new_tab() {
            self.empty_state(ui, central, chrome);
        } else if let Some(id) = self.current_tab().and_then(|t| t.zoom()) {
            self.draw_pane(ui, id, central, chrome);
            let badge = RichText::new("Zoomed").small().color(chrome.muted);
            ui.painter().text(
                central.right_top() + vec2(-8.0, 6.0),
                Align2::RIGHT_TOP,
                badge.text(),
                FontId::proportional(11.0),
                chrome.muted,
            );
        } else if let Some(layout) = self.current_tab().map(|t| t.layout.clone()) {
            // The copy only carries divider positions back. Nothing may change the
            // set of panes while drawing: closes wait in `closing` until afterwards.
            let layout = self.draw_layout(ui, &layout, central, chrome);
            if let Some(tab) = self.current_tab_mut() {
                tab.layout = layout;
            }
        }
    }

    /// Draws every window but the main one, each in its own viewport.
    pub(super) fn extra_windows(
        &mut self,
        ctx: &egui::Context,
        chrome: &Chrome,
        background: Color32,
    ) {
        let embedded = ctx.embed_viewports();
        let mut index = 1;
        while index < self.windows.len() {
            let window = &self.windows[index];
            // Drawn inside the main window, it must leave that window's tab row in view.
            let size = if embedded { EMBEDDED_SIZE } else { window.size };
            let mut builder = egui::ViewportBuilder::default()
                .with_title(self.window_title(index))
                .with_inner_size(size)
                .with_min_inner_size([320.0, 200.0]);
            if let Some(at) = window.place {
                builder = builder.with_position(at);
            }
            if embedded {
                // egui would put it over the main window's menus and tab row.
                let id = egui::Id::unique(window.viewport());
                if let Some(mut state) = egui::AreaState::load(ctx, id) {
                    let step = 24.0 * (index - 1) as f32;
                    let corner = ctx.content_rect().right_bottom() - size - vec2(40.0, 80.0);
                    state.set_left_top_pos(corner - vec2(step, step));
                    ctx.memory_mut(|m| {
                        m.areas_mut()
                            .set_state(egui::LayerId::new(egui::Order::Middle, id), state)
                    });
                }
            }
            ctx.show_viewport_immediate(window.viewport(), builder, |ui, _| {
                self.current = index;
                self.drawing = index;
                if !embedded {
                    self.keep_focus_under_dialogs(ui.ctx());
                }
                self.extra_window(ui, chrome, background, embedded);
                if self.front() == index {
                    let ctx = ui.ctx().clone();
                    self.front_overlays_a(&ctx, chrome);
                    self.front_overlays_b(&ctx, chrome);
                }
                self.note_focus(ui.ctx());
            });
            index += 1;
        }
    }

    fn extra_window(&mut self, ui: &mut Ui, chrome: &Chrome, background: Color32, embedded: bool) {
        let index = self.current;
        let ctx = ui.ctx().clone();
        if embedded {
            // A window inside the main one shrinks to what it holds, which would leave the
            // terminal no room.
            ui.set_min_size(ui.available_size());
        }
        self.windows[index].last_rect = Some(ui.max_rect());
        self.windows[index].screen = if embedded {
            None
        } else {
            ui.input(|i| i.viewport().inner_rect)
        };
        if (!embedded && focus_gained(&ctx)) || pressed_in(ui) {
            self.bring_to_front(index);
        }
        if self.windows[index].wants_focus {
            ctx.send_viewport_cmd_to(self.windows[index].viewport(), egui::ViewportCommand::Focus);
            // Asked for until the window is really the one in front.
            self.windows[index].wants_focus =
                !embedded && ui.input(|i| i.viewport().focused) == Some(false);
        }
        if self.front() == index {
            self.handle_shortcuts(&ctx);
            self.current = index;
        }
        self.window_body(ui, chrome, background, true);
        // Drawn inside the main window, the close request would be the main window's own.
        if !embedded && ui.input(|i| i.viewport().close_requested()) {
            self.close_window(index);
        }
    }

    /// Whether extra windows can open. Off when drawn without a GPU, which shows one
    /// window only (never on macOS).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn set_multi_window(&mut self, on: bool) {
        self.multi_window = on;
    }
}

impl DropTarget {
    /// The word drawn on the drop preview, when the drop does something that is not obvious
    /// from where it lands: a drop on a pane's edge splits that pane.
    pub(super) fn caption(&self) -> Option<&'static str> {
        matches!(self, DropTarget::PaneEdge { .. }).then_some("Split")
    }
}

/// What a file browser's transfer is doing, in the few words a tab or sidebar row can carry:
/// `transfer 25%` (just `transfer` when the size is not known), then `transfer done` or
/// `transfer failed` until the browser is next looked at.
pub(super) fn transfer_words(sftp: &crate::sftp_pane::SftpPane) -> Option<String> {
    let state = sftp.state.lock().unwrap();
    let Some(progress) = state.progress.as_ref() else {
        return state.transfer_result.map(|ok| {
            if ok {
                "transfer done".to_owned()
            } else {
                "transfer failed".to_owned()
            }
        });
    };
    Some(match progress.total {
        Some(total) if total > 0 => {
            format!("transfer {}%", progress.done.min(total) * 100 / total)
        }
        _ => "transfer".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::new(crate::ui_tests::location())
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

    #[test]
    fn tear_off_needs_a_gpu_and_a_second_tab() {
        let mut app = app();
        app.add_demo_tab("one", None, b"first");
        assert_eq!(app.tear_off_problem(0), Some(ONLY_TAB));
        assert_eq!(app.tear_off(0, 0, None), None);
        app.add_demo_tab("two", None, b"second");
        app.set_multi_window(false);
        assert_eq!(app.tear_off_problem(0), Some(NEEDS_GPU));
        assert_eq!(app.tear_off(0, 1, None), None);
        assert_eq!(app.windows.len(), 1);
        assert_eq!(app.windows[0].tabs.len(), 2);
    }

    #[test]
    fn tear_off_moves_the_tab_into_a_new_window_in_front() {
        let mut app = app();
        app.add_demo_tab("one", None, b"first");
        app.add_demo_tab("two", None, b"second");
        let moved = app.windows[0].tabs[1].focused;
        let at = Some(pos2(40.0, 50.0));
        assert_eq!(app.tear_off(0, 1, at), Some(1));
        assert_eq!(app.windows.len(), 2);
        assert_eq!(app.windows[0].tabs.len(), 1);
        assert_eq!(app.windows[0].active_tab, 0);
        assert_eq!(app.windows[1].tabs[0].focused, moved);
        assert_eq!(app.windows[1].place, at);
        assert!(app.windows[1].wants_focus);
        assert_eq!(app.front(), 1);
        assert_eq!(app.current, 1);
        assert_eq!(app.focused_pane(), Some(moved));
        app.assert_tabs_consistent();
    }

    #[test]
    fn twenty_tear_offs_give_twenty_windows_with_their_own_viewports() {
        let mut app = app();
        for n in 0..21 {
            app.current = 0;
            app.add_demo_tab(&format!("tab {n}"), None, b"x");
        }
        for _ in 0..20 {
            assert!(app.tear_off(0, 0, None).is_some());
        }
        assert_eq!(app.windows.len(), 21);
        let mut ids: Vec<_> = app.windows.iter().map(TabWindow::viewport).collect();
        assert_eq!(ids[0], egui::ViewportId::ROOT);
        ids.sort_by_key(|id| id.0.value());
        ids.dedup();
        assert_eq!(ids.len(), 21);
        app.assert_tabs_consistent();
    }

    #[test]
    fn keys_are_not_reused_after_a_window_closes() {
        let mut app = app();
        app.add_demo_tab("one", None, b"1");
        app.add_demo_tab("two", None, b"2");
        app.add_demo_tab("three", None, b"3");
        app.tear_off(0, 2, None);
        let first = app.windows[1].key;
        app.windows[1].tabs.clear();
        app.drop_empty_windows();
        assert_eq!(app.windows.len(), 1);
        assert_eq!(app.front(), 0);
        app.current = 0;
        app.tear_off(0, 1, None);
        assert_ne!(app.windows[1].key, first);
    }

    #[test]
    fn a_pane_moves_out_of_a_split_into_a_tab_of_its_own_and_stays_connected() {
        let mut app = app();
        app.add_demo_tab("one", None, b"first");
        app.add_demo_tab("two", None, b"second");
        app.set_active_tab(0);
        app.split_focused_for_test();
        let moved = app.focused_pane().unwrap();
        let kept = app.windows[0].tabs[0].layout.clone();
        let mut both = Vec::new();
        kept.panes(&mut both);
        assert_eq!(both.len(), 2);
        let stays = both.iter().copied().find(|p| *p != moved).unwrap();
        assert!(app.break_pane(moved));
        assert_eq!(app.windows[0].tabs.len(), 3);
        // The new tab sits right after the old one and is in front.
        assert_eq!(app.windows[0].active_tab, 1);
        assert_eq!(app.windows[0].tabs[1].layout, Layout::Leaf(moved));
        assert_eq!(app.windows[0].tabs[1].focused, moved);
        assert_eq!(app.windows[0].tabs[0].layout, Layout::Leaf(stays));
        assert_eq!(app.windows[0].tabs[0].focused, stays);
        // The same pane object, so the session is still running in it.
        assert!(app.panes.contains_key(&moved));
        assert_eq!(app.focused_pane(), Some(moved));
        app.assert_tabs_consistent();
    }

    #[test]
    fn a_pane_alone_in_its_tab_has_nowhere_to_move() {
        let mut app = app();
        app.add_demo_tab("one", None, b"first");
        let only = app.focused_pane().unwrap();
        assert!(!app.break_pane(only));
        assert_eq!(app.windows[0].tabs.len(), 1);
        app.assert_tabs_consistent();
    }

    #[test]
    fn the_drop_preview_says_split_only_when_a_pane_will_be_split() {
        let edge = DropTarget::PaneEdge {
            window: 0,
            pane: 1,
            side: Side::Right,
        };
        assert_eq!(edge.caption(), Some("Split"));
        assert_eq!(DropTarget::Row { window: 0, slot: 1 }.caption(), None);
        assert_eq!(DropTarget::NewWindow { at: None }.caption(), None);
        assert_eq!(DropTarget::Nothing.caption(), None);
    }
}

/// How long a pane's watched words are kept before the settings are read again.
const WATCH_LOOKUP_EVERY: Duration = Duration::from_millis(500);

fn watch_lookup_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= WATCH_LOOKUP_EVERY)
}

#[cfg(test)]
mod watch_lookup_tests {
    use super::*;

    #[test]
    fn the_watched_words_are_looked_up_at_first_and_then_twice_a_second_at_most() {
        let t = Instant::now();
        assert!(watch_lookup_due(None, t));
        assert!(!watch_lookup_due(Some(t), t + Duration::from_millis(100)));
        assert!(watch_lookup_due(Some(t), t + Duration::from_millis(500)));
    }
}
