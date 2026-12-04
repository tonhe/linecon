//! The session tree.

use super::*;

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
    /// A navigation key on a focused row, and the id the rows are made under.
    Key(Id, Key, egui::Id),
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

#[allow(clippy::too_many_arguments)]
pub(super) fn tree_rows(
    ui: &mut Ui,
    nodes: &[Node],
    depth: usize,
    open: &HashSet<Id>,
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
) {
    for node in nodes {
        let id = node.id();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
        // A known id, so the keyboard can move focus to the next row.
        let response = ui.interact(rect, row_id(base, id), Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, node.name()));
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
            Node::Session(session) => {
                // Filled when open, hollow when not, so this does not rely on color alone.
                if open.contains(&session.id) {
                    ui.painter()
                        .circle_filled(pos2(x + 3.0, y), 4.0, chrome.success);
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
            } else if child.input(|i| i.key_pressed(Key::Escape)) {
                *renaming = None;
            }
        } else {
            let color = if matches!(node, Node::Folder(_)) {
                chrome.muted
            } else {
                chrome.text
            };
            ui.painter().text(
                pos2(text_x, y),
                Align2::LEFT_CENTER,
                node.name(),
                FontId::proportional(13.5),
                color,
            );
            if let Node::Session(session) = node {
                let tag = match session.target.protocol {
                    Protocol::Ssh => "",
                    Protocol::Telnet => "telnet",
                    Protocol::Serial => "serial",
                    Protocol::Raw => "raw",
                };
                ui.painter().text(
                    rect.right_center() - vec2(6.0, 0.0),
                    Align2::RIGHT_CENTER,
                    tag,
                    FontId::proportional(11.0),
                    chrome.muted,
                );
            }
        }

        if scroll_to == Some(id) {
            response.scroll_to_me(Some(Align::Center));
        }
        if response.has_focus() {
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
            for key in TREE_KEYS {
                if !is_renaming && ui.input(|i| i.key_pressed(key)) {
                    actions.push(TreeAction::Key(id, key, base));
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

        // Settings should not be something you have to know to right-click for.
        if response.hovered() || selected == Some(id) {
            let button =
                Rect::from_center_size(rect.right_center() - vec2(16.0, 0.0), vec2(34.0, 24.0));
            let mut child = ui.new_child(UiBuilder::new().max_rect(button));
            let dots = egui::Button::new("···").wrap_mode(egui::TextWrapMode::Extend);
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
        if let Node::Folder(_) = node {
            if response.dnd_hover_payload::<Id>().is_some() {
                ui.painter().rect_stroke(
                    rect,
                    6,
                    Stroke::new(1.0, chrome.accent),
                    StrokeKind::Inside,
                );
            }
            if let Some(dragged) = response.dnd_release_payload::<Id>() {
                actions.push(TreeAction::Move(*dragged, Some(id)));
            }
        }
        // The highlighted row is the one the menu belongs to, unless it is one of a marked
        // group, which the menu then acts on as a whole.
        let in_group = marked.len() > 1 && marked.contains(&id);
        if response.secondary_clicked() && !in_group {
            actions.push(TreeAction::Select(id));
        }
        let group = if in_group { multi } else { None };
        response.context_menu(|ui| {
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
            if ui.button("Settings").clicked() {
                actions.push(TreeAction::Inspect(id));
                ui.close();
            }
            if ui.button("Rename").clicked() {
                actions.push(TreeAction::StartRename(id, node.name().to_string()));
                ui.close();
            }
            ui.separator();
            if ui.button("Copy").clicked() {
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
            if ui.button("Duplicate").clicked() {
                actions.push(TreeAction::Duplicate(id));
                ui.close();
            }
            if let Node::Folder(_) = node {
                ui.separator();
                if ui.button("New session here").clicked() {
                    actions.push(TreeAction::NewSession(Some(id)));
                    ui.close();
                }
                if ui.button("New folder here").clicked() {
                    actions.push(TreeAction::NewFolder(Some(id)));
                    ui.close();
                }
                if ui.button("Export this folder").clicked() {
                    actions.push(TreeAction::Export(id, false));
                    ui.close();
                }
                if ui.button("Export this folder with logins").clicked() {
                    actions.push(TreeAction::Export(id, true));
                    ui.close();
                }
            }
            ui.separator();
            if ui
                .button(RichText::new("Delete").color(chrome.danger))
                .clicked()
            {
                actions.push(TreeAction::AskDelete(id));
                ui.close();
            }
        });

        if let Node::Folder(folder) = node {
            if !folder.collapsed {
                tree_rows(
                    ui,
                    &folder.children,
                    depth + 1,
                    open,
                    chrome,
                    selected,
                    marked,
                    multi,
                    can_paste,
                    scroll_to,
                    renaming,
                    actions,
                    base,
                );
            }
        }
    }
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
        }
        true
    }

    pub(super) fn sidebar(&mut self, ui: &mut Ui, chrome: &Chrome) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("linecon0").size(14.0).color(chrome.text));
            ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                if ui.button("‹").on_hover_text("Hide the sidebar").clicked() {
                    self.sidebar_open = false;
                }
                let add = ui.button("+").on_hover_text("New session or folder");
                egui::Popup::menu(&add).show(|ui| {
                    if ui.button("New session").clicked() {
                        self.start_new_session(self.selected_folder(), false);
                    }
                    if ui.button("New folder").clicked() {
                        self.add_folder_in_selection();
                    }
                    ui.separator();
                    if ui.button("Global settings").clicked() {
                        self.inspector = Some(InspectTarget::Root);
                    }
                });
            });
        });
        ui.add_space(4.0);
        let response = ui.add(
            TextEdit::singleline(&mut self.quick_connect)
                .id(egui::Id::unique("linecon-quick-connect"))
                .hint_text("user@host:port")
                .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut self.focus_sidebar) {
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
            }
        }
        self.status_messages(ui, chrome);
        ui.add_space(6.0);
        self.session_tree(ui, chrome);
    }

    /// Errors and what just happened.
    pub(super) fn status_messages(&self, ui: &mut Ui, chrome: &Chrome) {
        for message in self
            .config_error
            .iter()
            .chain(self.save_error.iter())
            .chain(self.error.iter())
        {
            ui.add_space(4.0);
            ui.label(RichText::new(message).color(chrome.danger).small());
        }
        if let Some(message) = &self.info {
            ui.add_space(4.0);
            ui.label(RichText::new(message).color(chrome.muted).small());
        }
    }

    pub(super) fn has_status_messages(&self) -> bool {
        self.config_error.is_some()
            || self.save_error.is_some()
            || self.error.is_some()
            || self.info.is_some()
    }

    /// The folders and sessions, wherever they are being shown.
    pub(super) fn session_tree(&mut self, ui: &mut Ui, chrome: &Chrome) {
        let open: HashSet<Id> = self
            .panes
            .values()
            .filter_map(|e| e.pane.spec.session_id)
            .collect();
        let mut actions = Vec::new();
        if let Some(id) = self.pending_delete {
            let (name, is_folder) = match self.config.find(id) {
                Some(node) => (node.name().to_string(), matches!(node, Node::Folder(_))),
                None => (String::new(), false),
            };
            let group = self.group_for(id);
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
            egui::Modal::new(egui::Id::unique("linecon-confirm-delete")).show(ui.ctx(), |ui| {
                ui.set_width(340.0);
                ui.label(RichText::new(question).size(15.0));
                ui.add_space(4.0);
                if let Some(line) = &open_line {
                    ui.label(RichText::new(line).color(chrome.muted));
                    ui.add_space(4.0);
                }
                ui.label(RichText::new("This cannot be undone.").color(chrome.muted));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let delete = egui::Button::new(RichText::new("Delete").color(chrome.danger));
                    if ui.add(delete).clicked() {
                        actions.push(TreeAction::Delete(id));
                    }
                    let keep = ui.button("Keep");
                    // Enter takes the harmless answer.
                    if ui.memory(|m| m.focused().is_none()) {
                        keep.request_focus();
                    }
                    if keep.clicked() || keep_key {
                        self.pending_delete = None;
                    }
                });
            });
        }
        if let Some(id) = self.pending_connect_all {
            let ids = self.direct_sessions(id);
            let keep_key = ui.input(|i| i.key_pressed(Key::Escape));
            egui::Modal::new(egui::Id::unique("linecon-confirm-connect-all")).show(
                ui.ctx(),
                |ui| {
                    ui.set_width(340.0);
                    ui.label(RichText::new(format!("Open {} sessions?", ids.len())).size(15.0));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button("Open").clicked() {
                            actions.push(TreeAction::ConnectAllNow(id));
                        }
                        let cancel = ui.button("Cancel");
                        // Enter takes the harmless answer.
                        if ui.memory(|m| m.focused().is_none()) {
                            cancel.request_focus();
                        }
                        if cancel.clicked() || keep_key {
                            self.pending_connect_all = None;
                        }
                    });
                },
            );
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Out and back, not cloned: this runs every frame, over every session.
                let multi = (self.marked.len() > 1).then(|| {
                    let sessions = self
                        .marked
                        .iter()
                        .filter(|m| matches!(self.config.find(**m), Some(Node::Session(_))))
                        .count();
                    (self.group_for(self.marked[0]).len(), sessions)
                });
                let nodes = std::mem::take(&mut self.config.nodes);
                tree_rows(
                    ui,
                    &nodes,
                    0,
                    &open,
                    chrome,
                    self.selected_node,
                    &self.marked,
                    multi,
                    self.copied_rows.is_some(),
                    self.scroll_to_node.take(),
                    &mut self.renaming,
                    &mut actions,
                    ui.scope_id(),
                );
                self.config.nodes = nodes;
                if self.config.nodes.is_empty() {
                    ui.add_space(12.0);
                    ui.label(RichText::new("No saved sessions yet.").color(chrome.muted));
                }
                // Clicking the empty space below clears the selection, back to the top level.
                // Short of the bottom by the row spacing, or it would always need a scrollbar.
                let height = ui.available_height() - ui.spacing().item_spacing.y;
                let below = ui
                    .allocate_response(vec2(ui.available_width(), height.max(0.0)), Sense::click());
                if below.clicked() {
                    self.selected_node = None;
                }
                let can_paste = self.copied_rows.is_some();
                below.context_menu(|ui| {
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
                    ui.separator();
                    if ui.button("Import SSH config…").clicked() {
                        actions.push(TreeAction::ImportSshConfig);
                        ui.close();
                    }
                });
                // Dropping on empty space moves back to the top level.
                let rest = ui.allocate_response(ui.available_size(), Sense::click());
                if let Some(payload) = rest.dnd_release_payload::<Id>() {
                    actions.push(TreeAction::Move(*payload, None));
                }
            });
        for action in actions {
            self.apply_tree_action(ui.ctx(), action);
        }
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
        if let Some(id) = self.config.add_folder(self.selected_folder(), "New folder") {
            self.reveal_in_tree(id);
            self.renaming = Some((id, "New folder".to_string()));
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
                let from = self.selected_node.and_then(at).or_else(|| at(id));
                if let (Some(from), Some(to)) = (from, at(id)) {
                    let (low, high) = (from.min(to), from.max(to));
                    self.marked = rows[low..=high].iter().map(|r| r.0).collect();
                }
                self.selected_node = Some(id);
            }
            TreeAction::Open(id) => {
                // On a marked row, every marked session opens.
                let rows: Vec<Id> = if self.marked.len() > 1 && self.marked.contains(&id) {
                    self.marked
                        .iter()
                        .copied()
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
                self.renaming = None;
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
                if let Some(id) = self.config.add_folder(parent, "New folder") {
                    self.reveal_in_tree(id);
                    self.renaming = Some((id, "New folder".to_string()));
                    self.dirty = true;
                }
            }
            TreeAction::Export(id, with_logins) => self.export_sessions(Some(id), with_logins),
            TreeAction::AskDelete(id) => self.pending_delete = Some(id),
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
        let first = self.tabs.len();
        for session in self.direct_sessions(id) {
            self.open_saved(session);
        }
        if self.tabs.len() > first {
            self.active_tab = first;
            self.claim_keyboard = Some(self.tabs[first].focused);
            self.claim_fresh = true;
        }
    }

    /// What an action on this row applies to: every marked row when it is one of them, and
    /// only the outermost, since a folder's contents go wherever it goes.
    fn group_for(&self, id: Id) -> Vec<Id> {
        if !(self.marked.len() > 1 && self.marked.contains(&id)) {
            return vec![id];
        }
        self.marked
            .iter()
            .copied()
            .filter(|m| {
                let inside_another = self
                    .config
                    .ancestors(*m)
                    .is_some_and(|path| path.iter().any(|f| self.marked.contains(&f.id)));
                !inside_another
            })
            .collect()
    }

    /// Moves through the tree from the keyboard, the way a file browser's tree does.
    fn tree_key(&mut self, ctx: &egui::Context, id: Id, key: Key, base: egui::Id) {
        let mut rows = Vec::new();
        visible_rows(&self.config.nodes, None, &mut rows);
        let Some(at) = rows.iter().position(|r| r.0 == id) else {
            return;
        };
        let (_, parent, folder_open) = rows[at];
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
