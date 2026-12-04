//! The settings editor, a sheet over the window. The terminal behind it keeps its size and
//! keeps drawing, and gets no keys until the sheet closes.

use super::*;
use inspector::SettingsSection;

/// The sheet's area, so its place on screen can be found.
pub(super) const SHEET_ID: &str = "linecon-settings-sheet";

/// How the sheet was closed.
enum Close {
    /// Esc, Done, the × or a click outside: the keyboard goes back where it was.
    Dismiss,
    /// Connect: the session that opens takes the keyboard.
    Connect(Id),
}

impl App {
    /// Draws the sheet while there is something to edit.
    pub(super) fn settings_sheet(&mut self, ctx: &egui::Context, chrome: &Chrome) {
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
        if !self.sheet_open {
            self.sheet_open = true;
            // Where the keyboard was before whatever opened the sheet took it.
            self.sheet_return_focus = self.focus_last_frame;
        }
        let sections = self.settings_sections(target, is_session);
        if !sections.iter().any(|(s, _)| *s == self.settings_section) {
            self.settings_section = SettingsSection::General;
        }
        // Read first: the modal takes Escape for itself. A list that is open gets it instead.
        let list_open = egui::Popup::is_any_open(ctx);
        let escape = !list_open && ctx.input(|i| i.key_pressed(Key::Escape));
        let screen = ctx.content_rect();
        let size = vec2(
            760.0_f32.min(screen.width() - 48.0).max(200.0),
            560.0_f32.min(screen.height() - 48.0).max(160.0),
        );
        let name_id = egui::Id::unique("linecon-settings-name");
        let mut close = None;
        let mut changed = false;
        let frame = Frame::popup(&ctx.global_style())
            .fill(chrome.sidebar)
            .inner_margin(Margin::same(16));
        let margin = frame.total_margin().sum();
        let modal = egui::Modal::new(egui::Id::unique(SHEET_ID))
            .frame(frame)
            .show(ctx, |ui| {
                let inner = size - margin;
                ui.set_min_size(inner);
                ui.set_max_size(inner);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).size(16.0));
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        let x = ui.button("×");
                        x.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, "Close settings")
                        });
                        if x.on_hover_text("Close settings").clicked() {
                            close = Some(Close::Dismiss);
                        }
                    });
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for (section, text) in sections {
                        if ui
                            .selectable_label(self.settings_section == section, text)
                            .clicked()
                        {
                            self.settings_section = section;
                        }
                    }
                });
                ui.separator();
                // The footer stays put while what is above it scrolls.
                const FOOTER: f32 = 48.0;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height((ui.available_height() - FOOTER).max(60.0))
                    .show(ui, |ui| {
                        changed |=
                            self.settings_body(ui, target, &resolved, is_session, name_id, chrome);
                    });
                if self.settings_wants_focus {
                    self.settings_wants_focus = false;
                    if is_session && self.settings_section == SettingsSection::General {
                        ui.memory_mut(|m| m.request_focus(name_id));
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if let InspectTarget::Node(id) = target {
                        if is_session && ui.button("Connect").clicked() {
                            close = Some(Close::Connect(id));
                        }
                    }
                    let status = if self.save_error.is_some() {
                        RichText::new("Not saved").color(chrome.danger)
                    } else if self.saving() {
                        RichText::new("Saving…").color(chrome.muted)
                    } else {
                        RichText::new("Changes are saved as you type").color(chrome.muted)
                    };
                    ui.label(status.size(12.0));
                    ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new("Done").fill(chrome.selected))
                            .clicked()
                        {
                            close = Some(Close::Dismiss);
                        }
                    });
                });
            });
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHEET_ID), modal.response.rect));
        if changed {
            self.dirty = true;
        }
        if close.is_none() && ((modal.is_top_modal && escape) || modal.backdrop_response.clicked())
        {
            close = Some(Close::Dismiss);
        }
        match close {
            None => {}
            Some(Close::Dismiss) => self.close_settings_sheet(ctx),
            Some(Close::Connect(id)) => {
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
        self.inspector = None;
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
