//! The settings editor, a sheet over the window. The terminal behind it keeps its size and
//! keeps drawing, and gets no keys until the sheet closes.

use super::*;
use inspector::SettingsSection;

/// The sheet's area, so its place on screen can be found.
pub(super) const SHEET_ID: &str = "linecon-settings-sheet";

/// The width of the section list down the sheet's left side.
const SECTION_LIST_WIDTH: f32 = 150.0;
/// The list in a sheet too narrow to give it that much: its names still fit.
const SECTION_LIST_NARROW: f32 = 100.0;

fn protocol_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Ssh => "SSH",
        Protocol::Telnet => "Telnet",
        Protocol::Telnets => "Telnet over TLS",
        Protocol::Serial => "Serial",
        Protocol::Raw => "Raw",
    }
}

/// How the sheet was closed.
enum Close {
    /// Esc, Done, the × or a click outside: the keyboard goes back where it was.
    Dismiss,
    /// Connect: the session that opens takes the keyboard.
    Connect(Id),
}

impl App {
    /// The header's second line: where a session connects and the folders it sits in, how
    /// many sessions a folder reaches, or what global settings reach (FR-011).
    fn sheet_subtitle(&self, target: InspectTarget) -> String {
        let InspectTarget::Node(id) = target else {
            return "Applies to every session that does not set its own".to_string();
        };
        match self.config.find(id) {
            Some(Node::Session(session)) => {
                let t = &session.target;
                let mut parts = vec![protocol_name(t.protocol).to_string()];
                let address = if t.protocol == Protocol::Serial {
                    t.line.clone()
                } else {
                    match t.port {
                        Some(port) => format!("{}:{port}", t.host),
                        None => t.host.clone(),
                    }
                };
                if !address.is_empty() {
                    parts.push(address);
                }
                let path: Vec<&str> = self
                    .config
                    .ancestors(id)
                    .unwrap_or_default()
                    .iter()
                    .map(|f| f.name.as_str())
                    .collect();
                if !path.is_empty() {
                    parts.push(path.join(" / "));
                }
                parts.join(" · ")
            }
            Some(Node::Folder(folder)) => {
                fn count(nodes: &[Node]) -> usize {
                    nodes
                        .iter()
                        .map(|n| match n {
                            Node::Session(_) => 1,
                            Node::Folder(f) => count(&f.children),
                        })
                        .sum()
                }
                match count(&folder.children) {
                    0 => "No sessions inside yet. Sessions added here use these settings \
                          unless they set their own"
                        .to_string(),
                    1 => "The 1 session inside uses these settings unless it sets its own"
                        .to_string(),
                    n => format!(
                        "The {n} sessions inside use these settings unless they set their own"
                    ),
                }
            }
            None => String::new(),
        }
    }

    /// Draws the sheet while there is something to edit.
    pub(super) fn settings_sheet(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        self.drop_stale_scheme_focus(ctx);
        let Some(target) = self.inspector else {
            self.sheet_open = false;
            return;
        };
        let (resolved, title, is_session) = match target {
            InspectTarget::Root => (
                self.config.resolve_root(),
                "Global settings".to_string(),
                false,
            ),
            InspectTarget::Node(id) => {
                let Some(resolved) = self.config.resolve(id) else {
                    self.close_settings_sheet(ctx);
                    return;
                };
                let node = self.config.find(id).unwrap();
                (
                    resolved,
                    node.name().to_string(),
                    matches!(node, Node::Session(_)),
                )
            }
        };
        let subtitle = self.sheet_subtitle(target);
        let just_opened = !self.sheet_open;
        if just_opened {
            self.sheet_open = true;
            // Where the keyboard was before whatever opened the sheet took it.
            self.sheet_return_focus = self.focus_last_frame(ctx);
            self.sheet_focus = None;
            self.sheet_covered = false;
        }
        // The last section shown, when this target has it (FR-010). A session that stops
        // being serial while the sheet is open loses Serial here too.
        let sections = self.sections_for(target);
        if !sections.contains(&self.settings_section) {
            self.settings_section = SettingsSection::Connection;
        }
        // The section list is one Tab stop: only the current section takes the keyboard,
        // and Up and Down move through the list with it (FR-016).
        let list_focus_key = egui::Id::unique(SHEET_ID).with("section-focus");
        let list_had_focus = ctx
            .data(|d| d.get_temp::<egui::Id>(list_focus_key))
            .is_some_and(|id| ctx.memory(|m| m.has_focus(id)));
        let mut focus_list = just_opened
            && !(self.settings_wants_focus
                && is_session
                && self.settings_section == SettingsSection::Connection);
        if list_had_focus {
            let step = ctx.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, Key::ArrowDown) {
                    1
                } else if i.consume_key(egui::Modifiers::NONE, Key::ArrowUp) {
                    -1
                } else {
                    0
                }
            });
            if step != 0 {
                // egui would also move the keyboard to the nearest widget that way.
                ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                let at = sections
                    .iter()
                    .position(|s| *s == self.settings_section)
                    .unwrap_or(0) as isize;
                let to = (at + step).clamp(0, sections.len() as isize - 1) as usize;
                self.settings_section = sections[to];
                focus_list = true;
            }
        }
        // Read first: the modal takes Escape for itself. A list that is open gets it instead.
        let list_open = egui::Popup::is_any_open(ctx);
        let escape = !list_open && ctx.input(|i| i.key_pressed(Key::Escape));
        if escape {
            super::inspector::keep_typed_number(ctx);
        }
        // Quitting: a box that saves when it loses the keyboard loses it now, while it can
        // still be drawn.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.memory_mut(|m| {
                if let Some(held) = m.focused() {
                    m.surrender_focus(held);
                }
            });
        }
        // The sheet keeps its margin inside the part of the window below the menus.
        let screen = super::overlays::below_menus(ctx);
        let size = vec2(
            760.0_f32.min(screen.width() - 48.0).max(200.0),
            560.0_f32.min(screen.height() - 48.0).max(160.0),
        );
        let name_id = egui::Id::unique("linecon-settings-name");
        let mut close = None;
        let mut changed = false;
        let mut picked_section = None;
        let frame = Frame::popup(&ctx.global_style())
            .fill(chrome.sidebar)
            .inner_margin(Margin::same(16));
        let margin = frame.total_margin().sum();
        let modal = super::overlays::window_sheet(ctx, egui::Id::unique(SHEET_ID))
            .frame(frame)
            .show(ctx, |ui| {
                // A screen reader hears a dialog named after what it edits (FR-018).
                let dialog = ui
                    .stack()
                    .iter()
                    .find(|f| f.kind() == Some(egui::UiKind::Modal))
                    .map(|f| f.unique_id);
                if let Some(dialog) = dialog {
                    let name = match target {
                        InspectTarget::Root => title.clone(),
                        InspectTarget::Node(_) => format!("{title} settings"),
                    };
                    ui.ctx()
                        .accesskit_node_builder(dialog, |n| n.set_label(name));
                }
                let inner = size - margin;
                ui.set_min_size(inner);
                ui.set_max_size(inner);
                // The close button is placed first, so a long name is cut short beside it
                // instead of pushing it out of the sheet.
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 0.0),
                    UiLayout::right_to_left(Align::Min),
                    |ui| {
                        let x = ui.button("×");
                        x.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, "Close settings")
                        });
                        if x.on_hover_text("Close settings").clicked() {
                            close = Some(Close::Dismiss);
                        }
                        ui.with_layout(UiLayout::top_down(Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.add(egui::Label::new(RichText::new(title).size(16.0)).truncate());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(subtitle).size(12.0).color(chrome.muted),
                                )
                                .truncate(),
                            );
                        });
                    },
                );
                ui.add_space(4.0);
                ui.separator();
                // The footer stays put while the settings beside the list scroll.
                const FOOTER: f32 = 48.0;
                let (body, _) = ui.allocate_exact_size(
                    vec2(
                        ui.available_width(),
                        (ui.available_height() - FOOTER).max(60.0),
                    ),
                    Sense::hover(),
                );
                let gap = ui.spacing().item_spacing.x;
                let list_width = if body.width() < 460.0 {
                    SECTION_LIST_NARROW
                } else {
                    SECTION_LIST_WIDTH
                };
                let list_rect = Rect::from_min_size(body.min, vec2(list_width, body.height()));
                let line_x = list_rect.right() + gap;
                let settings_rect = Rect::from_min_max(pos2(line_x + gap, body.top()), body.max);
                let mut list = ui.new_child(
                    UiBuilder::new()
                        .max_rect(list_rect)
                        .layout(UiLayout::top_down_justified(Align::Min))
                        .accessibility_role(egui::accesskit::Role::List)
                        .accessibility_label("Sections"),
                );
                // In a short window the list scrolls rather than run into the footer.
                egui::ScrollArea::vertical()
                    .id_salt("linecon-settings-sections")
                    .auto_shrink([false, false])
                    .max_height(list_rect.height())
                    .show(&mut list, |ui| {
                        for section in sections.iter().copied() {
                            let current = self.settings_section == section;
                            let sense = if current {
                                Sense::click()
                            } else {
                                Sense::CLICK
                            };
                            let item = ui.add(
                                egui::Button::selectable(current, section.label()).sense(sense),
                            );
                            ui.ctx().accesskit_node_builder(item.id, |n| {
                                n.set_role(egui::accesskit::Role::ListItem);
                                n.clear_toggled();
                                n.set_selected(current);
                            });
                            if current {
                                ui.ctx()
                                    .data_mut(|d| d.insert_temp(list_focus_key, item.id));
                                if focus_list {
                                    item.request_focus();
                                }
                            }
                            if item.clicked() {
                                // The keyboard follows the click, so the arrows go on from there.
                                picked_section = Some(section);
                                item.request_focus();
                            }
                        }
                        follow_focus(ui, "sections");
                    });
                ui.painter().vline(
                    line_x,
                    body.y_range(),
                    ui.visuals().widgets.noninteractive.bg_stroke,
                );
                let mut settings = ui.new_child(
                    UiBuilder::new()
                        .max_rect(settings_rect)
                        .layout(UiLayout::top_down(Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(settings_rect.height())
                    .show(&mut settings, |ui| {
                        changed |=
                            self.settings_body(ui, target, &resolved, is_session, name_id, chrome);
                        follow_focus(ui, "settings");
                    });
                // Only now, so a box that saves when it loses the keyboard is drawn once
                // more and sees that it did.
                if let Some(section) = picked_section {
                    self.settings_section = section;
                    ui.ctx().request_repaint();
                }
                if self.settings_wants_focus {
                    self.settings_wants_focus = false;
                    if is_session && self.settings_section == SettingsSection::Connection {
                        ui.memory_mut(|m| m.request_focus(name_id));
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if let InspectTarget::Node(id) = target {
                        if is_session && chrome.add_main_button(ui, "Connect").clicked() {
                            close = Some(Close::Connect(id));
                        }
                    }
                    let failure = self.save_failure_reason();
                    let status = if let Some(reason) = &failure {
                        RichText::new(format!("Not saved: {reason}. Trying again."))
                            .color(chrome.danger)
                    } else if !self.can_save() {
                        RichText::new(if self.held_elsewhere {
                            "Not saved: another window has the settings"
                        } else {
                            "Not saved: the settings file could not be read"
                        })
                        .color(chrome.danger)
                    } else if self.saving() {
                        RichText::new("Saving…").color(chrome.muted)
                    } else {
                        RichText::new("Changes are saved as you type").color(chrome.muted)
                    };
                    let label = ui.label(status.size(12.0));
                    if failure.is_some() {
                        label.on_hover_text(self.save_failure_detail());
                        if ui.button("Try now").clicked() {
                            self.save_now_or_retry();
                        }
                    }
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        // A session's main button is Connect; anything else has only Done.
                        let has_connect = is_session && matches!(target, InspectTarget::Node(_));
                        let done = if has_connect {
                            ui.button("Done")
                        } else {
                            chrome.add_main_button(ui, "Done")
                        };
                        if done.clicked() {
                            close = Some(Close::Dismiss);
                        }
                    });
                });
            });
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHEET_ID), modal.response.rect));
        if !just_opened {
            self.keep_sheet_focus(ctx, modal.is_top_modal, list_focus_key);
        }
        if changed {
            self.dirty = true;
        }
        if close.is_none() && ((modal.is_top_modal && escape) || modal.backdrop_response.clicked())
        {
            close = Some(Close::Dismiss);
        }
        match close {
            None => {}
            Some(Close::Dismiss) => {
                self.request_close_sheet(ctx, None);
                if self.unsaved_password_ask.is_some() {
                    // The question is drawn later in this frame. The Esc that opened it must
                    // not cancel it too.
                    ctx.input_mut(|i| {
                        i.events.retain(|event| {
                            !matches!(
                                event,
                                egui::Event::Key {
                                    key: Key::Escape,
                                    pressed: true,
                                    ..
                                }
                            )
                        });
                    });
                }
            }
            Some(Close::Connect(id)) => self.request_close_sheet(ctx, Some(id)),
        }
    }

    /// Notes what has the keyboard in the sheet, and gives it back once a question that opened
    /// over the sheet has closed. A control that went away meanwhile leaves the keyboard to
    /// the section list, whose current item's id is kept under `list_key`.
    fn keep_sheet_focus(&mut self, ctx: &egui::Context, on_top: bool, list_key: egui::Id) {
        if !on_top {
            self.sheet_covered = true;
            return;
        }
        if std::mem::take(&mut self.sheet_covered) {
            let Some(before) = self.sheet_focus else {
                return;
            };
            if ctx.memory(|m| m.focused().is_some()) {
                return;
            }
            let to = if ctx.read_response(before).is_some() {
                Some(before)
            } else {
                ctx.data(|d| d.get_temp(list_key))
            };
            if let Some(to) = to {
                ctx.memory_mut(|m| m.request_focus(to));
            }
            return;
        }
        // The last frame's: an Esc that opens a question has already taken the keyboard from
        // the field in this one. A frame drawn a second time comes after the question took it.
        if ctx.current_pass_index() == 0 {
            self.sheet_focus = self.focus_last_frame(ctx);
        }
    }

    /// Closes the sheet, or first asks about a password that was typed and never saved.
    /// `connect` is a session to open once the sheet has closed.
    pub(super) fn request_close_sheet(&mut self, ctx: &egui::Context, connect: Option<Id>) {
        let typed = self
            .password_drafts
            .iter()
            .filter(|(id, draft)| !draft.is_empty() && self.config.identity(**id).is_some())
            .map(|(id, _)| *id)
            .min();
        if let Some(id) = typed {
            self.unsaved_password_ask = Some((id, AfterPasswordAnswer::CloseSheet(connect)));
            return;
        }
        match connect {
            None => self.close_settings_sheet(ctx),
            Some(id) => {
                self.prune_blank_logins(None);
                self.save_if_needed();
                self.inspector = None;
                self.sheet_open = false;
                self.sheet_return_focus = None;
                self.open_saved(id);
            }
        }
    }

    /// Closes the sheet and gives the keyboard back: to the terminal when a tab is open,
    /// otherwise to the widget that had it before, the sidebar row the sheet came from. That
    /// one gets it at the start of the next frame (see show_frame).
    pub(super) fn close_settings_sheet(&mut self, ctx: &egui::Context) {
        self.prune_blank_logins(None);
        self.inspector = None;
        self.delete_login_ask = None;
        self.unsaved_password_ask = None;
        self.forget_key_ask = None;
        self.host_key_search.clear();
        self.sheet_open = false;
        if let Some(pane) = self.focused_pane() {
            self.sheet_return_focus = None;
            ctx.memory_mut(|m| {
                if let Some(held) = m.focused() {
                    m.surrender_focus(held);
                }
            });
            self.claim_keyboard = Some(pane);
            self.claim_fresh = true;
        }
    }
}

/// Scrolls to the control the keyboard has just moved to, when it is out of sight. Called at
/// the end of a scroll area's contents. The wheel and the mouse are left alone.
pub(super) fn follow_focus(ui: &egui::Ui, area: &str) {
    // Named by the caller: the contents of two areas side by side can have the same id.
    let key = egui::Id::unique(("linecon-followed-focus", area));
    let focused = ui.memory(|m| m.focused());
    let before = ui.data_mut(|d| {
        let before = d.get_temp::<Option<egui::Id>>(key);
        d.insert_temp(key, focused);
        before
    });
    let Some(id) = focused else {
        return;
    };
    let clicking = ui.input(|i| i.pointer.any_down() || i.pointer.any_released());
    if before == Some(focused) || clicking {
        return;
    }
    let Some(held) = ui.ctx().read_response(id) else {
        return;
    };
    // Only a control in this area is cut off beside it: what is above or below the area,
    // such as the footer's buttons, shows whole.
    if held.layer_id == ui.layer_id()
        && held.interact_rect != held.rect
        && ui.max_rect().x_range().intersects(held.rect.x_range())
    {
        ui.scroll_to_rect(held.rect, None);
    }
}
