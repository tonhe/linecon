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
fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

impl App {
    pub(super) fn export_sessions(&mut self, root: Option<Id>, with_logins: bool) {
        let path = crate::sftp_pane::unused_path(&downloads_dir(), "linecon-sessions.toml");
        let written = linecon_config::import::export_bundle(&self.config, root, with_logins)
            .and_then(|text| std::fs::write(&path, text).map_err(|e| e.to_string()));
        match written {
            Ok(()) => {
                self.error = None;
                self.info = Some(format!("Exported to {}", path.display()));
            }
            Err(e) => self.error = Some(format!("Could not export: {e}")),
        }
    }

    pub(super) fn import_bundle(&mut self, text: &str) {
        match linecon_config::import::import_bundle(&mut self.config, text) {
            Ok(result) => {
                self.selected_node = Some(result.folder);
                self.dirty = true;
                self.error = None;
                self.info = Some(
                    format!(
                        "Imported {} and {}. Passwords do not travel.{}",
                        counted(result.sessions, "session"),
                        counted(result.new_logins, "login"),
                        match result.removed_forwards {
                            0 => String::new(),
                            1 => " 1 port forward was left out: add it if you want it.".to_string(),
                            n => format!(" {n} port forwards were left out: add any you want."),
                        },
                    ) + &match result.removed_share_paths {
                        0 => String::new(),
                        1 => " 1 path on a network share was left out.".to_string(),
                        n => format!(" {n} paths on a network share were left out."),
                    },
                );
            }
            Err(e) => self.error = Some(format!("Could not import: {e}")),
        }
    }

    pub(super) fn snippet_scope(&self) -> Option<Id> {
        self.focused_pane()
            .and_then(|id| self.panes.get(&id))
            .and_then(|e| e.pane.spec.session_id)
    }

    pub(super) fn export_snippets(&mut self) {
        self.export_snippets_into(&downloads_dir());
    }

    pub(super) fn export_snippets_into(&mut self, dir: &std::path::Path) {
        let snippets = self.config.snippets_for(self.snippet_scope());
        if snippets.is_empty() {
            self.info = Some("No snippets here to export.".to_string());
            return;
        }
        let count = snippets.len();
        let path = crate::sftp_pane::unused_path(dir, "linecon-snippets.toml");
        let written = linecon_config::import::export_snippets(&snippets)
            .and_then(|text| std::fs::write(&path, text).map_err(|e| plain_io_reason(&e)));
        match written {
            Ok(()) => {
                let file = path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let folder = dir.file_name().map_or_else(
                    || dir.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                self.info = Some(format!(
                    "Exported {} to {file} in {folder}",
                    counted(count, "snippet")
                ));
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
        self.info = Some(format!("Added {}", counted(added, "snippet")));
    }

    pub(super) fn finish_import(&mut self, result: linecon_config::import::ImportResult) {
        if result.sessions.is_empty() {
            self.error = Some(format!("Nothing to import from {}", result.source));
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
        let shares = match shares {
            0 => String::new(),
            1 => ". 1 path on a network share was left out".to_string(),
            n => format!(". {n} paths on a network share were left out"),
        };
        self.info = Some(format!(
            "Imported {} from {}{skipped}{shares}",
            counted(count, "session"),
            result.source
        ));
        self.error = None;
    }

    /// Dropping a color scheme makes it current. Dropping session files or a
    /// folder of them imports the sessions.
    pub(super) fn import_dropped_themes(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for path in dropped.into_iter().map(|f| f.path().to_path_buf()) {
            // With a file browser open, a dropped file is an upload.
            if let Some(sftp) = self
                .focused_pane()
                .and_then(|id| self.panes.get_mut(&id))
                .and_then(|e| e.sftp.as_mut())
            {
                if path.is_file() {
                    if sftp.would_overwrite(&path) {
                        sftp.confirm_overwrite = Some(path);
                    } else {
                        sftp.upload(&path);
                    }
                    continue;
                }
            }
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            if matches!(extension.as_deref(), Some("itermcolors" | "json")) {
                match self.import_theme(&path) {
                    Ok(name) => {
                        self.config.settings.theme = Some(name);
                        self.dirty = true;
                    }
                    Err(e) => self.error = Some(format!("{}: {e}", path.display())),
                }
                continue;
            }
            // A folder goes to import_path. A file is read within the import limit first.
            if path.is_file() {
                let data = match linecon_config::import::read_limited(&path) {
                    Ok(data) => data,
                    Err(e) => {
                        self.error = Some(e.to_string());
                        continue;
                    }
                };
                let text = linecon_config::import::decode_text(&data);
                if linecon_config::import::is_bundle(&text) {
                    self.import_bundle(&text);
                    continue;
                }
                if let Some(snippets) = linecon_config::import::parse_snippets(&text) {
                    self.import_snippets(snippets);
                    continue;
                }
            }
            match linecon_config::import::import_path(&path) {
                Ok(Some(result)) => self.finish_import(result),
                Ok(None) => {
                    self.error = Some(format!(
                        "{}: not a file linecon0 recognises",
                        path.display()
                    ))
                }
                Err(e) => self.error = Some(format!("{}: {e}", path.display())),
            }
        }
    }

    pub(super) fn import_theme(&mut self, path: &std::path::Path) -> Result<String, String> {
        let theme = themes::import_file(path)?;
        let dir = self.location.themes_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        if let Some(file_name) = path.file_name() {
            std::fs::copy(path, dir.join(file_name)).map_err(|e| e.to_string())?;
        }
        let name = theme.name.clone();
        self.themes.retain(|t| t.name != name);
        self.themes.push(theme);
        Ok(name)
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
