//! The settings editor, a sheet over the window. The terminal behind it keeps its size and
//! keeps drawing, and gets no keys until the sheet closes.

use super::*;
use inspector::SettingsSection;

/// The sheet's area, so its place on screen can be found.
pub(super) const SHEET_ID: &str = "linecon-settings-sheet";

/// The width of the section list down the sheet's left side.
const SECTION_LIST_WIDTH: f32 = 150.0;

fn protocol_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Ssh => "SSH",
        Protocol::Telnet => "Telnet",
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
        if !self.sheet_open {
            self.sheet_open = true;
            // Where the keyboard was before whatever opened the sheet took it.
            self.sheet_return_focus = self.focus_last_frame;
        }
        // The last section shown, when this target has it (FR-010). A session that stops
        // being serial while the sheet is open loses Serial here too.
        let sections = self.sections_for(target);
        if !sections.contains(&self.settings_section) {
            self.settings_section = SettingsSection::Connection;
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
                let list_rect =
                    Rect::from_min_size(body.min, vec2(SECTION_LIST_WIDTH, body.height()));
                let line_x = list_rect.right() + gap;
                let settings_rect = Rect::from_min_max(pos2(line_x + gap, body.top()), body.max);
                let mut list = ui.new_child(
                    UiBuilder::new()
                        .max_rect(list_rect)
                        .layout(UiLayout::top_down_justified(Align::Min)),
                );
                for section in sections {
                    if list
                        .selectable_label(self.settings_section == section, section.label())
                        .clicked()
                    {
                        self.settings_section = section;
                    }
                }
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
                    });
                if self.settings_wants_focus {
                    self.settings_wants_focus = false;
                    if is_session && self.settings_section == SettingsSection::Connection {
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
