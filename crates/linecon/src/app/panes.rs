//! Tabs, splits and the panes in them.

use super::*;

impl App {
    pub(super) fn other_widget_has_focus(&self, ctx: &egui::Context) -> bool {
        let focused = ctx.memory(|m| m.focused());
        focused.is_some_and(|id| !self.panes.keys().any(|p| terminal_id(*p) == id))
    }

    pub(super) fn draw_layout(
        &mut self,
        ui: &mut Ui,
        layout: &Layout,
        rect: Rect,
        chrome: &Chrome,
    ) -> Layout {
        match layout {
            Layout::Leaf(id) => {
                self.window_mut().panes.push((*id, rect));
                self.draw_pane(ui, *id, rect, chrome);
                layout.clone()
            }
            Layout::Split {
                vertical,
                ratio,
                a,
                b,
            } => {
                const GAP: f32 = 1.0;
                let mut ratio = *ratio;
                let (first, second, handle) = if *vertical {
                    let y = rect.top() + rect.height() * ratio;
                    (
                        Rect::from_min_max(rect.min, pos2(rect.right(), y - GAP / 2.0)),
                        Rect::from_min_max(pos2(rect.left(), y + GAP / 2.0), rect.max),
                        Rect::from_center_size(pos2(rect.center().x, y), vec2(rect.width(), 7.0)),
                    )
                } else {
                    let x = rect.left() + rect.width() * ratio;
                    (
                        Rect::from_min_max(rect.min, pos2(x - GAP / 2.0, rect.bottom())),
                        Rect::from_min_max(pos2(x + GAP / 2.0, rect.top()), rect.max),
                        Rect::from_center_size(pos2(x, rect.center().y), vec2(7.0, rect.height())),
                    )
                };
                let a = self.draw_layout(ui, a, first, chrome);
                let b = self.draw_layout(ui, b, second, chrome);
                // The area the split divides is its own: a split nested inside it gets a
                // smaller one, even when both start at the same corner.
                let id = ui.scope_id().with((
                    "split",
                    rect.min.x as i32,
                    rect.min.y as i32,
                    rect.max.x as i32,
                    rect.max.y as i32,
                    *vertical,
                ));
                let response = ui.interact(handle, id, Sense::drag());
                if cfg!(test) {
                    ui.data_mut(|d| {
                        d.get_temp_mut_or_default::<Vec<Rect>>(egui::Id::unique("split-handles"))
                            .push(handle)
                    });
                }
                if response.hovered() || response.dragged() {
                    ui.ctx().set_cursor_icon(if *vertical {
                        egui::CursorIcon::ResizeVertical
                    } else {
                        egui::CursorIcon::ResizeHorizontal
                    });
                }
                if let Some(pos) = response.interact_pointer_pos() {
                    ratio = if *vertical {
                        (pos.y - rect.top()) / rect.height()
                    } else {
                        (pos.x - rect.left()) / rect.width()
                    }
                    .clamp(0.1, 0.9);
                }
                let color = if response.hovered() {
                    chrome.accent
                } else {
                    chrome.border
                };
                if *vertical {
                    ui.painter()
                        .hline(rect.x_range(), handle.center().y, Stroke::new(1.0, color));
                } else {
                    ui.painter()
                        .vline(handle.center().x, rect.y_range(), Stroke::new(1.0, color));
                }
                Layout::Split {
                    vertical: *vertical,
                    ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }
            }
        }
    }

    pub(super) fn draw_pane(&mut self, ui: &mut Ui, id: PaneId, rect: Rect, chrome: &Chrome) {
        let ctx = ui.ctx().clone();
        let Some(entry) = self.panes.get(&id) else {
            return;
        };
        let theme = self.pane_theme(&entry.pane);
        // Followed live, so a change in settings shows at once.
        let resolved = entry
            .pane
            .spec
            .session_id
            .and_then(|s| self.config.resolve(s))
            .unwrap_or_else(|| self.config.resolve_root());
        let font_size = resolved.font_size.value as f32;
        let highlight = resolved.highlight_keywords.value;
        let is_focused_pane = self.focused_pane() == Some(id);
        let overlay_open = self.palette.is_some()
            || self.paste_confirm.is_some()
            || self.unlock.is_some()
            || self.about_open
            || self.new_session.is_some()
            || self.pending_delete.is_some()
            || !self.imported_passwords.locked.is_empty();
        let has_pending = entry.pane.shared.pending.lock().unwrap().is_some();
        // A field that had the keyboard last frame may have just given it up on this very key,
        // which was for the field. Only these keys do that. Anything else typed once a field
        // is gone, closed by a click say, is for the device.
        let keyboard_was_elsewhere = self
            .focus_last_frame
            .is_some_and(|last| last != terminal_id(id));
        let leaving_key = ctx.input(|i| {
            [Key::Enter, Key::Tab, Key::Escape]
                .into_iter()
                .any(|key| i.key_pressed(key))
        });
        // A session just opened. Whatever widget opened it (a sidebar row, a menu, the editor)
        // gives up the keyboard, unless a prompt came first: that keeps it until it closes.
        // The claim is for a prompt the user answers. It is dropped when the prompt goes away
        // by itself (the session closed), or when the user clicks somewhere else meanwhile.
        if self.claim_keyboard == Some(id) {
            let closed = matches!(entry.pane.status(), crate::pane::Status::Closed { .. });
            let clicked_away = ctx.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p))
            });
            // The press that opened the session is not a click away from it.
            if closed || (clicked_away && !self.claim_fresh) {
                self.claim_keyboard = None;
            }
            self.claim_fresh = false;
        }
        if self.claim_keyboard == Some(id) && is_focused_pane && !overlay_open && !has_pending {
            self.claim_keyboard = None;
            if let Some(held) = ctx.memory(|m| m.focused()) {
                if held != terminal_id(id) {
                    ctx.memory_mut(|m| m.surrender_focus(held));
                }
            }
        }
        // Only the window in front takes typing.
        let focused = is_focused_pane
            && self.current == self.front()
            && !overlay_open
            && !has_pending
            && !(keyboard_was_elsewhere && leaving_key)
            && !self.other_widget_has_focus(&ctx);

        let entry = self.panes.get_mut(&id).unwrap();
        let output = terminal_view::show(
            ui,
            rect,
            terminal_id(id),
            &entry.pane,
            &theme,
            font_size,
            highlight,
            focused,
            &entry.search,
            &mut entry.anchor,
        );

        let broadcasting = entry.broadcast;
        if output.clicked {
            if let Some(tab) = self.current_tab_mut() {
                tab.focused = id;
            }
        }
        if let Some(text) = output.paste_to_confirm {
            self.paste_confirm = Some((id, text));
        }
        if !output.typed.is_empty() && broadcasting {
            for peer in self.broadcast_peers(id) {
                let mode = peer.pane.shared.core.lock().unwrap().mode();
                peer.pane
                    .send(&keys::for_broadcast_peer(&output.typed, mode));
            }
        }

        // Focus and broadcast are shown on the pane's edge, nothing more.
        let multiple = self
            .current_tab()
            .is_some_and(|t| matches!(t.layout, Layout::Split { .. }));
        let agent = self.panes.get(&id).map_or(Access::None, |e| e.agent);
        if agent != Access::None {
            let (text, color) = match agent {
                Access::Control => ("agent can type here", chrome.warning),
                Access::Ask => ("agent can read this and ask to type", chrome.accent),
                _ => ("agent can read this", chrome.accent),
            };
            ui.painter().rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(2.0, color),
                StrokeKind::Inside,
            );
            ui.painter().text(
                rect.right_bottom() - vec2(10.0, 8.0),
                Align2::RIGHT_BOTTOM,
                text,
                FontId::proportional(12.0),
                color,
            );
        }
        if broadcasting {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(2.0, chrome.danger),
                StrokeKind::Inside,
            );
        } else if multiple && is_focused_pane {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(1.0, chrome.accent),
                StrokeKind::Inside,
            );
        }

        self.search_bar(ui, id, rect, chrome);
        self.connection_card(ui, id, rect, chrome);
    }

    pub(super) fn search_bar(&mut self, ui: &mut Ui, id: PaneId, rect: Rect, chrome: &Chrome) {
        let Some(entry) = self.panes.get_mut(&id) else {
            return;
        };
        if !entry.search.open {
            return;
        }
        let area = Rect::from_min_size(
            pos2(rect.right() - 316.0, rect.top() + 8.0),
            vec2(308.0, 38.0),
        );
        let mut child = ui.new_child(UiBuilder::new().max_rect(area));
        Frame::new()
            .fill(chrome.raised)
            .stroke(Stroke::new(1.0, chrome.border))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(8, 5))
            .show(&mut child, |ui| {
                ui.horizontal(|ui| {
                    let edit = TextEdit::singleline(&mut entry.search.query)
                        .id(egui::Id::unique("linecon-search"))
                        .hint_text("Search scrollback")
                        .desired_width(170.0)
                        .frame(Frame::new());
                    let response = ui.add(edit);
                    ui.ctx().accesskit_node_builder(response.id, |node| {
                        node.set_label("Search scrollback")
                    });
                    let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if response.changed() {
                        entry.search.current = None;
                        terminal_view::search_step(&entry.pane, &mut entry.search, false);
                    }
                    if enter {
                        let back = ui.input(|i| i.modifiers.shift);
                        terminal_view::search_step(&entry.pane, &mut entry.search, back);
                        response.request_focus();
                    }
                    if entry.search.bad_pattern {
                        ui.label(RichText::new("bad pattern").color(chrome.danger).small());
                    } else if entry.search.no_match {
                        ui.label(RichText::new("none").color(chrome.danger).small());
                    }
                    let mut toggled = false;
                    for (flag, text, hint) in [
                        (&mut entry.search.match_case, "Aa", "Match case"),
                        (&mut entry.search.regex, ".*", "Read as a pattern"),
                    ] {
                        if ui
                            .selectable_label(*flag, text)
                            .on_hover_text(hint)
                            .clicked()
                        {
                            *flag = !*flag;
                            toggled = true;
                        }
                    }
                    if toggled {
                        entry.search.current = None;
                        terminal_view::search_step(&entry.pane, &mut entry.search, false);
                    }
                    if ui.button("↑").clicked() {
                        terminal_view::search_step(&entry.pane, &mut entry.search, false);
                    }
                    if ui.button("↓").clicked() {
                        terminal_view::search_step(&entry.pane, &mut entry.search, true);
                    }
                    // A text field gives up focus on Escape before this runs.
                    let escape = ui.input(|i| i.key_pressed(Key::Escape));
                    if ui.button("×").clicked()
                        || (escape && (response.has_focus() || response.lost_focus()))
                    {
                        entry.search.open = false;
                        entry.search.current = None;
                    }
                });
            });
    }

    pub(super) fn tab_bar(&mut self, ui: &mut Ui, chrome: &Chrome) {
        let mut close = None;
        // Each tab's place on the bar, close button included, to find where a drag lands.
        let mut places: Vec<Rect> = Vec::with_capacity(self.tabs().len());
        let mut dropped = false;
        let mut tear = None;
        let mut move_to = None;
        let current = self.current;
        let targets = self.move_targets(current);
        let problem = self.tear_off_problem(current);
        if self
            .tab_drag
            .is_some_and(|d| d.tab >= self.windows.get(d.window).map_or(0, |w| w.tabs.len()))
        {
            self.tab_drag = None;
        }
        ui.horizontal_centered(|ui| {
            for index in 0..self.tabs().len() {
                let focused = self.tabs()[index].focused;
                let (title, status) = match self.panes.get(&focused) {
                    Some(entry) => {
                        let title = entry.pane.shared.title.lock().unwrap().clone();
                        let title = if title.is_empty() {
                            entry.pane.spec.name.clone()
                        } else {
                            title
                        };
                        (title, entry.pane.status())
                    }
                    None => (String::new(), Status::Connecting),
                };
                let selected = index == self.active_tab() && !self.picking_new_tab();
                let short: String = title.chars().take(24).collect();
                let dot = match status {
                    Status::Live => chrome.success,
                    Status::Connecting => chrome.warning,
                    Status::Closed { .. } => chrome.danger,
                };
                let fill = if selected {
                    chrome.raised
                } else {
                    Color32::TRANSPARENT
                };
                let response = Frame::new()
                    .fill(fill)
                    .corner_radius(6)
                    .inner_margin(Margin::symmetric(10, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                            ui.painter().circle_filled(rect.center(), 3.5, dot);
                            let color = if selected { chrome.text } else { chrome.muted };
                            ui.add(
                                egui::Label::new(RichText::new(short).color(color))
                                    .selectable(false),
                            );
                        });
                    })
                    .response
                    .interact(Sense::click_and_drag());
                response.context_menu(|ui| {
                    let item = ui.add_enabled(
                        problem.is_none(),
                        egui::Button::new("Move Tab to New Window"),
                    );
                    let item = match problem {
                        Some(why) => item.on_disabled_hover_text(why),
                        None => item,
                    };
                    if item.clicked() {
                        tear = Some(index);
                        ui.close();
                    }
                    if !targets.is_empty() {
                        ui.menu_button("Move Tab to Window", |ui| {
                            for (key, name) in &targets {
                                if ui.button(name).clicked() {
                                    move_to = Some((index, *key));
                                    ui.close();
                                }
                            }
                        });
                    }
                });
                if response.drag_started() {
                    let grab = ui
                        .input(|i| i.pointer.press_origin())
                        .map_or(egui::Vec2::ZERO, |at| at - response.rect.min);
                    self.tab_drag = Some(TabDrag {
                        window: current,
                        tab: index,
                        grab,
                        last_pos: None,
                        target: DropTarget::Nothing,
                        pinned: None,
                    });
                }
                if response.drag_stopped()
                    && self
                        .tab_drag
                        .is_some_and(|d| d.window == current && d.tab == index)
                {
                    dropped = true;
                }
                if response.clicked() {
                    self.set_active_tab(index);
                    self.set_picking_new_tab(false);
                    self.palette = None;
                }
                let close_button = ui
                    .add(
                        egui::Button::new("×")
                            .frame(false)
                            .min_size(vec2(24.0, 24.0)),
                    )
                    .on_hover_text("Close this tab");
                if close_button.clicked() {
                    close = Some(index);
                }
                places.push(response.rect.union(close_button.rect));
                if response.clicked_by(egui::PointerButton::Middle) {
                    close = Some(index);
                }
            }
            if self.picking_new_tab() {
                Frame::new()
                    .fill(chrome.raised)
                    .corner_radius(6)
                    .inner_margin(Margin::symmetric(10, 3))
                    .show(ui, |ui| {
                        ui.label(RichText::new("New tab").color(chrome.text));
                    });
            } else if ui
                .add(
                    egui::Button::new("+")
                        .frame(false)
                        .min_size(vec2(24.0, 24.0)),
                )
                .on_hover_text("New tab")
                .clicked()
            {
                self.open_new_tab_picker();
            }
        });
        self.tab_drop(ui, chrome, &places, dropped);
        if let Some(index) = tear {
            self.tear_off(current, index, None);
        }
        if let Some((index, key)) = move_to {
            if let Some(dst) = self.windows.iter().position(|w| w.key == key) {
                let slot = self.windows[dst].tabs.len();
                self.move_tab_to_window(current, index, dst, slot);
            }
        }
        // The rest of this window is still to be drawn.
        self.current = current;
        // The whole tab, splits and all: closing one pane of it is a different command.
        if let Some(index) = close {
            let mut panes = Vec::new();
            if let Some(tab) = self.tabs().get(index) {
                tab.layout.panes(&mut panes);
            }
            for id in panes {
                self.close_pane(id);
            }
        }
    }

    /// Shows where a dragged tab will land, and moves it there when it is let go. Let go over
    /// another window, it joins that window's row; elsewhere outside its window, it opens in
    /// a new one there.
    fn tab_drop(&mut self, ui: &mut Ui, chrome: &Chrome, places: &[Rect], dropped: bool) {
        let current = self.current;
        self.windows[current].row = places.to_vec();
        let Some(drag) = self.tab_drag else {
            return;
        };
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.tab_drag = None;
            return;
        }
        if drag.window != current {
            // Another window's tab: this window only shows where it would land.
            self.show_drop_target(ui, chrome, places, drag.target);
            return;
        }
        let dropped = match drag.pinned {
            Some(released) => released,
            // A release this window did not see, say outside it, still ends the drag.
            None => dropped || !ui.input(|i| i.pointer.any_down()),
        };
        let from = drag.tab;
        let mut last_pos = drag.last_pos;
        if let Some(pointer) = ui.ctx().pointer_latest_pos() {
            last_pos = Some(pointer);
        }
        let target = match drag.pinned {
            Some(_) => drag.target,
            None => self.drop_target(&drag, last_pos, places),
        };
        if let Some(live) = self.tab_drag.as_mut() {
            live.last_pos = last_pos;
            live.target = target;
        }
        if dropped {
            self.tab_drag = None;
            match target {
                DropTarget::Row { window, slot } if window == current => {
                    // Removing the tab first shifts every place after it down by one.
                    let to = if slot > from { slot - 1 } else { slot };
                    self.move_tab(from, to);
                }
                DropTarget::Row { window, slot } => {
                    self.move_tab_to_window(current, from, window, slot);
                }
                DropTarget::PaneEdge { window, pane, side } => {
                    self.split_with_tab(current, from, window, pane, side);
                }
                DropTarget::NewWindow { at } => {
                    self.tear_off(current, from, at);
                }
                DropTarget::Nothing => {}
            }
            return;
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        self.show_drop_target(ui, chrome, places, target);
    }

    /// Marks where a dragged tab would land, when that is in the current window: a line on
    /// its row, or the half of a pane it would take.
    fn show_drop_target(&self, ui: &Ui, chrome: &Chrome, places: &[Rect], target: DropTarget) {
        let current = self.current;
        match target {
            DropTarget::Row { window, slot } if window == current => {
                drop_marker(ui, chrome, places, slot);
            }
            DropTarget::PaneEdge { window, pane, side } if window == current => {
                let Some(&(_, rect)) = self.window().panes.iter().find(|(p, _)| *p == pane) else {
                    return;
                };
                // Over the panes, which the tab row's own painter cannot reach.
                let layer = egui::LayerId::new(
                    egui::Order::Foreground,
                    egui::Id::unique("linecon-tab-drop"),
                );
                let painter = ui.ctx().layer_painter(layer);
                let half = side.half(rect);
                painter.rect_filled(half, CornerRadius::ZERO, chrome.accent.gamma_multiply(0.25));
                painter.rect_stroke(
                    half,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, chrome.accent),
                    egui::StrokeKind::Inside,
                );
            }
            _ => {}
        }
    }

    /// Where a tab dragged out of the current window would land with the pointer at `pos`,
    /// in that window's points.
    pub(super) fn drop_target(
        &self,
        drag: &TabDrag,
        pos: Option<egui::Pos2>,
        places: &[Rect],
    ) -> DropTarget {
        let Some(pos) = pos else {
            return DropTarget::Nothing;
        };
        let current = self.current;
        let area = self.window().last_rect;
        let row = places
            .iter()
            .fold(Rect::NOTHING, |row, place| row.union(*place))
            .expand(8.0);
        if row.y_range().contains(pos.y) && area.is_none_or(|a| a.x_range().contains(pos.x)) {
            return match drop_slot(places, pos.x) {
                // Either edge of the tab itself puts it back where it was.
                Some(slot) if slot != drag.tab && slot != drag.tab + 1 => DropTarget::Row {
                    window: current,
                    slot,
                },
                _ => DropTarget::Nothing,
            };
        }
        if area.is_none_or(|a| a.contains(pos)) {
            return match self.pane_edge(current, pos, drag) {
                Some((pane, side)) => DropTarget::PaneEdge {
                    window: current,
                    pane,
                    side,
                },
                None => DropTarget::Nothing,
            };
        }
        // On screen, where every window's place is known.
        let point = self.window().screen.map(|s| s.min + pos.to_vec2());
        // Over another window: into its row where the pointer is, or the end of it.
        if let (Some(point), Some(Some(window))) =
            (point, point.and_then(|p| self.window_under(current, p)))
        {
            let target = &self.windows[window];
            let local = point - target.screen.map_or(egui::Vec2::ZERO, |s| s.min.to_vec2());
            let row = target
                .row
                .iter()
                .fold(Rect::NOTHING, |row, place| row.union(*place))
                .expand(8.0);
            if row.y_range().contains(local.y) {
                let slot = drop_slot(&target.row, local.x).unwrap_or(target.tabs.len());
                return DropTarget::Row { window, slot };
            }
            if let Some((pane, side)) = self.pane_edge(window, local, drag) {
                return DropTarget::PaneEdge { window, pane, side };
            }
            let slot = target.tabs.len();
            return DropTarget::Row { window, slot };
        }
        if self.tear_off_problem(current).is_some() {
            return DropTarget::Nothing;
        }
        DropTarget::NewWindow {
            at: point.map(|p| p - drag.grab),
        }
    }

    pub(super) fn empty_state(&mut self, ui: &mut Ui, rect: Rect, chrome: &Chrome) {
        let painter = ui.painter();
        let mut y = rect.center().y - 70.0;
        let center = rect.center().x;
        painter.text(
            pos2(center, y),
            Align2::CENTER_CENTER,
            "linecon0",
            FontId::proportional(30.0),
            chrome.text,
        );
        y += 32.0;
        for line in [
            format!("by {AUTHOR}"),
            format!("Version {}", linecon_engine::VERSION),
        ] {
            painter.text(
                pos2(center, y),
                Align2::CENTER_CENTER,
                line,
                FontId::proportional(13.0),
                chrome.muted,
            );
            y += 20.0;
        }
        y += 22.0;
        let shortcut = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+Shift+"
        };
        let mut hints = vec![
            if self.config.use_session_manager {
                format!("{shortcut}O  session manager")
            } else {
                "Type user@host in the sidebar, or press + to save a session".to_string()
            },
            format!("{shortcut}K  find or connect"),
            format!("{shortcut}P  command palette"),
        ];
        // With the session manager in its place, there is no sidebar to toggle.
        if !self.config.use_session_manager {
            hints.push(format!("{shortcut}B  toggle sidebar"));
        }
        for hint in hints {
            painter.text(
                pos2(center, y),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(13.0),
                chrome.muted,
            );
            y += 22.0;
        }
        // Sessions from last time connect only when asked to.
        if let Some(text) = self.reopen_offer_text() {
            let width = (text.len() as f32 * 7.5 + 32.0).min(rect.width() - 32.0);
            let place = Rect::from_center_size(pos2(center, y + 22.0), vec2(width, 28.0));
            let button = ui
                .put(place, egui::Button::new(text))
                .on_hover_text("Reconnects the saved sessions that were open when linecon0 closed");
            if button.clicked() {
                self.reopen_last_sessions();
            }
        }
    }
}

/// The line between two tabs where a dragged tab would go in.
fn drop_marker(ui: &Ui, chrome: &Chrome, places: &[Rect], slot: usize) {
    let (Some(first), Some(last)) = (places.first(), places.last()) else {
        return;
    };
    let gap = ui.spacing().item_spacing.x / 2.0;
    let x = match places.get(slot) {
        Some(place) => place.left() - gap,
        None => last.right() + gap,
    };
    ui.painter()
        .vline(x, first.y_range(), egui::Stroke::new(2.0, chrome.accent));
}

/// Where along the tab bar a tab dropped at `x` goes: before the first tab whose middle is
/// to the right of it, or after the last. None with no tabs.
fn drop_slot(places: &[Rect], x: f32) -> Option<usize> {
    if places.is_empty() {
        return None;
    }
    Some(
        places
            .iter()
            .take_while(|place| place.center().x < x)
            .count(),
    )
}
