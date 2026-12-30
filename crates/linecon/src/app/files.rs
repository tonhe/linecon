//! The file transfer panel.

use super::*;

pub(super) use crate::sftp_pane::{human_size, progress_text};

/// Give a form's text field the keyboard the first frame it shows, selecting the
/// first `select_to` characters when asked.
fn focus_form_field(
    ui: &mut Ui,
    response: &egui::Response,
    key: egui::Id,
    select_to: Option<usize>,
) {
    if ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false) {
        return;
    }
    ui.data_mut(|d| d.insert_temp(key, true));
    response.request_focus();
    if let Some(end) = select_to {
        let mut state =
            egui::text_edit::TextEditState::load(ui.ctx(), response.id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(end),
            )));
        state.store(ui.ctx(), response.id);
    }
}

/// True when Esc is pressed with the keyboard on one of these buttons.
fn escape_on(ui: &mut Ui, buttons: [&egui::Response; 2]) -> bool {
    let Some(button) = buttons.into_iter().find(|b| b.has_focus()) else {
        return false;
    };
    // Without this, egui drops the focus on Esc before the form sees it.
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(
            button.id,
            egui::EventFilter {
                escape: true,
                ..Default::default()
            },
        );
    });
    ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
}

/// A New folder or Rename form is done with: the list has the keyboard again, and does
/// not act on the key that closed the form.
fn leave_form(ui: &mut Ui, sftp: &mut SftpPane) {
    ui.input_mut(|i| {
        i.consume_key(egui::Modifiers::NONE, Key::Enter);
        i.consume_key(egui::Modifiers::NONE, Key::Escape);
    });
    sftp.focus_list = true;
}

/// The buttons of one of the file browser's questions. The harmless answer takes the
/// keyboard when the question first appears, so Enter keeps, and Esc on either button
/// keeps too. `Some(true)` is the answer that changes something.
fn question_buttons(ui: &mut Ui, asked: egui::Id, answer: &str, keep: &str) -> Option<bool> {
    let first = ui.data_mut(|d| !std::mem::replace(d.get_temp_mut_or_default::<bool>(asked), true));
    let chosen = ui
        .horizontal_wrapped(|ui| {
            let answer = ui.button(answer);
            let keep = ui.button(keep);
            if first {
                keep.request_focus();
            }
            let escaped = escape_on(ui, [&answer, &keep]);
            // The list takes the keyboard back this same frame and must not act on the key
            // that answered.
            if answer.clicked() || keep.clicked() {
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            }
            if answer.clicked() {
                Some(true)
            } else if keep.clicked() || escaped {
                Some(false)
            } else {
                None
            }
        })
        .inner;
    if chosen.is_some() {
        ui.data_mut(|d| d.remove::<bool>(asked));
    }
    chosen
}

/// The words for a key file that is keeping the browser from connecting.
fn key_wait(ui: &Ui, sftp: &SftpPane) -> Option<String> {
    let began = sftp.state.lock().unwrap().key_wait_began?;
    if let Some(left) = crate::pane::key_wait_words_in(began) {
        ui.ctx().request_repaint_after(left);
    }
    crate::pane::key_wait_words(began, &sftp.key_file)
}

/// A short plain sentence for the failures people meet most, so the panel says what to
/// do about it. The server's own words stay in the hover text.
fn friendly_error(error: &str) -> Option<&'static str> {
    let lower = error.to_lowercase();
    if lower.contains("subsystem") {
        Some("This device doesn't offer SFTP, so its files can't be browsed here.")
    } else {
        None
    }
}

pub(super) fn downloads_dir() -> std::path::PathBuf {
    directories::UserDirs::new()
        .and_then(|d| d.download_dir().map(ToOwned::to_owned))
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().to_owned()))
        .unwrap_or_else(std::env::temp_dir)
}

/// The height the host key buttons take when they wrap at the width left in `ui`. A button
/// wider than the row wraps its own text, which makes it taller.
fn host_key_buttons_height(ui: &Ui) -> f32 {
    let style = ui.style();
    let font = egui::TextStyle::Button.resolve(style);
    let spacing = &style.spacing;
    let avail = ui.available_width();
    let (mut total, mut row_height, mut used) = (0.0_f32, 0.0_f32, 0.0_f32);
    for text in ["Trust and remember", "Connect once", "Cancel"] {
        let galley = ui
            .painter()
            .layout_no_wrap(text.into(), font.clone(), Color32::WHITE);
        let width = galley.size().x + spacing.button_padding.x * 2.0;
        let lines = (width / avail.max(1.0)).ceil().max(1.0);
        let height =
            (lines * galley.size().y + spacing.button_padding.y * 2.0).max(spacing.interact_size.y);
        if used > 0.0 && used + spacing.item_spacing.x + width > avail {
            total += row_height + spacing.item_spacing.y;
            row_height = 0.0;
            used = 0.0;
        }
        used += width.min(avail)
            + if used > 0.0 {
                spacing.item_spacing.x
            } else {
                0.0
            };
        row_height = row_height.max(height);
    }
    total + row_height + spacing.item_spacing.y
}

pub(super) fn files_body(ui: &mut Ui, pane: super::PaneId, sftp: &mut SftpPane, chrome: &Chrome) {
    // Each pane has its own forms, so each keeps its own "already took the keyboard" mark.
    let new_folder_key = egui::Id::unique(("files-new-folder-focused", pane));
    let rename_key = egui::Id::unique(("files-rename-focused", pane));
    let (path, entries, busy, error, incomplete, info, saved_dir, progress, question, connected) = {
        let mut s = sftp.state.lock().unwrap();
        // Looked at now, so the tab's "transfer done" mark has done its job.
        s.transfer_result = None;
        (
            s.path.clone(),
            s.entries.clone(),
            s.busy,
            s.error.clone(),
            s.incomplete.clone(),
            s.info.clone(),
            s.saved_dir.clone(),
            s.progress.clone(),
            s.question.clone(),
            s.connected,
        )
    };

    match &question {
        Some(Question::HostKey(key)) => {
            let who = host_key_who(&sftp.host, key);
            let (heading, color) = host_key_heading(key, &who, chrome);
            ui.label(RichText::new(heading).color(color));
            // The long text scrolls, so the buttons below stay in view. They wrap, so the room
            // kept for them is worked out from how many rows they take at this width.
            let room = (ui.available_height() - host_key_buttons_height(ui)).max(48.0);
            egui::ScrollArea::vertical()
                .id_salt("linecon-files-host-key")
                .max_height(room)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    host_key_details(ui, key, egui::Id::unique("linecon-files-host-key"), chrome);
                });
            if let Some(verdict) = host_key_buttons(ui, key, None, chrome) {
                sftp.answer_host_key(verdict);
            }
            return;
        }
        Some(Question::Prompt(prompt)) => {
            sftp.answer_text.resize(prompt.fields.len(), String::new());
            if !sftp.host.is_empty() {
                ui.label(RichText::new(format!("Signing in to {}", sftp.host)).color(chrome.muted));
            }
            super::cards::prompt_header(ui, prompt, chrome);
            ui.add_space(4.0);
            let mut submit = false;
            for (index, field) in prompt.fields.iter().enumerate() {
                let label = ui.label(field.text.trim_end_matches([' ', ':'])).id;
                let response = ui
                    .add(
                        TextEdit::singleline(&mut sftp.answer_text[index])
                            .password(!field.echo)
                            .id(egui::Id::unique(("linecon-files-prompt", index)))
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label);
                if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    submit = true;
                }
                let idle = ui.ctx().memory(|m| m.focused().is_none());
                if index == 0 && (idle || sftp.prompt_needs_focus) && !submit {
                    response.request_focus();
                    sftp.prompt_needs_focus = false;
                }
            }
            let mut decided = None;
            ui.horizontal_wrapped(|ui| {
                if chrome.add_main_button(ui, "Continue").clicked() || submit {
                    decided = Some(Some(sftp.answer_text.clone()));
                }
                if ui.button("Cancel").clicked() {
                    decided = Some(None);
                }
            });
            if let Some(answers) = decided {
                sftp.answer_prompt(answers);
            }
            return;
        }
        None => {}
    }

    // The warnings come above the error line: an error that appears under a press on
    // Dismiss would move the button away and lose the click.
    // Long ones scroll in their half of the panel, so they never push the buttons out of it.
    egui::ScrollArea::vertical()
        .id_salt("linecon-files-warnings")
        .max_height((ui.available_height() / 2.0).max(48.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (path, warning) in &incomplete {
                ui.label(RichText::new(warning).color(chrome.danger).size(12.0))
                    .on_hover_text(linecon_engine::sftp::printable(path));
                // The layer too: in the frame where a tab moves to a new window, both windows draw it.
                let id = egui::Id::unique(("linecon-files-dismiss", ui.layer_id(), pane, path));
                let dismiss = ui
                    .scope_builder(egui::UiBuilder::new().scope_id(id), |ui| {
                        ui.small_button("Dismiss")
                    })
                    .inner;
                if dismiss.clicked() {
                    let mut s = sftp.state.lock().unwrap();
                    s.incomplete.retain(|(p, _)| p != path);
                }
            }
            if let Some(error) = &error {
                match friendly_error(error).filter(|_| !connected) {
                    Some(plain) => {
                        ui.label(RichText::new(plain).color(chrome.danger).size(12.0))
                            .on_hover_text(error);
                    }
                    None => {
                        ui.label(RichText::new(error).color(chrome.danger).size(12.0));
                    }
                }
            }
        });
    // What had the keyboard goes away with the connection, and the terminal takes it when
    // nothing has it, so it is handed to whatever stands in for the list.
    let pass = ui.ctx().cumulative_pass_nr();
    if !connected {
        let held = sftp.take_panel_focus(pass);
        sftp.list_gone = true;
        let stand_in = if busy {
            let says = key_wait(ui, sftp).unwrap_or_else(|| "Connecting\u{2026}".to_string());
            let waiting = egui::Label::new(RichText::new(says).color(chrome.muted));
            Some(ui.add(waiting.sense(Sense::focusable_noninteractive())))
        } else if error.is_some() {
            let retry = ui.button("Try again");
            sftp.retry |= retry.clicked();
            Some(retry)
        } else {
            None
        };
        if let Some(stand_in) = stand_in.filter(|_| held) {
            stand_in.request_focus();
        }
        return;
    }
    if std::mem::take(&mut sftp.list_gone) && sftp.take_panel_focus(pass) {
        sftp.focus_list = true;
    }

    // The forms sit below the list, so opening one never moves a row from under the pointer.
    let any_form = sftp.new_folder.is_some()
        || sftp.renaming.is_some()
        || sftp.confirm_delete.is_some()
        || sftp.confirm_overwrite.is_some();
    if sftp.new_folder.is_none() {
        ui.data_mut(|d| d.remove::<bool>(new_folder_key));
    }
    if sftp.renaming.is_none() {
        ui.data_mut(|d| d.remove::<bool>(rename_key));
    }
    let keys = (new_folder_key, rename_key);
    if !sftp.question_pending() {
        ui.data_mut(|d| d.remove::<bool>(rename_key.with("question")));
    }
    // A form below the list needs room of its own, or it would draw over what is above it.
    let needed = SHORT_PANEL + if any_form { FORM_ROOM } else { 0.0 };
    let short = ui.available_height() < needed;
    // A transfer that ended took its button with it: the list gets the keyboard.
    if progress.is_none() && sftp.take_cancel_focus(ui.ctx().cumulative_pass_nr()) {
        sftp.focus_list = true;
    }
    let listing = Listing {
        pane,
        path,
        entries,
        busy,
        info,
        saved_dir,
        progress,
        any_form,
        short,
        keys,
    };
    if !short {
        files_listing(ui, sftp, chrome, listing);
        return;
    }
    // A transfer comes first, so it can be seen and cancelled without scrolling.
    if let Some(progress) = &listing.progress {
        transfer_progress(ui, listing.pane, sftp, progress);
    }
    // The rest scrolls as one, a question or form first. The list is always there, so it
    // can keep or take back the keyboard, and the terminal does not get it by default.
    egui::ScrollArea::vertical()
        .id_salt("linecon-files-short")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let shown = egui::Id::unique(("linecon-files-short-form", pane));
            if listing.any_form {
                // A form that has just opened is brought into view.
                if !ui
                    .data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<bool>(shown), true))
                {
                    ui.scroll_to_cursor(Some(Align::TOP));
                }
                files_forms(ui, sftp, chrome, new_folder_key, rename_key);
                ui.separator();
            } else {
                ui.data_mut(|d| d.remove::<bool>(shown));
            }
            files_listing(ui, sftp, chrome, listing);
        });
}

/// What the panel shows of a connected device.
struct Listing {
    pane: super::PaneId,
    path: String,
    entries: Vec<linecon_engine::sftp::DirEntry>,
    busy: bool,
    info: Option<String>,
    saved_dir: Option<std::path::PathBuf>,
    progress: Option<crate::sftp_pane::Progress>,
    any_form: bool,
    short: bool,
    /// The "already took the keyboard" marks of the New folder and Rename forms.
    keys: (egui::Id, egui::Id),
}

/// A panel with less height than this scrolls its listing.
const SHORT_PANEL: f32 = 300.0;
/// The height an open form takes, with a long name in a narrow panel.
const FORM_ROOM: f32 = 200.0;

/// The transfer under way: the file, how far it is, and a way to stop it.
fn transfer_progress(
    ui: &mut Ui,
    pane: super::PaneId,
    sftp: &mut SftpPane,
    progress: &crate::sftp_pane::Progress,
) {
    let fraction = progress
        .total
        .filter(|t| *t > 0)
        .map(|t| progress.done as f32 / t as f32);
    ui.label(RichText::new(linecon_engine::sftp::printable(&progress.name)).size(12.0));
    let elapsed = progress.started.map(|t| t.elapsed()).unwrap_or_default();
    let text = progress_text(progress.upload, progress.done, progress.total, elapsed);
    ui.add(egui::ProgressBar::new(fraction.unwrap_or(0.0)));
    // The words go under the bar, where they wrap. They keep the height of the longest
    // ones, or Cancel would move under the pointer as the speed and time left change.
    let longest = "Downloading 1023.9 MB of 1023.9 MB (100%), 1023.9 MB/s, about 999 h 59 min left";
    let font = egui::FontId::proportional(12.0);
    let color = ui.visuals().text_color();
    let width = ui.available_width();
    let height = ui
        .painter()
        .layout(longest.into(), font, color, width)
        .size()
        .y;
    ui.allocate_ui(egui::vec2(width, height), |ui| {
        ui.set_min_height(height);
        ui.label(RichText::new(text).size(12.0));
    });
    // The speed and time left change with the clock, not only with the data.
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(500));
    // The transfer stops between blocks, which takes a while on a slow link. The button
    // stays enabled meanwhile: a disabled one drops the keyboard, and the terminal takes it.
    let cancelling = sftp.cancelling();
    let label = if cancelling {
        "Cancelling\u{2026}"
    } else {
        "Cancel transfer"
    };
    // Its own id: a warning that appears above it must not take the keyboard off it. The
    // layer too: in the frame where a tab moves to a new window, both windows draw it.
    let id = egui::Id::unique(("linecon-files-cancel", ui.layer_id(), pane));
    let button = ui
        .scope_builder(egui::UiBuilder::new().scope_id(id), |ui| ui.button(label))
        .inner;
    sftp.cancel_focused = button.has_focus().then(|| ui.ctx().cumulative_pass_nr());
    if button.clicked() && !cancelling {
        sftp.cancel_transfer();
    }
}

/// The path, the buttons, any open form and the files.
fn files_listing(ui: &mut Ui, sftp: &mut SftpPane, chrome: &Chrome, listing: Listing) {
    let Listing {
        pane,
        path,
        entries,
        busy,
        info,
        saved_dir,
        progress,
        any_form,
        short,
        keys: (new_folder_key, rename_key),
    } = listing;

    // The path is a box: type or paste one and press Enter to go there, or select and copy it.
    let path_id = ui.scope_id().with("linecon-files-path");
    if !ui.memory(|m| m.has_focus(path_id)) {
        sftp.path_text.clone_from(&path);
    }
    let path_box = ui.add(
        TextEdit::singleline(&mut sftp.path_text)
            .id(path_id)
            .font(egui::TextStyle::Monospace)
            .desired_width(f32::INFINITY),
    );
    ui.ctx()
        .accesskit_node_builder(path_box.id, |node| node.set_label("Path"));
    if path_box.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        let typed = sftp.path_text.trim().to_string();
        if !typed.is_empty() && typed != path {
            sftp.list(&typed);
        }
    }
    // The buttons wrap: a row wider than the panel would push the terminal over it.
    ui.horizontal_wrapped(|ui| {
        // While the device is answering, a second click would only queue the action again.
        let idle = |ui: &mut Ui, label| ui.add_enabled(!busy, egui::Button::new(label)).clicked();
        if idle(ui, "Up") {
            sftp.list(&linecon_engine::sftp::parent(&path));
        }
        if idle(ui, "Refresh") {
            sftp.list(&path);
        }
        if idle(ui, "New folder") {
            sftp.open_new_folder();
        }
        if idle(ui, "Upload") {
            sftp.pick_upload = true;
        }
        // Download takes the selected file; a folder has its own menu entry.
        let file = sftp.selected.as_ref().and_then(|name| {
            entries
                .iter()
                .find(|e| e.name == *name && !e.attrs.is_dir())
        });
        let download = ui.add_enabled(!busy && file.is_some(), egui::Button::new("Download"));
        if download.clicked() {
            if let Some(file) = file {
                sftp.download(&file.name, &downloads_dir());
            }
        }
        if busy {
            ui.spinner();
            let doing = sftp.state.lock().unwrap().doing;
            let doing = doing.unwrap_or("Loading\u{2026}");
            ui.label(RichText::new(doing).color(chrome.muted).size(12.0));
        }
    });
    if let Some(info) = &info {
        ui.horizontal_wrapped(|ui| {
            let notice = ui.label(RichText::new(info).color(chrome.muted).size(12.0));
            if let Some(dir) = &saved_dir {
                notice.on_hover_text(linecon_engine::sftp::printable(&dir.to_string_lossy()));
                if ui.small_button("Show in folder").clicked() {
                    sftp.reveal = Some(dir.clone());
                }
            }
            if ui.small_button("Dismiss").clicked() {
                let mut s = sftp.state.lock().unwrap();
                s.info = None;
                s.saved_dir = None;
            }
        });
    }
    if let Some(progress) = progress.as_ref().filter(|_| !short) {
        transfer_progress(ui, pane, sftp, progress);
    }

    if any_form && !short {
        egui::Panel::bottom("linecon-files-forms")
            .resizable(false)
            .frame(egui::Frame::new())
            .show(ui, |ui| {
                ui.separator();
                files_forms(ui, sftp, chrome, new_folder_key, rename_key);
            });
    }

    ui.separator();
    if entries.is_empty() && !busy {
        ui.label(
            RichText::new("Empty. Drop files here to upload.")
                .color(chrome.muted)
                .size(12.0),
        );
    }
    // The list as a whole takes the keyboard, so the terminal behind it stops hearing keys.
    let list_id = ui.scope_id().with("linecon-files-list");
    let list = ui.interact(
        ui.available_rect_before_wrap(),
        list_id,
        Sense::focusable_noninteractive(),
    );
    list.widget_info(|| egui::WidgetInfo::labeled(egui::Role::List, true, "File list"));
    let mut scroll_to_selected = false;
    if std::mem::take(&mut sftp.focus_list) {
        list.request_focus();
        // The keyboard is no use on a list that is scrolled out of sight.
        if sftp.selected.is_some() {
            scroll_to_selected = true;
        } else if short {
            ui.scroll_to_cursor(Some(Align::TOP));
        }
    }
    if list.has_focus() {
        // An open row menu has the keys: the list behind it ignores them, and Esc closes
        // only the menu.
        let menu_open = egui::Popup::is_any_open(ui.ctx());
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                list_id,
                egui::EventFilter {
                    vertical_arrows: true,
                    // With a question open Esc answers it, and the keyboard stays here.
                    escape: sftp.question_pending() || sftp.confirm_close || menu_open,
                    ..Default::default()
                },
            );
        });
        let no_form = !menu_open
            && sftp.new_folder.is_none()
            && sftp.renaming.is_none()
            && !sftp.question_pending();
        let at = sftp
            .selected
            .as_ref()
            .and_then(|name| entries.iter().position(|e| e.name == *name));
        let press = |key: Key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        if !menu_open && press(Key::Escape) {
            if sftp.question_pending() || sftp.confirm_close {
                sftp.confirm_delete = None;
                sftp.confirm_overwrite = None;
                sftp.confirm_close = false;
            } else {
                ui.memory_mut(|m| m.surrender_focus(list_id));
            }
        } else if no_form && !entries.is_empty() {
            let last = entries.len() - 1;
            let moved = if press(Key::ArrowDown) {
                Some(at.map_or(0, |at| (at + 1).min(last)))
            } else if press(Key::ArrowUp) {
                Some(at.map_or(0, |at| at.saturating_sub(1)))
            } else if press(Key::Home) {
                Some(0)
            } else if press(Key::End) {
                Some(last)
            } else {
                None
            };
            if let Some(to) = moved {
                sftp.selected = Some(entries[to].name.clone());
                scroll_to_selected = true;
            }
            if let Some(entry) = at.map(|at| &entries[at]) {
                if press(Key::Enter) {
                    if entry.attrs.is_dir() {
                        sftp.list(&linecon_engine::sftp::join(&path, &entry.name));
                    } else {
                        sftp.download(&entry.name, &downloads_dir());
                    }
                } else if press(Key::Menu)
                    || ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F10))
                {
                    sftp.menu_request = true;
                } else if press(Key::F2) {
                    sftp.open_rename(&entry.name);
                } else if press(Key::Delete) {
                    sftp.ask_delete(&entry.name, entry.attrs.is_dir());
                }
            }
        }
        if no_form && press(Key::Backspace) {
            sftp.list(&linecon_engine::sftp::parent(&path));
        }
    }
    let list_focused = list.has_focus();
    // Names, sizes and dates line up under their headings; the date column needs room.
    let with_date = ui.available_width() >= DATE_MIN_WIDTH;
    let date_room = if with_date { DATE_WIDTH } else { 0.0 };
    {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        let head = |text: &str| RichText::new(text).size(11.0).color(chrome.muted);
        let right = rect.right() - 6.0;
        ui.put(
            egui::Rect::from_min_size(rect.min + vec2(6.0, 0.0), vec2(80.0, rect.height())),
            egui::Label::new(head("Name")),
        );
        let size_right = right - date_room;
        ui.put(
            egui::Rect::from_min_max(
                egui::pos2(size_right - SIZE_WIDTH, rect.top()),
                egui::pos2(size_right, rect.bottom()),
            ),
            egui::Label::new(head("Size")),
        );
        if with_date {
            ui.put(
                egui::Rect::from_min_max(
                    egui::pos2(right - DATE_WIDTH + 8.0, rect.top()),
                    egui::pos2(right, rect.bottom()),
                ),
                egui::Label::new(head("Modified")),
            );
        }
    }
    let mut rows = |ui: &mut Ui| {
        for entry in &entries {
            let is_dir = entry.attrs.is_dir();
            let (rect, row) =
                ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
            // The row a menu, the Rename form or the Delete question is about.
            let marked = row.context_menu_opened()
                || sftp
                    .renaming
                    .as_ref()
                    .is_some_and(|(from, _)| *from == entry.name)
                || sftp
                    .confirm_delete
                    .as_ref()
                    .is_some_and(|(name, _)| *name == entry.name);
            row.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    marked,
                    linecon_engine::sftp::printable(&entry.name),
                )
            });
            let on_row = sftp.selected.as_deref() == Some(entry.name.as_str());
            if row.clicked() || row.secondary_clicked() {
                sftp.selected = Some(entry.name.clone());
                // The keys that follow are meant for this file, not for the device.
                list.request_focus();
            }
            if on_row && scroll_to_selected {
                ui.scroll_to_rect(rect, None);
            }
            if marked || (on_row && list_focused) {
                ui.painter().rect_filled(rect, 5, chrome.selected);
            } else if row.hovered() {
                ui.painter().rect_filled(rect, 5, chrome.hover);
            }
            let color = if is_dir { chrome.accent } else { chrome.text };
            let name_font = FontId::proportional(13.0);
            let mut name_room = rect.width() - 12.0;
            let mut right_edge = rect.right() - 6.0;
            if let (true, Some(secs)) = (with_date, entry.attrs.modified) {
                let galley = ui.painter().layout_no_wrap(
                    crate::sftp_pane::shown_date(secs),
                    FontId::proportional(11.0),
                    chrome.muted,
                );
                ui.painter().galley(
                    egui::pos2(
                        right_edge - galley.size().x,
                        rect.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    chrome.muted,
                );
            }
            right_edge -= date_room;
            name_room -= date_room;
            if let (false, Some(size)) = (is_dir, entry.attrs.size) {
                let size_galley = ui.painter().layout_no_wrap(
                    human_size(size),
                    FontId::proportional(11.0),
                    chrome.muted,
                );
                name_room -= size_galley.size().x + 8.0;
                ui.painter().galley(
                    egui::pos2(
                        right_edge - size_galley.size().x,
                        rect.center().y - size_galley.size().y / 2.0,
                    ),
                    size_galley,
                    chrome.muted,
                );
            }
            let full = crate::sftp_pane::shown_name(entry);
            let shown = fit_name(ui, &full, &name_font, name_room);
            let cut = shown != full;
            ui.painter().text(
                rect.left_center() + vec2(6.0, 0.0),
                Align2::LEFT_CENTER,
                &shown,
                name_font,
                color,
            );
            let row = if cut {
                row.on_hover_text(linecon_engine::sftp::printable(&entry.name))
            } else {
                row
            };
            if row.double_clicked() {
                if is_dir {
                    sftp.list(&linecon_engine::sftp::join(&path, &entry.name));
                } else {
                    sftp.download(&entry.name, &downloads_dir());
                }
            }
            // A menu asked for from the keyboard opens beside the row, not at the pointer.
            let mut popup = egui::Popup::context_menu(&row);
            let mut just_asked = false;
            if on_row && std::mem::take(&mut sftp.menu_request) {
                just_asked = true;
                let at = rect.left_center() + vec2(24.0, 0.0);
                sftp.menu_at = Some((entry.name.clone(), at));
                popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
            }
            if let Some((name, at)) = sftp.menu_at.clone() {
                if name == entry.name {
                    if just_asked || popup.is_open() {
                        popup = popup.at_position(at);
                    } else {
                        sftp.menu_at = None;
                    }
                }
            }
            popup.show(|ui| {
                if is_dir {
                    if ui.button("Open").clicked() {
                        sftp.list(&linecon_engine::sftp::join(&path, &entry.name));
                        ui.close();
                    }
                    if ui.button("Download").clicked() {
                        sftp.download_folder(&entry.name, &downloads_dir());
                        ui.close();
                    }
                } else if ui.button("Download").clicked() {
                    sftp.download(&entry.name, &downloads_dir());
                    ui.close();
                }
                if ui.button("Download to...").clicked() {
                    sftp.pick_folder = Some((entry.name.clone(), is_dir));
                    ui.close();
                }
                if ui.button("Rename").clicked() {
                    sftp.open_rename(&entry.name);
                    ui.close();
                }
                if ui
                    .button(RichText::new("Delete").color(chrome.danger))
                    .clicked()
                {
                    sftp.ask_delete(&entry.name, is_dir);
                    ui.close();
                }
            });
        }
    };
    if short {
        rows(ui);
    } else {
        // No least height: with a form open below, the rows would draw over it.
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(ui, rows);
    }
}

/// New folder, Rename, Delete and Replace, each only while it is open.
fn files_forms(
    ui: &mut Ui,
    sftp: &mut SftpPane,
    chrome: &Chrome,
    new_folder_key: egui::Id,
    rename_key: egui::Id,
) {
    if let Some(name) = sftp.new_folder.as_mut() {
        let label = ui
            .label(RichText::new("Folder name").size(12.0).color(chrome.muted))
            .id;
        let response = ui
            .add(TextEdit::singleline(name).desired_width(f32::INFINITY))
            .labelled_by(label);
        focus_form_field(ui, &response, new_folder_key, None);
        let submit = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let escaped = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape));
        // Enter with nothing typed keeps the keyboard in the field.
        if submit && name.is_empty() {
            response.request_focus();
        }
        let mut create = None;
        let mut dismiss = escaped;
        ui.horizontal_wrapped(|ui| {
            let ok = ui.button("Create");
            let cancel = ui.button("Cancel");
            if (ok.clicked() || submit) && !name.is_empty() {
                create = Some(name.clone());
            }
            dismiss |= cancel.clicked() || escape_on(ui, [&ok, &cancel]);
        });
        let done = create.is_some() || dismiss;
        if let Some(name) = create {
            sftp.mkdir(&name);
        }
        if done {
            sftp.new_folder = None;
            leave_form(ui, sftp);
        }
    } else {
        ui.data_mut(|d| d.remove::<bool>(new_folder_key));
    }
    if let Some((from, to)) = sftp.renaming.as_mut() {
        // One line, so a long name does not push the buttons out of a short window. The
        // field below holds the whole name.
        let font = FontId::proportional(12.0);
        let room = ui.available_width()
            - ui.painter()
                .layout_no_wrap("Rename ".into(), font.clone(), chrome.muted)
                .size()
                .x;
        let label = ui
            .label(
                RichText::new(format!(
                    "Rename {}",
                    fit_name(ui, &linecon_engine::sftp::printable(from), &font, room)
                ))
                .font(font)
                .color(chrome.muted),
            )
            .id;
        let response = ui
            .add(TextEdit::singleline(to).desired_width(f32::INFINITY))
            .labelled_by(label);
        let select = to.rfind('.').filter(|i| *i > 0).unwrap_or(to.len());
        let select = to[..select].chars().count();
        focus_form_field(ui, &response, rename_key, Some(select));
        let submit = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let escaped = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape));
        // Enter with nothing typed keeps the keyboard in the field.
        if submit && to.is_empty() {
            response.request_focus();
        }
        let (from, to) = (from.clone(), to.clone());
        let mut close = escaped;
        ui.horizontal_wrapped(|ui| {
            let ok = ui.button("Rename");
            let cancel = ui.button("Cancel");
            if (ok.clicked() || submit) && !to.is_empty() {
                sftp.rename(&from, &to);
                close = true;
            }
            close |= cancel.clicked() || escape_on(ui, [&ok, &cancel]);
        });
        if close {
            sftp.renaming = None;
            leave_form(ui, sftp);
        }
    } else {
        ui.data_mut(|d| d.remove::<bool>(rename_key));
    }
    // Deleting and replacing files on a device cannot be undone, so they ask first.
    if let Some((name, is_dir)) = sftp.confirm_delete.clone() {
        let shown = linecon_engine::sftp::printable(&name);
        let what = if is_dir {
            format!(
                "Delete the folder \"{shown}\" from {}? Only an empty folder can be deleted. This can't be undone.",
                sftp.device
            )
        } else {
            format!(
                "Delete the file \"{shown}\" from {}? This can't be undone.",
                sftp.device
            )
        };
        ui.label(RichText::new(what).color(chrome.danger));
        let asked = rename_key.with("question");
        if let Some(delete) = question_buttons(ui, asked, "Delete", "Keep") {
            if delete {
                sftp.delete(&name, is_dir);
            }
            sftp.confirm_delete = None;
            sftp.focus_list = true;
        }
    }
    if let Some(local) = sftp.confirm_overwrite.clone() {
        let name = local
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("this file");
        ui.label(
            RichText::new(format!(
                "Replace {} on the device?",
                linecon_engine::sftp::printable(name)
            ))
            .color(chrome.warning),
        );
        let asked = rename_key.with("question");
        if let Some(replace) = question_buttons(ui, asked, "Replace", "Keep") {
            if replace {
                sftp.upload(&local);
            }
            sftp.confirm_overwrite = None;
            sftp.focus_list = true;
        }
    }
}

/// Cut `name` in the middle with an ellipsis so it is at most `max_width`
/// wide, keeping the start and the end (the extension).
pub(crate) fn fit_name(ui: &Ui, name: &str, font: &FontId, max_width: f32) -> String {
    let width = |t: &str| {
        ui.painter()
            .layout_no_wrap(t.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if width(name) <= max_width {
        return name.to_owned();
    }
    let chars: Vec<char> = name.chars().collect();
    let build = |keep: usize| {
        let tail = keep / 2;
        let head = keep - tail;
        let mut out: String = chars[..head].iter().collect();
        out.push('…');
        out.extend(&chars[chars.len() - tail..]);
        out
    };
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if width(&build(mid)) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    build(lo)
}

/// Column widths in the file list; the date column only shows when the panel is wide enough.
const SIZE_WIDTH: f32 = 60.0;
const DATE_WIDTH: f32 = 84.0;
const DATE_MIN_WIDTH: f32 = 360.0;

impl App {
    pub(super) fn files_panel(&mut self, ui: &mut Ui, chrome: &Chrome) {
        let Some(id) = self.focused_pane() else {
            return;
        };
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Files").size(15.0));
            ui.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
                close = ui
                    .button("×")
                    .on_hover_text("Close the file browser")
                    .clicked();
            });
        });
        if close {
            if let Some(entry) = self.panes.get_mut(&id) {
                match entry.sftp.as_mut() {
                    Some(sftp) if sftp.transferring() => sftp.confirm_close = true,
                    _ => entry.sftp = None,
                }
            }
            return;
        }
        let mut stop = false;
        if let Some(sftp) = self.panes.get_mut(&id).and_then(|e| e.sftp.as_mut()) {
            let asked = egui::Id::unique(("linecon-files-stop", id));
            if sftp.confirm_close && !sftp.transferring() {
                sftp.confirm_close = false;
                sftp.focus_list = true;
            }
            if sftp.confirm_close {
                ui.label("A transfer is still running. Stop it and close?");
                if let Some(close) = question_buttons(ui, asked, "Stop and close", "Keep going") {
                    stop = close;
                    sftp.confirm_close = false;
                    sftp.focus_list = true;
                }
            } else {
                ui.data_mut(|d| d.remove::<bool>(asked));
            }
        }
        if stop {
            if let Some(entry) = self.panes.get_mut(&id) {
                entry.sftp = None;
            }
            return;
        }
        let Some(sftp) = self.panes.get_mut(&id).and_then(|e| e.sftp.as_mut()) else {
            return;
        };
        files_body(ui, id, sftp, chrome);
        // The widget's place, not `read_response`: that takes the keyboard off a widget that was
        // handed it in the pass of a click elsewhere.
        let in_panel = ui
            .ctx()
            .memory(|m| m.focused())
            .and_then(|focused| {
                ui.ctx()
                    .viewport(|v| v.this_pass.widgets.get(focused).copied())
            })
            .is_some_and(|w| {
                // Across only: a short panel scrolls, and can scroll the control out of view.
                w.layer_id == ui.layer_id() && ui.max_rect().x_range().contains(w.rect.center().x)
            });
        sftp.panel_focused = in_panel.then(|| ui.ctx().cumulative_pass_nr());
        let reveal = sftp.reveal.take();
        let pick = sftp.pick_folder.take();
        let pick_upload = std::mem::take(&mut sftp.pick_upload);
        let retry = std::mem::take(&mut sftp.retry);
        if let Some(dir) = reveal {
            self.reveal(&dir);
        }
        if let Some((name, is_dir)) = pick {
            self.download_to_chosen_folder(ui.ctx(), id, &name, is_dir);
        }
        if pick_upload {
            self.upload_chosen_file(ui.ctx(), id);
        }
        if retry {
            // The new connection still has to say what the old one left half written.
            let mut incomplete = Vec::new();
            let mut held = None;
            if let Some(old) = self.panes.get_mut(&id).and_then(|e| e.sftp.take()) {
                held = old.panel_focused;
                incomplete = std::mem::take(&mut old.state.lock().unwrap().incomplete);
            }
            self.toggle_files();
            if let Some(new) = self.panes.get_mut(&id).and_then(|e| e.sftp.as_mut()) {
                new.panel_focused = held;
                new.state.lock().unwrap().incomplete = incomplete;
            }
        }
    }

    /// Asks for a folder, starting where the last one was. The chooser runs on its own thread
    /// so the window keeps drawing; `take_picked_download_folder` collects the answer.
    fn download_to_chosen_folder(
        &mut self,
        ctx: &egui::Context,
        id: PaneId,
        name: &str,
        is_dir: bool,
    ) {
        if self.download_pick.is_some() {
            return;
        }
        #[cfg(test)]
        {
            let _ = ctx;
            if let Some(dir) = self.chosen_download_folder_for_test.take() {
                self.download_into(id, name, is_dir, dir);
            }
        }
        #[cfg(not(test))]
        {
            let start = self.last_download_dir.clone().unwrap_or_else(downloads_dir);
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let mut dialog = rfd::FileDialog::new().set_title("Download to");
                if start.is_dir() {
                    dialog = dialog.set_directory(&start);
                }
                if let Some(path) = dialog.pick_folder() {
                    let _ = tx.send(path);
                }
                ctx.request_repaint();
            });
            self.download_pick = Some((id, name.to_string(), is_dir, rx));
        }
    }

    /// Starts the download the chooser was opened for, if it has answered. The answer is
    /// dropped when the pane or its file browser is gone by then.
    pub(super) fn take_picked_download_folder(&mut self, ctx: &egui::Context) {
        let Some((id, name, is_dir, rx)) = &self.download_pick else {
            return;
        };
        match rx.try_recv() {
            Ok(dir) => {
                let (id, name, is_dir) = (*id, name.clone(), *is_dir);
                self.download_pick = None;
                self.download_into(id, &name, is_dir, dir);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.download_pick = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
    }

    /// Asks for a file to upload. Like the folder chooser it runs on its own thread;
    /// `take_picked_upload_file` collects the answer.
    fn upload_chosen_file(&mut self, ctx: &egui::Context, id: PaneId) {
        if self.upload_pick.is_some() {
            return;
        }
        #[cfg(test)]
        {
            let _ = ctx;
            if let Some(file) = self.chosen_upload_file_for_test.take() {
                self.upload_file(id, file);
            }
        }
        #[cfg(not(test))]
        {
            let start = self.last_download_dir.clone().unwrap_or_else(downloads_dir);
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let mut dialog = rfd::FileDialog::new().set_title("Upload a file");
                if start.is_dir() {
                    dialog = dialog.set_directory(&start);
                }
                if let Some(path) = dialog.pick_file() {
                    let _ = tx.send(path);
                }
                ctx.request_repaint();
            });
            self.upload_pick = Some((id, rx));
        }
    }

    pub(super) fn take_picked_upload_file(&mut self, ctx: &egui::Context) {
        let Some((id, rx)) = &self.upload_pick else {
            return;
        };
        match rx.try_recv() {
            Ok(file) => {
                let id = *id;
                self.upload_pick = None;
                self.upload_file(id, file);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.upload_pick = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
    }

    /// Uploads a chosen file, asking first when the folder already has one by that name.
    fn upload_file(&mut self, id: PaneId, file: std::path::PathBuf) {
        let Some(sftp) = self.panes.get_mut(&id).and_then(|e| e.sftp.as_mut()) else {
            return;
        };
        if sftp.question_pending() {
            // Say so, or the user would think it is uploading.
            sftp.state.lock().unwrap().error =
                Some("Answer the question above first, then upload it again.".into());
        } else if sftp.would_overwrite(&file) {
            sftp.ask_overwrite(file);
        } else {
            sftp.upload(&file);
        }
    }

    fn download_into(&mut self, id: PaneId, name: &str, is_dir: bool, dir: std::path::PathBuf) {
        self.last_download_dir = Some(dir.clone());
        if let Some(sftp) = self.panes.get(&id).and_then(|e| e.sftp.as_ref()) {
            if is_dir {
                sftp.download_folder(name, &dir);
            } else {
                sftp.download(name, &dir);
            }
        }
    }

    /// Opens the focused pane's file browser if it is closed, and gives its list the keyboard.
    pub(super) fn focus_files(&mut self) {
        let Some(id) = self.focused_pane() else {
            return;
        };
        if self.panes.get(&id).is_some_and(|e| e.sftp.is_none()) {
            self.toggle_files();
        }
        if let Some(sftp) = self.panes.get_mut(&id).and_then(|e| e.sftp.as_mut()) {
            sftp.focus_list = true;
        }
    }

    pub(super) fn toggle_files(&mut self) {
        let repaint = self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}));
        let Some(entry) = self.focused_pane().and_then(|id| self.panes.get_mut(&id)) else {
            return;
        };
        if let Some(sftp) = entry.sftp.as_mut() {
            if sftp.transferring() {
                sftp.confirm_close = true;
            } else {
                entry.sftp = None;
            }
            return;
        }
        if entry.pane.spec.settings.get("Protocol") != Some("ssh") {
            self.error = Some("File browsing needs an SSH session.".to_string());
            return;
        }
        let spec = &entry.pane.spec;
        // The file browser asks here, not in the terminal behind it.
        let mut sftp = SftpPane::open(
            spec.settings.clone(),
            spec.password.clone(),
            spec.key_passphrase.clone(),
            spec.accept_weak,
            spec.trust_new_host_keys,
            repaint,
        );
        sftp.device = spec.name.clone();
        entry.sftp = Some(sftp);
    }
}
