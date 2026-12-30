//! The session manager: a window of its own for browsing and changing sessions. It works over
//! the same tree and settings sheet as the sidebar, so the two cannot drift apart.

use super::overlays::{palette_row_text, text_width};
use super::*;

/// The search box, which has the keyboard when the window opens.
pub(super) fn search_id() -> egui::Id {
    egui::Id::unique("linecon-manager-search")
}

/// Where the search results remember which query and pick they last scrolled to.
fn shown_id() -> egui::Id {
    egui::Id::unique("linecon-manager-shown")
}

/// The session manager's own window.
pub(super) fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("linecon-session-manager")
}

impl App {
    /// Closes the window and gives the keyboard back to the terminal in front.
    pub(super) fn close_manager(&mut self, ctx: &egui::Context) {
        self.manager_open = false;
        self.manager_search.clear();
        self.focus_quick_connect = false;
        let window = &self.windows[self.front()];
        let pane = window.tabs.get(window.active_tab).map(|t| t.focused);
        let viewport = window.viewport();
        if let Some(pane) = pane {
            self.claim_keyboard = Some(pane);
            self.claim_fresh = true;
        }
        ctx.memory_mut(|m| {
            if m.focused() == Some(search_id()) {
                m.surrender_focus(search_id());
            }
        });
        ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// The window's own keys, read before the app's shortcuts so a close key means this
    /// window, not the pane behind it. Esc first empties the search, then closes.
    pub(super) fn manager_keys(&mut self, ctx: &egui::Context) {
        if !self.manager_open || self.manager_busy(ctx) {
            return;
        }
        // The platform's close-window key, and the app's own close chord.
        let platform = if cfg!(target_os = "macos") {
            Modifiers::MAC_CMD
        } else {
            Modifiers::CTRL
        };
        let chord = menus::Chord::Command("W").modifiers();
        let (close, escape) = ctx.input_mut(|i| {
            (
                i.consume_key(chord, Key::W) || i.consume_key(platform, Key::W),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if escape && !self.manager_search.is_empty() {
            self.manager_search.clear();
            self.manager_pick = 0;
            ctx.memory_mut(|m| m.request_focus(search_id()));
        } else if close || escape {
            self.close_manager(ctx);
        }
    }

    /// Something in the window has Esc for itself: a dialog, a rename, a menu or a drag.
    fn manager_busy(&self, ctx: &egui::Context) -> bool {
        self.sheet_open
            || self.new_session.is_some()
            || self.pending_delete.is_some()
            || self.pending_connect_all.is_some()
            || !self.pending_import.is_empty()
            || self.close_ask.is_some()
            || self.renaming.is_some()
            || egui::Popup::is_any_open(ctx)
            || ctx.memory(|m| m.top_modal_layer()).is_some()
            || egui::DragAndDrop::has_any_payload(ctx)
    }

    /// Shows the window while it is open. Where a platform cannot open a second window, egui
    /// shows it inside the main one instead.
    pub(super) fn session_manager(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let viewport = viewport_id();
        let embedded_id = egui::Id::unique(viewport);
        if !self.manager_open {
            self.manager_wants_focus = true;
            self.manager_position = None;
            self.manager_tabs_seen = self.tab_total();
            ctx.data_mut(|d| d.remove::<bool>(embedded_id.with("placed")));
            return;
        }
        // What was just opened is in the window in front, so that is where to go.
        if self.tab_total() > self.manager_tabs_seen {
            self.manager_tabs_seen = self.tab_total();
            self.manager_open = false;
            self.manager_search.clear();
            let window = self.windows[self.front()].viewport();
            ctx.send_viewport_cmd_to(window, egui::ViewportCommand::Focus);
            ctx.request_repaint();
            return;
        }
        self.manager_tabs_seen = self.tab_total();
        const SIZE: egui::Vec2 = vec2(900.0, 600.0);
        if self.manager_position.is_none() {
            // Over the main window, whichever monitor that is on.
            let main = ctx.input_for(egui::ViewportId::ROOT, |i| i.viewport().outer_rect);
            self.manager_position = main.map(|rect| {
                let corner = rect.center() - SIZE / 2.0;
                pos2(corner.x, corner.y.max(rect.top()))
            });
        }
        let mut builder = egui::ViewportBuilder::default()
            .with_title("linecon0 sessions")
            .with_inner_size(SIZE)
            .with_min_inner_size([560.0, 320.0]);
        if let Some(position) = self.manager_position {
            builder = builder.with_position(position);
        }
        if ctx.embed_viewports() {
            self.place_embedded_manager(ctx, embedded_id);
        }
        ctx.show_viewport_immediate(viewport, builder, |ui, _| {
            let ctx = ui.ctx().clone();
            // In a window of its own the keys pressed here never reach the main window,
            // so the app's shortcuts are read here too.
            if !ctx.embed_viewports() {
                self.manager_keys(&ctx);
                self.current = self.front();
                self.keep_focus_under_dialogs(&ctx);
                self.handle_shortcuts(&ctx);
                if !self.manager_open {
                    return;
                }
            }
            self.session_manager_contents(ui, chrome);
            self.settings_sheet(&ctx, chrome);
            if self.new_session.as_ref().is_some_and(|d| d.in_manager) {
                self.new_session_dialog(&ctx, chrome);
            }
            if !ctx.embed_viewports() {
                self.settle_focus_under_dialogs(&ctx);
            }
            if ui.input(|i| i.viewport().close_requested()) {
                self.close_manager(&ctx);
            }
        });
        // Opened during this frame: the next one closes the window.
        if self.tab_total() > self.manager_tabs_seen {
            ctx.request_repaint();
        }
    }

    /// Drawn inside the main window, egui would put the window over the menus. It opens
    /// centred in what is below them instead, and after that stays where it is moved to.
    fn place_embedded_manager(&self, ctx: &egui::Context, id: egui::Id) {
        if ctx
            .data(|d| d.get_temp::<bool>(id.with("placed")))
            .is_some()
        {
            return;
        }
        let Some(mut state) = egui::AreaState::load(ctx, id) else {
            return;
        };
        let Some(size) = state.size else {
            return;
        };
        let below = overlays::below_menus(ctx);
        let corner = below.center() - size / 2.0;
        state.set_left_top_pos(pos2(corner.x, corner.y.max(below.top())));
        ctx.memory_mut(|m| {
            m.areas_mut()
                .set_state(egui::LayerId::new(egui::Order::Middle, id), state)
        });
        ctx.data_mut(|d| d.insert_temp(id.with("placed"), true));
    }

    fn session_manager_contents(&mut self, ui: &mut Ui, chrome: &Chrome) {
        Panel::top("manager-toolbar")
            .frame(
                Frame::new()
                    .fill(chrome.sidebar)
                    .inner_margin(Margin::same(10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("New session").clicked() {
                        self.start_new_session(self.selected_folder(), true);
                    }
                    if ui.button("New folder").clicked() {
                        // The tree, where its name is typed, is not shown during a search.
                        self.manager_search.clear();
                        self.add_folder_in_selection();
                    }
                    if ui.button("Global settings").clicked() {
                        self.inspector = Some(InspectTarget::Root);
                    }
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            self.close_manager(ui.ctx());
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let searching = !self.manager_search.trim().is_empty();
                    let in_search = ui.memory(|m| m.has_focus(search_id()));
                    // Forgetting what was last shown scrolls the results to the pick again.
                    let show_pick =
                        |ui: &Ui| ui.data_mut(|d| d.remove::<(String, usize)>(shown_id()));
                    if !searching {
                        show_pick(ui);
                    }
                    if searching {
                        // Up and Down pick a result, wherever the keyboard is.
                        let (down, up) = ui.input_mut(|i| {
                            (
                                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                            )
                        });
                        // An arrow shows the pick even at either end, where it stays put.
                        if up || down {
                            show_pick(ui);
                        }
                        self.manager_pick = if up {
                            self.manager_pick.saturating_sub(1)
                        } else {
                            self.manager_pick + usize::from(down)
                        };
                    } else if in_search {
                        // The whole tree is below, so Down goes into it.
                        let (down, _) = ui.input_mut(|i| {
                            (
                                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                            )
                        });
                        if down {
                            let ctx = ui.ctx().clone();
                            self.focus_first_manager_row(&ctx);
                        }
                    }
                    ui.label("Search");
                    let search = ui.add(
                        TextEdit::singleline(&mut self.manager_search)
                            .id(search_id())
                            .hint_text("Search sessions")
                            .desired_width(f32::INFINITY),
                    );
                    ui.ctx().accesskit_node_builder(search.id, |node| {
                        node.set_label("Search sessions")
                    });
                    if search.changed() {
                        self.manager_pick = 0;
                    }
                    let enter = search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    // Enter in an empty search has nothing to open, so the keyboard stays.
                    self.manager_enter = enter && searching;
                    if enter && !searching {
                        search.request_focus();
                    }
                    // Asked for until the new window is really the one in front.
                    if self.manager_wants_focus && !self.focus_quick_connect {
                        search.request_focus();
                        self.manager_wants_focus =
                            ui.input(|i| i.viewport().focused) == Some(false);
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Connect to");
                    // The button sits after the box, so the box is sized to leave room for it.
                    let button_w = ui.fonts_mut(|f| {
                        f.layout_no_wrap(
                            "Connect".into(),
                            egui::TextStyle::Button.resolve(ui.style()),
                            Color32::WHITE,
                        )
                        .size()
                        .x
                    }) + ui.spacing().button_padding.x * 2.0;
                    let connect = ui.add(
                        TextEdit::singleline(&mut self.quick_connect)
                            .id(egui::Id::unique("linecon-manager-connect"))
                            .hint_text("user@host:port")
                            .desired_width(
                                (ui.available_width() - button_w - ui.spacing().item_spacing.x)
                                    .max(40.0),
                            ),
                    );
                    if self.focus_quick_connect {
                        connect.request_focus();
                        self.focus_quick_connect =
                            ui.input(|i| i.viewport().focused) == Some(false);
                        self.manager_wants_focus = false;
                    }
                    let go = ui.button("Connect");
                    // The placeholder is not read out, so the box needs a name of its own.
                    ui.ctx()
                        .accesskit_node_builder(connect.id, |node| node.set_label("Quick connect"));
                    let enter = connect.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if go.clicked() || enter {
                        let text = self.quick_connect.clone();
                        if self.quick_connect_to(&text) {
                            self.quick_connect.clear();
                        } else if !text.trim().is_empty() {
                            self.quick_connect_error = Some(quick_connect_problem(&text));
                            connect.request_focus();
                        }
                    }
                    if connect.changed() {
                        self.quick_connect_error = None;
                    }
                    if let Some(problem) = self.quick_connect_error {
                        ui.label(RichText::new(problem).color(chrome.danger).small());
                    }
                });
            });
        if self.has_status_messages() {
            Panel::bottom("manager-status")
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::symmetric(10, 4)),
                )
                .show(ui, |ui| self.status_messages(ui, chrome));
        }
        Frame::new()
            .fill(chrome.sidebar)
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                // Short lists still fill the window, which would otherwise show black below.
                ui.set_min_size(ui.available_size());
                let query = self.manager_search.trim().to_lowercase();
                if query.is_empty() {
                    self.session_tree(ui, chrome, true);
                } else {
                    // No tree here to scroll, and left alone the sidebar would be held there.
                    self.scroll_to_node = None;
                    self.search_results(ui, &query, chrome);
                }
            });
    }

    /// A flat list of what matches, as a tree of mostly closed folders would hide it.
    fn search_results(&mut self, ui: &mut Ui, query: &str, chrome: &Chrome) {
        let items = self.connection_items();
        let matches: Vec<_> = items
            .iter()
            .filter(|item| {
                query.split_whitespace().all(|word| {
                    item.label.to_lowercase().contains(word)
                        || item.hint.to_lowercase().contains(word)
                })
            })
            .collect();
        if matches.is_empty() {
            // Enter had nothing to open, so the keyboard stays in the search.
            if std::mem::take(&mut self.manager_enter) {
                ui.memory_mut(|m| m.request_focus(search_id()));
            }
            ui.label(RichText::new("Nothing matches.").color(chrome.muted));
            return;
        }
        let pick = self.manager_pick.min(matches.len() - 1);
        self.manager_pick = pick;
        // The list follows the pick when it moves, and is otherwise left where it was
        // scrolled to.
        let shown = (query.to_owned(), pick);
        let moved = ui.data_mut(|d| {
            let id = shown_id();
            let moved = d.get_temp::<(String, usize)>(id).as_ref() != Some(&shown);
            d.insert_temp(id, shown);
            moved
        });
        let mut chosen =
            std::mem::take(&mut self.manager_enter).then(|| matches[pick].command.clone());
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (index, item) in matches.into_iter().enumerate() {
                    let (rect, row) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
                    if index == pick {
                        ui.painter().rect_filled(rect, 6, chrome.selected);
                        if moved {
                            row.scroll_to_me(None);
                        }
                    } else if row.hovered() {
                        ui.painter().rect_filled(rect, 6, chrome.hover);
                    }
                    let name_font = FontId::proportional(13.5);
                    let detail_font = FontId::proportional(12.5);
                    let (name, detail) = palette_row_text(
                        item,
                        rect.width() - 16.0,
                        &|t| text_width(ui.ctx(), t, &name_font),
                        &|t| text_width(ui.ctx(), t, &detail_font),
                    );
                    let painter = ui.painter().with_clip_rect(rect);
                    let named = painter.text(
                        rect.left_center() + vec2(8.0, 0.0),
                        Align2::LEFT_CENTER,
                        &name,
                        name_font,
                        chrome.text,
                    );
                    painter.text(
                        pos2(named.right() + 12.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        &detail,
                        detail_font,
                        chrome.muted,
                    );
                    row.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, &item.label)
                    });
                    if name != item.label || detail != item.hint {
                        row.clone()
                            .on_hover_text(format!("{}\n{}", item.label, item.hint));
                    }
                    if row.clicked() {
                        chosen = Some(item.command.clone());
                    }
                }
            });
        if let Some(command) = chosen {
            let ctx = ui.ctx().clone();
            self.run_command(&ctx, command);
        }
    }
}
