//! Tabs, splits and the panes in them.

use super::*;
use crate::style::{room_below, scrolling_menu};
use egui::{TextStyle, TextWrapMode, WidgetText};

/// The search box of a pane. It has to be the same id every frame, or nothing can ask for
/// the keyboard on it.
pub(super) fn search_field_id(id: PaneId) -> egui::Id {
    egui::Id::unique(("linecon-search", id))
}

/// What each tab's name shows when it has to be shortened to `max` characters. A name that
/// fits stays whole. For one that does not, the first label of a host name (`core-sw-01` of
/// `core-sw-01.example.net`) is kept whole when it fits and no other cut name has the same;
/// else the middle goes, so the end, where names usually differ, still shows.
pub(super) fn tab_labels(titles: &[String], max: usize) -> Vec<String> {
    let first_label = |t: &str| t.split('.').next().unwrap_or(t).to_owned();
    let long = |t: &String| t.chars().count() > max;
    titles
        .iter()
        .map(|title| {
            if !long(title) {
                return title.clone();
            }
            let label = first_label(title);
            let shared = titles
                .iter()
                .filter(|t| long(t) && first_label(t) == label)
                .count();
            if label.len() < title.len() && label.chars().count() <= max && shared == 1 {
                return label;
            }
            // Names with the same first label: drop the domain parts they all end with.
            let group: Vec<&String> = titles
                .iter()
                .filter(|t| long(t) && first_label(t) == label)
                .collect();
            let mut trimmed = title.as_str();
            while let Some((rest, _)) = trimmed.rsplit_once('.') {
                let suffix = &title[rest.len()..];
                if group.iter().all(|t| t.ends_with(suffix)) {
                    trimmed = rest;
                } else {
                    break;
                }
            }
            if trimmed.chars().count() <= max {
                return trimmed.to_owned();
            }
            let keep = max.saturating_sub(1);
            let head = keep / 3;
            let tail = keep - head;
            let chars: Vec<char> = trimmed.chars().collect();
            let start: String = chars[..head].iter().collect();
            let end: String = chars[chars.len() - tail..].iter().collect();
            format!("{start}…{end}")
        })
        .collect()
}

/// Scrolls the row to the open tab when it `changed`, and again when marks or titles move it
/// out of a view it was in. A row the user has scrolled elsewhere stays where it is.
fn keep_in_view(ui: &mut Ui, window: u64, tab: Rect, changed: bool) {
    let id = egui::Id::unique("linecon-tab-bar-place").with(window);
    // Where the tab is in the row, which scrolling does not change.
    let place = tab.translate(-ui.min_rect().min.to_vec2()).x_range();
    let view = ui.clip_rect().x_range().expand(4.0);
    let in_view = view.min <= tab.min.x && tab.max.x <= view.max;
    let by_hand = ui.rect_contains_pointer(ui.clip_rect())
        && ui.input(|i| i.smooth_scroll_delta() != egui::Vec2::ZERO);
    // Where the tab was, whether it is followed, and whether a scroll to it is still under way.
    let seen = ui.data_mut(|d| d.get_temp::<(egui::Rangef, bool, bool)>(id));
    let moved = seen.is_some_and(|(was, followed, _)| {
        followed && ((was.min - place.min).abs() > 0.5 || (was.max - place.max).abs() > 0.5)
    });
    let ask = changed || (moved && !in_view);
    if ask {
        ui.scroll_to_rect(tab, None);
    }
    // The scroll takes several frames, and the tab stays followed until it gets there.
    let coming = !by_hand && !in_view && (ask || seen.is_some_and(|(.., coming)| coming));
    let followed = !by_hand && (in_view || coming);
    ui.data_mut(|d| d.insert_temp(id, (place, followed, coming)));
}

/// An entry in a tab's right-click menu.
#[derive(Clone, Copy)]
enum TabAction {
    Close,
    CloseOthers,
    CloseRight,
    Reconnect,
    Duplicate,
    SplitRight,
    SplitDown,
}

impl App {
    pub(super) fn terminal_has_keyboard(&self, ctx: &egui::Context) -> bool {
        let focused = ctx.memory(|m| m.focused());
        focused.is_some_and(|id| self.panes.keys().any(|p| terminal_id(*p) == id))
    }

    pub(super) fn other_widget_has_focus(&self, ctx: &egui::Context) -> bool {
        let focused = ctx.memory(|m| m.focused());
        focused.is_some_and(|id| !self.panes.keys().any(|p| terminal_id(*p) == id))
    }

    /// Whether Enter in this pane reconnects it: its session is down with no question open.
    /// A failure over algorithms is left to its own buttons, which say what retrying would
    /// allow. A pane broadcasting to sessions that are up keeps Enter for them.
    pub(super) fn enter_reconnects(&self, id: PaneId) -> bool {
        let Some(entry) = self.panes.get(&id) else {
            return false;
        };
        let down = |e: &PaneEntry| matches!(e.pane.status(), crate::pane::Status::Closed { .. });
        down(entry)
            && entry.pane.shared.pending.lock().unwrap().is_none()
            && entry.pane.shared.failure.lock().unwrap().is_none()
            && !(entry.broadcast && self.broadcast_peers(id).next().is_some())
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
                // A stacked pane keeps its name strip and a line of terminal: typing still
                // goes to it. A window too small for that keeps the plain shares.
                let floor = |id| self.pane_floor(ui, id);
                let lo = a.least_height(&floor, GAP) + GAP / 2.0;
                let hi = rect.height() - b.least_height(&floor, GAP) - GAP / 2.0;
                let floored = |ratio: f32| {
                    if *vertical && lo <= hi {
                        (rect.height() * ratio).clamp(lo, hi) / rect.height()
                    } else {
                        ratio
                    }
                };
                let mut ratio = floored(*ratio);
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
                let response = ui.interact(handle, id, Sense::click_and_drag());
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
                    ratio = floored(ratio);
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
                let mut split = Layout::Split {
                    vertical: *vertical,
                    ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                };
                // A double-click puts the divider back in the middle, with the run it is in.
                if response.double_clicked() {
                    split.equalize(*vertical);
                }
                split
            }
        }
    }

    fn pane_settings(&self, pane: &Pane) -> linecon_config::Resolved {
        pane.spec
            .session_id
            .and_then(|s| self.config.resolve(s))
            .unwrap_or_else(|| self.config.resolve_root())
    }

    /// The text size a pane is drawn at in this window.
    fn text_size(&self, resolved: &linecon_config::Resolved) -> f32 {
        let delta = self.windows.get(self.current).map_or(0, |w| w.text_delta);
        (resolved.font_size.value as f32 + f32::from(delta)).clamp(MIN_TEXT, MAX_TEXT)
    }

    /// The least height of a stacked pane at its own text size.
    fn pane_floor(&self, ui: &Ui, id: PaneId) -> f32 {
        let Some(entry) = self.panes.get(&id) else {
            return PANE_FLOOR;
        };
        let size = self.text_size(&self.pane_settings(&entry.pane));
        PANE_FLOOR.max(PANE_STRIP + terminal_view::line_height(ui, size))
    }

    pub(super) fn draw_pane(&mut self, ui: &mut Ui, id: PaneId, rect: Rect, chrome: &Chrome) {
        let ctx = ui.ctx().clone();
        let Some(entry) = self.panes.get(&id) else {
            return;
        };
        let theme = self.pane_theme(&entry.pane);
        // Followed live, so a change in settings shows at once.
        let resolved = self.pane_settings(&entry.pane);
        let font_size = self.text_size(&resolved);
        // Highlighting is colour too, so it waits while colour is off.
        let highlight = (resolved.highlight_keywords.value && !resolved.plain_colours.value)
            .then(|| crate::highlight::Matcher::new(&resolved.highlight_words.value));
        let prefs = terminal_view::Prefs {
            right_click: resolved.right_click.value,
            backspace_key: resolved.backspace_key.value,
            plain_colours: resolved.plain_colours.value,
            in_split: self
                .current_tab()
                .is_some_and(|t| matches!(t.layout, Layout::Split { .. })),
        };
        let is_focused_pane = self.focused_pane() == Some(id);
        let overlay_open = self.palette.is_some()
            || self.inspector.is_some()
            || self.paste_confirm.is_some()
            || self.unlock.is_some()
            || self.change_passphrase.is_some()
            || self.passphrase_file_awaited()
            || self.about_open
            || self.new_session.is_some()
            || self.pending_delete.is_some()
            || self.pending_connect_all.is_some()
            || !self.pending_import.is_empty()
            || self.close_ask.is_some()
            || self.unsaved.is_some()
            || self.leaving_shown()
            || prompt_wanted(&self.imported_passwords);
        let has_pending = entry.pane.shared.pending.lock().unwrap().is_some();
        // A field that had the keyboard last frame may have just given it up on this very key,
        // which was for the field. Only these keys do that. Anything else typed once a field
        // is gone, closed by a click say, is for the device.
        let keyboard_was_elsewhere = self
            .focus_last_frame(&ctx)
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
            if let Some(under) = self.under_dialog.get_mut(&ctx.viewport_id()) {
                under.forget_control();
            }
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
            && !self.owes_keyboard(&ctx)
            && !(keyboard_was_elsewhere && leaving_key)
            && !self.menu_has_keys(&ctx)
            && !self.other_widget_has_focus(&ctx);

        // In a split each pane names its session along its top, above the terminal.
        let multiple = prefs.in_split;
        let pane_rect = rect;
        let mut rect = rect;
        if multiple {
            let strip = Rect::from_min_size(rect.min, vec2(rect.width(), PANE_STRIP));
            rect.min.y += PANE_STRIP;
            let mut name = entry.pane.spec.name.clone();
            if entry.pane.is_unencrypted() {
                name.push_str(" (not encrypted)");
            } else if entry.pane.is_encrypted_tls() {
                name.push_str(" (encrypted)");
            }
            if self.pane_strip(ui, id, strip, &name, is_focused_pane, chrome) {
                if let Some(tab) = self.current_tab_mut() {
                    tab.focused = id;
                }
                ctx.memory_mut(|m| m.request_focus(terminal_id(id)));
            }
        }

        // A log that cannot be written is said on the pane it is about, above the terminal.
        if let Some(problem) = self.panes.get(&id).and_then(|e| e.pane.log_problem()) {
            let bar = Rect::from_min_size(rect.min, vec2(rect.width(), 30.0));
            rect.min.y += 30.0;
            self.log_bar(ui, id, bar, &problem, chrome);
        }
        // Said on time even when nothing else asks for a frame.
        if let Some(left) = self
            .panes
            .get(&id)
            .and_then(|e| e.pane.log_writer().slow_in())
        {
            ctx.request_repaint_after(left);
        }

        // Enter on a session that is down reconnects it, as the button does (#770). It is
        // taken before the terminal reads the keys.
        if focused && self.enter_reconnects(id) && ctx.input_mut(take_plain_enter) {
            if let Some(entry) = self.panes.get_mut(&id) {
                entry.pane.connect();
            }
        }

        let entry = self.panes.get_mut(&id).unwrap();
        terminal_view::follow_match(&entry.pane, &mut entry.search);
        let output = terminal_view::show(
            ui,
            rect,
            terminal_id(id),
            &entry.pane,
            &theme,
            font_size,
            highlight.as_ref(),
            prefs,
            focused,
            &entry.search,
            &mut entry.anchor,
        );

        // The bell: a short wash over the pane.
        if let Some(until) = entry.bell_flash {
            let now = Instant::now();
            if now < until {
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::ZERO,
                    chrome.text.gamma_multiply(0.18),
                );
                ui.ctx().request_repaint_after(until - now);
            } else {
                entry.bell_flash = None;
            }
        }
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

        // Focus and broadcast are shown on the pane's edge and its strip.
        if let Some((_, access)) = self.agent_mark(id) {
            let color = if access == Access::Control {
                chrome.warning
            } else {
                chrome.accent
            };
            ui.painter().rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(2.0, color),
                StrokeKind::Inside,
            );
            // The words live in the tab, so nothing covers the terminal text.
        }
        // The pane an open approval box is about.
        if self.proposal_target() == Some(id) {
            ui.painter().rect_stroke(
                rect.shrink(1.0),
                CornerRadius::ZERO,
                Stroke::new(3.0, chrome.warning),
                StrokeKind::Inside,
            );
        }
        if broadcasting {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(2.0, chrome.danger),
                StrokeKind::Inside,
            );
            // The words are on the pane's strip and its tab, so nothing covers the terminal
            // text. The keyboard pane stays marked inside the broadcast edge.
            if multiple && is_focused_pane {
                ui.painter().rect_stroke(
                    rect.shrink(2.0),
                    CornerRadius::ZERO,
                    Stroke::new(1.0, chrome.accent),
                    StrokeKind::Inside,
                );
            }
        } else if multiple && is_focused_pane {
            ui.painter().rect_stroke(
                pane_rect,
                CornerRadius::ZERO,
                Stroke::new(2.0, chrome.accent),
                StrokeKind::Inside,
            );
        }

        if multiple {
            self.pane_handle(ui, id, pane_rect, chrome);
        }
        self.search_bar(ui, id, rect, font_size, chrome);
        self.connection_card(ui, id, rect, multiple, chrome);

        // The menu acts on the pane it was opened over, once drawing is done: a split or
        // a move changes the tab's panes, and the layout being drawn would undo that.
        if let Some(command) = output.menu_command {
            self.pane_menu_picks.push((self.current, id, command));
        }
    }

    /// The strip along the top of a pane in a split: the session's name, in the accent colour
    /// on the pane with the keyboard. Says whether it was clicked.
    fn pane_strip(
        &mut self,
        ui: &mut Ui,
        id: PaneId,
        strip: Rect,
        name: &str,
        focused: bool,
        chrome: &Chrome,
    ) -> bool {
        let broadcasting = self.panes.get(&id).is_some_and(|e| e.broadcast);
        let response = ui
            .interact(
                strip,
                egui::Id::unique(("linecon-pane-strip", id)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::Default);
        // Named apart from the tab, which shows the same name.
        // The painted word is not read out, so the strip's name says it too.
        let said = if broadcasting { ", broadcast" } else { "" };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{name} pane{said}"))
        });
        let painter = ui.painter_at(strip);
        painter.rect_filled(strip, CornerRadius::ZERO, chrome.sidebar);
        let (color, line) = if focused {
            (chrome.accent, Stroke::new(2.0, chrome.accent))
        } else {
            (chrome.muted, Stroke::new(1.0, chrome.border))
        };
        painter.hline(strip.x_range(), strip.bottom() - line.width / 2.0, line);
        // The name has the whole strip, less the words at its end: "Zoomed", which the
        // window paints, and "broadcast" to the left of it, since colour alone is not enough
        // to say a pane is broadcasting. The drag handle is drawn above the letters. In a
        // pane too narrow for both, the name is cut and the words stay.
        let zoomed = self.current_tab().is_some_and(|t| t.zoom() == Some(id));
        let mut name_end = strip.right() - 8.0 - if zoomed { 48.0 } else { 0.0 };
        if broadcasting {
            let word = painter.text(
                egui::pos2(name_end, strip.center().y),
                Align2::RIGHT_CENTER,
                "broadcast",
                FontId::proportional(12.0),
                chrome.danger,
            );
            name_end = word.left() - 8.0;
        }
        let room = (name_end - strip.left() - 8.0).max(0.0);
        let mut job = egui::text::LayoutJob::simple_singleline(
            name.to_owned(),
            FontId::proportional(12.0),
            color,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let cut = galley.elided;
        let at = egui::pos2(strip.left() + 8.0, strip.center().y - galley.size().y / 2.0);
        painter.galley(at, galley, color);
        if cut {
            response.clone().on_hover_text(name);
        }
        response.clicked()
    }

    /// The handle on the top edge of a pane in a split. Dragged, it takes only that pane:
    /// onto the tab row for a tab of its own, beside another pane, or out to a new window.
    /// It shows while the pointer is over the pane. Made after the terminal, so the press
    /// is the handle's and does not start a selection.
    fn pane_handle(&mut self, ui: &mut Ui, id: PaneId, rect: Rect, chrome: &Chrome) {
        let place = Rect::from_center_size(
            egui::pos2(rect.center().x, rect.top() + 6.0),
            vec2(48.0, 12.0),
        );
        let response = ui.interact(
            place,
            egui::Id::unique(("linecon-pane-handle", id)),
            Sense::drag(),
        );
        let held = self.tab_drag.is_some_and(|d| d.pane == Some(id));
        if held || response.hovered() || ui.rect_contains_pointer(rect) {
            let color = if held || response.hovered() {
                chrome.accent
            } else {
                chrome.muted
            };
            ui.painter().rect_filled(
                Rect::from_center_size(
                    egui::pos2(place.center().x, rect.top() + 2.5),
                    vec2(32.0, 3.0),
                ),
                CornerRadius::same(2),
                color,
            );
        }
        if response.hovered() && self.tab_drag.is_none() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        let response = response.on_hover_text("Drag to move this pane to its own tab");
        if response.drag_started() {
            let grab = ui
                .input(|i| i.pointer.press_origin())
                .map_or(egui::Vec2::ZERO, |at| at - rect.min);
            self.tab_drag = Some(TabDrag {
                window: self.current,
                tab: self.window().active_tab,
                grab,
                last_pos: None,
                target: DropTarget::Nothing,
                pinned: None,
                pane: Some(id),
            });
        }
    }

    fn log_bar(&mut self, ui: &mut Ui, id: PaneId, bar: Rect, problem: &str, chrome: &Chrome) {
        let mut open_settings = false;
        let mut dismiss = false;
        let mut child = ui.new_child(UiBuilder::new().max_rect(bar));
        Frame::new()
            .fill(chrome.raised)
            .stroke(Stroke::new(1.0, chrome.warning))
            .inner_margin(Margin::symmetric(8, 4))
            .show(&mut child, |ui| {
                ui.set_width(bar.width() - 18.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(problem).color(chrome.text)).truncate());
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let x = ui.button("Dismiss");
                        x.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                "Dismiss log warning",
                            )
                        });
                        if x.clicked() {
                            dismiss = true;
                        }
                        if ui.button("Log settings").clicked() {
                            open_settings = true;
                        }
                    });
                });
            });
        if dismiss {
            if let Some(entry) = self.panes.get(&id) {
                entry.pane.dismiss_log_problem();
            }
        }
        if open_settings {
            self.inspector = Some(InspectTarget::Root);
            self.settings_section = inspector::SettingsSection::Logging;
            self.settings_wants_focus = true;
        }
    }

    pub(super) fn search_bar(
        &mut self,
        ui: &mut Ui,
        id: PaneId,
        rect: Rect,
        font_size: f32,
        chrome: &Chrome,
    ) {
        let Some(entry) = self.panes.get_mut(&id) else {
            return;
        };
        if !entry.search.open {
            return;
        }
        let current = terminal_view::match_rect(&entry.pane, rect, font_size, ui, &entry.search);
        let area = terminal_view::search_bar_rect(rect, current);
        entry.search.bar = Some(area);
        entry.search.match_rect = current;
        let mut child = ui.new_child(UiBuilder::new().max_rect(area));
        Frame::new()
            .fill(chrome.raised)
            .stroke(Stroke::new(1.0, chrome.border))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(8, 5))
            .show(&mut child, |ui| {
                // The bar keeps its width whatever it says, so nothing is pushed out of the
                // pane: the buttons stay put and the text box gives way.
                ui.set_width((area.width() - 18.0).max(0.0));
                // Tab goes round in the order widgets are added, so they are added from left
                // to right. The room for the right-hand ones is measured first.
                let height = ui.spacing().interact_size.y;
                let (row, _) = ui
                    .allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
                let gap = ui.spacing().item_spacing.x;
                let padding = ui.spacing().button_padding.x * 2.0;
                let width = |ui: &Ui, text: RichText, style: TextStyle| {
                    WidgetText::from(text)
                        .into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, style)
                        .size()
                        .x
                };
                let status = if entry.search.bad_pattern {
                    Some(RichText::new("bad pattern").color(chrome.danger).small())
                } else if entry.search.no_match {
                    Some(RichText::new("No matches").color(chrome.danger).small())
                } else {
                    let more = if entry.search.uncounted { "+" } else { "" };
                    match entry.search.position {
                        Some((index, total)) => Some(format!("{index} of {total}{more}")),
                        None => entry
                            .search
                            .uncounted
                            .then(|| format!("{}+ matches", terminal_view::MAX_COUNTED)),
                    }
                    .map(|text| RichText::new(text).small())
                };
                let texts = ["Aa", ".*", "↑", "↓", "×"];
                let widths =
                    texts.map(|text| width(ui, RichText::new(text), TextStyle::Button) + padding);
                let status_width = status.clone().map(|text| width(ui, text, TextStyle::Small));
                // Each place is cut from the right end of what is left of the row.
                let mut right = row.right();
                let mut take = |wide: f32| {
                    let place = Rect::from_min_max(
                        egui::pos2(right - wide, row.top()),
                        egui::pos2(right, row.bottom()),
                    );
                    right -= wide + gap;
                    place
                };
                let close_at = take(widths[4]);
                let down_at = take(widths[3]);
                let up_at = take(widths[2]);
                let regex_at = take(widths[1]);
                let case_at = take(widths[0]);
                let status_at = status_width.map(&mut take);
                let field_at = Rect::from_min_max(
                    row.min,
                    egui::pos2(right.max(row.left() + 20.0), row.bottom()),
                );

                // A text field gives up focus on Escape before this runs.
                let escape = ui.input(|i| i.key_pressed(Key::Escape));
                let edit = TextEdit::singleline(&mut entry.search.query)
                    .id(search_field_id(id))
                    .hint_text("Search scrollback")
                    .desired_width(field_at.width())
                    .align(egui::Align2::LEFT_CENTER)
                    .frame(Frame::new());
                let field = ui.put(field_at, edit);
                ui.ctx()
                    .accesskit_node_builder(field.id, |node| node.set_label("Search scrollback"));
                if let (Some(text), Some(place)) = (status, status_at) {
                    ui.put(place, egui::Label::new(text).extend());
                }
                // Whether the keyboard was on the bar when Escape was pressed.
                let mut held = field.has_focus() || field.lost_focus();
                let mut toggled = false;
                for (flag, text, hint, place) in [
                    (&mut entry.search.match_case, "Aa", "Match case", case_at),
                    (&mut entry.search.regex, ".*", "Read as a pattern", regex_at),
                ] {
                    let response = ui
                        .put(place, egui::Button::selectable(*flag, text))
                        .on_hover_text(hint);
                    held |= response.has_focus() || response.lost_focus();
                    if response.clicked() {
                        *flag = !*flag;
                        toggled = true;
                    }
                }
                let mut named = |ui: &mut Ui, place: Rect, text: &str, name: &str| {
                    let response = ui.put(place, egui::Button::new(text)).on_hover_text(name);
                    ui.ctx()
                        .accesskit_node_builder(response.id, |node| node.set_label(name));
                    held |= response.has_focus() || response.lost_focus();
                    response.clicked()
                };
                let up = named(ui, up_at, "↑", "Previous match (Enter)");
                let down = named(ui, down_at, "↓", "Next match (Shift+Enter)");
                let close = named(ui, close_at, "×", "Close search (Esc)");

                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if field.changed() || toggled {
                    entry.search.current = None;
                    terminal_view::search_step(&entry.pane, &mut entry.search, false);
                }
                if enter {
                    let back = ui.input(|i| i.modifiers.shift);
                    terminal_view::search_step(&entry.pane, &mut entry.search, back);
                    field.request_focus();
                }
                if up {
                    terminal_view::search_step(&entry.pane, &mut entry.search, false);
                }
                if down {
                    terminal_view::search_step(&entry.pane, &mut entry.search, true);
                }
                if close || (escape && held) {
                    entry.search.open = false;
                    entry.search.current = None;
                    // What was counted belongs to the match that is no longer marked.
                    entry.search.position = None;
                    entry.search.uncounted = false;
                    entry.search.no_match = false;
                }
            });
    }

    pub(super) fn tab_bar(&mut self, ui: &mut Ui, chrome: &Chrome) {
        let mut close = None;
        let mut choose = None;
        let mut new_tab = false;
        // Each tab's place on the bar, close button included, to find where a drag lands.
        let mut places: Vec<Rect> = Vec::with_capacity(self.tabs().len());
        let mut dropped = false;
        let mut tear = None;
        let mut move_to = None;
        let mut break_out = None;
        let mut tab_action: Option<(usize, TabAction)> = None;
        let current = self.current;
        let targets = self.move_targets(current);
        let problem = self.tear_off_problem(current);
        if self
            .tab_drag
            .is_some_and(|d| d.tab >= self.windows.get(d.window).map_or(0, |w| w.tabs.len()))
        {
            self.tab_drag = None;
        }
        // What each tab shows, read once so the row and the list agree.
        let tabs: Vec<(String, Status, String)> = (0..self.tabs().len())
            .map(|index| {
                let focused = self.tabs()[index].focused;
                match self.panes.get(&focused) {
                    Some(entry) => {
                        let title = entry.pane.shared.title.lock().unwrap().clone();
                        let title = if title.is_empty() {
                            entry.pane.spec.name.clone()
                        } else {
                            title
                        };
                        let (status, words) = pane_state(&entry.pane);
                        (title, status, words)
                    }
                    None => (
                        String::new(),
                        Status::Connecting,
                        state_words(&Status::Connecting, false),
                    ),
                }
            })
            .collect();
        // The open tab takes its terminal's background, so it reads as the top of what shows below.
        // What is written on it takes that theme's colours too: the window may be set to Light
        // or Dark while the terminal is the other.
        let open_theme = self
            .tabs()
            .get(self.active_tab())
            .and_then(|tab| self.panes.get(&tab.focused))
            .map(|entry| self.pane_theme(&entry.pane));
        let open_fill = open_theme
            .as_ref()
            .map_or(chrome.raised, |t| crate::style::color(t.background));
        let open_chrome = open_theme.as_ref().map(Chrome::from_theme);
        // Tabs behind the front one that have printed since they were last shown.
        let tab_news: Vec<bool> = (0..self.tabs().len())
            .map(|index| index != self.active_tab() && self.tab_has_new_output(&self.tabs()[index]))
            .collect();
        // Whether any pane of each tab is getting what is typed in the others.
        let tab_broadcasts: Vec<bool> = (0..self.tabs().len())
            .map(|index| {
                let mut tab_panes = Vec::new();
                self.tabs()[index].layout.panes(&mut tab_panes);
                tab_panes
                    .iter()
                    .any(|p| self.panes.get(p).is_some_and(|e| e.broadcast))
            })
            .collect();
        // A file transfer running in each tab that is out of sight.
        let tab_transfers: Vec<Option<String>> = (0..self.tabs().len())
            .map(|index| {
                if index == self.active_tab() {
                    None
                } else {
                    self.tab_transfer(&self.tabs()[index])
                }
            })
            .collect();
        // Whether a pane of each tab is telnet or raw, which send everything in clear.
        let tab_plain: Vec<bool> = (0..self.tabs().len())
            .map(|index| {
                let mut tab_panes = Vec::new();
                self.tabs()[index].layout.panes(&mut tab_panes);
                tab_panes
                    .iter()
                    .any(|p| self.panes.get(p).is_some_and(|e| e.pane.is_unencrypted()))
            })
            .collect();
        // Whether a pane of each tab is a telnets session with its relay running.
        let tab_tls: Vec<bool> = (0..self.tabs().len())
            .map(|index| {
                let mut tab_panes = Vec::new();
                self.tabs()[index].layout.panes(&mut tab_panes);
                tab_panes
                    .iter()
                    .any(|p| self.panes.get(p).is_some_and(|e| e.pane.is_encrypted_tls()))
            })
            .collect();
        let tab_agents: Vec<Access> = (0..self.tabs().len())
            .map(|index| self.tab_agent_level(index))
            .collect();
        // Whether the bell rang in a pane of each tab while it was out of sight.
        let tab_bells: Vec<bool> = (0..self.tabs().len())
            .map(|index| {
                let mut tab_panes = Vec::new();
                self.tabs()[index].layout.panes(&mut tab_panes);
                tab_panes
                    .iter()
                    .any(|p| self.panes.get(p).is_some_and(|e| e.bell_unseen))
            })
            .collect();
        // A row this narrow has no room for one whole tab beside the buttons.
        let narrow = ui.available_width() < 450.0;
        // Tabs give up characters before the row has to scroll.
        let per_tab = (ui.available_width() - 90.0) / tabs.len().max(1) as f32;
        let max_chars = (((per_tab - 70.0) / 7.0) as usize).clamp(if narrow { 10 } else { 14 }, 24);
        let titles: Vec<String> = tabs.iter().map(|(title, ..)| title.clone()).collect();
        let labels = tab_labels(&titles, max_chars);
        let active_tab = self.active_tab();
        let active_changed = {
            // Each window remembers its own.
            let id = egui::Id::unique("linecon-tab-bar-active").with(self.window().key);
            // The open tab is brought back into view when the room for the row changes too.
            let room = ui.available_width();
            let seen = ui.data_mut(|d| d.get_temp::<(usize, f32)>(id));
            ui.data_mut(|d| d.insert_temp(id, (active_tab, room)));
            seen.is_none_or(|(tab, was)| tab != active_tab || (was - room).abs() > 0.5)
        };
        let picking_new_tab = self.picking_new_tab();
        let current_key = self.window().key;
        ui.horizontal_centered(|ui| {
            // The new-tab and all-tabs buttons stay put at the right; the tabs scroll beside them.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if picking_new_tab {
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
                    new_tab = true;
                }
                if !tabs.is_empty() {
                    let (rect, list) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                    let list = list.on_hover_text("All tabs");
                    // A small down triangle, like a combo box has.
                    let color = if list.hovered() {
                        chrome.text
                    } else {
                        chrome.muted
                    };
                    let c = rect.center();
                    ui.painter().add(egui::Shape::convex_polygon(
                        vec![
                            c + vec2(-4.5, -2.5),
                            c + vec2(4.5, -2.5),
                            c + vec2(0.0, 3.0),
                        ],
                        color,
                        egui::Stroke::NONE,
                    ));
                    // Named for screen readers and tests, since the shape says nothing.
                    list.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, "All tabs")
                    });
                    // The list opens at the open tab, once, so it can still be scrolled.
                    let opened_id = list.id.with("list-pass");
                    let pass = ui.ctx().cumulative_pass_nr();
                    let last = ui.data(|d| d.get_temp::<u64>(opened_id));
                    let just_opened = last.is_none_or(|last| pass.saturating_sub(last) > 1);
                    ui.data_mut(|d| d.remove::<u64>(opened_id));
                    egui::Popup::menu(&list).show(|ui| {
                        ui.data_mut(|d| d.insert_temp(opened_id, pass));
                        // Taller than the space below would put rows out of reach, or over the
                        // button.
                        let room = room_below(ui, list.interact_rect);
                        egui::ScrollArea::vertical()
                            .max_height(room)
                            .min_scrolled_height(room)
                            .show(ui, |ui| {
                                for (index, (title, status, _)) in tabs.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        let (dot_rect, _) =
                                            ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                                        paint_state_dot(
                                            ui.painter(),
                                            dot_rect.center(),
                                            4.0,
                                            status,
                                            chrome,
                                        );
                                        // Connected is the usual case, so only the others are named.
                                        let text = match status {
                                            Status::Live => title.clone(),
                                            Status::Connecting => format!("{title} (connecting)"),
                                            Status::Closed { .. } => format!("{title} (closed)"),
                                        };
                                        let text = if tab_news[index] {
                                            format!("{text} (new output)")
                                        } else {
                                            text
                                        };
                                        let text = match &tab_transfers[index] {
                                            Some(t) => format!("{text} ({t})"),
                                            None => text,
                                        };
                                        let text = if tab_bells[index] {
                                            format!("{text} (bell)")
                                        } else {
                                            text
                                        };
                                        let row = ui.selectable_label(index == active_tab, text);
                                        if index == active_tab && just_opened {
                                            row.scroll_to_me(Some(egui::Align::Center));
                                        }
                                        if row.clicked() {
                                            choose = Some(index);
                                            ui.close();
                                        }
                                    });
                                }
                            });
                    });
                }
                let broadcasting = self.panes.values().filter(|e| e.broadcast).count();
                if broadcasting > 0 {
                    let word = if broadcasting == 1 { "pane" } else { "panes" };
                    let full = format!("Broadcasting to {broadcasting} {word}");
                    // A narrow row gets the short words, so the open tab and its "×" still fit.
                    let shown = if narrow {
                        format!("Broadcast {broadcasting}")
                    } else {
                        full.clone()
                    };
                    let button = ui
                        .add(egui::Button::new(
                            RichText::new(shown).color(chrome.danger),
                        ))
                        .on_hover_text(format!("{full}. Click to turn broadcast off everywhere"));
                    // Screen readers and tests get the whole sentence at any width.
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, &full)
                    });
                    if button.clicked() {
                        for entry in self.panes.values_mut() {
                            entry.broadcast = false;
                        }
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    egui::ScrollArea::horizontal()
                        .auto_shrink([false, true])
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .show(ui, |ui| {
                            ui.horizontal_centered(|ui| {
                                // A tab's close button sits right after its title, so the gap
                                // goes between tabs instead.
                                let gap = ui.spacing().item_spacing.x;
                                ui.spacing_mut().item_spacing.x = 0.0;
                                for (index, (title, status, words)) in tabs.iter().enumerate() {
                                    if index > 0 {
                                        ui.add_space(gap);
                                    }
                                    let selected = index == active_tab && !picking_new_tab;
                                    let chrome = match &open_chrome {
                                        Some(open) if selected => open,
                                        _ => chrome,
                                    };
                                    let short = labels[index].clone();
                                    let cut = short != *title;
                                    let short = if self.tabs()[index].zoom().is_some() {
                                        format!("[zoom] {short}")
                                    } else {
                                        short
                                    };
                                    // Filled in once it is known whether the pointer is over the tab.
                                    let background = ui.painter().add(egui::Shape::Noop);
                                    let response = Frame::new()
                                        .inner_margin(Margin {
                                            left: 10,
                                            right: 2,
                                            top: 3,
                                            bottom: 3,
                                        })
                                        .show(ui, |ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            ui.horizontal(|ui| {
                                                let (rect, dot_response) = ui.allocate_exact_size(
                                                    vec2(8.0, 8.0),
                                                    Sense::hover(),
                                                );
                                                paint_state_dot(
                                                    ui.painter(),
                                                    rect.center(),
                                                    4.0,
                                                    status,
                                                    chrome,
                                                );
                                                dot_response
                                                    .on_hover_text(words);
                                                let color = if selected {
                                                    chrome.text
                                                } else {
                                                    chrome.muted
                                                };
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(short).color(color),
                                                    )
                                                    .selectable(false),
                                                );
                                                if tab_news[index] {
                                                    // Words as well as colour, for those who cannot tell them apart.
                                                    ui.label(
                                                        RichText::new("new output")
                                                            .small()
                                                            .color(chrome.accent),
                                                    );
                                                }
                                                if tab_plain[index] {
                                                    let tag = ui
                                                        .label(
                                                            RichText::new("not encrypted")
                                                                .small()
                                                                .color(chrome.warning),
                                                        )
                                                        .on_hover_text(NOT_ENCRYPTED_TEXT);
                                                    tag.widget_info(|| {
                                                        egui::WidgetInfo::labeled(
                                                            egui::Role::Label,
                                                            true,
                                                            NOT_ENCRYPTED_TEXT,
                                                        )
                                                    });
                                                }
                                                if tab_tls[index] && !tab_plain[index] {
                                                    let tag = ui
                                                        .label(
                                                            RichText::new("encrypted")
                                                                .small()
                                                                .color(chrome.muted),
                                                        )
                                                        .on_hover_text(ENCRYPTED_TLS_TEXT);
                                                    tag.widget_info(|| {
                                                        egui::WidgetInfo::labeled(
                                                            egui::Role::Label,
                                                            true,
                                                            ENCRYPTED_TLS_TEXT,
                                                        )
                                                    });
                                                }
                                                if tab_agents[index] != Access::None {
                                                    let (color, level) = match tab_agents[index] {
                                                        Access::Control => (
                                                            chrome.warning,
                                                            "can type in this session without asking",
                                                        ),
                                                        Access::Ask => (
                                                            chrome.accent,
                                                            "can read this session and ask to type",
                                                        ),
                                                        _ => (chrome.accent, "can read this session"),
                                                    };
                                                    ui.label(
                                                            RichText::new("agent")
                                                                .small()
                                                                .color(color),
                                                        )
                                                        .on_hover_text(format!(
                                                            "An agent {level}"
                                                        ));
                                                }
                                                if let Some(text) = &tab_transfers[index] {
                                                    ui.label(
                                                        RichText::new(text.as_str())
                                                            .small()
                                                            .color(chrome.accent),
                                                    )
                                                    .on_hover_text(
                                                        "A file transfer is running here",
                                                    );
                                                }
                                                if tab_bells[index] {
                                                    ui.label(
                                                        RichText::new("bell")
                                                            .small()
                                                            .color(chrome.warning),
                                                    )
                                                    .on_hover_text("The bell rang here");
                                                }
                                                if tab_broadcasts[index] {
                                                    ui.label(
                                                        RichText::new("broadcast")
                                                            .small()
                                                            .color(chrome.danger),
                                                    );
                                                }
                                            });
                                        })
                                        .response
                                        .interact(Sense::click_and_drag());
                                    // The state is part of the tab's name, not only its colour.
                                    let tab_name =
                                        format!("{title}, {words}");
                                    response.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::Role::Tab,
                                            true,
                                            tab_name.clone(),
                                        )
                                    });
                                    // The whole title, for one cut short. Not while a tab is
                                    // dragged, when it would only follow the pointer around.
                                    let response = if cut && self.tab_drag.is_none() {
                                        response.on_hover_ui(|ui| {
                                            ui.label(title);
                                        })
                                    } else {
                                        response
                                    };
                                    response.context_menu(|ui| {
scrolling_menu(ui, |ui| {
                                        let mut pick = |ui: &mut Ui, label: &str, on: bool, a| {
                                            if ui
                                                .add_enabled(on, egui::Button::new(label))
                                                .clicked()
                                            {
                                                tab_action = Some((index, a));
                                                ui.close();
                                            }
                                        };
                                        let count = tabs.len();
                                        pick(ui, "Close", true, TabAction::Close);
                                        pick(
                                            ui,
                                            "Close Other Tabs",
                                            count > 1,
                                            TabAction::CloseOthers,
                                        );
                                        pick(
                                            ui,
                                            "Close Tabs to the Right",
                                            index + 1 < count,
                                            TabAction::CloseRight,
                                        );
                                        ui.separator();
                                        pick(ui, "Reconnect", true, TabAction::Reconnect);
                                        pick(ui, "Duplicate", true, TabAction::Duplicate);
                                        pick(ui, "Split Right", true, TabAction::SplitRight);
                                        pick(ui, "Split Down", true, TabAction::SplitDown);
                                        ui.separator();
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
                                        let split = {
                                            let mut ids = Vec::new();
                                            self.windows[current].tabs[index]
                                                .layout
                                                .panes(&mut ids);
                                            ids.len() > 1
                                        };
                                        if ui
                                            .add_enabled(
                                                split,
                                                egui::Button::new("Move Pane to New Tab"),
                                            )
                                            .clicked()
                                        {
                                            break_out = Some(index);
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
                                    })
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
                                            pane: None,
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
                                        choose = Some(index);
                                    }
                                    // Room for the close button is kept on every tab, so tabs
                                    // do not move as the pointer passes over them.
                                    let (slot, _) = ui.allocate_exact_size(
                                        vec2(24.0, response.rect.height()),
                                        Sense::hover(),
                                    );
                                    let whole = response.rect.union(slot);
                                    let hovered = ui.rect_contains_pointer(whole);
                                    let fill = if selected {
                                        open_fill
                                    } else if hovered {
                                        chrome.raised
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    ui.painter().set(
                                        background,
                                        egui::epaint::RectShape::filled(whole, 6, fill),
                                    );
                                    if selected {
                                        ui.painter().hline(
                                            whole.x_range().shrink(4.0),
                                            whole.bottom() - 1.0,
                                            egui::Stroke::new(2.0, chrome.accent),
                                        );
                                    }
                                    // The title and its close button come into view together.
                                    if index == active_tab {
                                        keep_in_view(ui, current_key, whole, active_changed);
                                    }
                                    places.push(whole);
                                    // Always on the open tab, and on the others under the pointer.
                                    let cross = RichText::new("×");
                                    let cross = if selected {
                                        cross.color(chrome.text)
                                    } else {
                                        cross
                                    };
                                    if (selected || hovered)
                                        && ui
                                            .put(slot, egui::Button::new(cross).frame(false))
                                            .on_hover_text("Close this tab")
                                            .clicked()
                                    {
                                        close = Some(index);
                                    }
                                    if response.clicked_by(egui::PointerButton::Middle) {
                                        close = Some(index);
                                    }
                                }
                            });
                        });
                });
            });
        });
        if let Some(index) = choose {
            self.set_active_tab(index);
            self.set_picking_new_tab(false);
            self.palette = None;
        }
        if new_tab {
            self.open_new_tab_picker();
        }
        self.tab_drop(ui, chrome, &places, dropped);
        if let Some((index, action)) = tab_action {
            self.run_tab_action(ui.ctx(), index, action);
        }
        if let Some(index) = tear {
            self.tear_off(current, index, None);
        }
        if let Some(index) = break_out {
            if let Some(pane) = self.windows[current].tabs.get(index).map(|t| t.focused) {
                self.break_pane(pane);
            }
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
            if let Some(first) = panes.first() {
                let ctx = ui.ctx().clone();
                self.ask_to_close(&ctx, CloseAsk::Tab(*first));
            }
        }
    }

    /// What a tab's right-click menu does, to the tab that was clicked.
    fn run_tab_action(&mut self, ctx: &egui::Context, index: usize, action: TabAction) {
        let Some(tab) = self.tabs().get(index) else {
            return;
        };
        let (first, focused) = {
            let mut ids = Vec::new();
            tab.layout.panes(&mut ids);
            (ids.first().copied(), tab.focused)
        };
        let Some(first) = first else {
            return;
        };
        match action {
            TabAction::Close => self.ask_to_close(ctx, CloseAsk::Tab(first)),
            TabAction::CloseOthers => self.ask_to_close(
                ctx,
                CloseAsk::TabsAround {
                    of: first,
                    right_only: false,
                },
            ),
            TabAction::CloseRight => self.ask_to_close(
                ctx,
                CloseAsk::TabsAround {
                    of: first,
                    right_only: true,
                },
            ),
            TabAction::Reconnect => {
                if let Some(entry) = self.panes.get_mut(&focused) {
                    entry.pane.connect();
                }
            }
            TabAction::Duplicate => self.duplicate_tab(index),
            TabAction::SplitRight => drop(self.split_tab(index, false)),
            TabAction::SplitDown => drop(self.split_tab(index, true)),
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
            let mut from = from;
            let mut target = target;
            // A pane held by its handle first goes into a tab of its own, right after the
            // one it was in, and that tab is what moves. Places on the row after the old tab
            // have shifted by one.
            if let Some(pane) = drag.pane {
                if target != DropTarget::Nothing && self.break_pane(pane) {
                    if let DropTarget::Row { window, slot } = &mut target {
                        if *window == current && *slot > from {
                            *slot += 1;
                        }
                    }
                    from += 1;
                }
            }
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
                if let Some(word) = target.caption() {
                    painter.text(
                        half.center(),
                        egui::Align2::CENTER_CENTER,
                        word,
                        egui::FontId::proportional(18.0),
                        chrome.accent,
                    );
                }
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
            // Either edge of the tab itself puts it back where it was. A pane held by its
            // handle can go anywhere on the row, its own tab's place too.
            let back =
                |slot: usize| drag.pane.is_none() && (slot == drag.tab || slot == drag.tab + 1);
            return match drop_slot(places, pos.x) {
                Some(slot) if !back(slot) => DropTarget::Row {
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
        // A pane leaves a tab behind, so its window need not have another tab.
        let problem = match drag.pane {
            Some(_) => !self.multi_window,
            None => self.tear_off_problem(current).is_some(),
        };
        if problem {
            return DropTarget::Nothing;
        }
        DropTarget::NewWindow {
            at: point.map(|p| p - drag.grab),
        }
    }

    /// Shown in place of the welcome when the settings file could not be read: the welcome
    /// would read as a first run, with the sessions gone.
    fn damaged_settings(&self, ui: &mut Ui, rect: Rect, chrome: &Chrome) {
        let Some(problem) = &self.config_error else {
            return;
        };
        let name = problem
            .path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let place = match problem.position {
            Some((line, column)) => format!("{name}, line {line}, column {column}"),
            None => name,
        };
        let width = (rect.width() - 48.0).clamp(100.0, 640.0);
        let area = Rect::from_center_size(rect.center(), vec2(width, rect.height() - 48.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(RichText::new(place).size(16.0).color(chrome.text));
                ui.add_space(8.0);
                ui.label(
                    RichText::new(&problem.detail)
                        .monospace()
                        .small()
                        .color(chrome.muted),
                );
            });
        });
    }

    pub(super) fn empty_state(&mut self, ui: &mut Ui, rect: Rect, chrome: &Chrome) {
        if self.config_error.is_some() {
            self.damaged_settings(ui, rect, chrome);
            return;
        }
        let shortcut = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+Shift+"
        };
        let mut hints = vec![
            if self.config.use_session_manager {
                format!("{shortcut}O  session manager")
            } else {
                "Type user@host in the sidebar, or choose + then New session".to_string()
            },
            format!("{shortcut}K  find or connect"),
            format!("{shortcut}P  command palette"),
        ];
        // With the session manager in its place, there is no sidebar to toggle.
        if !self.config.use_session_manager {
            hints.push(format!("{shortcut}B  toggle sidebar"));
        }
        let offer = self.reopen_offer_text();
        let not_kept = self.reopen_not_kept_text();
        let inner = rect.shrink2(vec2(16.0, 0.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(UiLayout::top_down(Align::Center)),
        );
        let mut reopen = false;
        egui::ScrollArea::vertical()
            .id_salt("welcome")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.add_space((rect.height() / 2.0 - 120.0).max(8.0));
                ui.label(RichText::new("linecon0").size(30.0).color(chrome.text));
                ui.add_space(4.0);
                for line in [
                    format!("by {AUTHOR}"),
                    format!("Version {}", linecon_engine::VERSION),
                ] {
                    ui.label(RichText::new(line).size(13.0).color(chrome.muted));
                }
                ui.add_space(16.0);
                for hint in hints {
                    ui.add(
                        egui::Label::new(RichText::new(hint).size(13.0).color(chrome.muted)).wrap(),
                    );
                }
                // Sessions from last time connect only when asked to.
                if let Some(text) = offer {
                    ui.add_space(12.0);
                    let button = ui.button(text).on_hover_text(
                        "Reconnects the saved sessions that were open when linecon0 closed",
                    );
                    reopen = button.clicked();
                    if let Some(line) = not_kept {
                        ui.label(RichText::new(line).size(12.0).color(chrome.muted));
                    }
                }
            });
        if reopen {
            self.reopen_last_sessions();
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

/// A connection's state as a small mark, by shape as well as colour: a filled dot when
/// connected, a ring while connecting, a ring with a stroke through it when disconnected.
pub(super) fn paint_state_dot(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    status: &Status,
    chrome: &Chrome,
) {
    match status {
        Status::Live => {
            painter.circle_filled(center, radius, chrome.success);
        }
        Status::Connecting => {
            painter.circle_stroke(center, radius - 0.5, Stroke::new(1.4, chrome.warning));
        }
        Status::Closed { .. } => {
            painter.circle_stroke(center, radius - 0.5, Stroke::new(1.4, chrome.danger));
            let d = radius * 0.75;
            painter.line_segment(
                [center + vec2(-d, d), center + vec2(d, -d)],
                Stroke::new(1.4, chrome.danger),
            );
        }
    }
}

/// What the "not encrypted" tag says on hover. Telnet and raw send everything in clear.
pub(super) const NOT_ENCRYPTED_TEXT: &str =
    "Not encrypted: everything on this session, passwords too, crosses the network in clear";

/// What the "encrypted" tag says on hover. Shown only once the certificate was accepted.
pub(super) const ENCRYPTED_TLS_TEXT: &str =
    "Encrypted (TLS): the server's certificate was accepted and this session is protected on the network";

/// How a pane's connection is doing, for its mark and in words. A session held up by its key
/// file says so, since that wait is not the device's.
pub(super) fn pane_state(pane: &crate::pane::Pane) -> (Status, String) {
    let status = super::cards::plain_status(pane);
    let words = pane.slow_key().unwrap_or_else(|| {
        let ever_live = pane
            .shared
            .ever_live
            .load(std::sync::atomic::Ordering::SeqCst);
        state_words(&status, ever_live)
    });
    (status, words)
}

/// The state in words, for a hover and for the tab's accessible name. A session that never
/// connected was not disconnected, so it says it couldn't connect, as its card does.
fn state_words(status: &Status, ever_live: bool) -> String {
    match status {
        Status::Live => "Connected".to_string(),
        Status::Connecting => "Connecting\u{2026}".to_string(),
        Status::Closed { reason: Some(r) } if !r.is_empty() && !ever_live => {
            format!("Couldn't connect: {r}")
        }
        Status::Closed { .. } if !ever_live => "Ended before it connected".to_string(),
        Status::Closed { reason: Some(r) } if !r.is_empty() => format!("Disconnected: {r}"),
        Status::Closed { .. } => "Disconnected".to_string(),
    }
}

/// Takes this frame's Enter, if it was pressed on its own. A held key does not repeat it.
fn take_plain_enter(input: &mut egui::InputState) -> bool {
    let before = input.events.len();
    input.events.retain(|event| {
        !matches!(
            event,
            egui::Event::Key {
                key: Key::Enter,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } if modifiers.is_none()
        )
    });
    input.events.len() < before
}

#[cfg(test)]
mod tab_label_tests {
    use super::tab_labels;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn names_that_fit_stay_whole() {
        assert_eq!(
            tab_labels(&names(&["core-sw1", "edge"]), 14),
            ["core-sw1", "edge"]
        );
    }

    #[test]
    fn host_names_keep_their_first_label() {
        let titles: Vec<String> = (1..=14)
            .map(|n| format!("core-switch-{n:02}.example.net"))
            .collect();
        let shown = tab_labels(&titles, 14);
        let want: Vec<String> = (1..=14).map(|n| format!("core-switch-{n:02}")).collect();
        assert_eq!(shown, want);
    }

    #[test]
    fn names_that_differ_at_the_end_stay_apart() {
        let titles = names(&["backbone-router-north-1", "backbone-router-north-2"]);
        let shown = tab_labels(&titles, 14);
        assert_ne!(shown[0], shown[1], "{shown:?}");
        assert!(shown.iter().all(|s| s.chars().count() <= 14), "{shown:?}");
        assert!(
            shown[0].ends_with('1') && shown[1].ends_with('2'),
            "{shown:?}"
        );
    }

    #[test]
    fn hosts_sharing_a_first_label_do_not_collapse() {
        let titles = names(&[
            "core-switch-01.east.example.net",
            "core-switch-01.west.example.net",
        ]);
        let shown = tab_labels(&titles, 14);
        assert_ne!(shown[0], shown[1], "{shown:?}");
    }
}
