//! The session tree.

use super::*;
use crate::style::scrolling_menu;

pub(super) enum TreeAction {
    Select(Id),
    /// Ctrl or Command: adds a row to the selection, or takes it out.
    Mark(Id),
    /// Shift: everything from the selected row to this one.
    MarkTo(Id),
    Open(Id),
    /// Opens every session directly in a folder, asking first when there are many.
    ConnectAll(Id),
    /// The answer to that question was yes.
    ConnectAllNow(Id),
    Toggle(Id),
    Inspect(Id),
    StartRename(Id, String),
    FinishRename(Id, String),
    NewSession(Option<Id>),
    NewFolder(Option<Id>),
    AskDelete(Id),
    Delete(Id),
    Export(Id, bool),
    Move(Id, Option<Id>),
    /// Moves the row, or every marked row with it, into a folder at a place in it.
    MoveAt(Id, Option<Id>, usize),
    /// Puts the rows of a folder, or the top level, in name order.
    SortByName(Option<Id>),
    /// Alt+Up or Alt+Down: one place along among the rows beside it.
    Nudge(Id, isize),
    /// A row has the keyboard, so Alt and the arrows move it rather than the panes.
    RowFocused,
    /// Copies the row, or every marked row with it.
    Copy(Id),
    /// Pastes copied rows into this row's folder. With text, it came from the keyboard, and
    /// only counts while the clipboard still holds what the copy put there.
    Paste(Id, Option<String>),
    Duplicate(Id),
    /// Pastes copied rows at the top level.
    PasteTopLevel,
    /// The File menu's import of an SSH config.
    ImportSshConfig,
    /// Any other command, from a button in the sidebar.
    Run(Command),
    /// A navigation key on a focused row, and the id the rows are made under.
    Key(Id, Key, egui::Id),
    /// Puts the keyboard on this row, or on the selected one, in the tree made under this id.
    TakeKeyboard(egui::Id, Option<Id>),
    /// The question just asked was asked from the keyboard.
    AskedByKey,
}

/// The keys a focused row answers to. egui would otherwise move focus with the arrows by
/// position, which knows nothing of folders.
const TREE_KEYS: [Key; 8] = [
    Key::ArrowUp,
    Key::ArrowDown,
    Key::ArrowLeft,
    Key::ArrowRight,
    Key::Home,
    Key::End,
    Key::F2,
    Key::Delete,
];

fn row_id(base: egui::Id, id: Id) -> egui::Id {
    base.with(("tree-row", id))
}

/// The rows as shown, top to bottom: each with its parent and, for a folder, whether it is
/// open.
fn visible_rows(nodes: &[Node], parent: Option<Id>, out: &mut Vec<(Id, Option<Id>, Option<bool>)>) {
    for node in nodes {
        match node {
            Node::Folder(folder) => {
                out.push((folder.id, parent, Some(!folder.collapsed)));
                if !folder.collapsed {
                    visible_rows(&folder.children, Some(folder.id), out);
                }
            }
            Node::Session(session) => out.push((session.id, parent, None)),
        }
    }
}

/// The marked rows from top to bottom as the tree lists them, whatever order they were
/// clicked in. `inside` also takes marked rows within a marked folder.
fn in_list_order(nodes: &[Node], marked: &[Id], inside: bool, out: &mut Vec<Id>) {
    for node in nodes {
        let id = match node {
            Node::Folder(folder) => folder.id,
            Node::Session(session) => session.id,
        };
        let taken = marked.contains(&id);
        if taken {
            out.push(id);
        }
        if let Node::Folder(folder) = node {
            if inside || !taken {
                in_list_order(&folder.children, marked, inside, out);
            }
        }
    }
}

/// A row's name on one line, ended with "…" when it is wider than `room`.
fn row_name_job(
    name: &str,
    font: FontId,
    color: egui::Color32,
    room: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_string(), font, color);
    job.wrap.max_width = room.max(12.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    job
}

/// Whether laying the name out dropped some of it (the layout ends it with "…").
fn name_is_cut(galley: &egui::Galley) -> bool {
    galley.elided
}

/// A row menu opened from the keyboard: the row, where the menu sits, and its first item
/// once that has taken the keyboard.
#[derive(Clone, Copy)]
struct KeyMenu {
    row: Id,
    at: egui::Pos2,
    first: Option<egui::Id>,
}

/// Where the "···" settings button sits in a row.
fn settings_button_rect(row: Rect) -> Rect {
    Rect::from_center_size(row.right_center() - vec2(16.0, 0.0), vec2(34.0, 24.0))
}

/// Where a session's protocol tag ends (it is right-aligned there). The button's
/// width is always kept free, so the tag does not move when the button appears.
fn tag_anchor(row: Rect) -> egui::Pos2 {
    pos2(settings_button_rect(row).left() - 4.0, row.center().y)
}

/// What a session row needs to say where it connects: the login and serial speed it
/// inherits from the folders above it, and whether there is room to print it.
#[derive(Clone, Copy)]
pub(super) struct RowInfo<'a> {
    pub identity: Option<Id>,
    pub baud: Option<u32>,
    pub user_of: &'a dyn Fn(Id) -> Option<String>,
    /// True in the manager window, where the address is printed in the row.
    pub wide: bool,
    /// The folder these rows are in, `None` at the top level.
    pub parent: Option<Id>,
    /// True beneath a row being dragged, which cannot take a drop.
    pub in_dragged: bool,
    /// The one row Tab stops on, worked out only on a frame where Tab is pressed. The tree
    /// is a single stop: the arrows move inside it, and the next Tab leaves it.
    pub tab_stop: Option<Id>,
}

/// Where a dragged row would land on the row it is over.
#[derive(Clone, Copy, PartialEq, Debug)]
enum DropAt {
    Before,
    After,
    /// Into the folder, at the end.
    Into,
    /// Into the open folder, as its first row.
    First,
}

fn drop_at(rect: Rect, y: f32, is_folder: bool, open_folder: bool) -> DropAt {
    let t = (y - rect.top()) / rect.height().max(1.0);
    if !is_folder {
        return if t < 0.5 {
            DropAt::Before
        } else {
            DropAt::After
        };
    }
    if t < 0.25 {
        DropAt::Before
    } else if t > 0.75 {
        if open_folder {
            DropAt::First
        } else {
            DropAt::After
        }
    } else {
        DropAt::Into
    }
}

/// What the ghost beside the pointer says: the row's name, or how many go with it.
pub(super) fn ghost_text(names: &[String], all_sessions: bool) -> String {
    match names {
        [one] => one.clone(),
        _ if all_sessions => format!("{} sessions", names.len()),
        _ => format!("{} items", names.len()),
    }
}

/// Where a session connects, such as `admin@10.0.0.1`, `10.0.0.9:2003` or
/// `/dev/ttyUSB0 9600`. The port shows only when it is not the protocol's default.
pub(super) fn target_text(target: &Target, user: Option<&str>, baud: u32) -> String {
    if target.protocol == Protocol::Serial {
        return format!("{} {baud}", target.line);
    }
    let mut text = String::new();
    if let Some(user) = user.filter(|u| !u.is_empty() && target.protocol == Protocol::Ssh) {
        text.push_str(user);
        text.push('@');
    }
    text.push_str(&target.host);
    if let Some(port) = target.port.filter(|p| *p != target.protocol.default_port()) {
        text.push_str(&format!(":{port}"));
    }
    text
}

/// Where the sidebar keeps how each open session is doing, for the rows to read.
fn states_key() -> egui::Id {
    egui::Id::unique("linecon-sidebar-states")
}

/// Where the sidebar keeps which sessions have a transfer going, for the rows to read.
fn transfers_key() -> egui::Id {
    egui::Id::unique("linecon-sidebar-transfers")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn tree_rows(
    ui: &mut Ui,
    nodes: &[Node],
    depth: usize,
    chrome: &Chrome,
    selected: Option<Id>,
    marked: &[Id],
    // With several rows marked: how many rows an action takes, and how many are sessions.
    multi: Option<(usize, usize)>,
    can_paste: bool,
    scroll_to: Option<Id>,
    renaming: &mut Option<(Id, String)>,
    actions: &mut Vec<TreeAction>,
    base: egui::Id,
    info: RowInfo,
) {
    let dragged = egui::DragAndDrop::payload::<Id>(ui.ctx()).map(|p| *p);
    let carried: Vec<Id> = match dragged {
        Some(d) if marked.len() > 1 && marked.contains(&d) => marked.to_vec(),
        Some(d) => vec![d],
        None => Vec::new(),
    };
    for (index, node) in nodes.iter().enumerate() {
        let id = node.id();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
        // A known id, so the keyboard can move focus to the next row. While Tab is moving
        // the keyboard, only one row is a stop; the rest still click, drag and take focus
        // from the arrows and screen readers.
        let sense = if info.tab_stop.is_some() && info.tab_stop != Some(id) {
            Sense::CLICK | Sense::DRAG
        } else {
            Sense::click_and_drag()
        };
        let mut response = ui.interact(rect, row_id(base, id), sense);
        let address = match node {
            Node::Session(session) => {
                let identity = session.settings.identity.or(info.identity);
                let user = identity.and_then(info.user_of);
                let baud = session.settings.serial_baud.or(info.baud).unwrap_or(9600);
                Some(target_text(&session.target, user.as_deref(), baud))
            }
            Node::Folder(_) => None,
        };
        // How an open session is doing, for the dot and its hover.
        let state = match node {
            Node::Session(_) => ui
                .data(|d| {
                    d.get_temp::<std::collections::HashMap<Id, (crate::pane::Status, String)>>(
                        states_key(),
                    )
                })
                .and_then(|m| m.get(&id).cloned()),
            Node::Folder(_) => None,
        };
        // A session with a file transfer going says so, whichever tab it is in.
        let transfer = match node {
            Node::Session(_) => ui
                .data(|d| d.get_temp::<std::collections::HashMap<Id, String>>(transfers_key()))
                .and_then(|m| m.get(&id).cloned()),
            Node::Folder(_) => None,
        };
        response.widget_info(|| {
            let label = match &transfer {
                Some(t) => format!("{} ({t})", node.name()),
                None => node.name().to_owned(),
            };
            egui::WidgetInfo::labeled(egui::Role::Button, true, label)
        });
        let indent = 6.0 + depth as f32 * 14.0;
        if selected == Some(id) || marked.contains(&id) {
            ui.painter().rect_filled(rect, 6, chrome.selected);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, 6, chrome.hover);
        }
        let y = rect.center().y;
        let x = rect.left() + indent;
        match node {
            Node::Folder(folder) => {
                let points = if folder.collapsed {
                    vec![pos2(x, y - 4.0), pos2(x + 5.0, y), pos2(x, y + 4.0)]
                } else {
                    vec![
                        pos2(x - 1.0, y - 2.5),
                        pos2(x + 7.0, y - 2.5),
                        pos2(x + 3.0, y + 3.0),
                    ]
                };
                ui.painter().add(egui::Shape::convex_polygon(
                    points,
                    chrome.muted,
                    Stroke::NONE,
                ));
            }
            Node::Session(_) => {
                // Shape as well as colour: filled when connected, a ring while connecting, a
                // crossed ring once dropped, a plain muted ring when not open at all.
                if let Some((status, _)) = &state {
                    super::panes::paint_state_dot(
                        ui.painter(),
                        pos2(x + 3.0, y),
                        4.0,
                        status,
                        chrome,
                    );
                } else {
                    ui.painter().circle_stroke(
                        pos2(x + 3.0, y),
                        3.5,
                        Stroke::new(1.2, chrome.muted),
                    );
                }
            }
        }
        let text_x = x + 14.0;
        let is_renaming = renaming.as_ref().is_some_and(|(r, _)| *r == id);
        if is_renaming {
            let edit_rect = Rect::from_min_max(
                pos2(text_x, rect.top() + 2.0),
                pos2(rect.right() - 4.0, rect.bottom() - 2.0),
            );
            if let Some(text) = &address {
                response = response.on_hover_text(text);
            }
            let mut child = ui.new_child(UiBuilder::new().max_rect(edit_rect));
            let name = &mut renaming.as_mut().unwrap().1;
            let response = child.add(TextEdit::singleline(name).desired_width(edit_rect.width()));
            child
                .ctx()
                .accesskit_node_builder(response.id, |node| node.set_label("Name"));
            // Read before asking for focus, which clears it. Only the box's own Enter counts:
            // the one that opened it (from the "+" menu) is still down this frame, and would
            // end the rename at once.
            let enter_in_box = response.lost_focus() && child.input(|i| i.key_pressed(Key::Enter));
            response.request_focus();
            if enter_in_box {
                actions.push(TreeAction::FinishRename(id, name.clone()));
                actions.push(TreeAction::TakeKeyboard(base, Some(id)));
            } else if child.input(|i| i.key_pressed(Key::Escape)) {
                *renaming = None;
                actions.push(TreeAction::TakeKeyboard(base, Some(id)));
            }
        } else {
            let color = if matches!(node, Node::Folder(_)) {
                chrome.muted
            } else {
                chrome.text
            };
            let tag = match node {
                Node::Session(session) => match session.target.protocol {
                    Protocol::Ssh => "",
                    Protocol::Telnet => "telnet",
                    Protocol::Telnets => "telnets",
                    Protocol::Serial => "serial",
                    Protocol::Raw => "raw",
                },
                Node::Folder(_) => "",
            };
            let tag_galley = ui.painter().layout_no_wrap(
                tag.to_string(),
                FontId::proportional(11.0),
                chrome.muted,
            );
            let mut tag_right = tag_anchor(rect).x;
            // A transfer mark stands where the tag would, clear of the settings button, and
            // the tag moves over for it.
            if let Some(t) = &transfer {
                let mark = ui.painter().layout_no_wrap(
                    t.clone(),
                    FontId::proportional(11.0),
                    chrome.accent,
                );
                let at = pos2(tag_right - mark.size().x, y - mark.size().y / 2.0);
                tag_right = at.x - 8.0;
                ui.painter().galley(at, mark, chrome.accent);
            }
            // The name stops before the mark, the protocol tag and the settings button.
            let name_limit = if tag.is_empty() {
                tag_right - 4.0
            } else {
                tag_right - tag_galley.size().x - 8.0
            };
            let name_galley = ui.painter().layout_job(row_name_job(
                node.name(),
                FontId::proportional(13.5),
                color,
                name_limit - text_x,
            ));
            let cut = name_is_cut(&name_galley);
            let name_width = name_galley.size().x;
            ui.painter().galley(
                pos2(text_x, y - name_galley.size().y / 2.0),
                name_galley,
                color,
            );
            // The whole name when it is cut, and where a session connects.
            // How an open session is doing goes under where it connects.
            let where_to = address.as_ref().map(|text| match &state {
                Some((_, words)) => format!("{text}\n{words}"),
                None => text.clone(),
            });
            let tip = match (&where_to, cut) {
                (Some(address), true) => Some(format!("{}\n{address}", node.name())),
                (Some(address), false) => Some(address.clone()),
                (None, true) => Some(node.name().to_string()),
                (None, false) => None,
            };
            if let Some(tip) = tip {
                response = response.on_hover_text(tip);
            }
            if let Node::Session(_) = node {
                if let (true, Some(address)) = (info.wide, &address) {
                    let name_end = text_x + name_width;
                    // Clear of the name and the tag; the tag already stays clear of the button.
                    let from = name_end + 16.0;
                    let to = tag_right - tag_galley.size().x - 8.0;
                    if to - from > 30.0 {
                        let mut job = egui::text::LayoutJob::simple_singleline(
                            address.clone(),
                            FontId::proportional(12.0),
                            chrome.muted,
                        );
                        job.wrap.max_width = to - from;
                        job.wrap.max_rows = 1;
                        job.wrap.break_anywhere = true;
                        job.wrap.overflow_character = Some('…');
                        let galley = ui.painter().layout_job(job);
                        let at = pos2(from, y - galley.size().y / 2.0);
                        ui.painter().galley(at, galley, chrome.muted);
                    }
                }
                let at = pos2(
                    tag_right - tag_galley.size().x,
                    y - tag_galley.size().y / 2.0,
                );
                ui.painter().galley(at, tag_galley, chrome.muted);
            }
        }

        if scroll_to == Some(id) {
            response.scroll_to_me(Some(Align::Center));
        }
        if response.has_focus() {
            actions.push(TreeAction::RowFocused);
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
            // The keyboard's double click: a session opens, a folder opens or closes.
            if ui.input(|i| i.key_pressed(Key::Enter)) && !is_renaming {
                let in_group = marked.contains(&id) && multi.is_some_and(|(_, s)| s > 0);
                actions.push(match node {
                    Node::Session(_) => TreeAction::Open(id),
                    // With several rows marked, Enter connects them all, as the menu does.
                    Node::Folder(_) if in_group => TreeAction::Open(id),
                    Node::Folder(_) => TreeAction::Toggle(id),
                });
            }
            // Alt alone moves the row; with Ctrl or Command the arrows belong to the panes.
            let alt_only =
                ui.input(|i| i.modifiers.alt && !i.modifiers.command && !i.modifiers.shift);
            for key in TREE_KEYS {
                if !is_renaming && ui.input(|i| i.key_pressed(key)) {
                    match key {
                        Key::ArrowUp if alt_only => actions.push(TreeAction::Nudge(id, -1)),
                        Key::ArrowDown if alt_only => actions.push(TreeAction::Nudge(id, 1)),
                        _ => actions.push(TreeAction::Key(id, key, base)),
                    }
                }
            }
            // Ctrl+C and Ctrl+V arrive as copy and paste, not as keys.
            if !is_renaming {
                for event in ui.input(|i| i.events.clone()) {
                    match event {
                        egui::Event::Copy => actions.push(TreeAction::Copy(id)),
                        egui::Event::Paste(text) => actions.push(TreeAction::Paste(id, Some(text))),
                        _ => {}
                    }
                }
            }
        }
        // Tabbing onto a row selects it, as clicking does.
        if response.gained_focus() && selected != Some(id) {
            actions.push(TreeAction::Select(id));
        }

        // Settings should not be something you have to know to right-click for. The keyboard
        // has the menu key and Shift+F10 on the row, so the button is not a Tab stop.
        if response.hovered() || response.has_focus() || selected == Some(id) {
            let button = settings_button_rect(rect);
            let mut child = ui.new_child(UiBuilder::new().max_rect(button));
            let dots = egui::Button::new("···")
                .wrap_mode(egui::TextWrapMode::Extend)
                .sense(Sense::CLICK);
            if child.add(dots).on_hover_text("Settings").clicked() {
                actions.push(TreeAction::Inspect(id));
            }
        }

        if response.clicked() {
            // So the arrows carry on from the row clicked.
            response.request_focus();
            let modifiers = ui.input(|i| i.modifiers);
            if modifiers.command {
                actions.push(TreeAction::Mark(id));
            } else if modifiers.shift {
                actions.push(TreeAction::MarkTo(id));
            } else {
                actions.push(TreeAction::Select(id));
                if matches!(node, Node::Folder(_)) {
                    actions.push(TreeAction::Toggle(id));
                }
            }
        }
        if response.double_clicked() && matches!(node, Node::Session(_)) {
            actions.push(TreeAction::Open(id));
        }
        response.dnd_set_drag_payload(id);
        if dragged.is_some() {
            let being_dragged = carried.contains(&id);
            let invalid = being_dragged || info.in_dragged;
            // Half the gap above and below belongs to the row, so no pixel between is dead.
            let reach = rect.expand2(vec2(0.0, ui.spacing().item_spacing.y / 2.0));
            let pointer = ui.input(|i| i.pointer.hover_pos());
            // Not a row scrolled out of view, which lies under whatever is drawn there instead.
            let seen = ui.clip_rect();
            if let Some(pointer) = pointer.filter(|p| reach.contains(*p) && seen.contains(*p)) {
                if invalid {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                } else {
                    let is_folder = matches!(node, Node::Folder(_));
                    let open_folder = matches!(node, Node::Folder(f) if !f.collapsed);
                    let at = drop_at(rect, pointer.y, is_folder, open_folder);
                    let accent = Stroke::new(2.0, chrome.accent);
                    let from = pos2(rect.left() + indent, 0.0).x;
                    match at {
                        DropAt::Into => {
                            ui.painter().rect_stroke(
                                rect,
                                6,
                                Stroke::new(1.0, chrome.accent),
                                StrokeKind::Inside,
                            );
                        }
                        DropAt::Before => {
                            let y = rect.top() - 1.0;
                            ui.painter().hline(from..=rect.right(), y, accent);
                        }
                        DropAt::After => {
                            let y = rect.bottom() + 1.0;
                            ui.painter().hline(from..=rect.right(), y, accent);
                        }
                        DropAt::First => {
                            let y = rect.bottom() + 1.0;
                            ui.painter().hline((from + 14.0)..=rect.right(), y, accent);
                        }
                    }
                    if ui.input(|i| i.pointer.any_released()) {
                        if let Some(dragged) = egui::DragAndDrop::take_payload::<Id>(ui.ctx()) {
                            actions.push(match at {
                                DropAt::Into => TreeAction::Move(*dragged, Some(id)),
                                DropAt::Before => TreeAction::MoveAt(*dragged, info.parent, index),
                                DropAt::After => {
                                    TreeAction::MoveAt(*dragged, info.parent, index + 1)
                                }
                                DropAt::First => TreeAction::MoveAt(*dragged, Some(id), 0),
                            });
                        }
                    }
                }
            }
            if being_dragged {
                ui.painter()
                    .rect_filled(rect, 6, chrome.sidebar.gamma_multiply(0.6));
            }
        }
        // The highlighted row is the one the menu belongs to, unless it is one of a marked
        // group, which the menu then acts on as a whole.
        let in_group = marked.len() > 1 && marked.contains(&id);
        if response.secondary_clicked() && !in_group {
            actions.push(TreeAction::Select(id));
        }
        let group = if in_group { multi } else { None };
        // The menu key or Shift+F10 opens the menu beside the row, with the keyboard on its
        // first item. Closed without a pick, the keyboard goes back to the row.
        let key_menu = base.with("key-menu");
        let asked = response.has_focus()
            && !is_renaming
            && ui.input_mut(|i| {
                i.key_pressed(Key::Menu) || i.consume_key(egui::Modifiers::SHIFT, Key::F10)
            });
        if response.secondary_clicked() {
            ui.data_mut(|d| d.remove::<KeyMenu>(key_menu));
        }
        let mut popup = egui::Popup::context_menu(&response);
        if asked {
            let at = rect.left_center() + vec2(24.0, 0.0);
            let menu = KeyMenu {
                row: id,
                at,
                first: None,
            };
            ui.data_mut(|d| d.insert_temp(key_menu, menu));
            popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
        }
        let mut keyed = ui
            .data(|d| d.get_temp::<KeyMenu>(key_menu))
            .filter(|m| m.row == id);
        if let Some(menu) = keyed {
            if asked || popup.is_open() {
                popup = popup.at_position(menu.at);
            } else {
                keyed = None;
                ui.data_mut(|d| d.remove::<KeyMenu>(key_menu));
                if renaming.is_none() {
                    response.request_focus();
                }
            }
        }
        let before = actions.len();
        let mut first_item = None;
        popup.show(|ui| {
            scrolling_menu(ui, |ui| {
                // The keyboard goes to the first item, the next widget made in here. A new menu
                // is not drawn on its first frame and cannot keep focus then, so ask until it
                // has it.
                if keyed.is_some_and(|m| m.first.is_none()) {
                    let first = ui.next_auto_id();
                    ui.memory_mut(|m| m.request_focus(first));
                    first_item = Some(first);
                }
                if let Some((rows, sessions)) = group {
                    if sessions > 0 && ui.button(format!("Connect {sessions} sessions")).clicked() {
                        actions.push(TreeAction::Open(id));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(format!("Copy {rows}")).clicked() {
                        actions.push(TreeAction::Copy(id));
                        ui.close();
                    }
                    if ui
                        .add_enabled(can_paste, egui::Button::new("Paste"))
                        .clicked()
                    {
                        actions.push(TreeAction::Paste(id, None));
                        ui.close();
                    }
                    if ui.button(format!("Duplicate {rows}")).clicked() {
                        actions.push(TreeAction::Duplicate(id));
                        ui.close();
                    }
                    ui.separator();
                    let delete = RichText::new(format!("Delete {rows}…")).color(chrome.danger);
                    if ui.button(delete).clicked() {
                        actions.push(TreeAction::AskDelete(id));
                        ui.close();
                    }
                    return;
                }
                if let Node::Session(_) = node {
                    if ui.button("Connect").clicked() {
                        actions.push(TreeAction::Open(id));
                        ui.close();
                    }
                }
                if let Node::Folder(folder) = node {
                    let any = folder
                        .children
                        .iter()
                        .any(|c| matches!(c, Node::Session(_)));
                    if ui
                        .add_enabled(any, egui::Button::new("Connect all"))
                        .clicked()
                    {
                        actions.push(TreeAction::ConnectAll(id));
                        ui.close();
                    }
                }
                let is_folder = matches!(node, Node::Folder(_));
                let settings = if is_folder {
                    "Folder Settings"
                } else {
                    "Session Settings"
                };
                if ui.button(settings).clicked() {
                    actions.push(TreeAction::Inspect(id));
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("Rename").shortcut_text("F2"))
                    .clicked()
                {
                    actions.push(TreeAction::StartRename(id, node.name().to_string()));
                    ui.close();
                }
                ui.separator();
                if ui
                    .button(if is_folder {
                        "Copy folder"
                    } else {
                        "Copy session"
                    })
                    .clicked()
                {
                    actions.push(TreeAction::Copy(id));
                    ui.close();
                }
                if ui
                    .add_enabled(
                        can_paste,
                        egui::Button::new(if is_folder {
                            "Paste here"
                        } else {
                            "Paste session"
                        }),
                    )
                    .clicked()
                {
                    actions.push(TreeAction::Paste(id, None));
                    ui.close();
                }
                if ui.button("Duplicate").clicked() {
                    actions.push(TreeAction::Duplicate(id));
                    ui.close();
                }
                if info.parent.is_some() && ui.button("Move to top level").clicked() {
                    actions.push(TreeAction::Move(id, None));
                    ui.close();
                }
                if let Node::Folder(_) = node {
                    ui.separator();
                    if ui.button("Sort by name").clicked() {
                        actions.push(TreeAction::SortByName(Some(id)));
                        ui.close();
                    }
                    if ui.button("New session here").clicked() {
                        actions.push(TreeAction::NewSession(Some(id)));
                        ui.close();
                    }
                    if ui.button("New folder here").clicked() {
                        actions.push(TreeAction::NewFolder(Some(id)));
                        ui.close();
                    }
                    if ui.button("Export this folder…").clicked() {
                        actions.push(TreeAction::Export(id, false));
                        ui.close();
                    }
                    if ui.button("Export this folder with logins…").clicked() {
                        actions.push(TreeAction::Export(id, true));
                        ui.close();
                    }
                }
                ui.separator();
                if ui
                    .add(
                        egui::Button::new(RichText::new("Delete").color(chrome.danger))
                            .shortcut_text("Del"),
                    )
                    .clicked()
                {
                    actions.push(TreeAction::AskDelete(id));
                    ui.close();
                }
            })
        });
        if let Some(mut menu) = keyed {
            if actions.len() > before {
                // A pick hands the keyboard to whatever it opened. One that opens nothing
                // leaves it in the tree.
                ui.data_mut(|d| d.remove::<KeyMenu>(key_menu));
                match actions[before] {
                    TreeAction::AskDelete(_) | TreeAction::ConnectAll(_) => {
                        actions.push(TreeAction::AskedByKey)
                    }
                    TreeAction::Copy(_)
                    | TreeAction::Paste(..)
                    | TreeAction::Duplicate(_)
                    | TreeAction::Move(..)
                    | TreeAction::SortByName(_) => {
                        actions.push(TreeAction::TakeKeyboard(base, None))
                    }
                    _ => {}
                }
            } else if let Some(first) = first_item {
                // Asked for once it is drawn; after that the arrows and Tab move freely.
                if ui.ctx().memory(|m| m.has_focus(first)) {
                    menu.first = Some(first);
                }
                ui.data_mut(|d| d.insert_temp(key_menu, menu));
            }
        }

        if let Node::Folder(folder) = node {
            if !folder.collapsed {
                tree_rows(
                    ui,
                    &folder.children,
                    depth + 1,
                    chrome,
                    selected,
                    marked,
                    multi,
                    can_paste,
                    scroll_to,
                    renaming,
                    actions,
                    base,
                    RowInfo {
                        identity: folder.settings.identity.or(info.identity),
                        baud: folder.settings.serial_baud.or(info.baud),
                        parent: Some(id),
                        in_dragged: info.in_dragged || carried.contains(&id),
                        ..info
                    },
                );
            }
        }
    }
}

/// What the quick connect box takes, one form per line.
fn quick_connect_help() -> String {
    let serial = if cfg!(target_os = "windows") {
        "COM3"
    } else {
        "/dev/ttyUSB0"
    };
    format!(
        "Quick connect takes:\nuser@host:port\nssh://user@host:port\ntelnet://host\nraw://host:port\n[2001:db8::1]:22\n{serial}  (serial port)"
    )
}

/// A button drawn as a gear, since no font in the app has the glyph. It is as wide as the "+"
/// button beside it.
fn gear_button(ui: &mut Ui) -> egui::Response {
    let size = egui::vec2(
        ui.spacing().interact_size.y.max(26.0),
        ui.spacing().interact_size.y,
    );
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Open global settings")
    });
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let stroke = egui::Stroke::new(1.6, visuals.fg_stroke.color);
        let c = rect.center();
        let (inner, outer) = (3.0, 7.0);
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::FRAC_PI_4;
            let d = egui::vec2(a.cos(), a.sin());
            ui.painter().line_segment(
                [c + d * 5.0, c + d * outer],
                egui::Stroke::new(2.4, stroke.color),
            );
        }
        ui.painter().circle_stroke(c, 5.0, stroke);
        ui.painter().circle_stroke(c, inner - 1.0, stroke);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl App {
    /// Opens a tab on what was typed, like `admin@10.0.0.1:2222`. False if it makes no sense
    /// as a place to connect to.
    pub(super) fn quick_connect_to(&mut self, text: &str) -> bool {
        let Some((target, user)) = parse_quick_connect(text) else {
            return false;
        };
        let name = if target.protocol == Protocol::Serial {
            target.line.clone()
        } else {
            target.host.clone()
        };
        let spec = self.spec_for(&name, None, &target, &user);
        self.open_in_new_tab(spec);
        if let Some(entry) = self.focused_pane().and_then(|id| self.panes.get_mut(&id)) {
            entry.quick = true;
            entry.typed = Some(text.to_string());
        }
        true
    }

    /// Puts a typed address back in the quick connect box to be changed, with the keyboard
    /// in the box. The box is in the main window's sidebar, or in the session manager when
    /// that replaces the sidebar, so whichever has it is shown and comes forward.
    pub(super) fn edit_quick_connect(&mut self, ctx: &egui::Context, typed: String) {
        self.quick_connect = typed;
        self.quick_connect_error = None;
        self.focus_quick_connect = true;
        if self.config.use_session_manager {
            if self.manager_open {
                let manager = super::manager::viewport_id();
                ctx.send_viewport_cmd_to(manager, egui::ViewportCommand::Focus);
            }
            self.manager_open = true;
        } else {
            self.show_sidebar();
            if self.current != 0 {
                self.windows[0].wants_focus = true;
                self.bring_to_front(0);
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn sidebar(&mut self, ui: &mut Ui, chrome: &Chrome) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("linecon0").size(14.0).color(chrome.text));
            // Pushed right, but added left to right, so Tab meets them in the order they read.
            let font = egui::TextStyle::Button.resolve(ui.style());
            let pad = ui.spacing().button_padding.x * 2.0;
            let width = |t: &str| {
                ui.painter()
                    .layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE)
                    .size()
                    .x
                    + pad
            };
            let buttons = width("+")
                + ui.spacing().interact_size.y.max(26.0)
                + width("‹")
                + ui.spacing().item_spacing.x * 2.0;
            ui.add_space((ui.available_width() - buttons).max(0.0));
            {
                let add = ui.button("+").on_hover_text("New session or folder");
                // Beside the button, so the list does not cover the quick connect field.
                egui::Popup::menu(&add)
                    .align(egui::RectAlign::RIGHT_START)
                    .show(|ui| {
                        if ui.button("New session").clicked() {
                            self.start_new_session(self.selected_folder(), false);
                            ui.close();
                        }
                        if ui.button("New folder").clicked() {
                            self.add_folder_in_selection();
                            ui.close();
                        }
                    });
            }
            let gear = gear_button(ui)
                .on_hover_text(format!("Global settings ({})", super::shortcut(",")));
            if gear.clicked() {
                self.inspector = Some(InspectTarget::Root);
            }
            if ui.button("‹").on_hover_text("Hide the sidebar").clicked() {
                self.hide_sidebar();
            }
        });
        ui.add_space(4.0);
        let response = ui.add(
            TextEdit::singleline(&mut self.quick_connect)
                .id(egui::Id::unique("linecon-quick-connect"))
                .hint_text("user@host:port")
                .desired_width(f32::INFINITY),
        );
        let response = response.on_hover_text(quick_connect_help());
        if response.changed() {
            self.quick_connect_error = None;
        }
        if std::mem::take(&mut self.focus_quick_connect) {
            response.request_focus();
        }
        // Focus Sidebar lands on the list when there is one; the tree takes the flag below.
        if self.focus_sidebar && self.config.nodes.is_empty() {
            self.focus_sidebar = false;
            response.request_focus();
        }
        // The placeholder is not read out, so the box needs a name of its own.
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_label("Quick connect"));
        if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let text = self.quick_connect.clone();
            if parse_quick_connect(&text).is_some() {
                // This Enter was for the box. The new tab takes focus this same frame, and
                // would otherwise send it to the device as the first thing it hears.
                ui.input_mut(|i| {
                    i.events.retain(|e| {
                        !matches!(
                            e,
                            egui::Event::Key {
                                key: Key::Enter,
                                ..
                            } | egui::Event::Text(_)
                        )
                    });
                });
                self.quick_connect_to(&text);
                self.quick_connect.clear();
            } else if !text.trim().is_empty() {
                self.quick_connect_error = Some(quick_connect_problem(&text));
                response.request_focus();
            }
        }
        if let Some(problem) = self.quick_connect_error {
            ui.label(RichText::new(problem).color(chrome.danger).small());
        }
        ui.add_space(6.0);
        self.session_tree(ui, chrome, false);
    }

    /// Errors and what just happened.
    pub(super) fn status_messages(&mut self, ui: &mut Ui, chrome: &Chrome) {
        // A long message scrolls, so that it never outgrows a small window.
        let room = ui.ctx().content_rect().height() * 0.4;
        egui::ScrollArea::vertical()
            .id_salt("status")
            .max_height(room)
            .auto_shrink([false, true])
            .show(ui, |ui| self.status_text(ui, chrome));
    }

    fn status_text(&mut self, ui: &mut Ui, chrome: &Chrome) {
        if let Some(message) = &self.error {
            let detail = self
                .error_detail
                .as_ref()
                .filter(|(for_message, _)| for_message == message)
                .map(|(_, detail)| detail.clone());
            let mut dismiss = false;
            ui.add_space(4.0);
            ui.horizontal_top(|ui| {
                let button = ui.small_button("x").on_hover_text("Dismiss");
                button
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Dismiss"));
                dismiss = button.clicked();
                let label = ui.add(
                    egui::Label::new(RichText::new(message).color(chrome.danger).small()).wrap(),
                );
                if let Some(detail) = detail {
                    label.on_hover_text(detail);
                }
            });
            if dismiss {
                self.error = None;
                self.error_detail = None;
                self.error_expires = None;
            }
        }
        if let Some(message) = &self.info {
            ui.add_space(4.0);
            ui.label(RichText::new(message).color(chrome.muted).small());
        }
        for says in self.waits_to_say() {
            ui.add_space(4.0);
            ui.label(RichText::new(says).color(chrome.muted).small());
        }
    }

    pub(super) fn has_status_messages(&self) -> bool {
        self.error.is_some() || self.info.is_some() || self.waits_to_say().next().is_some()
    }

    /// What the window is waiting for, apart from what `info` already says.
    fn waits_to_say(&self) -> impl Iterator<Item = &str> {
        self.waits
            .shown()
            .filter(|says| self.info.as_deref() != Some(says))
    }

    pub(super) fn has_settings_notice(&self) -> bool {
        self.held_elsewhere
            || self.takeover_note.is_some()
            || self.winget_note.is_some()
            || self.config_error.is_some()
            || self.save_error.is_some()
    }

    /// Why changes are not being saved. It sits across the top of the window, so it is seen
    /// with the sidebar hidden too.
    pub(super) fn settings_notice(&mut self, ui: &mut Ui, chrome: &Chrome) {
        let mut try_again = false;
        let mut reload = false;
        if self.reload_waiting {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(
                        "The other window has closed. Changes made here are not saved. Reloading \
                         the settings reads the file again and drops them.",
                    )
                    .color(chrome.danger),
                );
                reload = ui.button("Reload settings").clicked();
            });
        } else if self.held_elsewhere {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(
                        "Another linecon0 window has these settings open, so changes made here \
                         will not be saved. Saved sessions can still be opened.",
                    )
                    .color(chrome.danger),
                );
                try_again = ui.button("Try again").clicked();
            });
        }
        let mut open_file = false;
        let mut show_folder = false;
        let mut retry_config = false;
        if self.config_error.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(
                        "Your settings file could not be read, so your sessions are not shown. \
                         They are still in the file. Nothing will be saved until this is fixed.",
                    )
                    .color(chrome.danger),
                );
                open_file = ui.button("Open file").clicked();
                show_folder = ui.button("Show in folder").clicked();
                retry_config = ui.button("Try again").clicked();
            });
        }
        let mut try_now = false;
        if self.save_error.is_some() {
            let since = self.unsaved_since.as_ref().map_or(String::new(), |t| {
                format!(" If you quit now, changes since {t} are lost.")
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Your changes are not saved yet. linecon0 can't write its settings file \
                         and will keep trying.{since}"
                    ))
                    .color(chrome.danger),
                );
                try_now = ui.button("Try now").clicked();
                show_folder |= ui.button("Show in folder").clicked();
            });
            ui.label(
                RichText::new(format!(
                    "{}. {}",
                    capitalized(&self.save_failure_reason().unwrap_or_default()),
                    self.save_failure_detail()
                ))
                .color(chrome.muted)
                .small(),
            );
        }
        if let Some(note) = self.takeover_note.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(note).color(chrome.muted));
                if ui.button("Dismiss").clicked() {
                    self.takeover_note = None;
                }
            });
        }
        if let Some(note) = self.winget_note.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&note).color(chrome.muted));
                if ui.button("Dismiss").clicked() {
                    linecon_config::note_seen(&self.location, WINGET_NOTE_SEEN, &note);
                    self.winget_note = None;
                }
            });
        }
        if reload {
            self.reload_settings();
        }
        if try_again {
            self.retake_lock(true);
        }
        if try_now {
            self.save_now_or_retry();
        }
        if show_folder && self.save_error.is_some() {
            if let Some(dir) = self.location.config_file().parent() {
                self.reveal(dir);
            }
        }
        if let Some(problem) = self.config_error.clone() {
            if open_file {
                self.reveal(&problem.path);
            }
            if show_folder && self.save_error.is_none() {
                if let Some(dir) = problem.path.parent() {
                    self.reveal(dir);
                }
            }
        }
        if retry_config {
            self.retry_config();
        }
    }

    /// The folders and sessions, wherever they are being shown.
    pub(super) fn session_tree(&mut self, ui: &mut Ui, chrome: &Chrome, wide: bool) {
        let open: HashSet<Id> = self
            .panes
            .values()
            .filter_map(|e| e.pane.spec.session_id)
            .collect();
        // Which sessions have a file transfer going, for their rows to show.
        let transfers: std::collections::HashMap<Id, String> = self
            .panes
            .values()
            .filter_map(|e| {
                Some((
                    e.pane.spec.session_id?,
                    super::windows::transfer_words(e.sftp.as_ref()?)?,
                ))
            })
            .collect();
        ui.data_mut(|d| d.insert_temp(transfers_key(), transfers));
        // A session open in several panes shows its best state: connected, then connecting.
        let mut states: std::collections::HashMap<Id, (crate::pane::Status, String)> =
            std::collections::HashMap::new();
        for entry in self.panes.values() {
            let Some(id) = entry.pane.spec.session_id else {
                continue;
            };
            let (status, words) = super::panes::pane_state(&entry.pane);
            let rank = |s: &crate::pane::Status| match s {
                crate::pane::Status::Live => 2,
                crate::pane::Status::Connecting => 1,
                crate::pane::Status::Closed { .. } => 0,
            };
            match states.get(&id) {
                Some((have, _)) if rank(have) >= rank(&status) => {}
                _ => {
                    states.insert(id, (status, words));
                }
            }
        }
        ui.data_mut(|d| d.insert_temp(states_key(), states));
        let mut actions = Vec::new();
        // The row that gets the keyboard once a question asked from the keyboard is answered.
        let mut answered = None;
        if let Some(id) = self.pending_delete {
            let group = self.group_for(id);
            // Marked along with the folder that holds it, a row goes with that folder, so the
            // question names what goes rather than the row Delete was pressed on.
            let subject = match group[..] {
                [only] => only,
                _ => id,
            };
            let (name, is_folder) = match self.config.find(subject) {
                Some(node) => (node.name().to_string(), matches!(node, Node::Folder(_))),
                None => (String::new(), false),
            };
            let mut sessions = 0;
            let mut folders = 0;
            let mut open_now = 0;
            let mut any_folder = false;
            for g in &group {
                match self.config.find(*g) {
                    Some(Node::Folder(f)) => {
                        any_folder = true;
                        tally(
                            &f.children,
                            &open,
                            &mut sessions,
                            &mut folders,
                            &mut open_now,
                        );
                    }
                    Some(Node::Session(_)) => {
                        sessions += 1;
                        open_now += usize::from(open.contains(g));
                    }
                    None => {}
                }
            }
            let sessions_text = plural(sessions, "session");
            let question = if group.len() > 1 {
                if any_folder && sessions > 0 {
                    format!(
                        "Delete these {} items and the {sessions_text} in them?",
                        group.len()
                    )
                } else if any_folder {
                    format!("Delete these {} items?", group.len())
                } else {
                    format!("Delete these {} sessions?", group.len())
                }
            } else if is_folder {
                match (sessions, folders) {
                    (0, 0) => format!("Delete {name}?"),
                    (0, _) => format!("Delete {name} and the {} in it?", plural(folders, "folder")),
                    (_, 0) => format!("Delete {name} and the {sessions_text} in it?"),
                    _ => format!(
                        "Delete {name} and the {sessions_text} in {}?",
                        plural(folders, "folder")
                    ),
                }
            } else {
                format!("Delete {name}?")
            };
            let open_line = (any_folder && open_now > 0).then(|| {
                if open_now == 1 {
                    "1 of them is open. Their tabs stay open.".to_string()
                } else {
                    format!("{open_now} of them are open. Their tabs stay open.")
                }
            });
            // Read first: the modal takes Escape for itself.
            let keep_key = ui.input(|i| i.key_pressed(Key::Escape));
            super::overlays::window_dialog(ui.ctx(), egui::Id::unique("linecon-confirm-delete"))
                .show(ui.ctx(), |ui| {
                    ui.set_width(340.0);
                    ui.label(RichText::new(question).size(15.0));
                    ui.add_space(4.0);
                    if let Some(line) = &open_line {
                        ui.label(RichText::new(line).color(chrome.muted));
                        ui.add_space(4.0);
                    }
                    ui.label(RichText::new("This cannot be undone.").color(chrome.muted));
                    ui.add_space(12.0);
                    let delete = egui::Button::new(RichText::new("Delete").color(chrome.danger));
                    let (delete, keep) =
                        super::overlays::confirm_buttons(ui, delete, "Keep", chrome);
                    if delete.clicked() {
                        actions.push(TreeAction::Delete(id));
                        answered = self.row_after_delete(id);
                    }
                    // Enter takes the harmless answer. Tab leaves nothing focused for a moment
                    // on its way to the next button.
                    if ui.memory(|m| m.focused().is_none())
                        && !ui.input(|i| i.key_pressed(Key::Tab))
                    {
                        keep.request_focus();
                    }
                    if keep.clicked() || keep_key {
                        self.pending_delete = None;
                        answered = Some(id);
                    }
                });
        }
        if let Some(id) = self.pending_connect_all {
            let ids = self.direct_sessions(id);
            let keep_key = ui.input(|i| i.key_pressed(Key::Escape));
            super::overlays::window_dialog(
                ui.ctx(),
                egui::Id::unique("linecon-confirm-connect-all"),
            )
            .show(ui.ctx(), |ui| {
                ui.set_width(340.0);
                ui.label(RichText::new(format!("Open {} sessions?", ids.len())).size(15.0));
                ui.add_space(12.0);
                let (open, cancel) = super::overlays::confirm_buttons(
                    ui,
                    egui::Button::new("Open"),
                    "Cancel",
                    chrome,
                );
                if open.clicked() {
                    actions.push(TreeAction::ConnectAllNow(id));
                }
                // Enter takes the harmless answer.
                if ui.memory(|m| m.focused().is_none()) && !ui.input(|i| i.key_pressed(Key::Tab)) {
                    cancel.request_focus();
                }
                if cancel.clicked() || keep_key {
                    self.pending_connect_all = None;
                    answered = Some(id);
                }
            });
        }
        let ctx = ui.ctx().clone();
        let dragging = egui::DragAndDrop::has_payload_of_type::<Id>(&ctx);
        if dragging && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            egui::DragAndDrop::clear_payload(&ctx);
        }
        let dragging = egui::DragAndDrop::has_payload_of_type::<Id>(&ctx);
        if dragging {
            self.drag_ghost(&ctx, ui.max_rect());
        }
        // While a row is in hand, the top level has a place of its own at the bottom, since
        // the list may fill the whole sidebar.
        let strip_height = if dragging { 30.0 } else { 0.0 };
        let list_height = (ui.available_height() - strip_height).max(0.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(list_height)
            .show(ui, |ui| {
                if dragging {
                    // Near the top or bottom edge the list scrolls under the drag.
                    let view = ui.clip_rect();
                    if let Some(p) = ctx.input(|i| i.pointer.hover_pos()) {
                        let near = 28.0;
                        if p.x >= view.left() && p.x <= view.right() {
                            if p.y >= view.top() - 4.0 && p.y < view.top() + near {
                                ui.scroll_with_delta(vec2(0.0, 14.0));
                                ctx.request_repaint();
                            } else if p.y > view.bottom() - near && p.y <= view.bottom() + 4.0 {
                                ui.scroll_with_delta(vec2(0.0, -14.0));
                                ctx.request_repaint();
                            }
                        }
                    }
                }
                // Out and back, not cloned: this runs every frame, over every session.
                let multi = (self.marked.len() > 1).then(|| {
                    let sessions = self
                        .marked
                        .iter()
                        .filter(|m| matches!(self.config.find(**m), Some(Node::Session(_))))
                        .count();
                    (self.group_for(self.marked[0]).len(), sessions)
                });
                if wide {
                    self.manager_tree_base = Some(ui.scope_id());
                }
                let nodes = std::mem::take(&mut self.config.nodes);
                let base = ui.scope_id();
                if let Some(row) = answered.filter(|_| self.tree_asked_by_key) {
                    self.tree_row_next = Some((base, row));
                    ui.ctx().request_repaint();
                }
                if let Some((_, row)) = self.tree_row_due.take_if(|due| due.0 == base) {
                    actions.push(TreeAction::TakeKeyboard(base, Some(row)));
                }
                // The tree is one Tab stop. Tab lands on the focused row if there is one,
                // else the selected row, else the first.
                let tabbing = ui.input(|i| i.key_pressed(Key::Tab));
                let focus_list = !wide && std::mem::take(&mut self.focus_sidebar);
                let mut tab_stop = None;
                if tabbing || focus_list {
                    let mut rows = Vec::new();
                    visible_rows(&nodes, None, &mut rows);
                    let focused = ui.memory(|m| m.focused());
                    let visible = |id: Id| rows.iter().any(|(r, _, _)| *r == id);
                    tab_stop = rows
                        .iter()
                        .map(|(r, _, _)| *r)
                        .find(|r| focused == Some(row_id(base, *r)))
                        .or(self.selected_node.filter(|s| visible(*s)))
                        .or(rows.first().map(|(r, _, _)| *r));
                    if focus_list {
                        if let Some(stop) = tab_stop {
                            ui.memory_mut(|m| m.request_focus(row_id(base, stop)));
                            self.selected_node = Some(stop);
                            self.scroll_to_node = Some(stop);
                        }
                    }
                    if !tabbing {
                        tab_stop = None;
                    }
                }
                // The sidebar draws first. With the manager open its list has to follow too,
                // so the manager's is the one that uses the request up.
                let scroll_to = if !wide && self.manager_open {
                    self.scroll_to_node
                } else {
                    self.scroll_to_node.take()
                };
                tree_rows(
                    ui,
                    &nodes,
                    0,
                    chrome,
                    self.selected_node,
                    &self.marked,
                    multi,
                    self.copied_rows.is_some(),
                    scroll_to,
                    &mut self.renaming,
                    &mut actions,
                    base,
                    RowInfo {
                        identity: self.config.settings.identity,
                        baud: self.config.settings.serial_baud,
                        user_of: &|id| self.config.identity(id).map(|i| i.username.clone()),
                        wide,
                        parent: None,
                        in_dragged: false,
                        tab_stop,
                    },
                );
                self.config.nodes = nodes;
                if self.config.nodes.is_empty() && self.config_error.is_none() {
                    ui.add_space(12.0);
                    ui.label(RichText::new("No saved sessions yet.").color(chrome.muted));
                    ui.add_space(4.0);
                    if ui.button("New session").clicked() {
                        actions.push(TreeAction::NewSession(None));
                    }
                    ui.menu_button("Import\u{2026}", |ui| {
                        #[allow(unused_mut)]
                        let mut choices = vec![
                            ("Import from a file\u{2026}", Command::ImportFiles),
                            ("Import SSH config", Command::ImportSshConfig),
                        ];
                        #[cfg(windows)]
                        {
                            choices.push((
                                "Import PuTTY sessions",
                                Command::ImportRegistry { kitty: false },
                            ));
                            choices.push((
                                "Import KiTTY sessions",
                                Command::ImportRegistry { kitty: true },
                            ));
                        }
                        for (label, command) in choices {
                            if ui.button(label).clicked() {
                                actions.push(TreeAction::Run(command));
                                ui.close();
                            }
                        }
                    });
                }
                // Clicking the empty space below clears the selection, back to the top level.
                // Short of the bottom by the row spacing, or it would always need a scrollbar.
                let height = ui.available_height() - ui.spacing().item_spacing.y;
                // Not a Tab stop: the keyboard has the rows and the + menu.
                let below =
                    ui.allocate_response(vec2(ui.available_width(), height.max(0.0)), Sense::CLICK);
                if below.clicked() {
                    self.selected_node = None;
                }
                let can_paste = self.copied_rows.is_some();
                below.context_menu(|ui| {
                    scrolling_menu(ui, |ui| {
                        if ui.button("New session").clicked() {
                            actions.push(TreeAction::NewSession(None));
                            ui.close();
                        }
                        if ui.button("New folder").clicked() {
                            actions.push(TreeAction::NewFolder(None));
                            ui.close();
                        }
                        if ui
                            .add_enabled(can_paste, egui::Button::new("Paste"))
                            .clicked()
                        {
                            actions.push(TreeAction::PasteTopLevel);
                            ui.close();
                        }
                        if ui.button("Sort by name").clicked() {
                            actions.push(TreeAction::SortByName(None));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Import SSH config…").clicked() {
                            actions.push(TreeAction::ImportSshConfig);
                            ui.close();
                        }
                    })
                });
                // Dropping on empty space moves back to the top level.
                let rest = ui.allocate_response(ui.available_size(), Sense::CLICK);
                for space in [&below, &rest] {
                    if space.rect.height() > 6.0 && space.dnd_hover_payload::<Id>().is_some() {
                        ui.painter().rect_stroke(
                            space.rect.shrink(2.0),
                            6,
                            Stroke::new(1.0, chrome.accent),
                            StrokeKind::Inside,
                        );
                    }
                    if let Some(payload) = space.dnd_release_payload::<Id>() {
                        actions.push(TreeAction::Move(*payload, None));
                    }
                }
            });
        if dragging {
            let (rect, strip) = ui.allocate_exact_size(
                vec2(ui.available_width(), strip_height - 2.0),
                Sense::hover(),
            );
            let hovered = strip.dnd_hover_payload::<Id>().is_some();
            let line = if hovered {
                chrome.accent
            } else {
                chrome.border
            };
            ui.painter().rect_stroke(
                rect.shrink(2.0),
                6,
                Stroke::new(1.0, line),
                StrokeKind::Inside,
            );
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(egui::Layout::centered_and_justified(
                        egui::Direction::LeftToRight,
                    )),
                |ui| {
                    ui.label(RichText::new("Move to top level").color(chrome.muted));
                },
            );
            if let Some(payload) = strip.dnd_release_payload::<Id>() {
                actions.push(TreeAction::Move(*payload, None));
            }
            // Away from the sidebar, nothing takes the row.
            let outside = ctx
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|p| !ui.max_rect().union(rect).contains(p));
            if outside {
                ctx.set_cursor_icon(egui::CursorIcon::NotAllowed);
            }
        }
        for action in actions {
            self.apply_tree_action(ui.ctx(), action);
        }
    }

    /// A small card beside the pointer saying what is being dragged.
    fn drag_ghost(&self, ctx: &egui::Context, _list: Rect) {
        let (Some(payload), Some(at)) = (
            egui::DragAndDrop::payload::<Id>(ctx),
            ctx.input(|i| i.pointer.hover_pos()),
        ) else {
            return;
        };
        let rows = self.group_for(*payload);
        let names: Vec<String> = rows
            .iter()
            .filter_map(|r| self.config.find(*r))
            .map(|n| n.name().to_string())
            .collect();
        let all_sessions = rows
            .iter()
            .all(|r| matches!(self.config.find(*r), Some(Node::Session(_))));
        let text = ghost_text(&names, all_sessions);
        egui::Area::new(egui::Id::unique("linecon-drag-ghost"))
            .order(egui::Order::Tooltip)
            .fixed_pos(at + vec2(14.0, 10.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(text);
                });
            });
    }

    /// The folder new things go into: the selected folder, or the one holding the
    /// selected session.
    pub(super) fn selected_folder(&self) -> Option<Id> {
        self.folder_at(self.selected_node?)
    }

    /// A folder row itself, or the folder a session row sits in.
    fn folder_at(&self, id: Id) -> Option<Id> {
        match self.config.find(id)? {
            Node::Folder(_) => Some(id),
            Node::Session(_) => self.config.parent_of(id).flatten(),
        }
    }

    /// Pastes copies of `rows` into `parent`, selecting what was made.
    fn paste_rows(&mut self, rows: &[Id], parent: Option<Id>) {
        let mut made = Vec::new();
        for &row in rows {
            // A folder pasted into itself would copy the copy as it went.
            let inside = parent.is_some_and(|p| {
                p == row
                    || self
                        .config
                        .ancestors(p)
                        .is_some_and(|a| a.iter().any(|f| f.id == row))
            });
            if inside && matches!(self.config.find(row), Some(Node::Folder(_))) {
                if let Some(id) = self
                    .config
                    .copy_node(row, self.config.parent_of(row).flatten())
                {
                    made.push(id);
                }
                continue;
            }
            if let Some(id) = self.config.copy_node(row, parent) {
                made.push(id);
            }
        }
        if made.is_empty() {
            self.info = Some("What was copied has since been deleted.".to_string());
            return;
        }
        self.dirty = true;
        let place = parent
            .and_then(|p| self.config.find(p))
            .map_or("the top level".to_string(), |n| n.name().to_string());
        self.info = Some(match made.len() {
            1 => format!("Pasted into {place}."),
            n => format!("Pasted {n} rows into {place}."),
        });
        self.marked.clear();
        if made.len() > 1 {
            self.marked = made.clone();
        }
        self.reveal_in_tree(*made.last().unwrap());
    }

    pub(super) fn start_new_session(&mut self, parent: Option<Id>, in_manager: bool) {
        self.new_session = Some(inspector::NewSessionDraft {
            name: String::new(),
            target: Target::default(),
            parent,
            login: None,
            made_logins: Vec::new(),
            in_manager,
            wants_focus: true,
        });
    }

    pub(super) fn add_folder_in_selection(&mut self) {
        let parent = self.selected_folder();
        let name = self.config.free_name(parent, "New folder");
        if let Some(id) = self.config.add_folder(parent, &name) {
            self.reveal_in_tree(id);
            self.renaming = Some((id, name));
            self.dirty = true;
        }
    }

    pub(super) fn apply_tree_action(&mut self, ctx: &egui::Context, action: TreeAction) {
        match action {
            TreeAction::Select(id) => {
                self.selected_node = Some(id);
                self.marked.clear();
            }
            TreeAction::Mark(id) => {
                self.mark_range = None;
                // The row selected so far joins in, so Ctrl+click starts from it.
                if let Some(current) = self.selected_node.filter(|c| !self.marked.contains(c)) {
                    self.marked.push(current);
                }
                if let Some(at) = self.marked.iter().position(|m| *m == id) {
                    self.marked.remove(at);
                    self.selected_node = self.marked.last().copied();
                } else {
                    self.marked.push(id);
                    self.selected_node = Some(id);
                }
            }
            TreeAction::MarkTo(id) => {
                let mut rows = Vec::new();
                visible_rows(&self.config.nodes, None, &mut rows);
                let at = |target: Id| rows.iter().position(|r| r.0 == target);
                // A second Shift+click moves the far end: the range is still taken from
                // where it started, as long as nothing else has been selected since.
                let anchor = match self.mark_range {
                    Some((anchor, end))
                        if !self.marked.is_empty()
                            && self.selected_node == Some(end)
                            && at(anchor).is_some() =>
                    {
                        Some(anchor)
                    }
                    _ => self.selected_node.filter(|s| at(*s).is_some()),
                }
                .unwrap_or(id);
                self.mark_range = Some((anchor, id));
                if let (Some(from), Some(to)) = (at(anchor), at(id)) {
                    let (low, high) = (from.min(to), from.max(to));
                    self.marked = rows[low..=high].iter().map(|r| r.0).collect();
                }
                self.selected_node = Some(id);
            }
            TreeAction::Open(id) => {
                // On a marked row, every marked session opens.
                let rows: Vec<Id> = if self.marked.len() > 1 && self.marked.contains(&id) {
                    let mut marked = Vec::new();
                    in_list_order(&self.config.nodes, &self.marked, true, &mut marked);
                    marked
                        .into_iter()
                        .filter(|m| matches!(self.config.find(*m), Some(Node::Session(_))))
                        .collect()
                } else {
                    vec![id]
                };
                for row in rows {
                    self.open_saved(row);
                }
            }
            TreeAction::ConnectAll(id) => {
                if self.direct_sessions(id).len() > CONNECT_ALL_ASKS_ABOVE {
                    self.pending_connect_all = Some(id);
                    self.tree_asked_by_key = false;
                } else {
                    self.connect_all(id);
                }
            }
            TreeAction::ConnectAllNow(id) => self.connect_all(id),
            TreeAction::Toggle(id) => {
                if let Some(Node::Folder(folder)) = self.config.find_mut(id) {
                    folder.collapsed = !folder.collapsed;
                    self.dirty = true;
                }
            }
            TreeAction::Inspect(id) => self.inspector = Some(InspectTarget::Node(id)),
            TreeAction::StartRename(id, name) => self.renaming = Some((id, name)),
            TreeAction::FinishRename(id, name) => {
                if self.config.name_taken_beside(id, &name) {
                    // Stay in the box so the name can be changed; Esc still cancels.
                    self.info = Some(format!("{name} is already used here"));
                    return;
                }
                self.renaming = None;
                self.info = None;
                if !name.trim().is_empty() {
                    match self.config.find_mut(id) {
                        Some(Node::Folder(f)) => f.name = name,
                        Some(Node::Session(s)) => s.name = name,
                        None => {}
                    }
                    self.dirty = true;
                }
            }
            TreeAction::NewSession(parent) => {
                let in_manager = self.manager_open && ctx.viewport_id() != egui::ViewportId::ROOT;
                self.start_new_session(parent, in_manager);
            }
            TreeAction::NewFolder(parent) => {
                let name = self.config.free_name(parent, "New folder");
                if let Some(id) = self.config.add_folder(parent, &name) {
                    self.reveal_in_tree(id);
                    self.renaming = Some((id, name));
                    self.dirty = true;
                }
            }
            TreeAction::Export(id, with_logins) => self.export_sessions(Some(id), with_logins),
            TreeAction::AskDelete(id) => {
                self.pending_delete = Some(id);
                self.tree_asked_by_key = false;
            }
            TreeAction::AskedByKey => self.tree_asked_by_key = true,
            TreeAction::TakeKeyboard(base, row) => {
                // A name that was refused keeps its box open, and the keyboard in it.
                if self.renaming.is_none() {
                    if let Some(row) = row.or(self.selected_node) {
                        self.selected_node = Some(row);
                        self.scroll_to_node = Some(row);
                        ctx.memory_mut(|m| m.request_focus(row_id(base, row)));
                    }
                }
            }
            TreeAction::Delete(id) => {
                self.pending_delete = None;
                for id in self.group_for(id) {
                    self.config.remove(id);
                    if self.inspector == Some(InspectTarget::Node(id)) {
                        self.inspector = None;
                    }
                }
                self.marked.clear();
                self.dirty = true;
            }
            TreeAction::Move(id, parent) => {
                for id in self.group_for(id) {
                    if Some(id) != parent && self.config.move_node(id, parent, usize::MAX) {
                        self.dirty = true;
                    }
                }
            }
            TreeAction::MoveAt(id, parent, index) => {
                let mut at = index;
                for id in self.group_for(id) {
                    // Taking a row from above the spot moves the spot up with it.
                    let above = self.config.parent_of(id) == Some(parent)
                        && self.config.index_in_parent(id).is_some_and(|i| i < at);
                    let spot = if above { at - 1 } else { at };
                    if Some(id) != parent && self.config.move_node(id, parent, spot) {
                        self.dirty = true;
                        at = spot + 1;
                    }
                }
            }
            TreeAction::SortByName(parent) => {
                if self.config.sort_by_name(parent) {
                    self.dirty = true;
                }
            }
            TreeAction::RowFocused => self.tree_row_focused = true,
            TreeAction::Nudge(id, by) => {
                let place = self
                    .config
                    .parent_of(id)
                    .zip(self.config.index_in_parent(id));
                if let Some((parent, at)) = place {
                    if let Some(to) = at.checked_add_signed(by) {
                        self.config.move_node(id, parent, to);
                        if self.config.index_in_parent(id) != Some(at) {
                            self.dirty = true;
                        }
                    }
                    self.scroll_to_node = Some(id);
                }
            }
            TreeAction::Copy(id) => {
                let rows = self.group_for(id);
                let text = rows
                    .iter()
                    .filter_map(|r| self.config.find(*r).map(|n| n.name().to_string()))
                    .collect::<Vec<_>>()
                    .join("\n");
                // On the clipboard too, so Ctrl+V has something to paste: with nothing
                // there, Windows does not report the keys at all.
                ctx.copy_text(text.clone());
                let keys = if cfg!(target_os = "macos") {
                    "⌘V"
                } else {
                    "Ctrl+V"
                };
                let what = match rows.len() {
                    1 => text.clone(),
                    n => format!("{n} rows"),
                };
                self.info = Some(format!(
                    "Copied {what}. Paste with {keys} on a folder or session."
                ));
                self.copied_rows = Some((rows, text));
            }
            TreeAction::Paste(id, from_keys) => {
                let Some((rows, text)) = self.copied_rows.clone() else {
                    return;
                };
                if from_keys.is_some_and(|k| k.replace("\r\n", "\n") != text) {
                    return;
                }
                let parent = self.folder_at(id);
                self.paste_rows(&rows, parent);
            }
            TreeAction::PasteTopLevel => {
                if let Some((rows, _)) = self.copied_rows.clone() {
                    self.paste_rows(&rows, None);
                }
            }
            TreeAction::ImportSshConfig => self.run_command(ctx, Command::ImportSshConfig),
            TreeAction::Run(command) => self.run_command(ctx, command),
            TreeAction::Duplicate(id) => {
                let rows = self.group_for(id);
                for row in rows {
                    if let Some(parent) = self.config.parent_of(row) {
                        self.paste_rows(&[row], parent);
                    }
                }
            }
            TreeAction::Key(id, key, base) => self.tree_key(ctx, id, key, base),
        }
    }

    /// The sessions directly in a folder, in the order shown.
    fn direct_sessions(&self, id: Id) -> Vec<Id> {
        match self.config.find(id) {
            Some(Node::Folder(f)) => f
                .children
                .iter()
                .filter(|c| matches!(c, Node::Session(_)))
                .map(|c| c.id())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Opens each session directly in the folder in its own tab, and leaves the first showing
    /// with the keyboard on it.
    fn connect_all(&mut self, id: Id) {
        self.pending_connect_all = None;
        let first = self.tabs().len();
        for session in self.direct_sessions(id) {
            self.open_saved(session);
        }
        if self.tabs().len() > first {
            self.set_active_tab(first);
            self.claim_keyboard = Some(self.tabs()[first].focused);
            self.claim_fresh = true;
        }
    }

    /// What an action on this row applies to: every marked row when it is one of them, and
    /// only the outermost, since a folder's contents go wherever it goes.
    fn group_for(&self, id: Id) -> Vec<Id> {
        if !(self.marked.len() > 1 && self.marked.contains(&id)) {
            return vec![id];
        }
        let mut group = Vec::new();
        in_list_order(&self.config.nodes, &self.marked, false, &mut group);
        group
    }

    /// The row that takes the place of the ones a delete of `id` removes: the next one left,
    /// or the last one before them.
    fn row_after_delete(&self, id: Id) -> Option<Id> {
        let gone = self.group_for(id);
        let mut rows = Vec::new();
        visible_rows(&self.config.nodes, None, &mut rows);
        let goes = |row: Id| {
            gone.contains(&row)
                || self
                    .config
                    .ancestors(row)
                    .is_some_and(|path| path.iter().any(|f| gone.contains(&f.id)))
        };
        let at = rows.iter().position(|r| r.0 == id)?;
        let (before, after) = rows.split_at(at);
        let mut left = after.iter().chain(before.iter().rev()).map(|r| r.0);
        left.find(|row| !goes(*row))
    }

    /// Puts the keyboard on the top row of the manager's tree.
    pub(super) fn focus_first_manager_row(&mut self, ctx: &egui::Context) {
        let mut rows = Vec::new();
        visible_rows(&self.config.nodes, None, &mut rows);
        if let (Some(base), Some(first)) = (self.manager_tree_base, rows.first()) {
            self.selected_node = Some(first.0);
            self.scroll_to_node = Some(first.0);
            ctx.memory_mut(|m| m.request_focus(row_id(base, first.0)));
        }
    }

    /// Moves through the tree from the keyboard, the way a file browser's tree does.
    fn tree_key(&mut self, ctx: &egui::Context, id: Id, key: Key, base: egui::Id) {
        let mut rows = Vec::new();
        visible_rows(&self.config.nodes, None, &mut rows);
        let Some(at) = rows.iter().position(|r| r.0 == id) else {
            return;
        };
        let (_, parent, folder_open) = rows[at];
        // Up from the manager's first row goes back to its search.
        if key == Key::ArrowUp && at == 0 && self.manager_tree_base == Some(base) {
            ctx.memory_mut(|m| m.request_focus(super::manager::search_id()));
            return;
        }
        let target = match key {
            Key::ArrowUp => at.checked_sub(1).map(|i| rows[i].0),
            Key::ArrowDown => rows.get(at + 1).map(|r| r.0),
            Key::Home => rows.first().map(|r| r.0),
            Key::End => rows.last().map(|r| r.0),
            // Right opens a folder, then steps into it.
            Key::ArrowRight => match folder_open {
                Some(false) => {
                    self.apply_tree_action(ctx, TreeAction::Toggle(id));
                    None
                }
                Some(true) => rows.get(at + 1).filter(|r| r.1 == Some(id)).map(|r| r.0),
                None => None,
            },
            // Left closes an open folder, otherwise goes up to the folder holding this.
            Key::ArrowLeft => {
                if folder_open == Some(true) {
                    self.apply_tree_action(ctx, TreeAction::Toggle(id));
                    None
                } else {
                    parent
                }
            }
            Key::F2 => {
                let name = self.config.find(id).map(|n| n.name().to_string());
                if let Some(name) = name {
                    self.renaming = Some((id, name));
                }
                None
            }
            Key::Delete => {
                self.pending_delete = Some(id);
                self.tree_asked_by_key = true;
                None
            }
            _ => None,
        };
        if let Some(target) = target {
            self.selected_node = Some(target);
            self.scroll_to_node = Some(target);
            ctx.memory_mut(|m| m.request_focus(row_id(base, target)));
        }
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Past this many sessions, opening a folder's sessions asks first.
const CONNECT_ALL_ASKS_ABOVE: usize = 10;

/// "1 session", "2 sessions".
fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("{n} {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Counts what is inside a folder: its sessions at any depth, the folders in it, and how many
/// of those sessions are open in a tab.
fn tally(
    nodes: &[Node],
    open: &HashSet<Id>,
    sessions: &mut usize,
    folders: &mut usize,
    open_now: &mut usize,
) {
    for node in nodes {
        match node {
            Node::Session(s) => {
                *sessions += 1;
                *open_now += usize::from(open.contains(&s.id));
            }
            Node::Folder(f) => {
                *folders += 1;
                tally(&f.children, open, sessions, folders, open_now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// The name is laid out to stop inside its room, with an ellipsis when cut (#180).
    #[test]
    fn a_long_row_name_is_cut_with_an_ellipsis_inside_its_room() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let ctx = ui.ctx().clone();
            let font = egui::FontId::proportional(13.5);
            let long = "dist-sw-north-bldg14-fl3-rack2-uplink";
            let cut = ctx.fonts_mut(|f| {
                f.layout_job(super::row_name_job(
                    long,
                    font.clone(),
                    egui::Color32::WHITE,
                    90.0,
                ))
            });
            assert!(cut.elided, "the long name was not cut");
            assert!(cut.rows[0].glyphs.last().is_some_and(|g| g.chr == '…'));
            assert!(cut.size().x <= 90.5, "{}", cut.size().x);
            let whole = ctx.fonts_mut(|f| {
                f.layout_job(super::row_name_job(
                    "sw1",
                    font.clone(),
                    egui::Color32::WHITE,
                    90.0,
                ))
            });
            assert_eq!(whole.text(), "sw1");
            assert!(super::name_is_cut(&cut));
            assert!(!super::name_is_cut(&whole));
        });
        out.textures_delta.clear();
    }

    use super::*;

    #[test]
    fn the_protocol_tag_stays_clear_of_the_settings_button() {
        let row = Rect::from_min_size(pos2(0.0, 0.0), vec2(240.0, 26.0));
        assert!(
            tag_anchor(row).x <= settings_button_rect(row).left(),
            "the tag is drawn under the button"
        );
    }

    fn target(protocol: Protocol, host: &str, port: Option<u16>) -> Target {
        Target {
            protocol,
            host: host.into(),
            port,
            line: String::new(),
        }
    }

    #[test]
    fn a_row_says_where_it_connects() {
        let ssh = target(Protocol::Ssh, "10.0.0.1", None);
        assert_eq!(target_text(&ssh, Some("admin"), 9600), "admin@10.0.0.1");
        assert_eq!(target_text(&ssh, None, 9600), "10.0.0.1");
        // The default port is left out, any other is shown.
        let ssh22 = target(Protocol::Ssh, "10.0.0.1", Some(22));
        assert_eq!(target_text(&ssh22, Some("admin"), 9600), "admin@10.0.0.1");
        let ssh2222 = target(Protocol::Ssh, "10.0.0.1", Some(2222));
        assert_eq!(
            target_text(&ssh2222, Some("admin"), 9600),
            "admin@10.0.0.1:2222"
        );
        // Telnet has no login in the address.
        let telnet = target(Protocol::Telnet, "10.0.0.9", Some(2003));
        assert_eq!(target_text(&telnet, Some("admin"), 9600), "10.0.0.9:2003");
        let telnet23 = target(Protocol::Telnet, "10.0.0.9", Some(23));
        assert_eq!(target_text(&telnet23, None, 9600), "10.0.0.9");
        let serial = Target {
            protocol: Protocol::Serial,
            line: "COM3".into(),
            ..Default::default()
        };
        assert_eq!(target_text(&serial, Some("admin"), 115200), "COM3 115200");
    }
}
