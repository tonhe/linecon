//! Moving sessions, snippets and themes in and out.

use super::*;

/// The system's reason for an I/O failure, as a lowercase phrase without the
/// error number: "permission denied".
fn plain_io_reason(e: &std::io::Error) -> String {
    let text = e.to_string();
    let text = text.split(" (os error").next().unwrap_or(&text);
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// A count with its noun, so one reads as one: "1 session", "2 sessions".
pub(super) fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// What a dropped file can be, for a file nothing could import.
const IMPORTABLE: &str = "linecon0 imports SSH config files, PuTTY and KiTTY sessions, SecureCRT \
     sessions, linecon0 session exports, snippet files and colour schemes (.itermcolors, .json).";

/// A file's name, cut in the middle when long, so a message about it stays short.
fn short_name(path: &std::path::Path) -> String {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    inspector::fit_middle(&name, 40.0, |s| s.chars().count() as f32)
}

/// Why an import found no sessions, naming `file` when there is one.
fn nothing_found(result: &linecon_config::import::ImportResult, file: Option<&str>) -> String {
    let place = file.map_or_else(|| format!("from {}", result.source), |f| format!("in {f}"));
    if result.wildcard_hosts > 0 {
        return format!("No hosts to import {place}: it has only wildcard entries (Host *).");
    }
    match result.skipped {
        0 => format!("Nothing to import {place}."),
        1 => format!("Nothing to import {place}: 1 entry could not be used."),
        n => format!("Nothing to import {place}: {n} entries could not be used."),
    }
}

/// One report for a drop: what worked, and every file that did not.
/// `failures` holds each file's path, its message, and whether nothing knew what it was.
fn drop_report(
    successes: &[String],
    failures: &[(std::path::PathBuf, String, bool)],
) -> (Option<String>, Option<(String, String)>) {
    let info = join_notices(successes);
    let error = match failures {
        [] => None,
        [(path, message, _)] => Some((message.clone(), path.display().to_string())),
        many => {
            let names: Vec<String> = many.iter().map(|(path, _, _)| short_name(path)).collect();
            let mut message = format!(
                "Couldn't import {} files: {}.",
                many.len(),
                names.join(", ")
            );
            if many.iter().all(|(_, _, unknown)| *unknown) {
                message = format!("{message} {IMPORTABLE}");
            }
            let detail = many
                .iter()
                .map(|(path, message, _)| format!("{}: {message}", path.display()))
                .collect::<Vec<_>>()
                .join("\n");
            Some((message, detail))
        }
    };
    (info, error)
}

/// Makes one notice of several, each its own sentence.
pub(super) fn join_notices(notices: &[String]) -> Option<String> {
    match notices {
        [] => None,
        [one] => Some(one.clone()),
        many => Some(
            many.iter()
                .map(|s| s.trim_end_matches('.'))
                .collect::<Vec<_>>()
                .join(". ")
                + ".",
        ),
    }
}

/// What dropping the held files would do, told from their names.
/// `upload_to` is the remote folder when a file browser has focus.
fn drop_hint(hovered: &[Option<std::path::PathBuf>], upload_to: Option<&str>) -> Option<String> {
    if hovered.is_empty() {
        return None;
    }
    let paths: Option<Vec<&std::path::Path>> = hovered.iter().map(|p| p.as_deref()).collect();
    let Some(paths) = paths else {
        // Some systems don't say which file is being dragged.
        return Some("Drop to import or upload".to_string());
    };
    if let Some(folder) = upload_to {
        if paths.iter().any(|p| !p.is_dir()) {
            return Some(format!("Upload to {folder}"));
        }
        return Some("Folders can't be uploaded yet".to_string());
    }
    let kind = |p: &std::path::Path| {
        if p.is_dir() {
            return Some("Import sessions");
        }
        let extension = p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("itermcolors" | "json") => Some("Use as colour scheme"),
            Some("toml") => Some("Import sessions or add snippets"),
            Some("reg" | "xml" | "ini" | "conf" | "config") | None => Some("Import sessions"),
            _ => None,
        }
    };
    let first = paths.first().and_then(|p| kind(p));
    Some(first.unwrap_or("Can't use this file here").to_string())
}

/// An import waiting to be told what to do with sessions that are here already.
pub(super) enum PendingImport {
    /// Another program's sessions, and the positions of the ones here already.
    Found(linecon_config::import::ImportResult, Vec<usize>),
    /// A session export, and the names of its sessions that are here already.
    Export { text: String, here: Vec<String> },
}

/// What an open export save dialog is for.
#[derive(Clone, Copy)]
pub(super) enum ExportKind {
    Sessions { root: Option<Id>, with_logins: bool },
    Snippets,
}

/// The sentences saying what an import of a session export did not bring in.
fn left_out(result: &linecon_config::import::BundleImport) -> String {
    let forwards = match result.removed_forwards {
        0 => String::new(),
        1 => " 1 port forward was left out: add it if you want it.".to_string(),
        n => format!(" {n} port forwards were left out: add any you want."),
    };
    forwards
        + &match result.removed_share_paths {
            0 => String::new(),
            1 => " 1 path on a network share was left out.".to_string(),
            n => format!(" {n} paths on a network share were left out."),
        }
}

impl App {
    /// Opens the save dialog for a sessions export. Cancelling writes nothing.
    pub(super) fn export_sessions(&mut self, root: Option<Id>, with_logins: bool) {
        self.ask_export_path(
            ExportKind::Sessions { root, with_logins },
            "Export sessions",
            "linecon-sessions.toml",
        );
    }

    fn export_sessions_to(&mut self, root: Option<Id>, with_logins: bool, path: &std::path::Path) {
        let written = linecon_config::import::export_bundle(&self.config, root, with_logins)
            .and_then(|text| {
                crate::replace_file::replace_file(path, &text).map_err(|e| e.to_string())
            });
        match written {
            Ok(()) => {
                self.error = None;
                self.info = Some(format!("Exported to {}", path.display()));
            }
            Err(e) => self.error = Some(format!("Could not export: {e}")),
        }
    }

    /// Shows the save dialog on its own thread, starting in Downloads with `name` filled in.
    /// `take_picked_export_path` collects the answer.
    fn ask_export_path(&mut self, kind: ExportKind, title: &'static str, name: &'static str) {
        if self.export_pick.is_some() {
            return;
        }
        #[cfg(test)]
        {
            let _ = (title, name);
            if let Some(path) = self.chosen_export_path_for_test.take() {
                self.finish_export(kind, &path);
            }
        }
        #[cfg(not(test))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = self.frame_ctx.clone();
            std::thread::spawn(move || {
                let start = downloads_dir();
                let mut dialog = rfd::FileDialog::new().set_title(title).set_file_name(name);
                if start.is_dir() {
                    dialog = dialog.set_directory(&start);
                }
                if let Some(path) = dialog.save_file() {
                    let _ = tx.send(path);
                }
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
            self.export_pick = Some((kind, rx));
        }
    }

    fn finish_export(&mut self, kind: ExportKind, path: &std::path::Path) {
        match kind {
            ExportKind::Sessions { root, with_logins } => {
                self.export_sessions_to(root, with_logins, path);
            }
            ExportKind::Snippets => self.export_snippets_to(path),
        }
    }

    /// Writes the export the save dialog was opened for, once it has answered. A cancel
    /// drops the request and says nothing.
    pub(super) fn take_picked_export_path(&mut self, ctx: &egui::Context) {
        let Some((kind, rx)) = &self.export_pick else {
            return;
        };
        match rx.try_recv() {
            Ok(path) => {
                let kind = *kind;
                self.export_pick = None;
                self.finish_export(kind, &path);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.export_pick = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
    }

    /// Adds the sessions in an export and says what came in. Gives `None` when some are
    /// here already, and it has to be asked first.
    pub(super) fn add_bundle(&mut self, text: &str) -> Result<Option<String>, String> {
        let here = linecon_config::import::bundle_already_imported(&self.config, text)?;
        if !here.is_empty() {
            self.pending_import.push_back(PendingImport::Export {
                text: text.to_string(),
                here,
            });
            return Ok(None);
        }
        let added = linecon_config::import::import_bundle(&mut self.config, text)?;
        Ok(Some(self.took_bundle(&added)))
    }

    /// Imports an export that was asked about, with or without what is here already.
    pub(super) fn answer_bundle(&mut self, text: &str, skip_existing: bool) {
        let added = if skip_existing {
            linecon_config::import::import_bundle_skipping_existing(&mut self.config, text)
        } else {
            linecon_config::import::import_bundle(&mut self.config, text)
                .map(|added| (0, Some(added)))
        };
        match added {
            Ok((skipped, Some(added))) => {
                let mut notice = self.took_bundle(&added);
                if skipped > 0 {
                    notice += &format!(" {skipped} already here.");
                }
                self.info = Some(notice);
                self.error = None;
            }
            Ok((skipped, None)) => {
                self.info = Some(format!(
                    "Nothing new from the session export, {skipped} already here"
                ));
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Could not import: {e}")),
        }
    }

    /// Selects what an export added, and gives the notice about it.
    fn took_bundle(&mut self, result: &linecon_config::import::BundleImport) -> String {
        self.selected_node = Some(result.folder);
        self.dirty = true;
        format!(
            "Imported {} and {}. Passwords do not travel.{}",
            counted(result.sessions, "session"),
            counted(result.new_logins, "login"),
            left_out(result),
        )
    }

    pub(super) fn snippet_scope(&self) -> Option<Id> {
        self.focused_pane()
            .and_then(|id| self.panes.get(&id))
            .and_then(|e| e.pane.spec.session_id)
    }

    pub(super) fn export_snippets(&mut self) {
        if self.config.snippets_for(self.snippet_scope()).is_empty() {
            self.info = Some("No snippets here to export.".to_string());
            return;
        }
        self.ask_export_path(
            ExportKind::Snippets,
            "Export snippets",
            "linecon-snippets.toml",
        );
    }

    pub(super) fn export_snippets_to(&mut self, path: &std::path::Path) {
        let snippets = self.config.snippets_for(self.snippet_scope());
        if snippets.is_empty() {
            self.info = Some("No snippets here to export.".to_string());
            return;
        }
        let count = snippets.len();
        let written = linecon_config::import::export_snippets(&snippets).and_then(|text| {
            crate::replace_file::replace_file(path, &text).map_err(|e| plain_io_reason(&e))
        });
        match written {
            Ok(()) => {
                let file = path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let folder = path
                    .parent()
                    .and_then(std::path::Path::file_name)
                    .map(|n| n.to_string_lossy().into_owned());
                self.error = None;
                self.info = Some(match folder {
                    Some(folder) => format!(
                        "Exported {} to {file} in {folder}",
                        counted(count, "snippet")
                    ),
                    None => format!("Exported {} to {file}", counted(count, "snippet")),
                });
            }
            Err(e) => {
                self.error = Some(format!(
                    "Could not export snippets to {}: {e}.",
                    path.display()
                ));
            }
        }
    }

    /// Adds a dropped snippet file to the selected folder, or globally.
    pub(super) fn import_snippets(&mut self, snippets: Vec<Snippet>) {
        let folder = self
            .selected_node
            .filter(|id| matches!(self.config.find(*id), Some(Node::Folder(_))));
        let list = match folder.and_then(|id| self.config.find_mut(id)) {
            Some(Node::Folder(f)) => &mut f.snippets,
            _ => &mut self.config.snippets,
        };
        let added = linecon_config::import::merge_snippets(list, snippets);
        self.dirty = true;
        self.info = Some(match added {
            0 => "No new snippets: all of them are here already.".to_string(),
            n => format!("Added {}", counted(n, "snippet")),
        });
    }

    pub(super) fn finish_import(&mut self, result: linecon_config::import::ImportResult) {
        // A new import starts its own report, which an answer to its question adds to.
        self.info = None;
        self.finish_import_from(result, None);
    }

    /// As `finish_import`, for the file named `file`, which a message about it names.
    fn finish_import_from(
        &mut self,
        result: linecon_config::import::ImportResult,
        file: Option<&str>,
    ) {
        if result.sessions.is_empty() {
            self.error = Some(nothing_found(&result, file));
            return;
        }
        // Sessions an earlier import of this file already added are asked about first.
        let existing = linecon_config::import::already_imported(&self.config, &result);
        if existing.is_empty() {
            self.complete_import(result, 0);
        } else {
            // A queue: files dropped together are asked about one after another.
            self.pending_import
                .push_back(PendingImport::Found(result, existing));
        }
    }

    /// Adds the sessions. `already` counts those left out because they were here before.
    pub(super) fn complete_import(
        &mut self,
        result: linecon_config::import::ImportResult,
        already: usize,
    ) {
        if result.sessions.is_empty() {
            self.info = Some(format!(
                "Nothing new from {}, {already} already here",
                result.source
            ));
            self.error = None;
            return;
        }
        let count = result.sessions.len();
        let shares = result.share_paths();
        if let Some((folder, passwords)) =
            linecon_config::import::apply_with_passwords(&mut self.config, &result)
        {
            self.selected_node = Some(folder);
            self.dirty = true;
            self.decrypt_imported_passwords(passwords, Zeroizing::new(String::new()));
        }
        let skipped = match result.skipped {
            0 => String::new(),
            n => format!(", {n} skipped"),
        };
        let already = match already {
            0 => String::new(),
            n => format!(", {n} already here"),
        };
        let shares = match shares {
            0 => String::new(),
            1 => ". 1 path on a network share was left out".to_string(),
            n => format!(". {n} paths on a network share were left out"),
        };
        self.info = Some(format!(
            "Imported {} from {}{skipped}{already}{shares}",
            counted(count, "session"),
            result.source
        ));
        self.error = None;
    }

    /// While a file is held over the window, outlines it and says what a drop will do.
    pub(super) fn show_drop_hint(&self, ctx: &egui::Context, chrome: &Chrome) {
        let hovered: Vec<Option<std::path::PathBuf>> =
            ctx.input(|i| i.raw.hovered_files.iter().map(|f| f.path.clone()).collect());
        let upload_to = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .and_then(|e| e.sftp.as_ref())
            .map(|sftp| sftp.state.lock().unwrap().path.clone());
        let Some(hint) = drop_hint(&hovered, upload_to.as_deref()) else {
            return;
        };
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("linecon-drop-hint"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .interactable(false)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::hover());
                ui.painter().rect_stroke(
                    rect.shrink(4.0),
                    6.0,
                    egui::Stroke::new(3.0, chrome.accent),
                    egui::StrokeKind::Inside,
                );
                let label = egui::Area::new(egui::Id::unique("linecon-drop-hint-text"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(egui::pos2(rect.center().x - 120.0, rect.min.y + 24.0))
                    .interactable(false);
                label.show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(RichText::new(hint).size(15.0));
                    });
                });
            });
    }

    /// Dropping a color scheme makes it current. Dropping session files or a
    /// folder of them imports the sessions.
    pub(super) fn import_dropped_themes(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let mut to_import = Vec::new();
        for path in dropped.into_iter().map(|f| f.path().to_path_buf()) {
            // With a file browser open, a dropped file is an upload.
            if let Some(sftp) = self
                .focused_pane()
                .and_then(|id| self.panes.get_mut(&id))
                .and_then(|e| e.sftp.as_mut())
            {
                if path.is_file() {
                    if sftp.question_pending() {
                        // Say so, or the user would think it is uploading.
                        sftp.state.lock().unwrap().error =
                            Some("Answer the question above first, then drop it again.".into());
                    } else if sftp.would_overwrite(&path) {
                        sftp.ask_overwrite(path);
                    } else {
                        sftp.upload(&path);
                    }
                    continue;
                }
                if path.is_dir() {
                    let mut state = sftp.state.lock().unwrap();
                    state.error =
                        Some("Folders can't be uploaded yet. Drop the files inside it.".into());
                    continue;
                }
            }
            to_import.push(path);
        }
        self.import_paths(to_import);
    }

    /// Imports files and folders, dropped or picked, and gives one report for them all.
    pub(super) fn import_paths(&mut self, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let (mut successes, mut failures) = (Vec::new(), Vec::new());
        for path in paths {
            self.error = None;
            self.info = None;
            let name = short_name(&path);
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            let mut unknown = false;
            if matches!(extension.as_deref(), Some("itermcolors" | "json")) {
                match self.import_theme(&path) {
                    Ok((theme, replaced)) => {
                        let verb = if replaced { "Updated" } else { "Added" };
                        self.config.settings.theme = Some(theme.clone());
                        self.dirty = true;
                        self.info = Some(format!(
                            "{verb} the theme \"{theme}\" and made it the global theme."
                        ));
                    }
                    Err(e) => {
                        self.error = Some(format!(
                            "{name} is not a colour scheme linecon0 can read ({e})."
                        ));
                    }
                }
            } else {
                unknown = self.import_dropped_file(&path, &name);
            }
            if let Some(info) = self.info.take() {
                successes.push(info);
            }
            if let Some(error) = self.error.take() {
                failures.push((path, error, unknown));
            }
        }
        let (info, error) = drop_report(&successes, &failures);
        self.info = info;
        self.error = None;
        self.error_detail = None;
        self.error_expires = None;
        if let Some((message, detail)) = error {
            self.error = Some(message.clone());
            self.error_detail = Some((message.clone(), detail));
            self.error_expires = Some((message, Instant::now()));
        }
    }

    /// Imports one dropped file or folder that is not a colour scheme, leaving its notice or
    /// error in place. Gives true when nothing knew what the file was.
    fn import_dropped_file(&mut self, path: &std::path::Path, name: &str) -> bool {
        // A folder goes to import_path. A file is read within the import limit first.
        if path.is_file() {
            let data = match linecon_config::import::read_limited(path) {
                Ok(data) => data,
                Err(e) => {
                    self.error = Some(format!("Can't import {name}: {e}"));
                    return false;
                }
            };
            let text = linecon_config::import::decode_text(&data);
            let nothing = || Some(format!("Nothing to import in {name}."));
            if linecon_config::import::is_bundle(&text) {
                if let Some(kept) =
                    linecon_config::import::bundle_keeps_nothing(&self.config, &text)
                {
                    let left = left_out(&kept);
                    self.error = if left.is_empty() {
                        nothing()
                    } else {
                        Some(format!("Nothing to add from {name}.{left}"))
                    };
                    return false;
                }
                match self.add_bundle(&text) {
                    Ok(notice) => self.info = notice,
                    Err(e) => self.error = Some(format!("Can't import {name}: {e}")),
                }
                return false;
            }
            if let Some(snippets) = linecon_config::import::parse_snippets(&text) {
                if snippets.is_empty() {
                    self.error = nothing();
                } else {
                    self.import_snippets(snippets);
                }
                return false;
            }
        }
        match linecon_config::import::import_path(path) {
            Ok(Some(result)) => {
                self.imported_passwords.file =
                    path.file_name().map(|n| n.to_string_lossy().into_owned());
                self.finish_import_from(result, Some(name));
                false
            }
            Ok(None) if path.is_dir() => {
                self.error = Some(format!("Nothing to import in \"{name}\""));
                false
            }
            Ok(None) => {
                self.error = Some(format!("Can't import {name}. {IMPORTABLE}"));
                true
            }
            Err(e) => {
                self.error = Some(format!("Can't import {name}: {e}"));
                false
            }
        }
    }

    /// Opens the Import chooser, which can pick several files. `take_picked_import_paths`
    /// collects the answer.
    pub(super) fn ask_import_paths(&mut self) {
        if self.import_pick.is_some() {
            return;
        }
        #[cfg(test)]
        if let Some(paths) = self.chosen_import_paths_for_test.take() {
            self.import_paths(paths);
        }
        #[cfg(not(test))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = self.frame_ctx.clone();
            std::thread::spawn(move || {
                // No filter: a SecureCRT export or an SSH config often has no extension.
                let mut dialog = rfd::FileDialog::new().set_title("Import");
                let start = downloads_dir();
                if start.is_dir() {
                    dialog = dialog.set_directory(&start);
                }
                if let Some(paths) = dialog.pick_files() {
                    let _ = tx.send(paths);
                }
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
            self.import_pick = Some(rx);
        }
    }

    /// Imports what the Import chooser picked, once it has answered. A cancel says nothing.
    pub(super) fn take_picked_import_paths(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.import_pick else {
            return;
        };
        match rx.try_recv() {
            Ok(paths) => {
                self.import_pick = None;
                self.import_paths(paths);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.import_pick = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
    }

    /// Adds a colour scheme from a file. Gives its name, and whether it replaced one of that name.
    pub(super) fn import_theme(
        &mut self,
        path: &std::path::Path,
    ) -> Result<(String, bool), String> {
        let theme = themes::import_file(path)?;
        themes::copy_to_dir(path, &self.location.themes_dir())?;
        let name = theme.name.clone();
        let before = self.themes.len();
        self.themes.retain(|t| t.name != name);
        let replaced = self.themes.len() != before;
        self.themes.push(theme);
        Ok((name, replaced))
    }

    /// What uses the imported scheme `name`: sessions, folders, and the global setting.
    pub(super) fn theme_users(&self, name: &str) -> (usize, usize, bool) {
        let (mut sessions, mut folders) = (0, 0);
        count_theme_users(&self.config.nodes, name, &mut sessions, &mut folders);
        let global = self.config.settings.theme.as_deref() == Some(name);
        (sessions, folders, global)
    }

    /// Gives an imported scheme a new name. Whatever used it follows the new name.
    pub(super) fn rename_imported_theme(&mut self, old: &str, new: &str) {
        self.renaming_theme = None;
        let new = new.trim();
        if new == old {
            return;
        }
        if self.themes.iter().any(|t| t.name == new) {
            self.error = Some(format!("A theme named \"{new}\" already exists."));
            return;
        }
        if let Err(e) = themes::rename_in_dir(&self.location.themes_dir(), old, new) {
            self.error = Some(format!("Could not rename the theme \"{old}\": {e}"));
            return;
        }
        for t in self.themes.iter_mut().filter(|t| t.name == old) {
            t.name = new.to_string();
        }
        rename_theme_users(&mut self.config.nodes, old, new);
        if self.config.settings.theme.as_deref() == Some(old) {
            self.config.settings.theme = Some(new.to_string());
        }
        self.dirty = true;
        self.info = Some(format!("Renamed the theme \"{old}\" to \"{new}\"."));
        self.error = None;
    }

    /// Deletes an imported scheme. What used it goes back to its inherited theme, and the
    /// global setting back to the default, so no saved name points at nothing.
    pub(super) fn remove_imported_theme(&mut self, name: &str) {
        self.pending_theme_removal = None;
        if let Err(e) = themes::remove_from_dir(&self.location.themes_dir(), name) {
            self.error = Some(format!("Could not remove the theme \"{name}\": {e}"));
            return;
        }
        let (sessions, folders, global) = self.theme_users(name);
        self.themes.retain(|t| t.name != name);
        clear_theme_users(&mut self.config.nodes, name);
        if global {
            self.config.settings.theme = None;
        }
        self.dirty = true;
        let mut note = format!("Removed the theme \"{name}\".");
        let mut went = Vec::new();
        if sessions > 0 {
            went.push(counted(sessions, "session"));
        }
        if folders > 0 {
            went.push(counted(folders, "folder"));
        }
        if !went.is_empty() {
            note += &format!(" {} went back to the inherited theme.", went.join(" and "));
        }
        if global {
            note += " The global theme is back to the default.";
        }
        self.info = Some(note);
        self.error = None;
    }
}

/// How many sessions and folders have `name` set as their own theme.
fn count_theme_users(nodes: &[Node], name: &str, sessions: &mut usize, folders: &mut usize) {
    for node in nodes {
        match node {
            Node::Session(s) => *sessions += usize::from(s.settings.theme.as_deref() == Some(name)),
            Node::Folder(f) => {
                *folders += usize::from(f.settings.theme.as_deref() == Some(name));
                count_theme_users(&f.children, name, sessions, folders);
            }
        }
    }
}

fn rename_theme_users(nodes: &mut [Node], old: &str, new: &str) {
    for node in nodes {
        match node {
            Node::Session(s) => {
                if s.settings.theme.as_deref() == Some(old) {
                    s.settings.theme = Some(new.to_string());
                }
            }
            Node::Folder(f) => {
                if f.settings.theme.as_deref() == Some(old) {
                    f.settings.theme = Some(new.to_string());
                }
                rename_theme_users(&mut f.children, old, new);
            }
        }
    }
}

fn clear_theme_users(nodes: &mut [Node], name: &str) {
    for node in nodes {
        match node {
            Node::Session(s) => {
                if s.settings.theme.as_deref() == Some(name) {
                    s.settings.theme = None;
                }
            }
            Node::Folder(f) => {
                if f.settings.theme.as_deref() == Some(name) {
                    f.settings.theme = None;
                }
                clear_theme_users(&mut f.children, name);
            }
        }
    }
}

#[cfg(test)]
mod count_tests {
    use super::counted;

    #[test]
    fn one_reads_as_one() {
        assert_eq!(counted(1, "session"), "1 session");
        assert_eq!(counted(0, "login"), "0 logins");
        assert_eq!(counted(2, "snippet"), "2 snippets");
    }
}

#[cfg(test)]
mod drop_hint_tests {
    use super::drop_hint;
    use std::path::PathBuf;

    #[test]
    fn over_a_file_browser_a_file_is_an_upload() {
        let held = [Some(PathBuf::from("/home/sam/notes.txt"))];
        assert_eq!(
            drop_hint(&held, Some("/var/tmp")).as_deref(),
            Some("Upload to /var/tmp")
        );
        assert_eq!(drop_hint(&[], Some("/var/tmp")), None);
    }

    #[test]
    fn over_a_file_browser_a_folder_says_it_cannot_be_uploaded() {
        let held = [Some(std::env::temp_dir())];
        assert_eq!(
            drop_hint(&held, Some("/var/tmp")).as_deref(),
            Some("Folders can't be uploaded yet")
        );
    }
}
