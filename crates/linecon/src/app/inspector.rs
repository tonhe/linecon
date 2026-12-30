//! The settings panel, where each value shows where it came from.

use super::*;
use linecon_engine::hostkeys::type_label;

/// Telnet and Raw use the login only for a jump host.
const LOGIN_JUMP_ONLY: &str = "Used for the jump host only.";
const LOGIN_TELNET_AUTO: &str = "Answers the device's user name and password prompts.";

/// One Tab stop, as a radio group is: Tab lands on the current choice and the arrow keys
/// change it, so reaching the host does not mean stepping over every protocol. Screen
/// readers hear it as a radio group, named by the Protocol label beside it.
fn protocol_choice(ui: &mut Ui, current: &mut Protocol, label: egui::Id) -> bool {
    const CHOICES: [(Protocol, &str); 5] = [
        (Protocol::Ssh, "SSH"),
        (Protocol::Telnet, "Telnet"),
        (Protocol::Telnets, "Telnet over TLS"),
        (Protocol::Serial, "Serial"),
        (Protocol::Raw, "Raw"),
    ];
    let mut changed = false;
    let group = egui::UiBuilder::new().accessibility_role(egui::accesskit::Role::RadioGroup);
    flow_row(ui, |ui| {
        ui.scope_builder(group, |ui| {
            ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
                node.push_labelled_by(label.accesskit_id())
            });
            let at = CHOICES.iter().position(|(p, _)| p == current).unwrap_or(0);
            let mut ids = [egui::Id::NULL; CHOICES.len()];
            for (index, (protocol, text)) in CHOICES.into_iter().enumerate() {
                let selected = index == at;
                let sense = if selected {
                    Sense::click()
                } else {
                    Sense::CLICK
                };
                let response = ui.add(egui::Button::selectable(selected, text).sense(sense));
                ids[index] = response.id;
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_role(egui::accesskit::Role::RadioButton);
                    node.set_toggled(if selected {
                        egui::accesskit::Toggled::True
                    } else {
                        egui::accesskit::Toggled::False
                    });
                });
                if response.clicked() && *current != protocol {
                    *current = protocol;
                    changed = true;
                }
                if selected && response.has_focus() {
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            response.id,
                            egui::EventFilter {
                                horizontal_arrows: true,
                                ..Default::default()
                            },
                        );
                    });
                }
            }
            if ui.memory(|m| m.has_focus(ids[at])) {
                let step = ui.input(|i| {
                    if i.key_pressed(Key::ArrowRight) {
                        1
                    } else if i.key_pressed(Key::ArrowLeft) {
                        CHOICES.len() - 1
                    } else {
                        0
                    }
                });
                if step != 0 {
                    let next = (at + step) % CHOICES.len();
                    *current = CHOICES[next].0;
                    changed = true;
                    ui.memory_mut(|m| m.request_focus(ids[next]));
                }
            }
        })
    });
    changed
}

/// The parts of the settings sheet, listed down its left side.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum SettingsSection {
    #[default]
    Connection,
    Terminal,
    Logging,
    Ssh,
    Serial,
    Snippets,
    Logins,
}

impl SettingsSection {
    pub(super) fn label(self) -> &'static str {
        match self {
            SettingsSection::Connection => "Connection",
            SettingsSection::Terminal => "Terminal",
            SettingsSection::Logging => "Logging",
            SettingsSection::Ssh => "SSH",
            SettingsSection::Serial => "Serial",
            SettingsSection::Snippets => "Snippets",
            SettingsSection::Logins => "Logins",
        }
    }
}

pub(super) fn target_editor(
    ui: &mut Ui,
    name: &mut String,
    target: &mut Target,
    name_id: egui::Id,
    of: Option<Id>,
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    let label = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).size(12.0).color(chrome.muted))
            .id
    };
    let name_label = label(ui, "Name");
    changed |= ui
        .add(
            TextEdit::singleline(name)
                .id(name_id)
                .hint_text("Defaults to the host")
                .desired_width(f32::INFINITY),
        )
        .labelled_by(name_label)
        .changed();
    let protocol_label = label(ui, "Protocol");
    changed |= protocol_choice(ui, &mut target.protocol, protocol_label);
    if target.protocol == Protocol::Serial {
        let line_label = label(ui, "Serial device");
        let found = crate::serial_ports::list_ports(ui.ctx());
        let looking = found.is_none();
        let ports = found.unwrap_or_default();
        if looking {
            ui.label(
                RichText::new("Looking for serial adapters…")
                    .size(12.0)
                    .color(chrome.muted),
            );
        } else if ports.is_empty() {
            ui.label(
                RichText::new("No serial adapters found. Plug one in, or type the device name.")
                    .size(12.0)
                    .color(chrome.muted),
            );
        } else {
            ui.horizontal_wrapped(|ui| {
                let mut slots = Slots::default();
                for port in &ports {
                    slots.take(ui, Slots::named(&port.name));
                    if ui
                        .selectable_label(target.line == port.name, &port.label)
                        .clicked()
                        && target.line != port.name
                    {
                        target.line.clone_from(&port.name);
                        changed = true;
                    }
                }
            });
        }
        let saved = target.line.trim();
        if !looking && !saved.is_empty() && !ports.iter().any(|p| p.name == saved) {
            ui.label(
                RichText::new(format!("{saved} is not plugged in."))
                    .size(12.0)
                    .color(chrome.muted),
            );
        } else {
            // What comes after keeps its id, and the keyboard, when the line shows.
            ui.skip_ahead_auto_ids(1);
        }
        changed |= ui
            .add(
                TextEdit::singleline(&mut target.line)
                    .id(name_id.with("host"))
                    .hint_text(if cfg!(windows) {
                        "COM3"
                    } else {
                        "/dev/ttyUSB0"
                    })
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(line_label)
            .changed();
    } else {
        let host_label = label(ui, "Host");
        changed |= ui
            .add(
                TextEdit::singleline(&mut target.host)
                    .id(name_id.with("host"))
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(host_label)
            .changed();
        let port_label = label(ui, "Port");
        changed |= port_box(ui, target, name_id.with(("port", of)), port_label);
    }
    changed
}

/// The Port box. While it has the keyboard it holds the text as typed, leading zeros
/// included, and the target takes the number only when the text is one.
fn port_box(ui: &mut Ui, target: &mut Target, id: egui::Id, label: egui::Id) -> bool {
    // What was typed, and the port it left on the target: if something else has changed
    // the port since, the text is out of date.
    let typed_before = ui
        .data(|d| d.get_temp::<(Option<u16>, String)>(id))
        .filter(|(port, _)| *port == target.port && ui.memory(|m| m.has_focus(id)));
    let mut text = typed_before.map_or_else(
        || target.port.map(|p| p.to_string()).unwrap_or_default(),
        |(_, text)| text,
    );
    // Empty means the protocol's default; the hint says so, so it doesn't look unset.
    let default_port = format!("{} (default)", target.protocol.default_port());
    // The cursor and selection from before this frame's keys, to go back to if one is
    // not taken.
    let cursor_before = TextEdit::load_state(ui.ctx(), id);
    let text_before = text.clone();
    let inserted = ui.input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Ime(_)
            )
        })
    });
    let response = ui
        .add(
            TextEdit::singleline(&mut text)
                .id(id)
                .hint_text(default_port)
                .desired_width(110.0),
        )
        .labelled_by(label);
    let mut changed = false;
    if response.changed() {
        let typed = text.trim();
        let parsed = typed.parse().ok().filter(|&p| p != 0);
        // A typed or pasted key that leaves no port number is not taken. A deletion
        // always is, or Backspace would seem broken.
        let deletion = !inserted && typed.bytes().all(|b| b.is_ascii_digit());
        if typed.is_empty() || parsed.is_some() {
            // Empty means the default port.
            changed = target.port != parsed;
            target.port = parsed;
        } else if !deletion {
            text = text_before;
            if let Some(cursor) = cursor_before {
                cursor.store(ui.ctx(), id);
            }
        }
    }
    if response.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, (target.port, text)));
    } else {
        ui.data_mut(|d| d.remove_temp::<(Option<u16>, String)>(id));
    }
    changed
}

pub(super) struct RowHeader {
    pub(super) clear: bool,
    /// Names the row's input for screen readers.
    pub(super) label: egui::Id,
}

/// Set while global settings are drawn: nothing is above them, so rows say nothing about
/// where a value comes from (FR-009).
fn rows_untagged_id() -> egui::Id {
    egui::Id::unique("linecon-settings-rows-untagged")
}

/// A row of controls that carries on to the next line when the column is too narrow for
/// it. Each control moves whole: its own words are not broken up.
pub(super) fn flow_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    ui.horizontal_wrapped(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        add(ui)
    })
}

/// One row: label, where the value comes from, and a way back to inheriting.
pub(super) fn row_header<T>(
    ui: &mut Ui,
    label: &str,
    inherited: &Inherited<T>,
    is_own: bool,
    chrome: &Chrome,
) -> RowHeader {
    row_with(ui, inherited, is_own, chrome, None, |ui| {
        ui.label(RichText::new(label).size(13.0))
    })
}

/// An on/off row: the checkbox carries its own words, so clicking them toggles it, with
/// where the value comes from at the right of the same row (#105). Returns whether to
/// go back to inheriting, and whether the box was clicked.
pub(super) fn toggle_header<T>(
    ui: &mut Ui,
    label: &str,
    value: &mut bool,
    inherited: &Inherited<T>,
    is_own: bool,
    chrome: &Chrome,
) -> (bool, bool) {
    let mut toggled = false;
    let text = RichText::new(label).size(13.0);
    let words = one_line_width(ui, text.clone());
    let boxed = ui.spacing().icon_width + ui.spacing().icon_spacing + words;
    let header = row_with(ui, inherited, is_own, chrome, Some(boxed), |ui| {
        let r = ui.checkbox(value, text);
        toggled = r.changed();
        r
    });
    (header.clear, toggled)
}

/// How wide `text` is when it is not wrapped.
fn one_line_width(ui: &Ui, text: RichText) -> f32 {
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Button,
    );
    galley.size().x
}

/// A row whose left side `left` draws, followed by the source tag and clear button.
/// `left_width` is the left side's width on one line, for a row that must not be cut.
fn row_with<T>(
    ui: &mut Ui,
    inherited: &Inherited<T>,
    is_own: bool,
    chrome: &Chrome,
    left_width: Option<f32>,
    left: impl FnOnce(&mut Ui) -> egui::Response,
) -> RowHeader {
    let mut clear = false;
    let mut label_id = egui::Id::NULL;
    let untagged = ui.data(|d| d.get_temp::<bool>(rows_untagged_id()).unwrap_or(false));
    ui.add_space(4.0);
    let tag = if !untagged {
        Some(if is_own {
            RichText::new("set here").color(chrome.accent)
        } else {
            let text = match &inherited.source {
                Source::Own => "set here".to_string(),
                other => other.describe(),
            };
            RichText::new(text).color(chrome.muted)
        })
    } else {
        None
    };
    // A changed global value can still go back to linecon's own default.
    let hover = if untagged {
        "Go back to the default"
    } else {
        "Stop overriding, inherit instead"
    };
    // In a narrow column the name wraps and the tag goes under it; side by side, the
    // name is cut off at the edge or has the tag over it.
    let needed = left_width.map_or(0.0, |mut width| {
        let gap = ui.spacing().item_spacing.x;
        if let Some(tag) = &tag {
            width += gap + one_line_width(ui, tag.clone().size(11.0));
        }
        if is_own {
            let padding = 2.0 * ui.spacing().button_padding.x;
            width += gap + padding + one_line_width(ui, RichText::new("×"));
        }
        width
    });
    let narrow = ui.available_width() < needed.max(300.0);
    let mut source = |ui: &mut Ui| {
        let mut cross = |ui: &mut Ui| {
            if is_own && ui.small_button("×").on_hover_text(hover).clicked() {
                clear = true;
            }
        };
        // The "×" is last to the eye in both directions.
        if !narrow {
            cross(ui);
        }
        if let Some(tag) = &tag {
            ui.label(tag.clone().size(11.0));
        }
        if narrow {
            cross(ui);
        }
    };
    if narrow {
        ui.vertical(|ui| {
            label_id = left(ui).id;
            // No line at all when there is nothing to put on it.
            if tag.is_some() || is_own {
                // A long folder name in the tag wraps too.
                ui.horizontal_wrapped(&mut source);
            }
        });
    } else {
        ui.horizontal(|ui| {
            label_id = left(ui).id;
            let size = vec2(ui.available_width(), ui.spacing().interact_size.y);
            let layout = UiLayout::right_to_left(Align::Center);
            ui.allocate_ui_with_layout(size, layout, &mut source);
        });
    }
    RowHeader {
        clear,
        label: label_id,
    }
}

macro_rules! toggle_row {
    ($ui:expr, $label:expr, $resolved:expr, $over:expr, $chrome:expr, $changed:ident) => {{
        let mut value = $over.unwrap_or($resolved.value);
        let (clear, toggled) = toggle_header(
            $ui,
            $label,
            &mut value,
            &$resolved,
            $over.is_some(),
            $chrome,
        );
        if clear {
            $over = None;
            $changed = true;
        } else if toggled {
            $over = Some(value);
            $changed = true;
        }
    }};
}

macro_rules! number_row {
    ($ui:expr, $label:expr, $resolved:expr, $over:expr, $range:expr, $chrome:expr, $changed:ident) => {{
        let header = row_header($ui, $label, &$resolved, $over.is_some(), $chrome);
        if header.clear {
            $over = None;
            $changed = true;
        }
        let mut value = $over.unwrap_or($resolved.value);
        // Typed text is applied when the box is left, not at each key: 14 would pass
        // through 1, and an emptied box would keep whatever it passed through last.
        // egui steps a whole number by 0.25 for each point dragged, and by the same for an
        // arrow key, which then rounds back to where it was. Keys get a step of one.
        let dragged = $ui.ctx().is_being_dragged($ui.next_auto_id());
        let drag = egui::DragValue::new(&mut value)
            .range($range)
            .speed(if dragged { 0.25 } else { 1.0 })
            .update_while_editing(false);
        let response = $ui.add(drag).labelled_by(header.label);
        if response.has_focus() {
            let pass = $ui.ctx().cumulative_pass_nr();
            $ui.data_mut(|d| d.insert_temp(number_box_key(), pass));
        }
        if response.changed() {
            $over = Some(value);
            $changed = true;
        }
    }};
}

/// Where the last pass in which a number box had the keyboard is remembered.
fn number_box_key() -> egui::Id {
    egui::Id::unique("linecon-number-box")
}

/// egui's number box throws away what was typed when Escape is what leaves it. Nothing
/// else in the settings does, so the key is taken from it in that case. The caller reads
/// the key first, to close the sheet.
pub(super) fn keep_typed_number(ctx: &egui::Context) {
    let held = ctx.data(|d| d.get_temp::<u64>(number_box_key()));
    // Escape has already taken the keyboard away, so this asks about the pass before.
    if held.is_some_and(|pass| pass + 1 == ctx.cumulative_pass_nr()) {
        ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    }
}

/// A drop-down list that stays beside its box and ends on a whole row. It is as tall as the
/// room below or above the box allows (up to what it needs), and a scroll bar that stays
/// visible shows when there are more rows. egui's own height is a fixed 200 points, which
/// cut the last row in half in a large window and found no room at all in a small one.
pub(super) fn combo_box(ui: &Ui, salt: &str) -> egui::ComboBox<'static> {
    let spacing = ui.spacing();
    let pitch = spacing.interact_size.y + spacing.item_spacing.y;
    let screen = ui.ctx().content_rect();
    let top = ui.cursor().min.y;
    let box_height = spacing.interact_size.y;
    let below = screen.bottom() - (top + box_height);
    let above = top - screen.top();
    let room = below.max(above) - POPUP_FRAME;
    let height = combo_height(room, pitch, spacing.item_spacing.y);
    egui::ComboBox::from_id_salt(salt)
        .height(height)
        .popup_style(egui::style::StyleModifier::new(|style| {
            style.spacing.scroll = egui::style::ScrollStyle::solid();
        }))
}

/// Where the keyboard is in an open list, and what has been typed to find an entry.
#[derive(Clone, Default)]
struct ListKeys {
    highlight: usize,
    typed: String,
    typed_at: f64,
    /// The highlight moved this frame, so the list scrolls to it.
    moved: bool,
}

/// How long after the last letter typing starts a new search.
const TYPE_AHEAD_SECONDS: f64 = 1.0;

/// A [`combo_box`] that works from the keyboard as well as the mouse (#297). With the box
/// focused, Down, Enter or Space opens the list. In the open list, Up and Down move,
/// Home and End go to the ends, typing jumps to the entry that starts with what was typed,
/// Enter or Space picks, and Esc closes it unchanged. Returns the box's response and the
/// index of the entry picked this frame, by keyboard or mouse.
pub(super) fn pick_list<S: AsRef<str>>(
    ui: &mut Ui,
    salt: &str,
    style: impl FnOnce(egui::ComboBox<'static>) -> egui::ComboBox<'static>,
    entries: &[S],
    current: Option<usize>,
) -> (egui::Response, Option<usize>) {
    pick_list_rows(
        ui,
        salt,
        style,
        entries,
        current,
        |ui, _, selected, text| combo_entry(ui, selected, text),
    )
}

/// [`pick_list`] with its own row: `row` draws entry `index` and gives the response that
/// is clicked to pick it.
pub(super) fn pick_list_rows<S: AsRef<str>>(
    ui: &mut Ui,
    salt: &str,
    style: impl FnOnce(egui::ComboBox<'static>) -> egui::ComboBox<'static>,
    entries: &[S],
    current: Option<usize>,
    row: impl Fn(&mut Ui, usize, bool, &str) -> egui::Response,
) -> (egui::Response, Option<usize>) {
    let ctx = ui.ctx().clone();
    // The same id the box gives itself: `ComboBox` wraps its salt in an `IdSalt` first.
    let button_id = ui.make_persistent_id(egui::IdSalt::new(salt));
    let popup_id = button_id.with("popup");
    let keys_id = button_id.with("keys");
    let last = entries.len().saturating_sub(1);
    let start = || ListKeys {
        highlight: current.unwrap_or(0).min(last),
        moved: true,
        ..Default::default()
    };
    let mut picked = None;
    let focused = ctx.memory(|m| m.has_focus(button_id));
    if focused {
        // Up and Down belong to the list, not to moving between controls.
        ctx.memory_mut(|m| {
            m.set_focus_lock_filter(
                button_id,
                egui::EventFilter {
                    vertical_arrows: true,
                    ..Default::default()
                },
            );
        });
    }
    let open = egui::Popup::is_id_open(&ctx, popup_id);
    let mut keys = if open {
        ctx.data(|d| d.get_temp::<ListKeys>(keys_id))
            .unwrap_or_else(start)
    } else {
        // Enter and Space open a closed list through the box's own click.
        if focused && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            egui::Popup::open_id(&ctx, popup_id);
        }
        start()
    };
    if open && !entries.is_empty() {
        let now = ctx.input(|i| i.time);
        let (step, home, end, pick, typed) = ctx.input_mut(|i| {
            let mut step = 0isize;
            while i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                step += 1;
            }
            while i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                step -= 1;
            }
            let home = i.consume_key(Modifiers::NONE, Key::Home);
            let end = i.consume_key(Modifiers::NONE, Key::End);
            let mut pick = i.consume_key(Modifiers::NONE, Key::Enter);
            // Space picks, unless it is part of a name being typed.
            let typing = !keys.typed.is_empty() && now - keys.typed_at < TYPE_AHEAD_SECONDS;
            if !typing {
                pick |= i.consume_key(Modifiers::NONE, Key::Space);
            }
            let mut typed = String::new();
            i.events.retain(|event| match event {
                egui::Event::Text(text) => {
                    if typing || text.trim() != "" {
                        typed.push_str(text);
                    }
                    false
                }
                _ => true,
            });
            (step, home, end, pick, typed)
        });
        let before = keys.highlight;
        if step != 0 {
            keys.highlight = keys.highlight.saturating_add_signed(step).min(last);
        }
        if home {
            keys.highlight = 0;
        }
        if end {
            keys.highlight = last;
        }
        if !typed.is_empty() {
            if now - keys.typed_at >= TYPE_AHEAD_SECONDS {
                keys.typed.clear();
            }
            keys.typed.push_str(&typed.to_lowercase());
            keys.typed_at = now;
            if let Some(found) = type_ahead(entries, keys.highlight, &keys.typed) {
                keys.highlight = found;
            }
        }
        keys.moved |= keys.highlight != before;
        if pick {
            picked = Some(keys.highlight);
            egui::Popup::close_id(&ctx, popup_id);
        }
        if !focused {
            ctx.memory_mut(|m| m.request_focus(button_id));
        }
    }
    let highlight = keys.highlight;
    let scroll = std::mem::take(&mut keys.moved);
    // The pointer moving onto an entry puts the highlight there, as the arrow keys do.
    let pointer_moved = ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
    let mut pointed = None;
    let combo = style(combo_box(ui, salt)).show_ui(ui, |ui| {
        for (index, entry) in entries.iter().enumerate() {
            let response = row(ui, index, index == highlight, entry.as_ref());
            if pointer_moved && response.hovered() {
                pointed = Some(index);
            }
            if index == highlight && scroll {
                response.scroll_to_me(None);
            }
            if response.clicked() {
                picked = Some(index);
            }
        }
    });
    if let Some(index) = pointed {
        keys.highlight = index;
    }
    if egui::Popup::is_id_open(&ctx, popup_id) {
        ctx.data_mut(|d| d.insert_temp(keys_id, keys));
    } else {
        ctx.data_mut(|d| d.remove::<ListKeys>(keys_id));
    }
    (combo.response, picked)
}

/// Where the Theme list leaves the name it is previewing, for the app to read next frame.
pub(super) fn theme_preview_id() -> egui::Id {
    egui::Id::NULL.with("theme-preview")
}

/// The entry the keyboard is on in the open list `salt`, or `None` when it is closed.
fn list_highlight(ui: &Ui, salt: &str) -> Option<usize> {
    let ctx = ui.ctx();
    let button_id = ui.make_persistent_id(egui::IdSalt::new(salt));
    if !egui::Popup::is_id_open(ctx, button_id.with("popup")) {
        return None;
    }
    ctx.data(|d| d.get_temp::<ListKeys>(button_id.with("keys")))
        .map(|k| k.highlight)
}

/// The entry that `typed` (lowercase) finds, looking on from `highlight`. One letter, or the
/// same letter again and again, steps to the next entry starting with it; more letters keep
/// the highlight while it still matches.
fn type_ahead<S: AsRef<str>>(entries: &[S], highlight: usize, typed: &str) -> Option<usize> {
    let mut letters = typed.chars();
    let first = letters.next()?;
    let one_letter = letters.all(|c| c == first);
    let prefix = if one_letter {
        first.to_string()
    } else {
        typed.to_string()
    };
    let from = if one_letter { highlight + 1 } else { highlight };
    (0..entries.len())
        .map(|offset| (from + offset) % entries.len())
        .find(|&i| entries[i].as_ref().to_lowercase().starts_with(&prefix))
}

/// One row of a drop-down list. It is cut with "..." in the middle when it is wider than the
/// list, which is as wide as its box, so the start and the end (the last folder of a path, say)
/// both stay readable. The full text shows on hover and is what a screen reader hears.
pub(super) fn combo_entry(ui: &mut Ui, selected: bool, text: &str) -> egui::Response {
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let room = ui.available_width() - 2.0 * ui.spacing().button_padding.x;
    let font = egui::TextStyle::Button.resolve(ui.style());
    let color = ui.visuals().text_color();
    let width = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_string(), font.clone(), color)
            .size()
            .x
    };
    let shown = fit_middle(text, room, width);
    let cut = shown != text;
    let response = ui.selectable_label(selected, shown);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, text));
    if cut {
        response.on_hover_text(text)
    } else {
        response
    }
}

/// A row of the Theme list: a swatch of the theme's colours, its name, and "Light" or "Dark".
fn theme_entry(
    ui: &mut Ui,
    theme: &crate::themes::Theme,
    selected: bool,
    text: &str,
) -> egui::Response {
    let swatch = theme.swatch();
    let cell = egui::vec2(9.0, 14.0);
    let mut inner = None;
    let marker = if theme.light { "Light" } else { "Dark" };
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(cell.x * swatch.len() as f32, cell.y),
            egui::Sense::hover(),
        );
        let mut x = rect.left();
        for c in swatch {
            let r = egui::Rect::from_min_size(egui::pos2(x, rect.top()), cell);
            ui.painter()
                .rect_filled(r, 0.0, egui::Color32::from_rgb(c.0, c.1, c.2));
            x += cell.x;
        }
        ui.painter().rect_stroke(
            rect,
            0.0,
            egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
            egui::StrokeKind::Outside,
        );
        let muted = ui.visuals().weak_text_color();
        let room = ui.available_width() - 48.0;
        inner = Some(
            ui.scope(|ui| {
                ui.set_max_width(room.max(40.0));
                combo_entry(ui, selected, text)
            })
            .inner,
        );
        ui.label(RichText::new(marker).size(11.0).color(muted));
    });
    inner.expect("the row is drawn")
}

/// `text`, or its start and end around "..." when it is wider than `room`.
pub(super) fn fit_middle(text: &str, room: f32, width: impl Fn(&str) -> f32) -> String {
    if width(text) <= room {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (1..chars.len()).rev() {
        let head = keep / 3;
        let tail = keep - head;
        let candidate: String = chars[..head]
            .iter()
            .chain(['.', '.', '.'].iter())
            .chain(chars[chars.len() - tail..].iter())
            .collect();
        if width(&candidate) <= room {
            return candidate;
        }
    }
    "...".to_string()
}

/// The popup's own margins and border, which the list height does not include.
const POPUP_FRAME: f32 = 20.0;

/// The tallest list that fits in `room` and ends on a whole row. Never under three rows.
/// There is no upper cap: a long list grows to the room above or below its box.
pub(super) fn combo_height(room: f32, pitch: f32, spacing: f32) -> f32 {
    let rows = ((room + spacing) / pitch).floor().max(3.0);
    rows * pitch - spacing
}

pub(super) const BAUD_PRESETS: [u32; 12] = [
    300, 1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600,
];

/// A typed baud rate: a whole number above zero, or why it is not one.
pub(super) fn parse_baud(text: &str) -> Result<u32, &'static str> {
    match text.trim().parse::<u32>() {
        Ok(0) => Err("The baud rate must be above zero"),
        Ok(rate) => Ok(rate),
        Err(_) => Err("Type the baud rate as a whole number, like 9600"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn settings_rows(
    ui: &mut Ui,
    r: &Resolved,
    o: &mut Overrides,
    themes: &[crate::themes::Theme],
    jump_choices: &[(String, String)],
    section: SettingsSection,
    default_log_dir: &str,
    folder_action: &mut Option<LogFolderAction>,
    font: Option<FontRow>,
    palette: &super::keyword_list::Palette,
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    if section == SettingsSection::Terminal {
        changed |= terminal_rows(ui, r, o, themes, font, palette, chrome);
    }
    if section == SettingsSection::Logging {
        changed |= logging_rows(ui, r, o, default_log_dir, folder_action, chrome);
    }
    if section == SettingsSection::Ssh {
        changed |= ssh_rows(ui, r, o, jump_choices, chrome);
    }
    if section == SettingsSection::Serial {
        changed |= serial_rows(ui, r, o, chrome);
    }
    changed
}

/// The terminal font, a global setting only (#310).
pub(super) struct FontRow<'a> {
    pub chosen: &'a mut Option<String>,
    /// The installed fixed-width families, or `None` while they are still being read.
    pub families: Option<&'a [String]>,
    /// The chosen font is not installed here.
    pub missing: bool,
}

pub(crate) const BUILT_IN_FONT: &str = "JetBrains Mono (built in)";

fn font_row(ui: &mut Ui, font: FontRow, chrome: &Chrome) -> bool {
    let mut changed = false;
    ui.add_space(4.0);
    let label = ui.label(RichText::new("Font").size(13.0));
    let shown = font
        .chosen
        .clone()
        .unwrap_or_else(|| BUILT_IN_FONT.to_string());
    let families = font.families.unwrap_or_default();
    let labels: Vec<&str> = std::iter::once(BUILT_IN_FONT)
        .chain(families.iter().map(String::as_str))
        .collect();
    let at = match font.chosen.as_deref() {
        None => Some(0),
        Some(name) => families.iter().position(|f| f == name).map(|i| i + 1),
    };
    // The note sits beside the list, not under it: the fonts arrive from a thread at any
    // moment, and a line that comes and goes would move everything below it under the pointer.
    let (combo, picked) = ui
        .horizontal_wrapped(|ui| {
            let available = ui.available_width();
            let shown = pick_list(
                ui,
                "terminal-font",
                |c| c.selected_text(&shown).width(220.0_f32.min(available)),
                &labels,
                at,
            );
            if font.families.is_none() {
                ui.label(RichText::new("Looking for installed fonts…").color(chrome.muted));
            }
            shown
        })
        .inner;
    if let Some(index) = picked {
        let chosen = index.checked_sub(1).map(|i| families[i].clone());
        // Choosing what is already chosen changes nothing, so nothing is saved.
        if *font.chosen != chosen {
            *font.chosen = chosen;
            changed = true;
        }
    }
    combo.labelled_by(label.id);
    if font.missing {
        if let Some(name) = font.chosen.as_deref() {
            ui.label(
                RichText::new(format!(
                    "{name} is not installed on this computer, so the built-in font is used."
                ))
                .color(chrome.warning),
            );
        }
    }
    changed
}

fn terminal_rows(
    ui: &mut Ui,
    r: &Resolved,
    o: &mut Overrides,
    themes: &[crate::themes::Theme],
    font: Option<FontRow>,
    palette: &super::keyword_list::Palette,
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    let header = row_header(ui, "Theme", &r.theme, o.theme.is_some(), chrome);
    if header.clear {
        o.theme = None;
        changed = true;
    }
    let current = o.theme.clone().unwrap_or_else(|| r.theme.value.clone());
    let theme_names: Vec<&str> = themes.iter().map(|t| t.name.as_str()).collect();
    let at = theme_names.iter().position(|name| *name == current);
    let available = ui.available_width();
    let (combo, picked) = pick_list_rows(
        ui,
        "theme",
        |c| c.selected_text(&current).width(220.0_f32.min(available)),
        &theme_names,
        at,
        |ui, index, selected, text| theme_entry(ui, &themes[index], selected, text),
    );
    if let Some(index) = picked {
        if o.theme.as_deref() != Some(theme_names[index]) {
            o.theme = Some(theme_names[index].to_string());
            changed = true;
        }
    }
    // The terminal shows the theme under the highlight while the list is open. It is only
    // shown: nothing is saved until Enter, and Esc or a click away puts the old one back.
    if let Some(index) = list_highlight(ui, "theme") {
        ui.ctx().data_mut(|d| {
            d.insert_temp(theme_preview_id(), theme_names[index].to_string());
        });
        ui.ctx().request_repaint();
    }
    combo.labelled_by(header.label);
    if let Some(font) = font {
        changed |= font_row(ui, font, chrome);
    }
    number_row!(
        ui,
        "Font size",
        r.font_size,
        o.font_size,
        linecon_config::FONT_SIZE_RANGE,
        chrome,
        changed
    );
    number_row!(
        ui,
        "Scrollback lines",
        r.scrollback_lines,
        o.scrollback_lines,
        linecon_config::SCROLLBACK_RANGE,
        chrome,
        changed
    );
    toggle_row!(
        ui,
        "Copy on select",
        r.copy_on_select,
        o.copy_on_select,
        chrome,
        changed
    );
    let header = row_header(
        ui,
        "Right-click",
        &r.right_click,
        o.right_click.is_some(),
        chrome,
    );
    if header.clear {
        o.right_click = None;
        changed = true;
    }
    let right_click = o.right_click.unwrap_or(r.right_click.value);
    flow_row(ui, |ui| {
        for (value, text) in [
            (linecon_config::RightClick::Paste, "Paste"),
            (linecon_config::RightClick::Menu, "Menu"),
        ] {
            if ui.selectable_label(right_click == value, text).clicked()
                && o.right_click != Some(value)
            {
                o.right_click = Some(value);
                changed = true;
            }
        }
    });
    let header = row_header(
        ui,
        "Backspace sends",
        &r.backspace_key,
        o.backspace_key.is_some(),
        chrome,
    );
    if header.clear {
        o.backspace_key = None;
        changed = true;
    }
    let backspace = o.backspace_key.unwrap_or(r.backspace_key.value);
    flow_row(ui, |ui| {
        for (value, text) in [
            (linecon_config::BackspaceKey::Delete, "Delete (^?)"),
            (linecon_config::BackspaceKey::CtrlH, "Ctrl+H (^H)"),
        ] {
            if ui.selectable_label(backspace == value, text).clicked()
                && o.backspace_key != Some(value)
            {
                o.backspace_key = Some(value);
                changed = true;
            }
        }
    });
    let header = row_header(
        ui,
        "Character set",
        &r.encoding,
        o.encoding.is_some(),
        chrome,
    );
    if header.clear {
        o.encoding = None;
        changed = true;
    }
    let encoding = o.encoding.unwrap_or(r.encoding.value);
    ui.horizontal_wrapped(|ui| {
        for value in linecon_config::Encoding::ALL {
            if ui
                .selectable_label(encoding == value, value.label())
                .clicked()
                && o.encoding != Some(value)
            {
                o.encoding = Some(value);
                changed = true;
            }
        }
    });
    toggle_row!(
        ui,
        "Show output without colour",
        r.plain_colours,
        o.plain_colours,
        chrome,
        changed
    );
    number_row!(
        ui,
        "Pause between pasted lines (ms, 0 = off)",
        r.paste_delay_ms,
        o.paste_delay_ms,
        linecon_config::PASTE_DELAY_RANGE,
        chrome,
        changed
    );
    toggle_row!(
        ui,
        "Flag a tab when one of my words shows up out of sight",
        r.notify_words,
        o.notify_words,
        chrome,
        changed
    );
    toggle_row!(
        ui,
        "Also show a system notification for it",
        r.notify_system,
        o.notify_system,
        chrome,
        changed
    );
    toggle_row!(
        ui,
        "Highlight states and addresses",
        r.highlight_keywords,
        o.highlight_keywords,
        chrome,
        changed
    );
    if super::keyword_list::keyword_list(
        ui,
        &r.highlight_words,
        &mut o.highlight_words,
        palette,
        chrome,
    ) {
        changed = true;
    }
    changed
}

/// A text setting: what is set here, or the inherited value to start editing from.
fn text_row(
    ui: &mut Ui,
    label: &str,
    r: &linecon_config::Inherited<String>,
    o: &mut Option<String>,
    hint: &str,
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    let header = row_header(ui, label, r, o.is_some(), chrome);
    if header.clear {
        *o = None;
        changed = true;
    }
    let mut text = o.clone().unwrap_or_else(|| r.value.clone());
    if ui
        .add(
            TextEdit::singleline(&mut text)
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(header.label)
        .changed()
    {
        *o = Some(text);
        changed = true;
    }
    changed
}

/// What a click beside the log folder field asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LogFolderAction {
    Browse,
    Open,
}

/// Why a log folder will not work, if it will not. A folder that does not exist yet is fine:
/// it is created when the first log starts.
pub(super) fn log_folder_problem(dir: &std::path::Path) -> Option<String> {
    let mut at = dir;
    loop {
        match std::fs::metadata(at) {
            Ok(meta) if !meta.is_dir() => {
                return Some(format!("{} is not a folder.", at.display()));
            }
            Ok(_) => {
                return if can_write_here(at) {
                    None
                } else {
                    Some(format!("{} cannot be written to.", at.display()))
                };
            }
            Err(_) => match at.parent() {
                Some(up) if !up.as_os_str().is_empty() => at = up,
                _ => return None,
            },
        }
    }
}

/// Whether a file can be made in `dir`: tried for real, since permission bits, ACLs and
/// read-only mounts all decide, and the probe file is removed again.
fn can_write_here(dir: &std::path::Path) -> bool {
    let probe = dir.join(format!(".linecon-write-check-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(e) => {
            e.kind() != std::io::ErrorKind::PermissionDenied
                && e.kind() != std::io::ErrorKind::ReadOnlyFilesystem
        }
    }
}

/// What the background folder check has found so far.
#[derive(Default)]
struct ProbeShared {
    running: bool,
    done: Option<(String, Option<String>)>,
}

/// The folder check of one row: the shared slot the worker fills, and the last answer.
#[derive(Clone, Default)]
struct Probe {
    shared: std::sync::Arc<std::sync::Mutex<ProbeShared>>,
    answered: Option<(String, f64, Option<String>)>,
}

/// The answer of `check` for `shown`, run on a background thread. Checking touches the disk,
/// and a network path or a dead drive can take seconds to answer, so the window never waits
/// for it: until the answer arrives the last one is shown. One check runs at a time and the
/// next one asks about the newest path only. An answer is asked for again after ten seconds.
pub(super) fn cached_log_folder_problem(
    ctx: &egui::Context,
    id: egui::Id,
    shown: &str,
    check: impl Fn(&std::path::Path) -> Option<String> + Send + 'static,
) -> Option<String> {
    let now = ctx.input(|i| i.time);
    let mut probe = ctx.data(|d| d.get_temp::<Probe>(id)).unwrap_or_default();
    let spawn = {
        let mut shared = probe.shared.lock().unwrap();
        if let Some((path, result)) = shared.done.take() {
            probe.answered = Some((path, now, result));
        }
        let fresh = probe
            .answered
            .as_ref()
            .is_some_and(|(path, at, _)| path == shown && now - at < 10.0);
        let spawn = !fresh && !shared.running;
        shared.running |= spawn;
        spawn
    };
    if spawn {
        let shared = probe.shared.clone();
        let ctx = ctx.clone();
        let path = shown.to_string();
        std::thread::spawn(move || {
            let result = check(std::path::Path::new(&path));
            let mut shared = shared.lock().unwrap();
            shared.running = false;
            shared.done = Some((path, result));
            drop(shared);
            ctx.request_repaint();
        });
    }
    ctx.request_repaint_after(std::time::Duration::from_secs(10));
    let result = probe.answered.as_ref().and_then(|(_, _, r)| r.clone());
    ctx.data_mut(|d| d.insert_temp(id, probe));
    result
}

/// The log folder row: the path in use, a chooser and a way to open it.
fn log_folder_row(
    ui: &mut Ui,
    r: &Resolved,
    o: &mut Overrides,
    default_dir: &str,
    action: &mut Option<LogFolderAction>,
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    let header = row_header(ui, "Log folder", &r.log_dir, o.log_dir.is_some(), chrome);
    if header.clear {
        o.log_dir = None;
        changed = true;
    }
    let mut text = o.log_dir.clone().unwrap_or_else(|| r.log_dir.value.clone());
    if ui
        .add(
            TextEdit::singleline(&mut text)
                .hint_text(default_dir)
                .desired_width(ui.available_width()),
        )
        .labelled_by(header.label)
        .changed()
    {
        o.log_dir = Some(text.clone());
        changed = true;
    }
    flow_row(ui, |ui| {
        if ui.button("Browse...").clicked() {
            *action = Some(LogFolderAction::Browse);
        }
        if ui.button("Open").clicked() {
            *action = Some(LogFolderAction::Open);
        }
    });
    let shown = if text.is_empty() { default_dir } else { &text };
    // The whole path, wrapped, so a long one is never cut off by the field.
    ui.add(egui::Label::new(RichText::new(shown).size(12.0).weak()).wrap());
    let id = egui::Id::unique("linecon-log-folder-problem");
    // The answer comes and goes on its own. Without it the line's id is still taken, so the
    // rows below keep theirs, and the keyboard with them.
    match cached_log_folder_problem(ui.ctx(), id, shown, log_folder_problem) {
        Some(problem) => {
            ui.label(RichText::new(problem).size(12.0).color(chrome.danger));
        }
        None => ui.skip_ahead_auto_ids(1),
    }
    changed
}

fn logging_rows(
    ui: &mut Ui,
    r: &Resolved,
    o: &mut Overrides,
    default_dir: &str,
    action: &mut Option<LogFolderAction>,
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    toggle_row!(ui, "Session logging", r.logging, o.logging, chrome, changed);
    ui.label(
        RichText::new(
            "Starts a log with each connection. Log Session in the Session menu starts or \
             stops one on an open tab either way.",
        )
        .size(12.0)
        .color(chrome.muted),
    );
    changed |= log_folder_row(ui, r, o, default_dir, action, chrome);
    changed |= text_row(
        ui,
        "File name",
        &r.log_name,
        &mut o.log_name,
        linecon_config::DEFAULT_LOG_NAME,
        chrome,
    );
    ui.label(
        RichText::new(format!(
            "Example: {}",
            crate::session_log::example_log_name(&r.log_name.value)
        ))
        .size(12.0)
        .color(chrome.muted),
    );
    // One field and its meaning to a row where two do not fit side by side.
    let per_row = if ui.available_width() < 300.0 { 1 } else { 2 };
    egui::Grid::new("linecon-log-tokens")
        .num_columns(per_row * 2)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            for (n, (token, meaning)) in crate::session_log::FIELDS.iter().enumerate() {
                ui.label(RichText::new(*token).monospace().size(11.0));
                ui.label(RichText::new(*meaning).size(11.0).color(chrome.muted));
                if (n + 1) % per_row == 0 {
                    ui.end_row();
                }
            }
        });
    ui.label(
        RichText::new("%% a percent sign")
            .size(11.0)
            .color(chrome.muted),
    );
    toggle_row!(
        ui,
        "Add to a log with the same name",
        r.log_append,
        o.log_append,
        chrome,
        changed
    );
    toggle_row!(
        ui,
        "Raw: keep escape sequences",
        r.log_raw,
        o.log_raw,
        chrome,
        changed
    );
    changed |= text_row(
        ui,
        "Start of each line",
        &r.log_line_prefix,
        &mut o.log_line_prefix,
        "Nothing",
        chrome,
    );
    changed |= text_row(
        ui,
        "On connect",
        &r.log_on_connect,
        &mut o.log_on_connect,
        "Nothing, or for example: == %S (%H) %Y-%M-%D %h:%m:%s",
        chrome,
    );
    changed |= text_row(
        ui,
        "On disconnect",
        &r.log_on_disconnect,
        &mut o.log_on_disconnect,
        "Nothing",
        chrome,
    );
    let header = row_header(
        ui,
        "New file",
        &r.log_rotate,
        o.log_rotate.is_some(),
        chrome,
    );
    if header.clear {
        o.log_rotate = None;
        changed = true;
    }
    let rotate = o.log_rotate.unwrap_or(r.log_rotate.value);
    flow_row(ui, |ui| {
        for (value, text) in [
            (linecon_config::LogRotate::Never, "Never"),
            (linecon_config::LogRotate::Daily, "Each day"),
            (linecon_config::LogRotate::Hourly, "Each hour"),
        ] {
            if ui.selectable_label(rotate == value, text).clicked() && o.log_rotate != Some(value) {
                o.log_rotate = Some(value);
                changed = true;
            }
        }
    });
    number_row!(
        ui,
        "Also past this many MB (0: no limit)",
        r.log_max_mb,
        o.log_max_mb,
        0..=100_000,
        chrome,
        changed
    );
    changed
}

/// Saved SSH sessions as jump host suggestions: the label to show and the text to store.
pub(super) fn jump_host_choices(config: &Config) -> Vec<(String, String)> {
    fn walk(config: &Config, nodes: &[Node], out: &mut Vec<(String, String)>) {
        for node in nodes {
            match node {
                Node::Folder(folder) => walk(config, &folder.children, out),
                Node::Session(session) if session.target.protocol == Protocol::Ssh => {
                    let user = config
                        .resolve(session.id)
                        .and_then(|r| r.identity(config).map(|i| i.username.clone()))
                        .unwrap_or_default();
                    let value = linecon_engine::settings::JumpHost {
                        user,
                        host: session.target.host.clone(),
                        port: session.target.port.unwrap_or(22),
                    }
                    .to_string();
                    out.push((format!("{} ({value})", session.name), value));
                }
                Node::Session(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(config, &config.nodes, &mut out);
    out
}

fn ssh_rows(
    ui: &mut Ui,
    r: &Resolved,
    o: &mut Overrides,
    jump_choices: &[(String, String)],
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    toggle_row!(
        ui,
        "Legacy algorithms",
        r.legacy_algorithms,
        o.legacy_algorithms,
        chrome,
        changed
    );
    ui.label(
        RichText::new(
            "Old devices only offer ciphers and key exchanges that are now weak. This lets \
             linecon use them. Turn it on for a device that fails to connect with no common \
             algorithm.",
        )
        .size(12.0)
        .color(chrome.muted),
    );
    egui::CollapsingHeader::new(RichText::new("Algorithm order").size(13.0)).show(ui, |ui| {
        changed |= order_list(
            ui,
            "Ciphers",
            CIPHERS,
            &r.cipher_order,
            &mut o.cipher_order,
            chrome,
        );
        changed |= order_list(
            ui,
            "Key exchange",
            KEX,
            &r.kex_order,
            &mut o.kex_order,
            chrome,
        );
        changed |= order_list(
            ui,
            "Host keys",
            HOST_KEYS,
            &r.host_key_order,
            &mut o.host_key_order,
            chrome,
        );
    });

    let header = row_header(ui, "Jump host", &r.jump_host, o.jump_host.is_some(), chrome);
    if header.clear {
        o.jump_host = None;
        changed = true;
    }
    let mut jump = o
        .jump_host
        .clone()
        .unwrap_or_else(|| r.jump_host.value.clone());
    let field = ui.add(
        TextEdit::singleline(&mut jump)
            .hint_text("user@host:port")
            .desired_width(f32::INFINITY),
    );
    let field = field
        .labelled_by(header.label)
        .on_hover_text("Connect through this host first. User and port are optional.");
    if field.changed() {
        o.jump_host = Some(jump.clone());
        changed = true;
    }
    // The suggestions stay up while the field or one of them has focus (Tab goes from one to
    // the next), and for the click that takes the focus away.
    let open_id = field.id.with("jump-suggestions");
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
    if field.has_focus() {
        open = true;
    }
    // Shown or not, the list takes one id from the sheet. Without that the ids after it
    // change when it goes, and a control Tab has just reached loses the keyboard.
    if open {
        ui.scope(|ui| {
            let typed = jump.trim().to_lowercase();
            let mut picked = None;
            let mut on_suggestion = false;
            for (label, value) in jump_choices
                .iter()
                .filter(|(label, value)| {
                    *value != jump.trim()
                        && (typed.is_empty() || label.to_lowercase().contains(&typed))
                })
                .take(6)
            {
                let r = ui.selectable_label(false, label);
                on_suggestion |= r.has_focus();
                if r.clicked() {
                    picked = Some(value.clone());
                }
            }
            if let Some(value) = picked {
                jump = value;
                o.jump_host = Some(jump.clone());
                changed = true;
                // The picked row goes away: the keyboard goes back to the field.
                if on_suggestion {
                    field.request_focus();
                }
            }
            if !field.has_focus() && !on_suggestion && !ui.input(|i| i.pointer.any_down()) {
                open = false;
            }
        });
    } else {
        ui.skip_ahead_auto_ids(1);
    }
    ui.data_mut(|d| d.insert_temp(open_id, open));
    if let Err(e) = linecon_engine::settings::JumpHost::parse(&jump)
        .map(|_| ())
        .or_else(|e| {
            if jump.trim().is_empty() {
                Ok(())
            } else {
                Err(e)
            }
        })
    {
        ui.label(RichText::new(e).color(chrome.danger).size(12.0));
    }

    let header = row_header(
        ui,
        "Port forwards",
        &r.port_forwards,
        o.port_forwards.is_some(),
        chrome,
    );
    if header.clear {
        o.port_forwards = None;
        changed = true;
    }
    let mut forwards = o
        .port_forwards
        .clone()
        .unwrap_or_else(|| r.port_forwards.value.clone())
        .join("\n");
    if ui
        .add(
            TextEdit::multiline(&mut forwards)
                .hint_text("for example: L8080 intranet.example:80")
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(header.label)
        .changed()
    {
        // Blank lines stay while typing (Enter adds one); they are skipped when used.
        o.port_forwards = Some(
            forwards
                .split('\n')
                .map(|line| line.trim_end_matches('\r').to_string())
                .collect(),
        );
        changed = true;
    }
    ui.label(
        RichText::new(
            "One per line. L = local, R = remote, D = dynamic (SOCKS). \
             Example: L8080 intranet.example:80",
        )
        .size(12.0)
        .color(chrome.muted),
    );
    for line in forwards.lines().filter(|l| !l.trim().is_empty()) {
        if let Err(e) = linecon_engine::settings::PortForward::parse(line) {
            ui.label(RichText::new(e).color(chrome.danger).size(12.0));
        }
    }

    number_row!(
        ui,
        "Keepalive seconds",
        r.keepalive_secs,
        o.keepalive_secs,
        linecon_config::KEEPALIVE_RANGE,
        chrome,
        changed
    );

    changed
}

/// One list of prompt texts, one per line. A list with nothing in it matches nothing.
fn prompt_list_row(
    ui: &mut Ui,
    label: &str,
    r: &linecon_config::Inherited<Vec<String>>,
    o: &mut Option<Vec<String>>,
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    let header = row_header(ui, label, r, o.is_some(), chrome);
    if header.clear {
        *o = None;
        changed = true;
    }
    let mut text = o.clone().unwrap_or_else(|| r.value.clone()).join("\n");
    if ui
        .add(
            TextEdit::multiline(&mut text)
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(header.label)
        .changed()
    {
        // Blank lines stay while typing (Enter adds one); they are dropped when used.
        *o = Some(text.split('\n').map(str::to_string).collect());
        changed = true;
    }
    changed
}

/// Signing in to a telnet device by answering its prompts. Off unless asked for.
fn telnet_login_rows(ui: &mut Ui, r: &Resolved, o: &mut Overrides, chrome: &Chrome) -> bool {
    let mut changed = false;
    toggle_row!(
        ui,
        "Sign in automatically",
        r.telnet_auto_login,
        o.telnet_auto_login,
        chrome,
        changed
    );
    ui.label(
        RichText::new(
            "Sends the saved login's user name and password when the device asks for them. \
             The password goes out once, and only after its prompt shows up.",
        )
        .size(12.0)
        .color(chrome.muted),
    );
    if r.telnet_auto_login.value {
        changed |= prompt_list_row(
            ui,
            "User name prompts (one per line)",
            &r.telnet_user_prompts,
            &mut o.telnet_user_prompts,
            chrome,
        );
        changed |= prompt_list_row(
            ui,
            "Password prompts (one per line)",
            &r.telnet_password_prompts,
            &mut o.telnet_password_prompts,
            chrome,
        );
        number_row!(
            ui,
            "Seconds to wait for each prompt",
            r.telnet_login_timeout_secs,
            o.telnet_login_timeout_secs,
            linecon_config::TELNET_LOGIN_TIMEOUT_RANGE,
            chrome,
            changed
        );
    }
    changed
}

/// Reconnecting works for every protocol, so it sits in Connection for every target.
fn reconnect_row(ui: &mut Ui, r: &Resolved, o: &mut Overrides, chrome: &Chrome) -> bool {
    let mut changed = false;
    toggle_row!(
        ui,
        "Reconnect automatically",
        r.auto_reconnect,
        o.auto_reconnect,
        chrome,
        changed
    );
    changed
}

fn serial_rows(ui: &mut Ui, r: &Resolved, o: &mut Overrides, chrome: &Chrome) -> bool {
    let mut changed = false;
    {
        // What was typed in the baud box, and why it was refused.
        let state_id = ui.make_persistent_id("baud-typed");
        let forget_typed = |ui: &Ui| {
            ui.data_mut(|d| d.remove::<(String, Option<&'static str>)>(state_id));
        };
        let preset_label = ui.label(RichText::new("Console preset").size(13.0)).id;
        // The preset whose line settings are the ones in force, "Custom" when none is.
        let baud = o.serial_baud.unwrap_or(r.serial_baud.value);
        let data_bits = o.serial_data_bits.unwrap_or(r.serial_data_bits.value);
        let parity = o.serial_parity.unwrap_or(r.serial_parity.value);
        let stop = o
            .serial_stop_half_bits
            .unwrap_or(r.serial_stop_half_bits.value);
        let flow = o.serial_flow.unwrap_or(r.serial_flow.value);
        let current = crate::serial_ports::CONSOLE_PRESETS.iter().position(|p| {
            p.baud == baud
                && p.data_bits == data_bits
                && p.parity == parity
                && stop == 2
                && flow == FlowControl::None
        });
        let presets = &crate::serial_ports::CONSOLE_PRESETS;
        let labels: Vec<&str> = presets.iter().map(|p| p.label).collect();
        let available = ui.available_width();
        let (preset, picked) = pick_list(
            ui,
            "console-preset",
            |c| {
                c.selected_text(current.map_or("Custom", |i| presets[i].label))
                    .width(260.0_f32.min(available))
            },
            &labels,
            current,
        );
        if let Some(preset) = picked.map(|index| &presets[index]) {
            o.serial_baud = Some(preset.baud);
            o.serial_data_bits = Some(preset.data_bits);
            o.serial_parity = Some(preset.parity);
            o.serial_stop_half_bits = Some(2);
            o.serial_flow = Some(FlowControl::None);
            changed = true;
            forget_typed(ui);
        }
        preset.labelled_by(preset_label);
        let header = row_header(
            ui,
            "Baud rate",
            &r.serial_baud,
            o.serial_baud.is_some(),
            chrome,
        );
        if header.clear {
            o.serial_baud = None;
            changed = true;
            forget_typed(ui);
        }
        let baud = o.serial_baud.unwrap_or(r.serial_baud.value);
        // Typed, with the usual rates in a list beside it. What is stored is the same number.
        let (mut text, mut problem): (String, Option<&'static str>) = ui
            .data(|d| d.get_temp(state_id))
            .unwrap_or((baud.to_string(), None));
        flow_row(ui, |ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut text)
                    .id_salt("baud")
                    .desired_width(90.0),
            );
            edit.clone().labelled_by(header.label);
            if edit.changed() {
                problem = None;
            }
            if edit.lost_focus() {
                match parse_baud(&text) {
                    Ok(rate) => {
                        if rate != baud {
                            o.serial_baud = Some(rate);
                            changed = true;
                        }
                        text = rate.to_string();
                        problem = None;
                    }
                    Err(why) => problem = Some(why),
                }
            } else if !edit.has_focus() && problem.is_none() {
                text = baud.to_string();
            }
            let labels: Vec<String> = BAUD_PRESETS.iter().map(u32::to_string).collect();
            let at = BAUD_PRESETS.iter().position(|&preset| preset == baud);
            let (presets, picked) = pick_list(
                ui,
                "baud-presets",
                |c| c.selected_text("Common rates"),
                &labels,
                at,
            );
            if let Some(index) = picked {
                let preset = BAUD_PRESETS[index];
                if o.serial_baud != Some(preset) {
                    o.serial_baud = Some(preset);
                    text = preset.to_string();
                    problem = None;
                    changed = true;
                }
            }
            presets.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Common baud rates")
            });
            if let Some(why) = problem {
                ui.label(RichText::new(why).color(chrome.danger).small());
            }
        });
        ui.data_mut(|d| d.insert_temp(state_id, (text, problem)));
        let header = row_header(
            ui,
            "Data bits",
            &r.serial_data_bits,
            o.serial_data_bits.is_some(),
            chrome,
        );
        if header.clear {
            o.serial_data_bits = None;
            changed = true;
        }
        let data_bits = o.serial_data_bits.unwrap_or(r.serial_data_bits.value);
        flow_row(ui, |ui| {
            for value in 5u8..=8 {
                if ui
                    .selectable_label(data_bits == value, value.to_string())
                    .clicked()
                    && o.serial_data_bits != Some(value)
                {
                    o.serial_data_bits = Some(value);
                    changed = true;
                }
            }
        });
        let header = row_header(
            ui,
            "Stop bits",
            &r.serial_stop_half_bits,
            o.serial_stop_half_bits.is_some(),
            chrome,
        );
        if header.clear {
            o.serial_stop_half_bits = None;
            changed = true;
        }
        // Kept as half bits (2, 3, 4), the way the engine takes them.
        let stop = o
            .serial_stop_half_bits
            .unwrap_or(r.serial_stop_half_bits.value);
        flow_row(ui, |ui| {
            for (value, text) in [(2u8, "1"), (3, "1.5"), (4, "2")] {
                if ui.selectable_label(stop == value, text).clicked()
                    && o.serial_stop_half_bits != Some(value)
                {
                    o.serial_stop_half_bits = Some(value);
                    changed = true;
                }
            }
        });
        let header = row_header(
            ui,
            "Parity",
            &r.serial_parity,
            o.serial_parity.is_some(),
            chrome,
        );
        if header.clear {
            o.serial_parity = None;
            changed = true;
        }
        let parity = o.serial_parity.unwrap_or(r.serial_parity.value);
        flow_row(ui, |ui| {
            for (value, text) in [
                (Parity::None, "None"),
                (Parity::Odd, "Odd"),
                (Parity::Even, "Even"),
            ] {
                if ui.selectable_label(parity == value, text).clicked()
                    && o.serial_parity != Some(value)
                {
                    o.serial_parity = Some(value);
                    changed = true;
                }
            }
        });
        let header = row_header(
            ui,
            "Flow control",
            &r.serial_flow,
            o.serial_flow.is_some(),
            chrome,
        );
        if header.clear {
            o.serial_flow = None;
            changed = true;
        }
        let flow = o.serial_flow.unwrap_or(r.serial_flow.value);
        flow_row(ui, |ui| {
            for (value, text) in [
                (FlowControl::None, "None"),
                (FlowControl::XonXoff, "XON/XOFF"),
                (FlowControl::RtsCts, "RTS/CTS"),
            ] {
                if ui.selectable_label(flow == value, text).clicked()
                    && o.serial_flow != Some(value)
                {
                    o.serial_flow = Some(value);
                    changed = true;
                }
            }
        });
    }
    changed
}

/// A reorderable preference list. Order only: PuTTY always keeps every entry.
pub(super) fn order_list(
    ui: &mut Ui,
    label: &str,
    table: &'static [AlgorithmClass],
    resolved: &Inherited<Vec<String>>,
    over: &mut Option<Vec<String>>,
    chrome: &Chrome,
) -> bool {
    let mut changed = false;
    let header = row_header(ui, label, resolved, over.is_some(), chrome);
    if header.clear {
        *over = None;
        changed = true;
    }
    let mut list: Vec<String> = over.clone().unwrap_or_else(|| resolved.value.clone());
    for class in table {
        if !list.iter().any(|t| t == class.token) {
            list.push(class.token.to_string());
        }
    }
    let mut swap = None;
    for (index, token) in list.iter().enumerate() {
        ui.horizontal(|ui| {
            if ui.button("↑").clicked() && index > 0 {
                swap = Some((index, index - 1));
            }
            if ui.button("↓").clicked() && index + 1 < list.len() {
                swap = Some((index, index + 1));
            }
            let class = table.iter().find(|c| c.token == token);
            let color = if class.is_some_and(|c| c.legacy) {
                chrome.warning
            } else {
                chrome.text
            };
            ui.label(RichText::new(token).monospace().size(12.0).color(color))
                .on_hover_text(class.map(|c| c.wire_names.join("\n")).unwrap_or_default());
        });
    }
    if let Some((a, b)) = swap {
        list.swap(a, b);
        *over = Some(list);
        changed = true;
    }
    changed
}

/// Every folder with its path, for choosing one.
fn folder_choices(nodes: &[Node]) -> Vec<(Id, String)> {
    fn walk(nodes: &[Node], prefix: &str, out: &mut Vec<(Id, String)>) {
        for node in nodes {
            if let Node::Folder(folder) = node {
                let path = if prefix.is_empty() {
                    folder.name.clone()
                } else {
                    format!("{prefix} / {}", folder.name)
                };
                out.push((folder.id, path.clone()));
                walk(&folder.children, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, "", &mut out);
    out
}

pub(super) struct NewSessionDraft {
    pub(super) name: String,
    pub(super) target: Target,
    pub(super) parent: Option<Id>,
    /// The login it uses: `None` inherits from its folder, `Some(0)` asks each time.
    pub(super) login: Option<Id>,
    /// Logins made from this dialog, removed again if it is cancelled.
    pub(super) made_logins: Vec<Id>,
    /// Which window asked, since the dialog has to appear in that one.
    pub(super) in_manager: bool,
    pub(super) wants_focus: bool,
}

enum NewSessionOutcome {
    Save,
    SaveAndConnect,
    Cancel,
}

/// What gets the keyboard next in the list of imported colour schemes.
#[derive(PartialEq)]
pub(super) enum SchemeFocus {
    /// "Open themes folder", above the list.
    Folder,
    /// The field for a new name.
    Name,
    /// "Rename" on this scheme's row.
    Rename(String),
    /// "Remove" on this scheme's row.
    Remove(String),
    /// "Keep", in the question about a scheme that is in use.
    Keep,
}

/// The line of a saved secret in a login's form.
#[derive(PartialEq)]
pub(super) enum SecretLine {
    Password,
    KeyPassphrase,
}

/// Adds a control that takes over the keyboard from one that is gone, and gives it the keyboard
/// if `wanted`. The Enter that made the other one go is not for this one, so for as long as it
/// keeps the keyboard it was given, a held key and a quick second press do nothing to it.
/// `place` tells the control from others that can be given the keyboard.
fn add_with_focus(
    ui: &mut Ui,
    place: impl std::hash::Hash + std::fmt::Debug,
    wanted: bool,
    add: impl FnOnce(&mut Ui) -> egui::Response,
) -> egui::Response {
    let state = egui::Id::unique(("linecon-given-keyboard", place));
    let given: Option<egui::Id> = ui.data(|d| d.get_temp(state));
    let held = given.and_then(|id| {
        if ui.memory(|m| m.has_focus(id)) {
            Some(super::cards::hold_back_answer_keys(ui.ctx(), state, ""))
        } else {
            ui.data_mut(|d| d.remove::<egui::Id>(state));
            None
        }
    });
    let response = add(ui);
    drop(held);
    if wanted {
        response.request_focus();
        response.scroll_to_me(None);
        ui.data_mut(|d| d.insert_temp(state, response.id));
    }
    response
}

/// Remembers that a saved secret's control has the keyboard, and whether the secret was saved.
fn note_secret_keyboard(ui: &Ui, place: (&'static str, Id), saved: bool, control: &egui::Response) {
    if control.has_focus() {
        let state = egui::Id::unique(("linecon-secret-keyboard", place));
        ui.data_mut(|d| d.insert_temp(state, (control.id, saved)));
    }
}

/// Whether the control that has the keyboard is gone because the secret has been saved or
/// forgotten since. That can come a while after the button was pressed.
fn secret_changed_under_keyboard(ui: &Ui, place: (&'static str, Id), saved: bool) -> bool {
    let state = egui::Id::unique(("linecon-secret-keyboard", place));
    let last = ui.data_mut(|d| {
        let last = d.get_temp::<(egui::Id, bool)>(state);
        d.remove::<(egui::Id, bool)>(state);
        last
    });
    last.is_some_and(|(id, was)| was != saved && ui.memory(|m| m.has_focus(id)))
}

impl App {
    /// The sections the sheet offers for this target, in order: a session has SSH only
    /// when it is an SSH session and Serial only when it is a serial session (#299).
    /// Folders and global settings have both, since their values reach sessions of any
    /// protocol, and add Snippets. Only global settings has Logins.
    pub(super) fn sections_for(&self, target: InspectTarget) -> Vec<SettingsSection> {
        use SettingsSection::*;
        let session = match target {
            InspectTarget::Node(id) => self.config.session(id),
            InspectTarget::Root => None,
        };
        let mut sections = vec![Connection, Terminal, Logging];
        match session {
            Some(s) if s.target.protocol == Protocol::Ssh => sections.push(Ssh),
            Some(s) if s.target.protocol == Protocol::Serial => sections.push(Serial),
            Some(_) => {}
            None => {
                sections.extend([Ssh, Serial, Snippets]);
                if target == InspectTarget::Root {
                    sections.push(Logins);
                }
            }
        }
        sections
    }

    /// The folder's name, as the sidebar's rename sets it. The box may be emptied while
    /// typing, but a folder is never left without a name: the old one stays until there
    /// is a new one.
    fn folder_name_field(
        &mut self,
        ui: &mut Ui,
        id: Id,
        name_id: egui::Id,
        chrome: &Chrome,
    ) -> bool {
        let Some(Node::Folder(folder)) = self.config.find_mut(id) else {
            return false;
        };
        let draft_id = name_id.with("folder-draft");
        let editing = ui.memory(|m| m.has_focus(name_id));
        let mut draft = ui
            .data(|d| d.get_temp::<(Id, String)>(draft_id))
            .filter(|(of, _)| editing && *of == id)
            .map(|(_, text)| text)
            .unwrap_or_else(|| folder.name.clone());
        let label = ui
            .label(RichText::new("Name").size(12.0).color(chrome.muted))
            .id;
        let edited = ui
            .add(
                TextEdit::singleline(&mut draft)
                    .id(name_id)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(label)
            .changed();
        let mut changed = false;
        if edited && !draft.trim().is_empty() && draft != folder.name {
            folder.name = draft.clone();
            changed = true;
        }
        ui.data_mut(|d| d.insert_temp(draft_id, (id, draft)));
        changed
    }

    /// One section of the editor. Shows every setting's effective value and where it came
    /// from. Editing a value overrides it here; clearing it restores inheritance. Returns
    /// whether anything changed.
    pub(super) fn settings_body(
        &mut self,
        ui: &mut Ui,
        target: InspectTarget,
        resolved: &Resolved,
        is_session: bool,
        name_id: egui::Id,
        chrome: &Chrome,
    ) -> bool {
        let section = self.settings_section;
        ui.data_mut(|d| d.insert_temp(rows_untagged_id(), target == InspectTarget::Root));
        let theme_list = self.themes.clone();
        let palette = super::keyword_list::Palette::of(&self.theme_named(&resolved.theme.value));
        let jump_choices = jump_host_choices(&self.config);
        let default_log_dir = self.location.logs_dir().display().to_string();
        let mut folder_action = None;
        let mut changed = false;
        if section == SettingsSection::Connection {
            // A serial line sends no username or password, so it has no login (#360).
            let mut serial = false;
            let mut telnet = false;
            if let (InspectTarget::Node(id), true) = (target, is_session) {
                if let Some(Node::Session(session)) = self.config.find_mut(id) {
                    changed |= target_editor(
                        ui,
                        &mut session.name,
                        &mut session.target,
                        name_id,
                        Some(id),
                        chrome,
                    );
                    serial = session.target.protocol == Protocol::Serial;
                    telnet = matches!(
                        session.target.protocol,
                        Protocol::Telnet | Protocol::Telnets
                    );
                }
                ui.add_space(6.0);
                ui.separator();
            } else if let InspectTarget::Node(id) = target {
                changed |= self.folder_name_field(ui, id, name_id, chrome);
                ui.add_space(6.0);
                ui.separator();
            }
            if !serial {
                self.login_block(ui, target, resolved, chrome);
            }
            if target == InspectTarget::Root {
                ui.separator();
                changed |= ui
                    .checkbox(
                        &mut self.config.trust_new_host_keys,
                        "Always trust and remember new host keys",
                    )
                    .changed();
                ui.label(
                    RichText::new(
                        "Hosts seen for the first time connect without asking, and \
                         their fingerprint is shown in the terminal. A key that differs \
                         from a remembered one always asks.",
                    )
                    .color(chrome.muted),
                );
                ui.separator();
                if ui
                    .checkbox(&mut self.config.mcp_enabled, "Allow agent access")
                    .changed()
                {
                    changed = true;
                }
                ui.label(
                    RichText::new(
                        "Lets a local AI tool read or type in the panes you choose. Each pane \
                         starts with no access; give it from the command palette. Off by default.",
                    )
                    .color(chrome.muted),
                );
                if ui.button("Show the agent log").clicked() {
                    self.show_agent_log();
                }
                ui.separator();
                // Only builds that can update ask. Unanswered shows unticked, and
                // ticking or unticking answers the first run question.
                if self.update_key.is_some() {
                    let mut check = self.config.update_checks == Some(true);
                    if ui
                        .checkbox(&mut check, "Check for updates when linecon0 starts")
                        .changed()
                    {
                        self.config.update_checks = Some(check);
                        changed = true;
                    }
                    ui.label(
                        RichText::new(
                            "Asks GitHub for a new release. Nothing installs without you \
                             choosing to.",
                        )
                        .color(chrome.muted),
                    );
                    ui.separator();
                }
                // Stored the other way round, so an old file means "ask".
                let mut ask = !self.config.skip_close_confirm;
                if ui
                    .checkbox(&mut ask, "Ask before closing connected sessions")
                    .changed()
                {
                    self.config.skip_close_confirm = !ask;
                    changed = true;
                }
                ui.label(
                    RichText::new(
                        "Quitting, closing a tab and closing a pane ask first while a \
                         session is connected.",
                    )
                    .color(chrome.muted),
                );
                // The macOS menu bar is the system's, and F10 never opens it.
                if !cfg!(target_os = "macos") {
                    ui.separator();
                    changed |= ui
                        .checkbox(
                            &mut self.config.f10_to_device,
                            "Send F10 to the device instead of opening the menu bar",
                        )
                        .changed();
                    ui.label(
                        RichText::new(
                            "For programs on the device that use F10, such as htop and mc. \
                             Alt pressed on its own still opens the menu bar.",
                        )
                        .color(chrome.muted),
                    );
                }
                ui.separator();
                flow_row(ui, |ui| {
                    ui.label("Terminal bell");
                    changed |= ui
                        .radio_value(&mut self.config.bell, Bell::Visual, "Flash")
                        .changed();
                    changed |= ui
                        .radio_value(&mut self.config.bell, Bell::Off, "Off")
                        .changed();
                });
                changed |= ui
                    .checkbox(
                        &mut self.config.bell_sound,
                        "Also play the system alert sound",
                    )
                    .changed();
                ui.label(
                    RichText::new(
                        "With Flash, the pane flashes when the device rings the bell. A \
                         bell in a tab out of sight also marks the tab and asks the \
                         system for attention.",
                    )
                    .color(chrome.muted),
                );
            }
            let overrides = match target {
                InspectTarget::Root => Some(&mut self.config.settings),
                InspectTarget::Node(id) => self.config.overrides_mut(id),
            };
            if let Some(overrides) = overrides {
                if !serial {
                    ui.separator();
                }
                changed |= reconnect_row(ui, resolved, overrides, chrome);
                if telnet {
                    ui.separator();
                    changed |= telnet_login_rows(ui, resolved, overrides, chrome);
                }
            }
        } else if section == SettingsSection::Logins {
            self.identities_section(ui, chrome);
        } else if section == SettingsSection::Snippets {
            changed |= self.snippets_section(ui, target, chrome);
        } else {
            let root_terminal =
                target == InspectTarget::Root && section == SettingsSection::Terminal;
            if root_terminal {
                self.system_fonts(ui.ctx());
            }
            let missing = self.font_missing
                && self.installed_font.as_ref() == Some(&self.config.terminal_font);
            let (overrides, font) = match target {
                InspectTarget::Root => (
                    Some(&mut self.config.settings),
                    root_terminal.then(|| FontRow {
                        chosen: &mut self.config.terminal_font,
                        families: self.system_fonts.get().map(|f| f.families()),
                        missing,
                    }),
                ),
                InspectTarget::Node(id) => (self.config.overrides_mut(id), None),
            };
            if let Some(overrides) = overrides {
                // Keyed by target, so typed-but-unsaved text (a baud rate) stays with its session.
                changed |= ui
                    .push_id(target, |ui| {
                        settings_rows(
                            ui,
                            resolved,
                            overrides,
                            &theme_list,
                            &jump_choices,
                            section,
                            &default_log_dir,
                            &mut folder_action,
                            font,
                            &palette,
                            chrome,
                        )
                    })
                    .inner;
            }
            if target == InspectTarget::Root && section == SettingsSection::Terminal {
                changed |= self.imported_themes_section(ui, chrome);
            }
            if section == SettingsSection::Ssh {
                self.host_keys_section(ui, target, is_session, chrome);
            }
        }
        if section == SettingsSection::Terminal && target == InspectTarget::Root {
            // The look of the window itself. It is one setting for the whole app, so it has
            // no inherited value and no "x" to clear.
            ui.add_space(4.0);
            ui.label(RichText::new("Window appearance").size(13.0));
            flow_row(ui, |ui| {
                for (value, text) in [
                    (Appearance::Auto, "Follow theme"),
                    (Appearance::Light, "Light"),
                    (Appearance::Dark, "Dark"),
                ] {
                    if ui
                        .selectable_label(self.config.appearance == value, text)
                        .clicked()
                        && self.config.appearance != value
                    {
                        self.config.appearance = value;
                        changed = true;
                    }
                }
            });
        }
        // The New session dialog draws rows too, and they keep their tags.
        ui.data_mut(|d| d.remove::<bool>(rows_untagged_id()));
        match folder_action {
            Some(LogFolderAction::Browse) => self.browse_log_folder(ui.ctx(), target, resolved),
            Some(LogFolderAction::Open) => {
                let own = match target {
                    InspectTarget::Root => self.config.settings.log_dir.clone(),
                    InspectTarget::Node(id) => self
                        .config
                        .overrides_mut(id)
                        .and_then(|o| o.log_dir.clone()),
                };
                let dir = own.unwrap_or(resolved.log_dir.value.clone());
                let dir = if dir.is_empty() {
                    self.location.logs_dir()
                } else {
                    dir.into()
                };
                self.open_folder(dir);
            }
            None => {}
        }
        changed
    }

    /// The buttons on the rows can't take the keyboard while a scheme is being renamed or
    /// removed, so it waits for that.
    fn scheme_focus_waits(&self) -> bool {
        self.theme_change.is_some()
            && matches!(
                self.scheme_focus,
                Some(SchemeFocus::Rename(_) | SchemeFocus::Remove(_))
            )
    }

    /// Forgets which row was to get the keyboard once the user has gone on to something else.
    /// Called at the start of every frame of the settings, and while they are closed. The key
    /// press or click that started the change is from an earlier frame.
    pub(super) fn drop_stale_scheme_focus(&mut self, ctx: &egui::Context) {
        if self.scheme_focus.is_none() {
            return;
        }
        let elsewhere = self.inspector != Some(InspectTarget::Root);
        let moved_on = self.scheme_focus_waits()
            && (ctx.input(|i| i.pointer.any_pressed() || i.key_pressed(Key::Tab))
                || ctx.text_edit_focused());
        if elsewhere || moved_on {
            self.scheme_focus = None;
        }
    }

    /// The imported colour schemes, each with a Remove button, and a way to the themes folder.
    /// Built-in themes are not listed: they cannot be removed.
    fn imported_themes_section(&mut self, ui: &mut Ui, chrome: &Chrome) -> bool {
        let built_in: Vec<String> = crate::themes::builtin()
            .into_iter()
            .map(|t| t.name)
            .collect();
        let imported: Vec<String> = self
            .themes
            .iter()
            .map(|t| t.name.clone())
            .filter(|n| !built_in.contains(n))
            .collect();
        // A button pressed from the keyboard is gone in the next frame, so what takes its place
        // is given the keyboard then.
        let focus = if self.scheme_focus_waits() {
            None
        } else {
            self.scheme_focus.take()
        };
        ui.add_space(8.0);
        ui.separator();
        flow_row(ui, |ui| {
            ui.label(RichText::new("Imported colour schemes").strong());
            let wanted = focus == Some(SchemeFocus::Folder);
            let open = add_with_focus(ui, "themes folder", wanted, |ui| {
                ui.button("Open themes folder")
            });
            if open.clicked() {
                let dir = self.location.themes_dir();
                self.open_folder(dir);
            }
        });
        if imported.is_empty() {
            ui.label(
                RichText::new("None. Drop an .itermcolors or Windows Terminal .json file on the window to add one.")
                    .color(chrome.muted),
            );
        }
        if let Some(name) = self.pending_theme_removal.clone() {
            let (sessions, folders, global) = self.theme_users(&name);
            let mut used = Vec::new();
            if global {
                used.push("the global theme".to_string());
            }
            if sessions > 0 {
                used.push(super::transfer::counted(sessions, "session"));
            }
            if folders > 0 {
                used.push(super::transfer::counted(folders, "folder"));
            }
            ui.label(format!(
                "{name} is used by {}. They go back to their inherited theme, and the global theme to the default.",
                used.join(", ")
            ));
            ui.horizontal(|ui| {
                let idle = self.theme_change.is_none();
                let yes = ui.add_enabled(idle, egui::Button::new("Remove scheme"));
                if yes.clicked() {
                    self.remove_imported_theme(&name);
                    if yes.has_focus() {
                        self.scheme_focus = Some(self.focus_after_removing(&name));
                    }
                }
                let wanted = focus == Some(SchemeFocus::Keep);
                let keep = add_with_focus(ui, "keep scheme", wanted, |ui| ui.button("Keep"));
                if keep.clicked() {
                    self.pending_theme_removal = None;
                    if keep.has_focus() {
                        self.scheme_focus = Some(SchemeFocus::Remove(name.clone()));
                    }
                }
            });
        }
        let idle = self.theme_change.is_none();
        let mut remove = None;
        let mut rename = None;
        let mut save = None;
        for name in &imported {
            let editing = self
                .renaming_theme
                .as_ref()
                .is_some_and(|(old, _)| old == name);
            ui.horizontal(|ui| {
                if editing {
                    let mut cancel = false;
                    if let Some((_, typed)) = self.renaming_theme.as_mut() {
                        let wanted = focus == Some(SchemeFocus::Name);
                        let field = add_with_focus(ui, "scheme name", wanted, |ui| {
                            ui.add(
                                TextEdit::singleline(typed)
                                    .desired_width(180.0)
                                    .hint_text("New name"),
                            )
                        });
                        field.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::TextInput,
                                true,
                                format!("New name for {name}"),
                            )
                        });
                        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        let save_name = ui.add_enabled(idle, egui::Button::new("Save name"));
                        if save_name.clicked() || (enter && idle) {
                            let keyboard = enter || save_name.has_focus();
                            save = Some((name.clone(), typed.clone(), keyboard));
                        }
                        let button = ui.button("Cancel");
                        cancel = button.clicked();
                        if cancel && button.has_focus() {
                            self.scheme_focus = Some(SchemeFocus::Rename(name.clone()));
                        }
                    }
                    if cancel {
                        self.renaming_theme = None;
                    }
                } else {
                    ui.label(name);
                    if let Some((_, change)) = self.theme_change.as_ref().filter(|(n, _)| n == name)
                    {
                        ui.label(RichText::new(change.under_way()).color(chrome.muted));
                        return;
                    }
                    let wanted = matches!(&focus, Some(SchemeFocus::Rename(n)) if n == name);
                    let button = add_with_focus(ui, ("rename scheme", name), wanted, |ui| {
                        ui.add_enabled(idle, egui::Button::new("Rename"))
                    });
                    if button.clicked() {
                        rename = Some((name.clone(), button.has_focus()));
                    }
                    let wanted = matches!(&focus, Some(SchemeFocus::Remove(n)) if n == name);
                    let button = add_with_focus(ui, ("remove scheme", name), wanted, |ui| {
                        ui.add_enabled(idle, egui::Button::new("Remove"))
                    });
                    if button.clicked() {
                        remove = Some((name.clone(), button.has_focus()));
                    }
                }
            });
        }
        if let Some((name, keyboard)) = rename {
            self.renaming_theme = Some((name.clone(), name));
            if keyboard {
                self.scheme_focus = Some(SchemeFocus::Name);
            }
        }
        if let Some((old, new, keyboard)) = save {
            self.rename_imported_theme(&old, &new);
            if keyboard {
                // A name that was refused leaves the scheme under its old one.
                let kept = self.themes.iter().any(|t| t.name == old);
                let name = if kept { old } else { new.trim().to_string() };
                self.scheme_focus = Some(SchemeFocus::Rename(name));
            }
        }
        if let Some((name, keyboard)) = remove {
            let focus = if self.theme_users(&name) == (0, 0, false) {
                self.remove_imported_theme(&name);
                self.focus_after_removing(&name)
            } else {
                self.pending_theme_removal = Some(name);
                SchemeFocus::Keep
            };
            if keyboard {
                self.scheme_focus = Some(focus);
            }
        }
        if self.scheme_focus.is_some() && self.theme_change.is_none() {
            ui.ctx().request_repaint();
        }
        false
    }

    /// Where the keyboard goes once the scheme `name` was asked to go. Its row is still there
    /// until the file is gone, and `finish_theme_removal` moves the keyboard on then.
    fn focus_after_removing(&self, name: &str) -> SchemeFocus {
        if self.themes.iter().any(|t| t.name == name) {
            SchemeFocus::Remove(name.to_string())
        } else {
            SchemeFocus::Folder
        }
    }

    /// Asks for a new session. Nothing exists until it is saved.
    pub(super) fn new_session_dialog(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        // Out of `self` while it is drawn, so the login form below can borrow `self`.
        let Some(mut draft) = self.new_session.take() else {
            return;
        };
        let draft = &mut draft;
        let name_id = egui::Id::unique("linecon-new-session-name");
        let folders = folder_choices(&self.config.nodes);
        let mut outcome = None;
        // While the question about a typed password is over the dialog, keys are its.
        let asking = matches!(
            self.unsaved_password_ask,
            Some((_, AfterPasswordAnswer::SaveNewSession { .. }))
        );
        // Read first: the modal takes Escape for itself. A list that is open gets it instead.
        let list_open = egui::Popup::is_any_open(ctx);
        let cancel_key = !asking && !list_open && ctx.input(|i| i.key_pressed(Key::Escape));
        // Enter on a button means that button, and in an open list means its choice.
        let in_a_field = ctx
            .memory(|m| m.focused())
            .is_some_and(|id| TextEdit::load_state(ctx, id).is_some());
        let enter = !asking && in_a_field && !list_open && ctx.input(|i| i.key_pressed(Key::Enter));
        let screen_height = ctx.content_rect().height();
        super::overlays::window_dialog(ctx, egui::Id::unique("linecon-new-session")).show(
            ctx,
            |ui| {
                ui.set_width(420.0);
                ui.label(RichText::new("New session").size(16.0));
                ui.add_space(6.0);
                // The form scrolls in a short window; the buttons below stay on screen.
                let form_height = (screen_height - 220.0).max(80.0);
                egui::ScrollArea::vertical()
                    .max_height(form_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        target_editor(
                            ui,
                            &mut draft.name,
                            &mut draft.target,
                            name_id,
                            None,
                            chrome,
                        );
                        let saved_in = draft
                            .parent
                            .and_then(|id| folders.iter().find(|(f, _)| *f == id))
                            .map_or("Top level", |(_, path)| path.as_str())
                            .to_string();
                        let folder_label = ui
                            .label(RichText::new("Folder").size(12.0).color(chrome.muted))
                            .id;
                        let parents: Vec<Option<Id>> = std::iter::once(None)
                            .chain(folders.iter().map(|(id, _)| Some(*id)))
                            .collect();
                        let labels: Vec<&str> = std::iter::once("Top level")
                            .chain(folders.iter().map(|(_, path)| path.as_str()))
                            .collect();
                        let at = parents.iter().position(|p| *p == draft.parent);
                        let width = ui.available_width() - 8.0;
                        let (combo, picked) = pick_list(
                            ui,
                            "new-session-folder",
                            |c| c.selected_text(saved_in).width(width),
                            &labels,
                            at,
                        );
                        if let Some(index) = picked {
                            draft.parent = parents[index];
                        }
                        combo.labelled_by(folder_label);
                        ui.add_space(4.0);
                        self.new_session_login(ui, draft, chrome);
                        super::sheet::follow_focus(ui, "new session");
                    });
                ui.add_space(12.0);
                let ready = match draft.target.protocol {
                    Protocol::Serial => !draft.target.line.trim().is_empty(),
                    _ => !draft.target.host.trim().is_empty(),
                };
                ui.horizontal(|ui| {
                    if ui.add_enabled(ready, egui::Button::new("Save")).clicked() {
                        outcome = Some(NewSessionOutcome::Save);
                    }
                    // Enter took the keyboard from the field, and what is missing is the host.
                    if enter && !ready {
                        ui.memory_mut(|m| m.request_focus(name_id.with("host")));
                    }
                    // The main button, and so what Enter does: a new session is made to be used.
                    let connect = ui.add_enabled(ready, chrome.main_button("Save and Connect"));
                    crate::style::mark_main(ui, &connect);
                    if connect.clicked() || (ready && enter) {
                        outcome = Some(NewSessionOutcome::SaveAndConnect);
                    }
                    if ui.button("Cancel").clicked() || cancel_key {
                        outcome = Some(NewSessionOutcome::Cancel);
                    }
                });
                if draft.wants_focus {
                    draft.wants_focus = false;
                    ui.memory_mut(|m| m.request_focus(name_id));
                }
            },
        );
        let draft = std::mem::replace(
            draft,
            NewSessionDraft {
                name: String::new(),
                target: Target::default(),
                parent: None,
                login: None,
                made_logins: Vec::new(),
                in_manager: false,
                wants_focus: false,
            },
        );
        match outcome {
            None => self.new_session = Some(draft),
            Some(NewSessionOutcome::Cancel) => {
                for id in draft.made_logins {
                    self.forget_login(id);
                }
            }
            Some(choice) => {
                let connect = matches!(choice, NewSessionOutcome::SaveAndConnect);
                // Only a login made here has a password box in this dialog, and a serial
                // session signs in to nothing.
                let unsaved = draft.login.filter(|id| {
                    draft.target.protocol != Protocol::Serial
                        && draft.made_logins.contains(id)
                        && self.password_drafts.get(id).is_some_and(|p| !p.is_empty())
                });
                self.new_session = Some(draft);
                match unsaved {
                    Some(id) => {
                        let then = AfterPasswordAnswer::SaveNewSession { connect };
                        self.unsaved_password_ask = Some((id, then));
                        ctx.request_repaint();
                    }
                    None => self.save_new_session(connect),
                }
            }
        }
        if asking {
            self.unsaved_password_overlay(ctx, chrome);
        }
    }

    /// Adds the session the New session dialog holds, and closes the dialog.
    fn save_new_session(&mut self, connect: bool) {
        let Some(draft) = self.new_session.take() else {
            return;
        };
        // A serial line logs in to nothing, whatever was picked before the protocol.
        let login = draft
            .login
            .filter(|_| draft.target.protocol != Protocol::Serial);
        // Logins made here and then not chosen are not wanted either.
        for id in &draft.made_logins {
            if login != Some(*id) {
                self.forget_login(*id);
            }
        }
        let folders = folder_choices(&self.config.nodes);
        let name = draft.name.trim();
        let name = if !name.is_empty() {
            name.to_string()
        } else if draft.target.protocol == Protocol::Serial {
            draft.target.line.clone()
        } else {
            draft.target.host.clone()
        };
        if let Some(id) = self.config.add_session(draft.parent, &name, draft.target) {
            if let Some(o) = self.config.overrides_mut(id) {
                o.identity = login;
            }
            self.reveal_in_tree(id);
            self.dirty = true;
            self.save_if_needed();
            if self.save_error.is_none() && self.can_save() {
                let place = draft
                    .parent
                    .and_then(|id| folders.iter().find(|(f, _)| *f == id))
                    .map_or("the top level", |(_, path)| path.as_str());
                self.info = Some(format!("Saved {name} to {place}."));
            }
            if connect {
                self.open_saved(id);
            }
        }
    }

    /// Selects a row, opening the folders around it, and brings it into view.
    pub(super) fn reveal_in_tree(&mut self, id: Id) {
        let folders: Vec<Id> = self
            .config
            .ancestors(id)
            .map(|path| path.iter().map(|f| f.id).collect())
            .unwrap_or_default();
        for folder in folders {
            if let Some(Node::Folder(folder)) = self.config.find_mut(folder) {
                folder.collapsed = false;
            }
        }
        self.selected_node = Some(id);
        self.scroll_to_node = Some(id);
    }

    /// Saved commands on a folder or at the root.
    pub(super) fn snippets_section(
        &mut self,
        ui: &mut Ui,
        target: InspectTarget,
        chrome: &Chrome,
    ) -> bool {
        let list = match target {
            InspectTarget::Root => Some(&mut self.config.snippets),
            InspectTarget::Node(id) => match self.config.find_mut(id) {
                Some(Node::Folder(folder)) => Some(&mut folder.snippets),
                _ => None,
            },
        };
        let Some(list) = list else { return false };
        let mut changed = false;
        let palette = if cfg!(target_os = "macos") {
            "⌘P"
        } else {
            "Ctrl+Shift+P"
        };
        let mut added = None;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("New").clicked() {
                added = Some(list.len());
                list.push(Snippet {
                    name: "New snippet".to_string(),
                    text: String::new(),
                });
                changed = true;
            }
            let help = if list.is_empty() {
                format!(
                    "A snippet is a command you run often, such as `show version`. Run \
                     one from the command palette ({palette}) by typing `run`."
                )
            } else {
                "Each line is sent as a command, with Enter after each.".to_string()
            };
            ui.add(egui::Label::new(RichText::new(help).size(12.0).color(chrome.muted)).wrap());
        });
        // A snippet just deleted can be brought back for a few seconds.
        let waiting = Duration::from_secs(8);
        if let Some(gone) = &self.removed_snippet {
            let left = waiting.saturating_sub(gone.at.elapsed());
            if left.is_zero() || gone.target != target {
                self.removed_snippet = None;
            } else {
                ui.ctx().request_repaint_after(left);
                let mut undo = false;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Deleted \"{}\".", gone.snippet.name))
                            .size(12.0)
                            .color(chrome.muted),
                    );
                    undo = ui.button("Undo").clicked();
                });
                if undo {
                    if let Some(gone) = self.removed_snippet.take() {
                        list.insert(gone.index.min(list.len()), gone.snippet);
                        self.snippet_moves += 1;
                        changed = true;
                    }
                }
            }
        }
        let mut remove = None;
        let moves = self.snippet_moves;
        for (index, snippet) in list.iter_mut().enumerate() {
            // Not from the layout: the "Deleted" line comes and goes above these boxes.
            let id = |part| egui::Id::unique(("snippet box", target, moves, index, part));
            ui.push_id(("snippet", index), |ui| {
                if index > 0 {
                    ui.add_space(4.0);
                    ui.separator();
                }
                let label = ui
                    .label(RichText::new("Name").size(12.0).color(chrome.muted))
                    .id;
                ui.horizontal(|ui| {
                    let delete = ui
                        .add(egui::Button::new(RichText::new("×").color(chrome.muted)).frame(false))
                        .on_hover_text("Delete snippet");
                    if delete.hovered() {
                        ui.painter().rect_filled(
                            delete.rect,
                            3.0,
                            chrome.danger.gamma_multiply(0.25),
                        );
                    }
                    if delete.clicked() {
                        remove = Some(index);
                    }
                    let response = ui
                        .add(
                            TextEdit::singleline(&mut snippet.name)
                                .id(id("name"))
                                .desired_width(f32::INFINITY),
                        )
                        .labelled_by(label);
                    changed |= response.changed();
                    if added == Some(index) {
                        // A new snippet is where the typing goes: scrolled to, name selected.
                        let len = snippet.name.chars().count();
                        let mut state = egui::text_edit::TextEditState::load(ui.ctx(), response.id)
                            .unwrap_or_default();
                        state.cursor.set_char_range(Some(CCursorRange::two(
                            CCursor::new(0),
                            CCursor::new(len),
                        )));
                        state.store(ui.ctx(), response.id);
                        response.request_focus();
                        response.scroll_to_me(None);
                    }
                });
                let label = ui
                    .label(RichText::new("Command").size(12.0).color(chrome.muted))
                    .id;
                changed |= ui
                    .add(
                        TextEdit::multiline(&mut snippet.text)
                            .id(id("command"))
                            .font(egui::TextStyle::Monospace)
                            .hint_text("show version")
                            .desired_rows(1)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label)
                    .changed();
            });
        }
        if let Some(index) = remove {
            let snippet = list.remove(index);
            self.snippet_moves += 1;
            self.removed_snippet = Some(RemovedSnippet {
                target,
                index,
                snippet,
                at: Instant::now(),
            });
            changed = true;
        }
        changed
    }

    /// The login used here: pick one, make one, and edit it in place.
    pub(super) fn login_block(
        &mut self,
        ui: &mut Ui,
        target: InspectTarget,
        resolved: &Resolved,
        chrome: &Chrome,
    ) {
        // Folders and the global settings keep the block: SSH sessions inherit from them.
        let protocol = match target {
            InspectTarget::Node(id) => self.config.session(id).map(|s| s.target.protocol),
            InspectTarget::Root => None,
        };
        // A serial line sends no username, key or password. A login stored on the
        // session stays in the file; it is only not shown.
        if protocol == Some(Protocol::Serial) {
            return;
        }
        let overridden = match target {
            InspectTarget::Root => self.config.settings.identity,
            InspectTarget::Node(id) => self.config.overrides_mut(id).and_then(|o| o.identity),
        };
        let header = row_header(
            ui,
            "Login",
            &resolved.identity,
            overridden.is_some(),
            chrome,
        );
        if matches!(protocol, Some(Protocol::Telnet | Protocol::Telnets))
            && resolved.telnet_auto_login.value
        {
            ui.label(RichText::new(LOGIN_TELNET_AUTO).color(chrome.muted));
        } else if protocol.is_some_and(|p| p != Protocol::Ssh) {
            ui.label(RichText::new(LOGIN_JUMP_ONLY).color(chrome.muted));
        }
        let mut new_choice = header.clear.then_some(None);
        let current = overridden.unwrap_or(resolved.identity.value);
        let names: Vec<(Id, String)> = self
            .config
            .identities
            .iter()
            .map(|i| (i.id, i.name.clone()))
            .collect();
        const NONE_LABEL: &str = "None: ask each time";
        let selected = names
            .iter()
            .find(|(id, _)| *id == current)
            .map_or(NONE_LABEL, |(_, n)| n.as_str());
        flow_row(ui, |ui| {
            let available = ui.available_width();
            // Id 0 is no login, which also stops one being inherited.
            let ids: Vec<Id> = std::iter::once(0)
                .chain(names.iter().map(|(id, _)| *id))
                .collect();
            let labels: Vec<&str> = std::iter::once(NONE_LABEL)
                .chain(names.iter().map(|(_, n)| n.as_str()))
                .collect();
            let at = ids.iter().position(|id| *id == current);
            let (combo, picked) = pick_list(
                ui,
                "login",
                |c| c.selected_text(selected).width(190.0_f32.min(available)),
                &labels,
                at,
            );
            if let Some(index) = picked {
                new_choice = Some(Some(ids[index]));
            }
            combo.labelled_by(header.label);
            if ui.button("Add login").clicked() {
                let id = self.make_login();
                new_choice = Some(Some(id));
            }
        });
        if let Some(choice) = new_choice {
            let slot = match target {
                InspectTarget::Root => Some(&mut self.config.settings),
                InspectTarget::Node(id) => self.config.overrides_mut(id),
            };
            if let Some(o) = slot {
                o.identity = choice;
            }
            self.prune_blank_logins(choice.filter(|id| *id != 0));
            self.dirty = true;
            return;
        }
        if self.config.identity(current).is_some() {
            Frame::new()
                .fill(chrome.raised)
                .corner_radius(8)
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    self.identity_form(ui, current, chrome);
                    ui.label(
                        RichText::new("Changes apply everywhere this login is used.")
                            .size(12.0)
                            .color(chrome.muted),
                    );
                });
        }
    }

    /// The new session dialog's login: inherit, ask each time, a saved one, or a new one.
    fn new_session_login(&mut self, ui: &mut Ui, draft: &mut NewSessionDraft, chrome: &Chrome) {
        if draft.target.protocol == Protocol::Serial {
            return;
        }
        let inherited = draft
            .parent
            .and_then(|p| self.config.resolve(p))
            .unwrap_or_else(|| self.config.resolve_root())
            .identity
            .value;
        let name_of = |id: Id| {
            self.config
                .identity(id)
                .map(|i| i.name.clone())
                .filter(|n| !n.is_empty())
        };
        const ASK: &str = "None: ask each time";
        let inherit_label = match name_of(inherited) {
            Some(name) if draft.parent.is_some() => format!("From its folder: {name}"),
            Some(name) => format!("From global settings: {name}"),
            None => "Inherited: ask each time".to_string(),
        };
        let selected = match draft.login {
            None => inherit_label.clone(),
            Some(0) => ASK.to_string(),
            Some(id) => name_of(id).unwrap_or_else(|| "(unnamed)".to_string()),
        };
        let names: Vec<(Id, String)> = self
            .config
            .identities
            .iter()
            .map(|i| (i.id, i.name.clone()))
            .collect();
        let label = ui
            .label(RichText::new("Login").size(12.0).color(chrome.muted))
            .id;
        if draft.target.protocol != Protocol::Ssh {
            ui.label(RichText::new(LOGIN_JUMP_ONLY).color(chrome.muted));
        }
        ui.horizontal(|ui| {
            let logins: Vec<Option<Id>> = [None, Some(0)]
                .into_iter()
                .chain(names.iter().map(|(id, _)| Some(*id)))
                .collect();
            let labels: Vec<&str> = [inherit_label.as_str(), ASK]
                .into_iter()
                .chain(names.iter().map(|(_, n)| n.as_str()))
                .collect();
            let at = logins.iter().position(|l| *l == draft.login);
            let width = ui.available_width() - 100.0;
            let (combo, picked) = pick_list(
                ui,
                "new-session-login",
                |c| c.selected_text(selected).width(width),
                &labels,
                at,
            );
            if let Some(index) = picked {
                draft.login = logins[index];
            }
            combo.labelled_by(label);
            if ui.button("Add login").clicked() {
                let id = self.config.add_identity("New login", "");
                draft.made_logins.push(id);
                draft.login = Some(id);
                self.focus_new_login = Some(id);
                self.dirty = true;
            }
        });
        if let Some(id) = draft.login.filter(|id| draft.made_logins.contains(id)) {
            Frame::new()
                .fill(chrome.raised)
                .corner_radius(8)
                .inner_margin(Margin::same(10))
                .show(ui, |ui| self.identity_form(ui, id, chrome));
        }
    }

    /// Opens the system file chooser for a login's key file, starting in `~/.ssh`.
    fn ask_key_file(&mut self, id: Id, current: &str) {
        if self.key_pick.is_some() {
            return;
        }
        let _ = current;
        #[cfg(test)]
        if let Some(path) = self.chosen_key_file_for_test.take() {
            self.key_picked = Some((id, path.to_string_lossy().into_owned()));
        }
        #[cfg(not(test))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = self.frame_ctx.clone();
            let current = current.to_string();
            std::thread::spawn(move || {
                // Looked up here because a drive that has stopped answering can hold it up.
                let start = std::path::Path::new(&current)
                    .parent()
                    .filter(|p| !current.is_empty() && p.is_dir())
                    .map(|p| p.to_path_buf())
                    .or_else(|| {
                        directories::BaseDirs::new()
                            .map(|d| d.home_dir().join(".ssh"))
                            .filter(|p| p.is_dir())
                    });
                let mut dialog = rfd::FileDialog::new().set_title("Key file");
                if let Some(start) = start {
                    dialog = dialog.set_directory(&start);
                }
                if let Some(path) = dialog.pick_file() {
                    let _ = tx.send(path);
                }
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
            self.key_pick = Some((id, rx));
        }
    }

    /// Puts the picked key file into its login once the chooser has answered.
    pub(super) fn take_picked_key_file(&mut self, ctx: &egui::Context) {
        let Some((id, rx)) = &self.key_pick else {
            return;
        };
        let id = *id;
        match rx.try_recv() {
            Ok(path) => {
                self.key_pick = None;
                self.key_picked = Some((id, path.to_string_lossy().into_owned()));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.key_pick = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
    }

    /// Makes a login from the settings sheet, dropping any blank one made before it.
    fn make_login(&mut self) -> Id {
        let id = self.config.add_identity("New login", "");
        self.prune_blank_logins(Some(id));
        self.fresh_logins.push(id);
        self.focus_new_login = Some(id);
        self.dirty = true;
        id
    }

    /// Drops logins made from the settings sheet that are still empty, except `keep`. A session
    /// that was pointed at one goes back to inheriting.
    pub(super) fn prune_blank_logins(&mut self, keep: Option<Id>) {
        let made = std::mem::take(&mut self.fresh_logins);
        for id in made {
            let blank = self
                .config
                .identity(id)
                .is_some_and(|i| i.is_blank() && !self.secrets.saving(&i.secret_key()));
            if Some(id) == keep {
                self.fresh_logins.push(id);
            } else if blank {
                self.config.remove_identity(id);
                self.password_drafts.remove(&id);
                self.dirty = true;
            }
        }
    }

    /// Removes a login and any password or key passphrase saved for it. Where saved passwords
    /// must stay as they are, only the login itself goes.
    fn forget_login(&mut self, id: Id) {
        if let Some(identity) = self.config.identity(id).cloned() {
            let (password, passphrase) =
                (identity.secret_key(), identity.key_passphrase_secret_key());
            if identity.has_password || self.secrets.saving(&password) {
                self.drop_secret(password);
            }
            if identity.has_key_passphrase || self.secrets.saving(&passphrase) {
                self.drop_secret(passphrase);
                crate::key_passphrases::forget(&identity.key_file);
            }
        }
        self.password_drafts.remove(&id);
        self.config.remove_identity(id);
        self.dirty = true;
    }

    pub(super) fn identity_form(&mut self, ui: &mut Ui, id: Id, chrome: &Chrome) {
        let Some(identity) = self.config.identity(id).cloned() else {
            return;
        };
        ui.push_id(("identity-form", id), |ui| {
            let mut edited = identity.clone();
            let read_only = self.passwords_read_only().is_some();
            let field = |ui: &mut Ui, label: &str, value: &mut String, hint: &str| {
                let label = ui
                    .label(RichText::new(label).size(12.0).color(chrome.muted))
                    .id;
                ui.add(
                    TextEdit::singleline(value)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(label)
            };
            let name = field(
                ui,
                "Name in linecon",
                &mut edited.name,
                "Shown in the login list",
            );
            let username = field(ui, "Username", &mut edited.username, "Sent to the device");
            if self.focus_new_login == Some(id) {
                self.focus_new_login = None;
                username.request_focus();
            }
            let mut changed = username.changed();
            // A new login takes its name from the username until it has its own.
            if changed && (identity.name == "New login" || identity.name == identity.username) {
                edited.name = edited.username.clone();
            }
            changed |= name.changed();
            if let Some((_, path)) = self.key_picked.take_if(|(pid, _)| *pid == id) {
                edited.key_file = path;
                changed = true;
            }
            let key_label = ui
                .label(
                    RichText::new("Key file (.ppk or OpenSSH)")
                        .size(12.0)
                        .color(chrome.muted),
                )
                .id;
            flow_row(ui, |ui| {
                let browse = ui.button("Browse…");
                changed |= ui
                    .add(
                        TextEdit::singleline(&mut edited.key_file)
                            .hint_text("None")
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(key_label)
                    .changed();
                if browse.clicked() {
                    self.ask_key_file(id, &edited.key_file);
                }
            });
            if !edited.key_file.trim().is_empty() {
                // The answer comes later, so its line is kept free. Otherwise the buttons below
                // would move as somebody goes to click one.
                let problem = self.key_checks.problem(&edited.key_file, ui.ctx());
                ui.label(RichText::new(problem.unwrap_or_default()).color(chrome.warning));
            } else {
                // Without the line its id is still taken, so the rows below keep theirs,
                // and the keyboard with them.
                ui.skip_ahead_auto_ids(1);
            }
            // A saved secret's line changes once it is saved or forgotten, so what is there by then
            // gets the keyboard. A question about the vault's passphrase comes first.
            let focus = if self.unlock.is_none() {
                self.secret_focus.take_if(|(login, _)| *login == id)
            } else {
                None
            };
            let focus = focus.map(|(_, line)| line);
            let key_place = ("passphrase", id);
            let key_gone =
                secret_changed_under_keyboard(ui, key_place, identity.has_key_passphrase);
            let password_place = ("password", id);
            let password_changed =
                secret_changed_under_keyboard(ui, password_place, identity.has_password);
            let mut forget_key = false;
            if identity.has_key_passphrase {
                ui.horizontal(|ui| {
                    let location = self.vault.lock().unwrap().location();
                    ui.label(
                        RichText::new(format!("Key passphrase saved in {location}"))
                            .color(chrome.success),
                    );
                    let wanted = focus == Some(SecretLine::KeyPassphrase);
                    let button = add_with_focus(ui, ("forget passphrase", id), wanted, |ui| {
                        ui.button("Forget passphrase")
                    });
                    note_secret_keyboard(ui, key_place, true, &button);
                    forget_key = button.clicked();
                    if forget_key && button.has_focus() {
                        self.secret_focus = Some((id, SecretLine::KeyPassphrase));
                    }
                });
            } else {
                ui.skip_ahead_auto_ids(1);
            }
            // The passphrase's line goes with it, and this is the next thing below.
            let wanted = (key_gone || focus == Some(SecretLine::KeyPassphrase))
                && !identity.has_key_passphrase;
            let agent = add_with_focus(ui, ("agent", id), wanted, |ui| {
                ui.checkbox(&mut edited.use_agent, "Use SSH agent")
            });
            changed |= agent.changed();
            let label = ui
                .label(RichText::new("Password").size(12.0).color(chrome.muted))
                .id;
            let mut forget = false;
            if identity.has_password {
                ui.horizontal(|ui| {
                    let location = self.vault.lock().unwrap().location();
                    ui.label(RichText::new(format!("Saved in {location}")).color(chrome.success));
                    let wanted = password_changed || focus == Some(SecretLine::Password);
                    let button = add_with_focus(ui, ("forget password", id), wanted, |ui| {
                        ui.button("Forget")
                    });
                    note_secret_keyboard(ui, password_place, true, &button);
                    forget = button.clicked();
                    if forget && button.has_focus() {
                        self.secret_focus = Some((id, SecretLine::Password));
                    }
                });
            } else {
                let draft = self.password_drafts.entry(id).or_default();
                let wanted = password_changed || focus == Some(SecretLine::Password);
                let response = add_with_focus(ui, ("password", id), wanted, |ui| {
                    ui.add(
                        TextEdit::singleline(&mut **draft)
                            .password(true)
                            .hint_text("Not saved: ask each time")
                            .desired_width(f32::INFINITY),
                    )
                })
                .labelled_by(label);
                note_secret_keyboard(ui, password_place, false, &response);
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let can_save = !draft.is_empty();
                let mut save = egui::Button::new("Save password");
                if can_save {
                    save = save.fill(chrome.accent);
                }
                let pressed = ui.horizontal(|ui| {
                    let button = ui.add_enabled(can_save, save);
                    let pressed = button.clicked();
                    if pressed && button.has_focus() {
                        self.secret_focus = Some((id, SecretLine::Password));
                    }
                    if can_save {
                        ui.label(RichText::new("Not saved yet").color(chrome.warning));
                    }
                    pressed
                });
                if enter && can_save {
                    self.secret_focus = Some((id, SecretLine::Password));
                }
                if pressed.inner || (enter && can_save) {
                    if let Some(password) = self.password_drafts.remove(&id) {
                        self.save_password(id, password, None);
                    }
                }
            }
            // The unlock question asks for a frame itself when it closes.
            if self.unlock.is_none() && self.secret_focus.as_ref().is_some_and(|(l, _)| *l == id) {
                ui.ctx().request_repaint();
            }
            if forget && read_only {
                self.forget_secret(ThenForget::Password(id));
            } else if forget {
                if self.vault.lock().unwrap().is_locked() {
                    self.unlock = Some(Unlock {
                        then_forget: Some(ThenForget::Password(id)),
                        ..Unlock::because(
                            "The passphrase is needed to remove this saved password.",
                            "Skip leaves the password saved.",
                        )
                    });
                } else {
                    self.drop_secret(identity.secret_key());
                    edited.has_password = false;
                    changed = true;
                }
            }
            if forget_key && read_only {
                self.forget_secret(ThenForget::KeyPassphrase(id));
            } else if forget_key {
                // The copy in memory needs no unlock to go.
                crate::key_passphrases::forget(&identity.key_file);
                if self.vault.lock().unwrap().is_locked() {
                    self.unlock = Some(Unlock {
                        then_forget: Some(ThenForget::KeyPassphrase(id)),
                        ..Unlock::because(
                            "The passphrase is needed to remove this saved key passphrase.",
                            "Skip leaves the key passphrase saved.",
                        )
                    });
                } else {
                    self.drop_secret(identity.key_passphrase_secret_key());
                    crate::key_passphrases::forget(&identity.key_file);
                    edited.has_key_passphrase = false;
                    changed = true;
                }
            }
            // A saved passphrase belongs to the key file it opened, so a new key file
            // drops it. While locked it is removed once saved passwords are unlocked.
            if edited.key_file != identity.key_file && identity.has_key_passphrase {
                self.drop_secret(identity.key_passphrase_secret_key());
                edited.has_key_passphrase = false;
            }
            if changed {
                // Saving a password above may have changed these flags.
                let current = self.config.identity(id);
                let saved = current.is_some_and(|i| i.has_password);
                let saved_key = current.is_some_and(|i| i.has_key_passphrase);
                edited.has_password = edited.has_password && (saved || forget);
                edited.has_key_passphrase = edited.has_key_passphrase && saved_key;
                if let Some(slot) = self.config.identity_mut(id) {
                    *slot = edited;
                }
                self.dirty = true;
            }
        });
    }

    /// Every login, shown under global settings.
    pub(super) fn identities_section(&mut self, ui: &mut Ui, chrome: &Chrome) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("All logins").size(13.0));
            ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                if ui.button("New").clicked() {
                    self.make_login();
                }
            });
        });
        let ids: Vec<Id> = self.config.identities.iter().map(|i| i.id).collect();
        for id in ids {
            let Some(identity) = self.config.identity(id).cloned() else {
                continue;
            };
            let header = self.login_summary(&identity);
            egui::CollapsingHeader::new(header)
                .id_salt(("identity", id))
                .show(ui, |ui| {
                    self.identity_form(ui, id, chrome);
                    if ui
                        .button(RichText::new("Delete login").color(chrome.danger))
                        .clicked()
                    {
                        let (sessions, folders) = self.config.login_use(id);
                        let in_use =
                            sessions + folders > 0 || self.config.settings.identity == Some(id);
                        if in_use || identity.has_password || identity.has_key_passphrase {
                            self.delete_login_ask = Some(id);
                        } else {
                            self.delete_login(id);
                        }
                    }
                });
        }
    }

    /// One line to tell a login from another without opening it: the name, the username, what
    /// is saved and how many sessions use it.
    fn login_summary(&self, identity: &linecon_config::Identity) -> String {
        let mut parts = vec![if identity.name.is_empty() {
            "(unnamed)".to_string()
        } else {
            identity.name.clone()
        }];
        if !identity.username.is_empty() {
            parts.push(identity.username.clone());
        }
        if identity.has_password {
            parts.push("password saved".to_string());
        }
        if !identity.key_file.is_empty() {
            parts.push("key file".to_string());
        }
        if identity.use_agent {
            parts.push("SSH agent".to_string());
        }
        let (sessions, folders) = self.config.login_use(identity.id);
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut users = Vec::new();
        if sessions > 0 {
            users.push(plural(sessions, "session", "sessions"));
        }
        if folders > 0 {
            users.push(plural(folders, "folder", "folders"));
        }
        if self.config.settings.identity == Some(identity.id) {
            users.push("the default".to_string());
        }
        parts.push(if users.is_empty() {
            "not used".to_string()
        } else {
            format!("used by {}", users.join(" and "))
        });
        parts.join(" \u{b7} ")
    }

    /// Removes a login and its saved password, once the vault is open to remove it from.
    pub(super) fn delete_login(&mut self, id: Id) {
        let Some(identity) = self.config.identity(id).cloned() else {
            return;
        };
        let saving = self.secrets.saving(&identity.secret_key())
            || self.secrets.saving(&identity.key_passphrase_secret_key());
        if (identity.has_password || identity.has_key_passphrase || saving)
            && self.passwords_read_only().is_none()
            && self.vault.lock().unwrap().is_locked()
        {
            self.error =
                Some("Unlock saved passwords first, so this one is not left behind.".to_string());
            return;
        }
        self.forget_login(id);
    }

    /// The remembered keys, read again every couple of seconds while shown. They are read away
    /// from the window, as the disk can be slow to answer: `None` until it has answered once.
    fn remembered_keys(&mut self) -> Option<Vec<linecon_engine::hostkeys::RememberedKey>> {
        use std::sync::mpsc::TryRecvError;
        match self.host_key_read.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(list)) => {
                self.host_key_list = Some(list);
                self.host_key_read = None;
                self.host_key_read_at = Some(Instant::now());
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.host_key_read = None;
                self.host_key_read_at = Some(Instant::now());
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
        let fresh = self
            .host_key_read_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
        if let (Some(store), None, false) = (&self.known_hosts, &self.host_key_read, fresh) {
            let (tx, rx) = std::sync::mpsc::channel();
            let (store, ctx) = (store.clone(), self.frame_ctx.clone());
            self.host_key_read = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(store.entries());
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
        }
        self.host_key_list.clone()
    }

    /// The host keys remembered from earlier connections: every one in the global SSH
    /// settings, and the one for its own host in a session's.
    fn host_keys_section(
        &mut self,
        ui: &mut Ui,
        target: InspectTarget,
        is_session: bool,
        chrome: &Chrome,
    ) {
        let own = match target {
            InspectTarget::Node(id) if is_session => match self.config.session(id) {
                Some(session) if !session.target.host.trim().is_empty() => Some((
                    session.target.host.trim().to_string(),
                    i32::from(
                        session
                            .target
                            .port
                            .unwrap_or(session.target.protocol.default_port()),
                    ),
                )),
                _ => return,
            },
            InspectTarget::Root => None,
            InspectTarget::Node(_) => return,
        };
        let Some(path) = self.known_hosts.as_ref().map(|s| s.path().to_path_buf()) else {
            return;
        };
        let read = self.remembered_keys();
        ui.separator();
        ui.label(RichText::new("Remembered host keys").size(13.0));
        // Until it has answered, it would be wrong to say that there are none.
        let reading = read.is_none();
        if reading {
            ui.label(RichText::new("Reading the known hosts file.").color(chrome.muted));
        }
        let keys = read.unwrap_or_default();
        let row = |ui: &mut Ui, key: &linecon_engine::hostkeys::RememberedKey| {
            ui.label(format!("{}:{}", key.host, key.port));
            let fingerprint = key
                .fingerprint()
                .unwrap_or_else(|| "fingerprint unknown".to_string());
            ui.label(
                RichText::new(format!("{} {fingerprint}", type_label(&key.key_type)))
                    .monospace()
                    .color(chrome.muted),
            );
        };
        let mut forget = None;
        if let Some((host, port)) = own {
            let mine: Vec<_> = keys
                .iter()
                .filter(|k| k.port == port && k.host.eq_ignore_ascii_case(&host))
                .collect();
            if mine.is_empty() && !reading {
                ui.label(
                    RichText::new(format!(
                        "No host key is remembered for {host}:{port}. The next connection \
                         shows its fingerprint and asks."
                    ))
                    .color(chrome.muted),
                );
            }
            for key in mine {
                row(ui, key);
                if ui.button("Forget host key").clicked() {
                    forget = Some(key.clone());
                }
            }
        } else {
            flow_row(ui, |ui| {
                let kept = RichText::new(format!("Kept in {}", path.display())).color(chrome.muted);
                // The path wraps, so a long one is read whole.
                ui.add(egui::Label::new(kept).wrap());
                if ui.button("Show in folder").clicked() {
                    self.reveal_selecting(&path);
                }
            });
            let search = ui.add(
                TextEdit::singleline(&mut self.host_key_search)
                    .id(egui::Id::unique("linecon-host-key-search"))
                    .hint_text("Search host keys")
                    .desired_width(f32::INFINITY),
            );
            ui.ctx()
                .accesskit_node_builder(search.id, |node| node.set_label("Search host keys"));
            let needle = self.host_key_search.trim().to_lowercase();
            let shown: Vec<_> = keys
                .iter()
                .filter(|k| {
                    needle.is_empty()
                        || [
                            format!("{}:{}", k.host, k.port).as_str(),
                            type_label(&k.key_type),
                            k.type_name(),
                        ]
                        .iter()
                        .any(|text| text.to_lowercase().contains(&needle))
                })
                .collect();
            if keys.is_empty() && !reading {
                ui.label(RichText::new("No host keys are remembered yet.").color(chrome.muted));
            } else if shown.is_empty() && !reading {
                ui.label(RichText::new("No remembered host matches.").color(chrome.muted));
            }
            for key in shown {
                ui.push_id((&key.host, key.port, &key.key_type), |ui| {
                    ui.add_space(4.0);
                    row(ui, key);
                    if ui.button("Forget").clicked() {
                        forget = Some(key.clone());
                    }
                });
            }
        }
        if forget.is_some() {
            self.forget_key_ask = forget;
        }
    }

    /// The question before a remembered host key is forgotten.
    pub(super) fn forget_key_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(key) = self.forget_key_ask.clone() else {
            return;
        };
        let cancel_key = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut confirmed = false;
        let mut cancelled = cancel_key;
        super::overlays::window_dialog(ctx, egui::Id::unique("linecon-forget-host-key")).show(
            ctx,
            |ui| {
                ui.set_width(380.0);
                ui.label(
                    RichText::new(format!(
                        "Forget the host key for {}:{}?",
                        key.host, key.port
                    ))
                    .size(15.0),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "The next connection shows the host's fingerprint and asks before \
                     trusting it, even when new host keys are trusted without asking.",
                    )
                    .color(chrome.muted),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let go = egui::Button::new(RichText::new("Forget key").color(chrome.danger));
                    confirmed = ui.add(go).clicked();
                    let cancel = ui.button("Cancel");
                    if ui.memory(|m| m.focused().is_none()) {
                        cancel.request_focus();
                    }
                    cancelled |= cancel.clicked();
                });
            },
        );
        if confirmed {
            self.forget_key_ask = None;
            // The button that asked goes away once the key is forgotten, so the keyboard goes
            // to the section list, as it does for any control that is no longer there.
            self.sheet_focus = self.sheet_focus.map(|_| egui::Id::NULL);
            let Some(store) = self.known_hosts.clone() else {
                return;
            };
            self.start_forget(store, key);
        } else if cancelled {
            self.forget_key_ask = None;
        }
    }

    /// Forgets `key` away from the window: it can wait for a lock other copies of linecon
    /// share.
    fn start_forget(
        &mut self,
        store: Arc<linecon_engine::hostkeys::KnownHostsFile>,
        key: linecon_engine::hostkeys::RememberedKey,
    ) {
        if self.forgetting.iter().any(|(k, _)| *k == key) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.frame_ctx.clone();
        self.forgetting.push((key.clone(), rx));
        std::thread::spawn(move || {
            let _ = tx.send(store.forget(&key));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// Says that a host key could not be saved. The connection it is for goes on without a word.
    pub(super) fn poll_unsaved_host_key(&mut self) {
        if let Some(notice) = self.known_hosts.as_ref().and_then(|s| s.take_notice()) {
            self.error = Some(notice);
        }
    }

    /// Says what became of each forget that has finished.
    pub(super) fn poll_forgets(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;
        for (key, rx) in std::mem::take(&mut self.forgetting) {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(200));
                    self.forgetting.push((key, rx));
                    continue;
                }
                Err(TryRecvError::Disconnected) => {
                    Err(std::io::Error::other("it stopped before it was done"))
                }
            };
            // A read still under way can have begun before the forget.
            self.host_key_read = None;
            self.host_key_read_at = None;
            match result {
                Ok(true) => {
                    if let Some(list) = &mut self.host_key_list {
                        list.retain(|k| *k != key);
                    }
                    self.info = Some(format!(
                        "Forgot the host key for {}:{}.",
                        key.host, key.port
                    ))
                }
                Ok(false) => {
                    self.info = Some(format!(
                        "The key for {}:{} changed since it was shown, so it was kept. \
                         Look at the list again.",
                        key.host, key.port
                    ))
                }
                Err(e) => {
                    self.error = Some(format!(
                        "Could not forget the host key for {}:{}: {e}",
                        key.host, key.port
                    ))
                }
            }
        }
    }

    /// Gives forgets still under way a moment to finish before linecon quits, so that a key
    /// the user no longer trusts is not left behind.
    pub(super) fn finish_forgets(&mut self, deadline: Instant) {
        let end = deadline.min(Instant::now() + Duration::from_secs(2));
        for (key, rx) in self.forgetting.drain(..) {
            let left = end.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => eprintln!(
                    "linecon: could not forget the host key for {}:{}: {e}",
                    key.host, key.port
                ),
                Err(_) => eprintln!(
                    "linecon: quit before the host key for {}:{} was forgotten",
                    key.host, key.port
                ),
            }
        }
    }

    /// The question before a login that is in use, or has a saved password, is removed.
    pub(super) fn delete_login_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(id) = self.delete_login_ask else {
            return;
        };
        let Some(identity) = self.config.identity(id).cloned() else {
            self.delete_login_ask = None;
            return;
        };
        let (sessions, folders) = self.config.login_use(id);
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut users = Vec::new();
        if sessions > 0 {
            users.push(plural(sessions, "session", "sessions"));
        }
        if folders > 0 {
            users.push(plural(folders, "folder", "folders"));
        }
        let mut text = String::new();
        if !users.is_empty() {
            let verb = if sessions + folders == 1 {
                "uses"
            } else {
                "use"
            };
            text = format!(
                "{} {verb} it and will ask for a login next time.",
                users.join(" and ")
            );
        }
        if self.config.settings.identity == Some(id) {
            text.push_str(" It is also the default login.");
        }
        match (identity.has_password, identity.has_key_passphrase) {
            (true, true) => {
                text.push_str(" Its saved password and saved key passphrase are removed too.")
            }
            (true, false) => text.push_str(" Its saved password is removed too."),
            (false, true) => text.push_str(" Its saved key passphrase is removed too."),
            (false, false) => {}
        }
        let cancel_key = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut confirmed = false;
        let mut cancelled = cancel_key;
        super::overlays::window_dialog(ctx, egui::Id::unique("linecon-delete-login")).show(
            ctx,
            |ui| {
                ui.set_width(360.0);
                ui.label(
                    RichText::new(format!("Delete the login \"{}\"?", identity.name)).size(15.0),
                );
                ui.add_space(4.0);
                ui.label(RichText::new(text.trim()).color(chrome.muted));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let go = egui::Button::new(RichText::new("Delete").color(chrome.danger));
                    confirmed = ui.add(go).clicked();
                    let cancel = ui.button("Cancel");
                    if ui.memory(|m| m.focused().is_none()) {
                        cancel.request_focus();
                    }
                    cancelled |= cancel.clicked();
                });
            },
        );
        if confirmed {
            self.delete_login_ask = None;
            self.delete_login(id);
        } else if cancelled {
            self.delete_login_ask = None;
        }
    }
}

impl App {
    /// The question before the settings sheet closes, or New session saves, with a typed
    /// password that was never saved. Save stores it, Don't save drops it, Cancel goes back.
    pub(super) fn unsaved_password_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some((id, then)) = self.unsaved_password_ask else {
            return;
        };
        let Some(identity) = self.config.identity(id).cloned() else {
            self.unsaved_password_ask = None;
            return;
        };
        let mut save = false;
        let mut drop_it = false;
        let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let dialog = egui::Id::unique("linecon-unsaved-password");
        // The Enter that brought the question up, or a held or doubled one, is no answer.
        let _held_back = super::cards::hold_back_answer_keys(ctx, dialog, &format!("{id:?}"));
        super::overlays::window_dialog(ctx, dialog).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(
                RichText::new(format!("Save the password for \"{}\"?", identity.name)).size(15.0),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("You typed it but did not press Save password.").color(chrome.muted),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let go = egui::Button::new("Save").fill(chrome.accent);
                let go = ui.add(go);
                if ui.memory(|m| m.focused().is_none()) {
                    go.request_focus();
                }
                save = go.clicked();
                drop_it = ui.button("Don't save").clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        if save || drop_it {
            self.unsaved_password_ask = None;
            if let Some(password) = self.password_drafts.remove(&id) {
                if save {
                    self.save_password(id, password, None);
                }
            }
            match then {
                // Asks again if another login has a typed password, else closes.
                AfterPasswordAnswer::CloseSheet(connect) => self.request_close_sheet(ctx, connect),
                AfterPasswordAnswer::SaveNewSession { connect } => self.save_new_session(connect),
            }
        } else if cancel {
            self.unsaved_password_ask = None;
        }
    }
}

#[cfg(test)]
mod combo_height_tests {
    use super::combo_height;

    /// Whatever the room, the list ends on a whole row.
    #[test]
    fn a_list_always_ends_on_a_whole_row() {
        let (pitch, spacing) = (32.0, 6.0);
        for room in [0.0, 50.0, 100.0, 199.0, 200.0, 233.0, 480.0, 1000.0] {
            let h = combo_height(room, pitch, spacing);
            let rows = (h + spacing) / pitch;
            assert!(
                (rows - rows.round()).abs() < 1e-4,
                "room {room}: {rows} rows"
            );
            assert!(rows >= 3.0);
            assert!(room < 3.0 * pitch || h <= room, "room {room}: height {h}");
        }
    }
}

#[cfg(test)]
mod baud_tests {
    use super::*;

    #[test]
    fn the_baud_presets_include_the_slow_and_fast_rates() {
        for rate in [300, 460800, 921600] {
            assert!(BAUD_PRESETS.contains(&rate));
        }
        assert_eq!(parse_baud(" 9600 "), Ok(9600));
        assert!(parse_baud("0").is_err());
        assert!(parse_baud("-5").is_err());
    }
}

#[cfg(test)]
mod combo_entry_tests {
    use super::fit_middle;

    fn width(s: &str) -> f32 {
        s.chars().count() as f32
    }

    #[test]
    fn a_short_entry_is_left_alone() {
        assert_eq!(fit_middle("Top level", 20.0, width), "Top level");
    }

    #[test]
    fn a_long_path_keeps_its_start_and_its_last_name() {
        let path = "Customers / Northwind Traders / Plant 2 / Building C";
        let cut = fit_middle(path, 24.0, width);
        assert!(width(&cut) <= 24.0, "{cut}");
        assert!(cut.contains("..."), "{cut}");
        assert!(cut.starts_with("Cus"), "{cut}");
        assert!(cut.ends_with("Building C"), "{cut}");
    }
}
