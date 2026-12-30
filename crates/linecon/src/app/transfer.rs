//! Moving sessions, snippets and themes in and out.

use super::file_jobs::{read_import, Done, DroppedOnFiles, Found, Kind, Read};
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
pub(super) const IMPORTABLE: &str =
    "linecon0 imports SSH config files, PuTTY and KiTTY sessions, SecureCRT \
     sessions, linecon0 session exports, snippet files and colour schemes (.itermcolors, .json).";

/// What the window says while a slow drive is read.
fn reading(paths: &[std::path::PathBuf]) -> String {
    match paths {
        [one] => format!("Reading {}\u{2026}", short_name(one)),
        many => format!("Reading {} files\u{2026}", many.len()),
    }
}

/// A file's name, cut in the middle when long, so a message about it stays short.
pub(super) fn short_name(path: &std::path::Path) -> String {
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

/// What dropping the held files would do, told from their names and from `is_dir`.
/// `upload_to` is the remote folder when a file browser has focus.
fn drop_hint(
    hovered: &[Option<std::path::PathBuf>],
    upload_to: Option<&str>,
    is_dir: impl Fn(&std::path::Path) -> bool,
) -> Option<String> {
    if hovered.is_empty() {
        return None;
    }
    let paths: Option<Vec<&std::path::Path>> = hovered.iter().map(|p| p.as_deref()).collect();
    let Some(paths) = paths else {
        // Some systems don't say which file is being dragged.
        return Some("Drop to import or upload".to_string());
    };
    if let Some(folder) = upload_to {
        if paths.iter().any(|p| !is_dir(p)) {
            return Some(format!("Upload to {folder}"));
        }
        return Some("Folders can't be uploaded yet".to_string());
    }
    let kind = |p: &std::path::Path| {
        if is_dir(p) {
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
        let text = linecon_config::import::export_bundle(&self.config, root, with_logins);
        let file = path.to_path_buf();
        self.start_export(path, move || {
            text.and_then(|text| {
                crate::replace_file::replace_file(&file, &text).map_err(|e| e.to_string())
            })
            .map(|()| format!("Exported to {}", file.display()))
            .map_err(|e| format!("Could not export: {e}"))
        });
    }

    /// Writes an export on its own thread. `write` gives the notice, or the error. Quitting
    /// waits for it.
    fn start_export(
        &mut self,
        path: &std::path::Path,
        write: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        #[cfg(test)]
        if !self.file_jobs.in_background {
            self.finish_file_job(Done::Exported(write()));
            return;
        }
        let repaint = self.job_repaint();
        let waited = self
            .waits
            .begin(format!("Exporting to {}\u{2026}", path.display()));
        self.file_jobs
            .start_export(repaint, waited, path, move || Done::Exported(write()));
    }

    /// Reads files on a thread of its own. `finish_file_job` acts on what it gives. When it
    /// takes long, the window says `says` meanwhile.
    pub(super) fn start_file_job(
        &mut self,
        says: Option<String>,
        work: impl FnOnce() -> Done + Send + 'static,
    ) {
        #[cfg(test)]
        if !self.file_jobs.in_background {
            self.finish_file_job(work());
            return;
        }
        let repaint = self.job_repaint();
        let waited = says.map(|says| self.waits.begin(says));
        self.file_jobs.start(repaint, waited, work);
    }

    /// Changes the files of the imported scheme `name` on a thread of its own.
    fn start_theme_change(
        &mut self,
        name: &str,
        change: ThemeChange,
        work: impl FnOnce() -> Done + Send + 'static,
    ) {
        self.theme_change = Some((name.to_string(), change));
        #[cfg(test)]
        if !self.file_jobs.in_background {
            self.finish_file_job(work());
            return;
        }
        let repaint = self.job_repaint();
        self.file_jobs.start_themes_change(repaint, work);
    }

    fn job_repaint(&self) -> Repaint {
        self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}))
    }

    /// Acts on the imports, exports and dropped files whose drives have answered.
    pub(super) fn take_file_jobs(&mut self) {
        while let Some(done) = self.file_jobs.take_done() {
            self.finish_file_job(done);
        }
    }

    fn finish_file_job(&mut self, done: Done) {
        match done {
            Done::Imported(files) => self.add_imported(files),
            Done::SshConfig(Ok(result)) => self.finish_import(result),
            Done::SshConfig(Err(e)) => self.error = Some(e),
            Done::Exported(Ok(notice)) => {
                self.error = None;
                self.info = Some(notice);
            }
            Done::Exported(Err(e)) => {
                // Leaving now would close the window before anyone could read this.
                self.leaving = None;
                self.error = Some(e);
            }
            Done::ThemeRenamed { old, new, result } => self.finish_theme_rename(&old, &new, result),
            Done::ThemeRemoved { name, result } => self.finish_theme_removal(&name, result),
            Done::Dropped(dropped) => self.finish_drop_on_files(dropped),
            Done::Held(answers) => {
                for (path, is_dir) in answers {
                    if let Some(held) = self.file_jobs.held.get_mut(&path) {
                        *held = Some(is_dir);
                    }
                }
            }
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
        let text = linecon_config::import::export_snippets(&snippets);
        let path = path.to_path_buf();
        self.start_export(&path.clone(), move || {
            text.and_then(|text| {
                crate::replace_file::replace_file(&path, &text).map_err(|e| plain_io_reason(&e))
            })
            .map_err(|e| format!("Could not export snippets to {}: {e}.", path.display()))?;
            let file = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let folder = path
                .parent()
                .and_then(std::path::Path::file_name)
                .map(|n| n.to_string_lossy().into_owned());
            Ok(match folder {
                Some(folder) => format!(
                    "Exported {} to {file} in {folder}",
                    counted(count, "snippet")
                ),
                None => format!("Exported {} to {file}", counted(count, "snippet")),
            })
        });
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
    pub(super) fn show_drop_hint(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let hovered: Vec<Option<std::path::PathBuf>> =
            ctx.input(|i| i.raw.hovered_files.iter().map(|f| f.path.clone()).collect());
        let upload_to = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .and_then(|e| e.sftp.as_ref())
            .map(|sftp| sftp.state.lock().unwrap().path.clone());
        self.ask_what_is_held(&hovered);
        let held = &self.file_jobs.held;
        let is_dir = |p: &std::path::Path| held.get(p).copied().flatten().unwrap_or(false);
        let Some(hint) = drop_hint(&hovered, upload_to.as_deref(), is_dir) else {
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

    /// Finds out which of the held files are folders. Each file is asked about once while it is
    /// held, and not again while its drive has yet to answer.
    fn ask_what_is_held(&mut self, hovered: &[Option<std::path::PathBuf>]) {
        let held = &mut self.file_jobs.held;
        if hovered.is_empty() {
            held.retain(|_, is_dir| is_dir.is_none());
            return;
        }
        let mut new = Vec::new();
        for path in hovered.iter().flatten() {
            if !held.contains_key(path) {
                held.insert(path.clone(), None);
                new.push(path.clone());
            }
        }
        if !new.is_empty() {
            self.start_file_job(None, move || {
                let answer = |path: std::path::PathBuf| {
                    let is_dir = path.is_dir();
                    (path, is_dir)
                };
                Done::Held(new.into_iter().map(answer).collect())
            });
        }
    }

    /// Dropping a color scheme makes it current. Dropping session files or a
    /// folder of them imports the sessions.
    pub(super) fn import_dropped_themes(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let paths: Vec<_> = dropped.iter().map(|f| f.path().to_path_buf()).collect();
        if paths.is_empty() {
            return;
        }
        let files_pane = self.focused_pane().and_then(|id| {
            let sftp = self.panes.get(&id)?.sftp.as_ref()?;
            Some((id, sftp.current_path()))
        });
        let Some((pane, folder)) = files_pane else {
            self.import_paths(paths);
            return;
        };
        // With a file browser open, a dropped file is an upload.
        self.start_file_job(Some(reading(&paths)), move || {
            let kind = |path: std::path::PathBuf| {
                let kind = Kind::of(&path);
                (path, kind)
            };
            Done::Dropped(DroppedOnFiles {
                pane,
                folder,
                paths: paths.into_iter().map(kind).collect(),
            })
        });
    }

    /// Uploads what was dropped on a file browser, unless the browser has closed since.
    fn finish_drop_on_files(&mut self, dropped: DroppedOnFiles) {
        let Some(sftp) = self
            .panes
            .get_mut(&dropped.pane)
            .and_then(|e| e.sftp.as_mut())
        else {
            return;
        };
        let moved = sftp.current_path() != dropped.folder;
        let mut to_import = Vec::new();
        for (path, kind) in dropped.paths {
            let refused = match kind {
                Kind::Neither => {
                    to_import.push(path);
                    continue;
                }
                Kind::Folder => "Folders can't be uploaded yet. Drop the files inside it.".into(),
                Kind::File if moved => format!(
                    "{} was not uploaded because the folder changed. Drop it again.",
                    short_name(&path)
                ),
                // Say so, or the user would think it is uploading.
                Kind::File if sftp.question_pending() => {
                    "Answer the question above first, then drop it again.".into()
                }
                Kind::File => {
                    if sftp.would_overwrite(&path) {
                        sftp.ask_overwrite(path);
                    } else {
                        sftp.upload(&path);
                    }
                    continue;
                }
            };
            sftp.state.lock().unwrap().error = Some(refused);
        }
        self.import_paths(to_import);
    }

    /// Imports files and folders, dropped or picked, and gives one report for them all.
    pub(super) fn import_paths(&mut self, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let themes_dir = self.location.themes_dir();
        let folder = self.file_jobs.themes_folder.clone();
        self.start_file_job(Some(reading(&paths)), move || {
            let read = |path| read_import(path, &themes_dir, &folder);
            Done::Imported(paths.into_iter().map(read).collect())
        });
    }

    /// Adds what an import read, in order.
    fn add_imported(&mut self, files: Vec<Read>) {
        let (mut successes, mut failures) = (Vec::new(), Vec::new());
        for Read { path, found } in files {
            self.error = None;
            self.info = None;
            let mut unknown = false;
            match found {
                Ok(found) => self.add_found(found, &path),
                Err((message, nothing_knew_it)) => {
                    self.error = Some(message);
                    unknown = nothing_knew_it;
                }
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

    /// Adds what the file at `path` held, leaving its notice or error in place.
    fn add_found(&mut self, found: Found, path: &std::path::Path) {
        let name = short_name(path);
        let nothing = || Some(format!("Nothing to import in {name}."));
        match found {
            Found::Theme(mut theme, seen) => {
                let Some(now) = self.file_jobs.themes_folder.name_now(&theme.name, seen) else {
                    self.error = Some(format!(
                        "{name} was not imported because the theme \"{}\" was removed meanwhile.",
                        theme.name
                    ));
                    return;
                };
                theme.name = now;
                let (theme, replaced) = self.add_theme(theme);
                let verb = if replaced { "Updated" } else { "Added" };
                self.info = Some(format!(
                    "{verb} the theme \"{theme}\" and made it the global theme."
                ));
                self.config.settings.theme = Some(theme);
                self.dirty = true;
            }
            Found::Bundle(text) => {
                if let Some(kept) =
                    linecon_config::import::bundle_keeps_nothing(&self.config, &text)
                {
                    let left = left_out(&kept);
                    self.error = if left.is_empty() {
                        nothing()
                    } else {
                        Some(format!("Nothing to add from {name}.{left}"))
                    };
                    return;
                }
                match self.add_bundle(&text) {
                    Ok(notice) => self.info = notice,
                    Err(e) => self.error = Some(format!("Can't import {name}: {e}")),
                }
            }
            Found::Snippets(snippets) if snippets.is_empty() => self.error = nothing(),
            Found::Snippets(snippets) => self.import_snippets(snippets),
            Found::Sessions(result) => {
                self.imported_passwords.file =
                    path.file_name().map(|n| n.to_string_lossy().into_owned());
                self.finish_import_from(result, Some(&name));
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

    /// Adds an imported colour scheme. Gives its name, and whether it replaced one of that name.
    fn add_theme(&mut self, theme: Theme) -> (String, bool) {
        let name = theme.name.clone();
        let before = self.themes.len();
        self.themes.retain(|t| t.name != name);
        let replaced = self.themes.len() != before;
        self.themes.push(theme);
        (name, replaced)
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
        if self.theme_change.is_some() {
            return;
        }
        self.renaming_theme = None;
        let new = new.trim();
        if new == old {
            return;
        }
        if self.themes.iter().any(|t| t.name == new) {
            self.error = Some(format!("A theme named \"{new}\" already exists."));
            return;
        }
        let dir = self.location.themes_dir();
        let folder = self.file_jobs.themes_folder.clone();
        let (old, new) = (old.to_string(), new.to_string());
        self.start_theme_change(&old.clone(), ThemeChange::Rename, move || {
            let result = change_files(|| themes::rename_in_dir(&dir, &old, &new));
            if result.is_ok() {
                folder.changed(&old, Some(&new));
            }
            Done::ThemeRenamed { old, new, result }
        });
    }

    /// Nothing follows the new name until the files have it.
    fn finish_theme_rename(&mut self, old: &str, new: &str, result: Result<(), String>) {
        self.theme_change = None;
        if let Err(e) = result {
            // Leaving now would close the window before anyone could read this.
            self.leaving = None;
            self.error = Some(format!("Could not rename the theme \"{old}\": {e}"));
            return;
        }
        // One of that name may have been imported meanwhile.
        self.themes.retain(|t| t.name != new);
        for t in self.themes.iter_mut().filter(|t| t.name == old) {
            t.name = new.to_string();
        }
        if self.scheme_focus == Some(inspector::SchemeFocus::Rename(old.to_string())) {
            self.scheme_focus = Some(inspector::SchemeFocus::Rename(new.to_string()));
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
        if self.theme_change.is_some() {
            return;
        }
        self.pending_theme_removal = None;
        let dir = self.location.themes_dir();
        let folder = self.file_jobs.themes_folder.clone();
        let gone = name.to_string();
        self.start_theme_change(name, ThemeChange::Remove, move || {
            let result = change_files(|| themes::remove_from_dir(&dir, &gone));
            if result.is_ok() {
                folder.changed(&gone, None);
            }
            Done::ThemeRemoved { name: gone, result }
        });
    }

    fn finish_theme_removal(&mut self, name: &str, result: Result<(), String>) {
        self.theme_change = None;
        if let Err(e) = result {
            // Leaving now would close the window before anyone could read this.
            self.leaving = None;
            self.error = Some(format!("Could not remove the theme \"{name}\": {e}"));
            return;
        }
        let (sessions, folders, global) = self.theme_users(name);
        self.themes.retain(|t| t.name != name);
        if self.scheme_focus == Some(inspector::SchemeFocus::Remove(name.to_string())) {
            self.scheme_focus = Some(inspector::SchemeFocus::Folder);
        }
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

#[derive(Clone, Copy)]
pub(super) enum ThemeChange {
    Rename,
    Remove,
}

impl ThemeChange {
    /// What the settings show next to the scheme meanwhile.
    pub(super) fn under_way(self) -> &'static str {
        match self {
            Self::Rename => "Renaming…",
            Self::Remove => "Removing…",
        }
    }

    pub(super) fn done(self) -> &'static str {
        match self {
            Self::Rename => "renamed",
            Self::Remove => "removed",
        }
    }
}

/// A file that breaks the reader is reported like any other failure, so the change ends.
fn change_files(
    work: impl FnOnce() -> Result<usize, String> + std::panic::UnwindSafe,
) -> Result<(), String> {
    std::panic::catch_unwind(work)
        .unwrap_or_else(|_| Err("a file in the themes folder could not be read".to_string()))
        .map(|_| ())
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
    use std::path::{Path, PathBuf};

    #[test]
    fn over_a_file_browser_a_file_is_an_upload() {
        let held = [Some(PathBuf::from("/home/sam/notes.txt"))];
        assert_eq!(
            drop_hint(&held, Some("/var/tmp"), Path::is_dir).as_deref(),
            Some("Upload to /var/tmp")
        );
        assert_eq!(drop_hint(&[], Some("/var/tmp"), Path::is_dir), None);
    }

    #[test]
    fn over_a_file_browser_a_folder_says_it_cannot_be_uploaded() {
        let held = [Some(std::env::temp_dir())];
        assert_eq!(
            drop_hint(&held, Some("/var/tmp"), Path::is_dir).as_deref(),
            Some("Folders can't be uploaded yet")
        );
    }
}
