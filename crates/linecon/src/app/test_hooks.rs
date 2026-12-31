//! What the tests need to reach into.

use super::*;

impl App {
    /// Adds a tab showing canned terminal output, with no connection behind it.
    pub fn add_demo_tab(&mut self, name: &str, session_id: Option<Id>, output: &[u8]) {
        let settings = Settings::raw("demo", 1);
        let resolved = session_id
            .and_then(|id| self.config.resolve(id))
            .unwrap_or_else(|| self.config.resolve_root());
        let mut spec = self.spec_from(name, session_id, &resolved, settings);
        spec.log = None;
        let pane = Pane::offline(spec, Arc::new(|| {}));
        pane.shared.core.lock().unwrap().feed(output);
        let id = self.add_pane(pane);
        self.tabs_mut().push(Tab {
            layout: Layout::Leaf(id),
            focused: id,
            zoomed: None,
        });
        self.set_active_tab(self.tabs().len() - 1);
    }

    /// Like `add_demo_tab`, for a session of the given kind: "ssh", "telnet", "raw" or "serial".
    pub fn add_demo_tab_of_kind(&mut self, kind: &str) {
        let settings = match kind {
            // An address nothing listens on: a test that connects must not reach a real server
            // that happens to be called "demo".
            "ssh" => Settings::ssh("127.0.0.1", 1, "admin"),
            "telnet" => Settings::telnet("demo", 23),
            "telnets" | "telnets-live" => Settings::telnets("demo", 992),
            "serial" => Settings::serial("COM1", 9600),
            _ => Settings::raw("demo", 1),
        };
        let resolved = self.config.resolve_root();
        let mut spec = self.spec_from("demo", None, &resolved, settings);
        spec.log = None;
        let mut pane = Pane::offline(spec, Arc::new(|| {}));
        pane.plain_tag_off = false;
        // A demo pane has no relay. This one stands in for a verified, running one.
        pane.tls_live_for_test = kind == "telnets-live";
        let id = self.add_pane(pane);
        self.tabs_mut().push(Tab {
            layout: Layout::Leaf(id),
            focused: id,
            zoomed: None,
        });
        self.set_active_tab(self.tabs().len() - 1);
    }

    pub fn split_demo(&mut self, output: &[u8]) {
        let focused = self.focused_pane().unwrap();
        let spec = self.panes[&focused].pane.spec.clone();
        let pane = Pane::offline(spec, Arc::new(|| {}));
        pane.shared.core.lock().unwrap().feed(output);
        let new = self.add_pane(pane);
        let tab = self.current_tab_mut().expect("a tab in front");
        tab.layout.split(focused, new, false);
    }

    /// Splits the focused pane with a new offline pane for a session called `name`.
    pub fn split_demo_named(&mut self, name: &str, output: &[u8]) {
        let focused = self.focused_pane().unwrap();
        let mut spec = self.panes[&focused].pane.spec.clone();
        spec.name = name.to_string();
        let pane = Pane::offline(spec, Arc::new(|| {}));
        pane.shared.core.lock().unwrap().feed(output);
        let new = self.add_pane(pane);
        let tab = self.current_tab_mut().expect("a tab in front");
        tab.layout.split(focused, new, false);
    }

    /// The same, with the new pane below the focused one.
    pub fn split_demo_below(&mut self, name: &str, output: &[u8]) {
        let focused = self.focused_pane().unwrap();
        let mut spec = self.panes[&focused].pane.spec.clone();
        spec.name = name.to_string();
        let pane = Pane::offline(spec, Arc::new(|| {}));
        pane.shared.core.lock().unwrap().feed(output);
        let new = self.add_pane(pane);
        let tab = self.current_tab_mut().expect("a tab in front");
        tab.layout.split(focused, new, true);
    }

    /// Where pane `pane` drew its terminal last frame.
    pub fn terminal_rect_for_test(&self, ctx: &egui::Context, pane: PaneId) -> Option<egui::Rect> {
        ctx.read_response(super::terminal_id(pane)).map(|r| r.rect)
    }

    /// Stands in for the fonts installed on this computer.
    pub fn set_system_fonts_for_test(&mut self, fonts: crate::fonts::SystemFonts) {
        let cell = std::sync::OnceLock::new();
        let _ = cell.set(fonts);
        self.system_fonts = Arc::new(cell);
        self.font_scan_started = true;
    }

    /// The installed fonts are still being read, and arrive only when the test sets them.
    pub fn hold_font_scan_for_test(&mut self) {
        self.system_fonts = Arc::new(std::sync::OnceLock::new());
        self.font_scan_started = true;
    }

    pub fn known_hosts_file_for_test(&self) -> std::path::PathBuf {
        self.location.known_hosts_file()
    }

    /// The store that the sessions save host keys in.
    pub fn host_key_store_for_test(&self) -> Arc<linecon_engine::hostkeys::KnownHostsFile> {
        self.known_hosts.clone().unwrap()
    }

    /// The theme the open Theme list is previewing, if any.
    pub fn theme_preview_for_test(&self) -> Option<&str> {
        self.theme_preview.as_deref()
    }

    pub fn host_key_search_for_test(&mut self, needle: &str) {
        self.host_key_search = needle.to_string();
    }

    /// As if the few seconds for Undo had passed.
    pub fn expire_removed_snippet_for_test(&mut self) {
        self.removed_snippet = None;
    }

    pub fn inspect_root_for_test(&mut self) {
        self.inspector = Some(InspectTarget::Root);
    }

    pub fn inspect(&mut self, id: Id) {
        self.inspector = Some(InspectTarget::Node(id));
    }

    /// What the settings are open on: `None` when closed, `Some(None)` for the global
    /// settings, `Some(Some(id))` for a folder or session.
    pub fn settings_open_for_test(&self) -> Option<Option<Id>> {
        self.inspector.map(|t| match t {
            InspectTarget::Root => None,
            InspectTarget::Node(id) => Some(id),
        })
    }

    /// The focused pane's terminal size, as (columns, rows).
    pub fn focused_size_for_test(&self) -> (usize, usize) {
        let id = self.focused_pane().expect("a focused pane");
        let size = self.panes[&id].pane.shared.core.lock().unwrap().size();
        (size.cols, size.rows)
    }

    /// The part of the window below the menu bar, where window dialogs are centred.
    pub fn below_menus_for_test(ctx: &egui::Context) -> egui::Rect {
        overlays::below_menus(ctx)
    }

    /// Where the settings sheet was drawn last frame.
    pub fn settings_sheet_rect_for_test(&self, ctx: &egui::Context) -> Option<egui::Rect> {
        self.inspector?;
        ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique(sheet::SHEET_ID)))
    }

    pub fn config_mut_for_test(&mut self) -> &mut Config {
        &mut self.config
    }

    pub fn config_for_test(&self) -> &Config {
        &self.config
    }

    pub fn config_file_for_test(&self) -> std::path::PathBuf {
        self.location.config_file()
    }

    pub fn secrets_file_for_test(&self) -> std::path::PathBuf {
        self.location.secrets_file()
    }

    pub fn imported_passwords_busy(&self) -> bool {
        let state = &self.imported_passwords;
        state.running > 0 || state.saving > 0 || !state.ready.is_empty()
    }

    /// Leaves `n` imported passwords waiting for a passphrase, as if read from `file`.
    pub fn lock_imports_for_test(&mut self, n: usize, file: Option<&str>) {
        let state = &mut self.imported_passwords;
        state.locked = (0..n as u64)
            .map(|owner| linecon_config::securecrt_crypto::PendingPassword {
                owner,
                encrypted: "not a real password".to_string(),
            })
            .collect();
        state.file = file.map(str::to_string);
    }

    pub fn imported_locked_for_test(&self) -> usize {
        self.imported_passwords.locked.len()
    }

    pub fn imported_wrong_for_test(&mut self, wrong: bool) {
        self.imported_passwords.wrong_passphrase = wrong;
    }

    /// Looks as if `n` passwords are being tried against a passphrase.
    pub fn imported_checking_for_test(&mut self, n: usize) {
        self.imported_passwords.checking = n;
        self.imported_passwords.running = 1;
    }

    pub fn imported_running_for_test(&self) -> usize {
        self.imported_passwords.running
    }

    /// Pretends to be this version, as release builds are and test builds are not.
    pub fn set_running_version_for_test(&mut self, version: &str) {
        self.running_version = version.to_string();
    }

    /// Moves the "Updated to" notice's first showing back by `by`.
    pub fn age_update_notice_for_test(&mut self, by: std::time::Duration) {
        if let Some(shown) = self.updated_shown.as_mut() {
            *shown -= by;
        }
    }

    pub fn set_update_key(&mut self, key: [u8; 32]) {
        self.update_key = Some(key);
    }

    pub fn set_update_checks(&mut self, on: Option<bool>) {
        self.config.update_checks = on;
    }

    /// Counts the startup update check as done, so a test that turns checks on sends
    /// nothing to GitHub.
    pub fn skip_startup_update_check_for_test(&mut self) {
        self.update_started = true;
    }

    /// Whether an update thread is running, or has sent something not yet read.
    pub fn update_thread_running_for_test(&self) -> bool {
        self.update_rx.is_some()
    }

    pub fn update_checks(&self) -> Option<bool> {
        self.config.update_checks
    }

    pub fn offer_update(&mut self, version: &str, can_install: bool) {
        self.update_state = UpdateState::Offered(update::Offer {
            version: version.to_string(),
            asset: update::Asset::Tarball,
            url: String::new(),
            sha256: String::new(),
            can_install,
            winget: false,
            page: String::new(),
            companion: None,
        });
    }

    /// An offer as a winget copy gets it.
    pub fn offer_winget_update(&mut self, version: &str) {
        self.offer_update(version, true);
        if let UpdateState::Offered(offer) =
            std::mem::replace(&mut self.update_state, UpdateState::Idle)
        {
            self.update_state = UpdateState::Offered(offer.left_to_winget());
        }
    }

    /// Delivers what an update check found, as the check thread would.
    pub fn finish_update_check_for_test(
        &mut self,
        manual: bool,
        result: Result<Option<update::Offer>, String>,
    ) {
        self.update_state = UpdateState::Checking;
        self.finish_update_step(UpdateEvent::Checked { manual, result });
    }

    /// Delivers a check that found `version`, as the check thread would.
    pub fn finish_update_found_for_test(&mut self, manual: bool, version: &str) {
        self.offer_update(version, true);
        let UpdateState::Offered(offer) =
            std::mem::replace(&mut self.update_state, UpdateState::Idle)
        else {
            unreachable!()
        };
        self.finish_update_check_for_test(manual, Ok(Some(offer)));
    }

    pub fn skipped_update_for_test(&self) -> Option<String> {
        self.config.skipped_update.clone()
    }

    /// Stops frames reading what the update thread sends, until
    /// `hold_update_thread_result_for_test`. Call it before the thread starts: a thread that
    /// fails at once can report before the next frame, which would read it first.
    pub fn pause_update_results_for_test(&mut self) {
        self.update_results_paused = true;
    }

    /// Waits for the running update thread to report, and leaves what it sent waiting
    /// for the next frame to pick up. Needs `pause_update_results_for_test` first.
    pub fn hold_update_thread_result_for_test(&mut self) {
        assert!(
            self.update_results_paused,
            "pause the update results before the thread starts"
        );
        let rx = self.update_rx.take().expect("no update thread is running");
        let event = rx
            .iter()
            .find(|event| !matches!(event, UpdateEvent::Progress(_)))
            .expect("the update thread sent nothing");
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(event).expect("the channel is open");
        self.update_rx = Some(rx);
        self.update_results_paused = false;
    }

    /// Starts a pretend install of 0.0.2 if none is running, and reports how far it got.
    pub fn report_install_progress_for_test(&mut self, progress: crate::update::Progress) {
        if !matches!(self.update_state, UpdateState::Installing(_)) {
            self.offer_update("0.0.2", true);
            let UpdateState::Offered(offer) =
                std::mem::replace(&mut self.update_state, UpdateState::Idle)
            else {
                unreachable!()
            };
            self.update_state = UpdateState::Installing(offer);
        }
        self.finish_update_step(UpdateEvent::Progress(progress));
    }

    /// Whether the running install has been asked to stop.
    pub fn update_cancelled_for_test(&self) -> bool {
        self.update_cancel.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Delivers the outcome of an install, as the install thread would. Like a real
    /// delivery, it takes the channel, so an earlier thread's result is not read later.
    pub fn finish_update_install_for_test(&mut self, result: Result<(), String>) {
        self.update_rx = None;
        self.offer_update("0.0.2", true);
        let UpdateState::Offered(offer) =
            std::mem::replace(&mut self.update_state, UpdateState::Idle)
        else {
            unreachable!()
        };
        self.update_state = UpdateState::Installing(offer);
        self.finish_update_step(UpdateEvent::Installed(result));
    }

    /// The update notice's buttons in reading order, each with how it is drawn.
    pub fn update_buttons_for_test(&self) -> Vec<(&'static str, &'static str)> {
        self.update_choices()
            .into_iter()
            .map(|(label, _, weight)| {
                let weight = match weight {
                    super::updates::Weight::Main => "main",
                    super::updates::Weight::Plain => "plain",
                    super::updates::Weight::Quiet => "quiet",
                };
                (label, weight)
            })
            .collect()
    }

    pub fn update_installed(&mut self, version: &str) {
        self.offer_update(version, true);
        let UpdateState::Offered(offer) =
            std::mem::replace(&mut self.update_state, UpdateState::Idle)
        else {
            unreachable!()
        };
        self.update_state = UpdateState::Installed(offer);
    }

    pub fn change_passphrase_open_for_test(&self) -> bool {
        self.change_passphrase.is_some()
    }

    pub fn change_passphrase_error_for_test(&self) -> Option<String> {
        self.change_passphrase
            .as_ref()
            .and_then(|c| c.error.clone())
    }

    pub fn export_snippets_to_for_test(&mut self, path: &std::path::Path) {
        self.export_snippets_to(path);
    }

    /// The path the next export save dialog answers with. Without one it is cancelled.
    pub fn choose_export_path_for_test(&mut self, path: &std::path::Path) {
        self.chosen_export_path_for_test = Some(path.to_path_buf());
    }

    /// The files the next Import chooser answers with. Without them it is cancelled.
    pub fn choose_import_paths_for_test(&mut self, paths: &[std::path::PathBuf]) {
        self.chosen_import_paths_for_test = Some(paths.to_vec());
    }

    pub fn export_sessions_for_test(&mut self, with_logins: bool) {
        self.export_sessions(None, with_logins);
    }

    pub fn choose_key_file_for_test(&mut self, path: &std::path::Path) {
        self.chosen_key_file_for_test = Some(path.to_path_buf());
    }

    pub fn export_snippets_for_test(&mut self) {
        self.export_snippets();
    }

    pub fn palette_labels_for_test(&self) -> Vec<String> {
        self.palette_items().into_iter().map(|i| i.label).collect()
    }

    pub fn focused_agent_mark_for_test(&self) -> Option<&'static str> {
        self.agent_mark(self.focused_pane()?).map(|(text, _)| text)
    }

    pub fn palette_hints_for_test(&self) -> Vec<(String, String)> {
        self.palette_items()
            .into_iter()
            .map(|i| (i.label, i.hint))
            .collect()
    }

    /// The palette entries that show a theme's colours: (label, whether the swatch is there).
    pub fn palette_swatches_for_test(&self) -> Vec<(String, bool)> {
        self.palette_items()
            .into_iter()
            .map(|i| (i.label, i.swatch.is_some()))
            .collect()
    }

    pub fn tab_agent_level_for_test(&self, index: usize) -> Access {
        self.tab_agent_level(index)
    }

    pub fn info_for_test(&self) -> Option<&str> {
        self.info.as_deref()
    }

    pub fn import_snippets_for_test(&mut self, snippets: Vec<linecon_config::Snippet>) {
        self.import_snippets(snippets);
    }

    pub fn show_info_for_test(&mut self, text: &str) {
        self.info = Some(text.to_string());
    }

    pub fn manager_open_for_test(&self) -> bool {
        self.manager_open
    }

    pub fn manager_search_for_test(&self) -> &str {
        &self.manager_search
    }

    pub fn menu_enabled_for_test(&self, command: &Command) -> bool {
        self.menu_enabled(command)
    }

    /// Everything this pane has sent to its device.
    pub fn pane_sent_for_test(&self, id: PaneId) -> Vec<u8> {
        self.panes[&id].pane.shared.sent.lock().unwrap().clone()
    }

    pub fn set_pane_live_for_test(&self, id: PaneId) {
        *self.panes[&id].pane.shared.status.lock().unwrap() = Status::Live;
    }

    pub fn set_pane_closed_for_test(&self, id: PaneId) {
        *self.panes[&id].pane.shared.status.lock().unwrap() = Status::Closed { reason: None };
    }

    /// Connects the pane again, as an automatic reconnect does.
    pub fn reconnect_pane_for_test(&mut self, id: PaneId) {
        self.panes.get_mut(&id).unwrap().pane.connect();
    }

    pub fn set_pane_connecting_for_test(&self, id: PaneId) {
        *self.panes[&id].pane.shared.status.lock().unwrap() = Status::Connecting;
    }

    #[cfg(not(target_os = "macos"))]
    pub fn focused_is_live_for_test(&self) -> bool {
        let id = self.focused_pane().expect("a focused pane");
        self.panes[&id].pane.status() == Status::Live
    }

    /// The ids of the menu row's titles and of the menus they open, in order.
    #[cfg(not(target_os = "macos"))]
    pub fn menu_popups_for_test(&self) -> Vec<(egui::Id, egui::Id)> {
        let keys = &self.menu_keys;
        std::iter::zip(keys.titles.clone(), keys.popups.clone()).collect()
    }

    /// Everything the focused pane has sent to its device.
    pub fn forget_focused_sent_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        self.panes[&id].pane.shared.sent.lock().unwrap().clear();
    }

    pub fn focused_sent_for_test(&self) -> Vec<u8> {
        let id = self.focused_pane().expect("a focused pane");
        self.panes[&id].pane.shared.sent.lock().unwrap().clone()
    }

    /// Hands the focused pane output the way its session does when the device sends it.
    pub fn focused_device_sends_for_test(&self, output: &[u8]) {
        let id = self.focused_pane().expect("a focused pane");
        self.panes[&id].pane.shared.take_output(output);
    }

    /// Types into the focused pane the way the keyboard does.
    pub fn focused_types_for_test(&self, data: &[u8]) {
        let id = self.focused_pane().expect("a focused pane");
        self.panes[&id].pane.send(data);
    }

    pub fn run_command_for_test(&mut self, ctx: &egui::Context, command: Command) {
        self.run_command(ctx, command);
    }

    /// The focused pane's text with up to `lines` of history, and how many history lines it has.
    pub fn focused_text_for_test(&self, lines: usize) -> (String, usize) {
        let core = self.panes[&self.focused_pane().unwrap()]
            .pane
            .shared
            .core
            .lock()
            .unwrap();
        (core.text_with_scrollback(lines), core.history_len())
    }

    pub fn open_about_for_test(&mut self) {
        self.about_open = true;
    }

    pub fn focused_is_quick_for_test(&self) -> bool {
        self.panes[&self.focused_pane().unwrap()].quick
    }

    /// The window whose drawing pass last drew the overlays.
    pub fn overlay_window_for_test(&self) -> Option<usize> {
        self.overlay_drawn_in
    }

    pub fn palette_open_for_test(&self) -> bool {
        self.palette.is_some()
    }

    pub fn palette_selected_for_test(&self) -> Option<usize> {
        self.palette.as_ref().map(|(_, selected)| *selected)
    }

    pub fn open_connection_finder_with(&mut self, query: &str) {
        self.open_connection_finder();
        self.palette = Some((query.to_string(), 0));
    }

    pub fn open_palette(&mut self, query: &str) {
        self.palette_connections_only = false;
        self.palette = Some((query.to_string(), 0));
    }

    /// Puts a failed negotiation on the focused pane.
    pub fn demo_failure(&mut self, failure: NegotiationFailure) {
        let id = self.focused_pane().unwrap();
        let shared = &self.panes[&id].pane.shared;
        *shared.status.lock().unwrap() = Status::Closed {
            reason: Some(failure.reason.clone()),
        };
        *shared.failure.lock().unwrap() = Some(failure);
    }

    /// Closes the focused pane with the engine's reason for failing to open.
    pub fn demo_closed_reason(&mut self, reason: &str) {
        let id = self.focused_pane().unwrap();
        // The real connection must not close afterwards and replace the reason shown.
        self.panes.get_mut(&id).unwrap().pane.disconnect();
        *self.panes[&id].pane.shared.status.lock().unwrap() = Status::Closed {
            reason: Some(reason.into()),
        };
    }

    /// Ends the focused pane with no reason, as cancelling a card or prompt does.
    pub fn demo_closed_without_reason(&mut self) {
        let id = self.focused_pane().unwrap();
        self.panes.get_mut(&id).unwrap().pane.disconnect();
        *self.panes[&id].pane.shared.status.lock().unwrap() = Status::Closed { reason: None };
    }

    /// The device the focused pane will open.
    pub fn focused_serial_line_for_test(&self) -> Option<String> {
        let id = self.focused_pane()?;
        let line = self.panes[&id].pane.spec.settings.get("SerialLine");
        line.map(str::to_string)
    }

    pub fn demo_pending(&mut self, pending: Pending) {
        let id = self.focused_pane().unwrap();
        *self.panes[&id].pane.shared.pending.lock().unwrap() = Some(pending);
    }

    /// The answers the focused pane's host key questions have been given.
    #[cfg(test)]
    pub fn focused_verdicts_for_test(&self) -> Vec<linecon_engine::HostKeyVerdict> {
        let id = self.focused_pane().unwrap();
        self.panes[&id].pane.shared.verdicts.lock().unwrap().clone()
    }

    /// Puts a pending question on pane `id`.
    pub fn demo_pending_on(&mut self, id: PaneId, pending: Pending) {
        *self.panes[&id].pane.shared.pending.lock().unwrap() = Some(pending);
    }

    pub fn pane_pending_is_none_for_test(&self, id: PaneId) -> bool {
        self.panes[&id]
            .pane
            .shared
            .pending
            .lock()
            .unwrap()
            .is_none()
    }

    /// Puts the same pending question on every open pane, as when a restored layout opens
    /// several panes to one host and each asks for its key.
    pub fn demo_pending_everywhere(&mut self, make: impl Fn() -> Pending) {
        for entry in self.panes.values() {
            *entry.pane.shared.pending.lock().unwrap() = Some(make());
        }
    }

    /// Marks the pending prompt as asked again, as the pane does when a password is refused.
    pub fn demo_refusal(&mut self, refusal: crate::pane::Refusal) {
        let id = self.focused_pane().unwrap();
        *self.panes[&id].pane.shared.refusal.lock().unwrap() = refusal;
    }

    pub fn remember_ticked_for_test(&self) -> bool {
        self.panes[&self.focused_pane().unwrap()].remember_login
    }

    pub fn set_focused_auto_reconnect_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        self.panes.get_mut(&id).unwrap().pane.spec.auto_reconnect = true;
    }

    pub fn focused_retry_pending_for_test(&self) -> bool {
        self.panes[&self.focused_pane().unwrap()]
            .pane
            .reconnect_at
            .is_some()
    }

    /// Pushes the focused pane's scheduled retry an hour out, so a test can look at the
    /// countdown card however slowly the machine runs its frames.
    pub fn hold_focused_retry_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        let pane = &mut self.panes.get_mut(&id).unwrap().pane;
        assert!(pane.reconnect_at.is_some(), "no retry is scheduled");
        pane.reconnect_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(3600));
    }

    /// Drops the question the focused pane is showing, as answering it would.
    pub fn clear_focused_pending_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        *self.panes[&id].pane.shared.pending.lock().unwrap() = None;
    }

    /// Makes the focused pane look like it connects through a jump host.
    pub fn set_focused_jump_host_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        self.panes
            .get_mut(&id)
            .unwrap()
            .pane
            .spec
            .settings
            .set("ProxyHost", "bastion.example");
    }

    pub fn quick_open(&mut self, text: &str) {
        let (target, user) = parse_quick_connect(text).unwrap();
        let mut spec = self.spec_for(&target.host.clone(), None, &target, &user);
        spec.log = None;
        self.open_in_new_tab(spec);
    }

    /// Like `quick_open`, with the log settings the root gives, but not logging yet.
    pub fn quick_open_unlogged(&mut self, text: &str) {
        let (target, user) = parse_quick_connect(text).unwrap();
        let mut spec = self.spec_for(&target.host.clone(), None, &target, &user);
        spec.log_at_start = false;
        self.open_in_new_tab(spec);
    }

    /// Like `quick_open`, logging from the start as the root's settings say.
    pub fn quick_open_logged(&mut self, text: &str) {
        let (target, user) = parse_quick_connect(text).unwrap();
        let spec = self.spec_for(&target.host.clone(), None, &target, &user);
        self.open_in_new_tab(spec);
    }

    pub fn settings_section_for_test(&self) -> String {
        format!("{:?}", self.settings_section)
    }

    pub fn start_focused_log_for_test(&self) -> Result<std::path::PathBuf, String> {
        let pane = &self.panes[&self.focused_pane().unwrap()].pane;
        pane.start_log()?;
        self.wait_for_logs_for_test();
        pane.take_log_started().expect("the log's thread is idle")
    }

    /// Waits until every open pane's logs have nothing left to do.
    pub fn wait_for_logs_for_test(&self) {
        crate::test_wait::wait_for(
            std::time::Duration::from_secs(20),
            &|| "the logs are still busy".to_string(),
            &|| self.panes.values().all(|e| e.pane.log_writer().is_idle()),
        );
    }

    /// Quits as closing the last window does, with a shorter wait for the disk.
    pub fn quit_within_for_test(&mut self, limit: std::time::Duration) {
        self.finish_by(std::time::Instant::now() + limit);
    }

    pub fn focused_log_for_test(&self) -> (bool, Option<std::path::PathBuf>) {
        let entry = &self.panes[&self.focused_pane().unwrap()];
        (entry.pane.is_logging(), entry.pane.log_file())
    }

    pub fn folder_pick_asked_for_test(&self) -> bool {
        self.folder_pick_asked
    }

    /// As if a log folder chooser for every session were open. What is sent is its answer.
    pub fn open_log_folder_chooser_for_test(
        &mut self,
    ) -> std::sync::mpsc::Sender<std::path::PathBuf> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.folder_pick = Some((InspectTarget::Root, rx));
        tx
    }

    pub fn set_root_log_dir_for_test(&mut self, dir: &str) {
        self.set_log_dir(InspectTarget::Root, dir.to_string());
    }

    pub fn root_log_dir_for_test(&self) -> Option<String> {
        self.config.settings.log_dir.clone()
    }

    pub fn themes_dir_for_test(&self) -> std::path::PathBuf {
        self.location.themes_dir()
    }

    /// Looks at folders to open on a thread, as outside tests, on a disk that answers nothing
    /// until the returned hold is set to false and notified.
    pub fn stall_folder_opens_for_test(
        &mut self,
    ) -> Arc<(std::sync::Mutex<bool>, std::sync::Condvar)> {
        self.folder_opens.in_background = true;
        *self.folder_opens.stalled.0.lock().unwrap() = true;
        self.folder_opens.stalled.clone()
    }

    /// Starts choosers as outside tests, on a disk that answers nothing until the returned hold
    /// is set to false and notified. Each is then cancelled, since tests have no dialog.
    pub fn stall_choosers_for_test(&mut self) -> Arc<(std::sync::Mutex<bool>, std::sync::Condvar)> {
        self.choosers.in_background = true;
        *self.choosers.stalled.0.lock().unwrap() = true;
        self.choosers.stalled.clone()
    }

    pub fn ask_upload_file_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        self.upload_chosen_file(id);
    }

    pub fn ask_import_paths_for_test(&mut self) {
        self.ask_import_paths();
    }

    /// Whether an upload, import or export chooser is open.
    pub fn choosing_for_test(&self) -> bool {
        self.upload_pick.is_some() || self.import_pick.is_some() || self.export_pick.is_some()
    }

    /// How many folders to open the disk has not answered about.
    pub fn folders_waited_for_test(&self) -> usize {
        self.folder_opens.waiting.len()
    }

    pub fn revealed_for_test(&self) -> Option<std::path::PathBuf> {
        self.revealed.clone()
    }

    /// The text selected in the focused pane.
    pub fn focused_selection_for_test(&self) -> Option<String> {
        let id = self.focused_pane()?;
        let core = self.panes[&id].pane.shared.core.lock().unwrap();
        core.term.selection_to_string()
    }

    pub fn focused_screen_contains(&self, text: &str) -> bool {
        let id = self.focused_pane().unwrap();
        let core = self.panes[&id].pane.shared.core.lock().unwrap();
        core.visible_lines().iter().any(|line| line.contains(text))
    }

    pub fn import_for_test(&mut self, path: &std::path::Path) {
        let result = linecon_config::import::import_path(path).unwrap().unwrap();
        self.finish_import(result);
    }

    /// Puts a canned listing in the focused pane's file browser, for screenshots.
    pub fn demo_files(&mut self, mut sftp: SftpPane) {
        let id = self.focused_pane().unwrap();
        sftp.device = self.panes[&id].pane.spec.name.clone();
        self.panes.get_mut(&id).unwrap().sftp = Some(sftp);
    }

    /// The folder the focused pane's file browser shows.
    pub fn files_pane_browse(&mut self, path: &str) {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes[&id].sftp.as_ref().unwrap();
        sftp.state.lock().unwrap().path = path.to_string();
    }

    /// The error the focused pane's file browser shows.
    pub fn files_pane_error(&self) -> Option<String> {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes[&id].sftp.as_ref().unwrap();
        let error = sftp.state.lock().unwrap().error.clone();
        error
    }

    /// Imports and exports run on their own threads, as they do outside tests.
    pub fn files_in_background_for_test(&mut self) {
        self.file_jobs.in_background = true;
    }

    /// While `stalled`, no import, export or dropped file touches the disk.
    pub fn stall_file_jobs_for_test(&mut self, stalled: bool) {
        *self.file_jobs.stalled.0.lock().unwrap() = stalled;
        self.file_jobs.stalled.1.notify_all();
    }

    /// What the import dialog does with the files picked in it.
    pub fn import_paths_for_test(&mut self, paths: Vec<std::path::PathBuf>) {
        self.import_paths(paths);
    }

    /// True when every job started has been answered and acted on.
    pub fn file_jobs_idle_for_test(&self) -> bool {
        self.file_jobs.idle()
    }

    /// True while a thread is changing the files in the themes folder.
    #[cfg(unix)]
    pub fn themes_folder_busy_for_test(&self) -> bool {
        self.file_jobs.themes_folder.held.try_lock().is_err()
    }

    #[cfg(unix)]
    pub fn rename_theme_for_test(&mut self, old: &str, new: &str) {
        self.rename_imported_theme(old, new);
    }

    /// Puts one of the focused pane's file browser questions up: "delete", "replace" "stop"
    /// (which needs a transfer to stop) or "new folder".
    pub fn files_pane_ask(&mut self, which: &str) {
        if which == "stop" {
            self.files_pane_set_progress(1, Some(2));
        }
        let id = self.focused_pane().unwrap();
        let sftp = self.panes.get_mut(&id).unwrap().sftp.as_mut().unwrap();
        match which {
            "delete" => sftp.ask_delete("vlan.dat", false),
            "replace" => sftp.ask_overwrite("vlan.dat".into()),
            "new folder" => sftp.open_new_folder(),
            _ => sftp.confirm_close = true,
        }
    }

    /// Makes the focused pane's file browser look busy, or idle again.
    pub fn files_pane_set_busy(&mut self, busy: bool) {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes[&id].sftp.as_ref().unwrap();
        sftp.state.lock().unwrap().busy = busy;
    }

    /// Makes the focused pane's file browser look as if a transfer is part way through.
    pub fn files_pane_set_progress(&mut self, done: u64, total: Option<u64>) {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes[&id].sftp.as_ref().unwrap();
        sftp.state.lock().unwrap().progress = Some(crate::sftp_pane::Progress {
            name: "running-config.txt".into(),
            done,
            total,
            ..Default::default()
        });
    }

    /// Ends the transfer in the file browser of tab `index`, as done or failed.
    pub fn files_pane_set_result_in_tab(&mut self, index: usize, ok: bool) {
        let id = self.tabs()[index].focused;
        let sftp = self.panes[&id].sftp.as_ref().unwrap();
        let mut s = sftp.state.lock().unwrap();
        s.progress = None;
        s.transfer_result = Some(ok);
    }

    /// True while the focused pane's file browser has a command in flight.
    pub fn files_pane_busy(&self) -> bool {
        let id = self.focused_pane().unwrap();
        self.panes[&id]
            .sftp
            .as_ref()
            .is_some_and(|s| s.state.lock().unwrap().busy)
    }

    /// True while the focused pane's file browser has its Rename form open.
    pub fn files_pane_renaming(&self) -> bool {
        let id = self.focused_pane().unwrap();
        self.panes[&id]
            .sftp
            .as_ref()
            .is_some_and(|s| s.renaming.is_some())
    }

    pub fn other_widget_has_focus_for_test(&self, ctx: &egui::Context) -> bool {
        self.other_widget_has_focus(ctx)
    }

    /// What the Upload chooser answers.
    pub fn choose_upload_file(&mut self, file: &std::path::Path) {
        self.chosen_upload_file_for_test = Some(file.to_path_buf());
    }

    /// The folder the next "Download to..." answers with.
    pub fn choose_download_folder_for_test(&mut self, dir: &std::path::Path) {
        self.chosen_download_folder_for_test = Some(dir.to_path_buf());
    }

    pub fn last_download_dir_for_test(&self) -> Option<&std::path::Path> {
        self.last_download_dir.as_deref()
    }

    /// Makes the focused pane's file browser show a failed connection.
    pub fn files_pane_fail_connect(&mut self, error: &str) {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes[&id].sftp.as_ref().unwrap();
        let mut s = sftp.state.lock().unwrap();
        s.connected = false;
        s.busy = false;
        s.error = Some(error.to_string());
    }

    /// Makes the focused pane's file browser show a finished download in `dir`.
    pub fn files_pane_finish_download(&mut self, notice: &str, dir: &std::path::Path) {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes[&id].sftp.as_ref().unwrap();
        let mut s = sftp.state.lock().unwrap();
        s.info = Some(notice.to_string());
        s.saved_dir = Some(dir.to_path_buf());
    }

    pub fn files_open(&self) -> bool {
        let id = self.focused_pane().unwrap();
        self.panes.get(&id).unwrap().sftp.is_some()
    }

    /// Open the rename form on the focused pane's file browser.
    pub fn demo_start_rename(&mut self, name: &str) {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes.get_mut(&id).unwrap().sftp.as_mut().unwrap();
        sftp.open_rename(name);
    }

    /// (new folder form open, rename form open) on the focused pane's file browser.
    pub fn files_forms_open(&self) -> (bool, bool) {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes.get(&id).unwrap().sftp.as_ref().unwrap();
        (sftp.new_folder.is_some(), sftp.renaming.is_some())
    }

    pub fn set_focused_agent_access(&mut self, access: Access) {
        let id = self.focused_pane().unwrap();
        self.panes.get_mut(&id).unwrap().agent = access;
    }

    pub fn spec_for_test(&self, name: &str, target: &Target) -> PaneSpec {
        self.spec_for(name, None, target, "lab")
    }

    pub fn selected_node_for_test(&mut self, id: Id) {
        self.selected_node = Some(id);
    }

    pub fn reopen_offer_for_test(&self) -> Option<String> {
        self.reopen_offer_text()
    }

    /// The line under the offer saying what was not brought back.
    pub fn reopen_not_kept_for_test(&self) -> Option<String> {
        self.reopen_not_kept_text()
    }

    /// Every tab's shape, in order: a session or quick connection by name, and a split as
    /// `h` (side by side) or `v` (stacked), its ratio, and the two halves.
    pub fn tab_shapes_for_test(&self) -> Vec<String> {
        fn walk(app: &App, layout: &Layout) -> String {
            match layout {
                Layout::Leaf(id) => app
                    .panes
                    .get(id)
                    .map(|e| match e.pane.spec.session_id {
                        Some(_) => e.pane.spec.name.clone(),
                        None => format!("quick:{}", e.pane.spec.name),
                    })
                    .unwrap_or_default(),
                Layout::Split {
                    vertical,
                    ratio,
                    a,
                    b,
                } => format!(
                    "{}{ratio:.2}({} {})",
                    if *vertical { "v" } else { "h" },
                    walk(app, a),
                    walk(app, b)
                ),
            }
        }
        self.windows
            .iter()
            .flat_map(|w| &w.tabs)
            .map(|t| walk(self, &t.layout))
            .collect()
    }

    /// Sets the outermost split of the tab in front.
    pub fn set_outer_ratio_for_test(&mut self, value: f32) {
        if let Some(Tab {
            layout: Layout::Split { ratio, .. },
            ..
        }) = self.current_tab_mut()
        {
            *ratio = value;
        }
    }

    /// Clicks "Open ... again".
    pub fn take_reopen_offer_for_test(&mut self) {
        self.reopen_last_sessions();
    }

    /// The focused pane's connection as `user@host:port`.
    pub fn focused_quick_target_for_test(&self) -> Option<String> {
        let id = self.focused_pane()?;
        let s = &self.panes.get(&id)?.pane.spec.settings;
        Some(format!(
            "{}@{}:{}",
            s.get("UserName").unwrap_or_default(),
            s.get("HostName").unwrap_or_default(),
            s.get("PortNumber").unwrap_or_default()
        ))
    }

    /// The window-state file as written, for checking what it holds.
    pub fn remembered_text_for_test(&self) -> String {
        serde_json::to_string(&self.remembered_now()).unwrap_or_default()
    }

    /// True when a pane opened for this saved session would sign in to the device by itself.
    pub fn would_sign_in_by_itself_for_test(&self, id: Id) -> bool {
        let Some(target) = self.config.session(id).map(|s| s.target.clone()) else {
            return false;
        };
        self.spec_for("dev", Some(id), &target, "")
            .telnet_login
            .is_some()
    }

    pub fn open_saved_for_test(&mut self, id: Id) {
        self.open_saved(id);
    }

    /// True when egui's keyboard focus is on the focused pane's terminal.
    pub fn keyboard_on_terminal_for_test(&self, ctx: &egui::Context) -> bool {
        self.focused_pane()
            .is_some_and(|id| ctx.memory(|m| m.has_focus(terminal_id(id))))
    }

    /// True once the focused pane's session has ended.
    pub fn focused_pane_closed_for_test(&self) -> bool {
        self.focused_pane()
            .and_then(|id| self.panes.get(&id))
            .is_some_and(|e| matches!(e.pane.status(), crate::pane::Status::Closed { .. }))
    }

    pub fn make_new_session_serial_for_test(&mut self, line: &str) {
        if let Some(draft) = &mut self.new_session {
            draft.target.protocol = linecon_config::Protocol::Serial;
            draft.target.line = line.to_string();
        }
    }

    pub fn open_manager_for_test(&mut self) {
        self.manager_open = true;
    }

    pub fn proposal_area_for_test(&self) -> (egui::Rect, f32) {
        (self.proposal_area, self.proposal_card_right)
    }

    pub fn proposal_target_for_test(&self) -> Option<PaneId> {
        self.proposal_target()
    }

    /// Holds up the disk with the agent log and the token file until the flag is cleared.
    pub fn stall_agent_files_for_test(
        &mut self,
    ) -> Arc<(std::sync::Mutex<bool>, std::sync::Condvar)> {
        let files = &self.agent_view.files;
        files
            .in_background
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *files.stalled.0.lock().unwrap() = true;
        files.stalled.clone()
    }

    pub fn agent_access_runs_for_test(&self) -> bool {
        self.agent_server.is_some()
    }

    pub fn agent_log_for_test(&self) -> std::path::PathBuf {
        self.agent_log_file()
    }

    /// "New folder" at the top level, as the sidebar "+" menu does it; the new folder's id.
    pub fn new_folder_for_test(&mut self) -> Id {
        self.apply_tree_action(
            &egui::Context::default(),
            sidebar::TreeAction::NewFolder(None),
        );
        self.renaming.as_ref().map(|(id, _)| *id).unwrap()
    }

    /// Press Enter in the sidebar's rename box with `name` typed.
    pub fn finish_rename_for_test(&mut self, id: Id, name: &str) {
        self.apply_tree_action(
            &egui::Context::default(),
            sidebar::TreeAction::FinishRename(id, name.to_string()),
        );
    }

    pub fn start_rename_for_test(&mut self, id: Id) {
        let name = self.config.find(id).map(|n| n.name().to_string());
        self.renaming = name.map(|n| (id, n));
    }

    pub fn add_folder_in_selection_for_test(&mut self) {
        self.add_folder_in_selection();
    }

    pub fn renaming_for_test(&self) -> bool {
        self.renaming.is_some()
    }

    pub fn marked_for_test(&self) -> Vec<Id> {
        self.marked.clone()
    }

    pub fn selected_for_test(&self) -> Option<Id> {
        self.selected_node
    }

    pub fn sidebar_open_for_test(&self) -> bool {
        self.sidebar_open
    }

    pub fn set_approve_hold_for_test(&mut self, hold: std::time::Duration) {
        self.approve_hold = hold;
    }

    pub fn hide_sidebar_for_test(&mut self) {
        self.hide_sidebar();
    }

    pub fn open_unlock_for_test(&mut self) {
        self.unlock = Some(Unlock::default());
    }

    pub fn unlock_open_for_test(&self) -> bool {
        self.unlock.is_some()
    }

    pub fn unlock_error_for_test(&self) -> Option<String> {
        self.unlock.as_ref().and_then(|u| u.error.clone())
    }

    pub fn unlock_vault_for_test(&mut self, passphrase: &str) {
        self.vault.lock().unwrap().unlock(passphrase).unwrap();
    }

    pub fn menu_checked_for_test(&self, command: &Command) -> bool {
        self.menu_checked(command)
    }

    pub fn vault_locked_for_test(&self) -> bool {
        self.vault.lock().unwrap().is_locked()
    }

    /// The ratio of every split in the active tab, outermost first.
    pub fn split_ratios_for_test(&self) -> Vec<f32> {
        fn walk(layout: &Layout, out: &mut Vec<f32>) {
            if let Layout::Split { ratio, a, b, .. } = layout {
                out.push(*ratio);
                walk(a, out);
                walk(b, out);
            }
        }
        let mut out = Vec::new();
        if let Some(tab) = self.current_tab() {
            walk(&tab.layout, &mut out);
        }
        out
    }

    /// The top-level menu titles, in order.
    #[cfg(not(target_os = "macos"))]
    pub fn menu_titles_for_test(&self) -> Vec<String> {
        menus::menu_columns(false, false)
            .into_iter()
            .map(|(title, _)| title.to_string())
            .collect()
    }

    /// Every menu entry's label with the key it shows, or nothing.
    pub fn session_menu_hints_for_test(&self) -> Vec<(String, String)> {
        menus::menu_columns(false, false)
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .flatten()
            .map(|e| {
                (
                    e.label.to_string(),
                    e.shortcut.map(|c| c.text()).unwrap_or_default(),
                )
            })
            .collect()
    }

    pub fn zoomed_for_test(&self) -> bool {
        self.current_tab().is_some_and(|t| t.zoom().is_some())
    }

    pub fn focused_pane_for_test(&self) -> Option<PaneId> {
        self.focused_pane()
    }

    pub fn error_for_test(&self) -> Option<String> {
        self.error.clone()
    }

    pub fn clear_error_for_test(&mut self) {
        self.error = None;
    }

    /// Makes this window one that cannot save, as when another has the settings open.
    pub fn hold_settings_elsewhere_for_test(&mut self) {
        self.held_elsewhere = true;
    }

    /// The tooltip of the error shown now.
    pub fn error_detail_for_test(&self) -> Option<String> {
        self.error_detail
            .as_ref()
            .filter(|(message, _)| self.error.as_ref() == Some(message))
            .map(|(_, detail)| detail.clone())
    }

    /// Makes the error shown now look `age` older.
    pub fn age_error_for_test(&mut self, age: std::time::Duration) {
        if let Some((_, since)) = &mut self.error_expires {
            *since -= age;
        }
    }

    pub fn ask_paste_for_test(&mut self, text: &str) {
        if let Some(id) = self.focused_pane() {
            self.paste_confirm = Some((id, text.to_string()));
        }
    }

    /// Makes the next line of a paste in progress due now, and whether one is in progress.
    pub fn paste_due_now_for_test(&mut self) -> bool {
        match &mut self.paste_job {
            Some(job) => {
                job.due = std::time::Instant::now();
                true
            }
            None => false,
        }
    }

    pub fn paste_in_progress_for_test(&self) -> bool {
        self.paste_job.is_some()
    }

    /// The saved password the focused pane's session would sign in with.
    pub fn focused_password_for_test(&self) -> Option<String> {
        let entry = self.panes.get(&self.focused_pane()?)?;
        let password = entry.pane.spec.password.as_ref()?;
        password().map(|p| p.to_string())
    }

    pub fn tab_count_for_test(&self) -> usize {
        self.tabs().len()
    }

    pub fn tab_title_for_test(&self) -> Option<String> {
        let pane = self.focused_pane()?;
        Some(self.panes.get(&pane)?.pane.spec.name.clone())
    }

    pub fn selected_folder_for_test(&self) -> Option<Id> {
        self.selected_folder()
    }

    pub fn copied_text_for_test(&self) -> Option<String> {
        self.copied_rows.as_ref().map(|(_, text)| text.clone())
    }

    pub fn start_new_session_in_selection_for_test(&mut self) {
        self.start_new_session(self.selected_folder(), false);
    }

    pub fn open_new_session_in_manager_for_test(&mut self) {
        self.start_new_session(None, true);
    }

    /// A second handle on this window's lock file, as a child process forked from another
    /// thread would hold.
    pub fn instance_lock_copy_for_test(&self) -> std::fs::File {
        self._instance_lock
            .as_ref()
            .expect("this window owns the settings")
            .file()
            .try_clone()
            .expect("lock file copied")
    }

    pub fn new_session_form_open_for_test(&self) -> bool {
        self.new_session.is_some()
    }

    pub fn mark_dirty_for_test(&mut self) {
        self.dirty = true;
    }

    pub fn is_dirty_for_test(&self) -> bool {
        self.dirty
    }

    /// The ordinary save, through the saver's thread, then waits for it.
    pub fn save_for_test(&mut self) {
        self.save_if_needed();
        match self.saver.wait(std::time::Duration::from_secs(10)) {
            Some(Ok(())) => self.save_recovered(),
            Some(Err(e)) => self.save_failed(e),
            None => {}
        }
    }

    /// Waits for a save already handed to the saver's thread, without starting one.
    pub fn wait_for_save_for_test(&mut self) {
        let _ = self.saver.wait(std::time::Duration::from_secs(10));
    }

    pub fn unsaved_ask_pending_for_test(&self) -> bool {
        self.unsaved.is_some()
    }

    /// Whether the program still waits for changes to be saved before it stops.
    pub fn leaving_for_test(&self) -> bool {
        self.leaving.is_some()
    }

    /// Whether that wait has gone on for long enough to have its dialog.
    pub fn leaving_shown_for_test(&self) -> bool {
        self.leaving_shown()
    }

    pub fn set_unsaved_copy_path_for_test(&mut self, path: &std::path::Path) {
        // Without the question the copy would go to the home folder.
        let ask = self.unsaved.as_mut().expect("the question is open");
        ask.copy_path = path.display().to_string();
    }

    pub fn config_has_folder_for_test(&self, name: &str) -> bool {
        self.config.nodes.iter().any(|n| n.name() == name)
    }

    pub fn can_save_for_test(&self) -> bool {
        self.can_save()
    }

    /// Hands the change to the saver at once, without waiting for it.
    pub fn save_now_or_retry_for_test(&mut self) {
        self.save_now_or_retry();
    }

    /// The save made when the program stops or restarts.
    pub fn save_now_for_test(&mut self) {
        self.save_now();
    }

    pub fn config_error_clear_for_test(&mut self) {
        self.config_error = None;
    }

    pub fn save_error_for_test(&self) -> Option<&String> {
        self.save_error.as_ref()
    }

    pub fn forget_failed_save_for_test(&mut self) {
        self.last_failed_save = None;
    }

    pub fn open_search_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        self.panes.get_mut(&id).unwrap().search.open = true;
    }

    /// How many bells asked for a sound.
    pub fn bell_sounds_for_test(&self) -> u32 {
        self.bell_sounds
    }

    /// How many system notifications a watched word asked for.
    pub fn word_notices_for_test(&self) -> u32 {
        self.word_notices
    }

    /// Whether the bell has flashed any pane.
    pub fn bell_flashed_for_test(&self) -> bool {
        self.panes.values().any(|e| e.bell_last.is_some())
    }

    /// Writes output into the focused pane as if the device had sent it.
    pub fn feed_focused_for_test(&mut self, output: &[u8]) {
        let id = self.focused_pane().unwrap();
        self.panes[&id]
            .pane
            .shared
            .core
            .lock()
            .unwrap()
            .feed(output);
    }

    /// Writes output into the focused pane of tab `index`, as if its device had sent it.
    pub fn feed_tab_for_test(&mut self, index: usize, output: &[u8]) {
        let id = self.tabs()[index].focused;
        self.panes[&id]
            .pane
            .shared
            .core
            .lock()
            .unwrap()
            .feed(output);
    }

    /// Hands a pane output the way its session does when the device sends it.
    pub fn device_sends_for_test(&mut self, id: PaneId, output: &[u8]) {
        self.panes[&id].pane.shared.take_output(output);
    }

    /// Opens the search with some text, for the layout tests.
    pub fn search_for_test(&mut self, query: &str) {
        let id = self.focused_pane().unwrap();
        let entry = self.panes.get_mut(&id).unwrap();
        entry.search.open = true;
        entry.search.query = query.into();
        entry.search.current = None;
        crate::terminal_view::search_step(&entry.pane, &mut entry.search, false);
    }

    /// Which match the focused pane's search is on, and of how many.
    pub fn search_position_for_test(&self) -> Option<(usize, usize)> {
        self.panes[&self.focused_pane().unwrap()].search.position
    }

    /// The focused pane's search bar and current match, as last drawn.
    pub fn search_rects_for_test(&self) -> (Option<egui::Rect>, Option<egui::Rect>) {
        let search = &self.panes[&self.focused_pane().unwrap()].search;
        (search.bar, search.match_rect)
    }

    /// Takes the keyboard out of the search box, as a click in the terminal would.
    pub fn blur_search_for_test(&self, ctx: &egui::Context) {
        let id = self.focused_pane().unwrap();
        ctx.memory_mut(|m| m.surrender_focus(super::panes::search_field_id(id)));
    }

    /// The text under the focused pane's strong search highlight.
    pub fn current_match_for_test(&self) -> Option<String> {
        use alacritty_terminal::index::Column;
        let entry = &self.panes[&self.focused_pane().unwrap()];
        let (start, end) = entry.search.current?;
        let core = entry.pane.shared.core.lock().unwrap();
        let row = &core.term.grid()[start.line];
        Some(
            (start.column.0..=end.column.0)
                .map(|c| row[Column(c)].c)
                .collect(),
        )
    }

    /// How many matches the focused pane marks on screen.
    pub fn marked_matches_for_test(&self) -> usize {
        let entry = &self.panes[&self.focused_pane().unwrap()];
        let core = entry.pane.shared.core.lock().unwrap();
        crate::terminal_view::visible_matches(&core.term, &entry.search).len()
    }

    pub fn search_open_for_test(&self) -> bool {
        self.panes[&self.focused_pane().unwrap()].search.open
    }

    pub fn set_focused_live_for_test(&mut self, live: bool) {
        let id = self.focused_pane().unwrap();
        *self.panes[&id].pane.shared.status.lock().unwrap() = if live {
            Status::Live
        } else {
            Status::Closed { reason: None }
        };
    }

    pub fn focused_agent_access_for_test(&self) -> Access {
        self.panes[&self.focused_pane().unwrap()].agent
    }

    pub fn agent_host(&self) -> Arc<dyn Host> {
        self.agent_view.clone()
    }

    pub fn use_vault(&mut self, store: Box<dyn linecon_config::secrets::SecretStore>) {
        self.vault = Arc::new(Mutex::new(Vault::with_store(store)));
    }

    /// Reads the settings file again, as "Try again" does.
    pub fn retry_config_for_test(&mut self) {
        self.retry_config();
    }

    /// Stops a test's frames from waiting for the store, as the program's never do.
    pub fn save_secrets_in_background(&mut self) {
        self.secrets.in_background = true;
    }

    /// How a session under this login would look up its password.
    pub fn password_lookup_for_test(&self, user: &str) -> crate::pane::PasswordLookup {
        let target = Target {
            host: "somewhere".to_string(),
            ..Default::default()
        };
        let spec = self.spec_for("somewhere", None, &target, user);
        spec.password.expect("the login should have a password")
    }

    pub fn key_passphrase_lookup_for_test(&self, user: &str) -> crate::pane::PasswordLookup {
        let target = Target {
            host: "somewhere".to_string(),
            ..Default::default()
        };
        let spec = self.spec_for("somewhere", None, &target, user);
        spec.key_passphrase
            .expect("the login should have a key passphrase")
    }

    pub fn secrets_busy_for_test(&self) -> bool {
        self.secrets.busy()
    }

    pub fn save_password_for_test(&mut self, login: Id, password: &str) {
        self.save_password(login, Zeroizing::new(password.to_string()), None);
    }

    pub fn save_key_passphrase_for_test(&mut self, login: Id, passphrase: &str) {
        self.save_key_passphrase(login, Zeroizing::new(passphrase.to_string()), None);
    }

    pub fn delete_login_for_test(&mut self, login: Id) {
        self.delete_login(login);
    }

    /// Leaves an imported password decrypted and ready to be stored.
    pub fn import_password_for_test(&mut self, login: Id, password: &str) {
        let password = Zeroizing::new(password.to_string());
        self.imported_passwords.ready.push((login, password));
    }

    pub fn vault_get(&self, key: &str) -> Option<String> {
        self.secrets.wait_for_test();
        self.vault.lock().unwrap().get(key).map(|v| v.to_string())
    }

    /// Acts as if the user answered a prompt with "Remember this login" ticked.
    pub fn demo_remember(&mut self, username: Option<&str>, password: Option<&str>) {
        let id = self.focused_pane().unwrap();
        let entry = self.panes.get_mut(&id).unwrap();
        entry.remember_login = true;
        entry.pending_login = Some(PendingLogin {
            username: username.map(str::to_string),
            password: password.map(|p| Zeroizing::new(p.to_string())),
        });
    }

    /// Acts as if the user answered a key prompt with "Remember this passphrase" ticked.
    pub fn demo_remember_key(&mut self, passphrase: &str) {
        let id = self.focused_pane().unwrap();
        let entry = self.panes.get_mut(&id).unwrap();
        entry.remember_key = true;
        entry.pending_key_passphrase = Some(Zeroizing::new(passphrase.to_string()));
    }

    /// Acts as if the focused pane sent the saved key passphrase and it did not open the key.
    pub fn demo_saved_key_failed(&mut self) {
        let id = self.focused_pane().unwrap();
        self.panes[&id]
            .pane
            .shared
            .saved_key_failed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn focused_spec_has_key_passphrase_for_test(&self) -> bool {
        self.panes[&self.focused_pane().unwrap()]
            .pane
            .spec
            .key_passphrase
            .is_some()
    }

    pub fn demo_set_settings(&mut self, settings: Settings) {
        let id = self.focused_pane().unwrap();
        self.panes.get_mut(&id).unwrap().pane.spec.settings = settings;
    }

    pub fn demo_close_focused_connection(&mut self) {
        let id = self.focused_pane().unwrap();
        *self.panes[&id].pane.shared.status.lock().unwrap() = Status::Closed { reason: None };
    }

    pub fn focused_session(&self) -> Option<Id> {
        self.snippet_scope()
    }

    pub fn ask_delete_first_folder(&mut self) {
        self.pending_delete = Some(self.config.nodes[0].id());
    }

    pub fn quick_open_like_the_sidebar(&mut self, text: &str) {
        self.quick_open(text);
        let id = self.focused_pane().unwrap();
        let entry = self.panes.get_mut(&id).unwrap();
        entry.quick = true;
        entry.typed = Some(text.to_string());
    }

    /// The focused pane had a working connection before it closed.
    pub fn mark_focused_ever_live_for_test(&self) {
        let id = self.focused_pane().unwrap();
        self.panes[&id]
            .pane
            .shared
            .ever_live
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The text in the quick connect box.
    pub fn quick_connect_text_for_test(&self) -> &str {
        &self.quick_connect
    }

    /// Makes the focused pane a quick connection: typed in, with no saved session.
    pub fn mark_focused_quick_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        let entry = self.panes.get_mut(&id).unwrap();
        entry.quick = true;
        entry.pane.spec.session_id = None;
        // Still at a prompt, so not yet Live: a Live quick pane is saved as
        // a session on the next frame.
        *entry.pane.shared.status.lock().unwrap() = Status::Connecting;
    }

    pub fn quick_folder_sessions(&self) -> Vec<String> {
        self.config
            .nodes
            .iter()
            .find_map(|n| match n {
                Node::Folder(f) if f.name == QUICK_FOLDER => {
                    Some(f.children.iter().map(|c| c.name().to_string()).collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    pub fn clear_pending_for_test(&mut self) {
        let id = self.focused_pane().unwrap();
        *self.panes[&id].pane.shared.pending.lock().unwrap() = None;
    }

    pub fn split_focused_for_test(&mut self) {
        self.split_focused(false);
    }

    pub fn focused_pending_is_none(&self) -> bool {
        let id = self.focused_pane().unwrap();
        self.panes[&id]
            .pane
            .shared
            .pending
            .lock()
            .unwrap()
            .is_none()
    }

    /// Every tab's panes exist, and every pane belongs to exactly one tab.
    pub fn assert_tabs_consistent(&self) {
        let mut seen = Vec::new();
        for tab in self.windows.iter().flat_map(|w| &w.tabs) {
            let mut ids = Vec::new();
            tab.layout.panes(&mut ids);
            assert!(
                ids.contains(&tab.focused),
                "a tab focuses a pane it does not hold"
            );
            seen.extend(ids);
        }
        seen.sort_unstable();
        let mut existing: Vec<PaneId> = self.panes.keys().copied().collect();
        existing.sort_unstable();
        assert_eq!(seen, existing, "tabs and panes disagree");
    }

    pub fn break_a_tab_for_test(&mut self) {
        let tab = self.current_tab_mut().expect("a tab in front");
        tab.layout = Layout::Leaf(9999);
        tab.focused = 9999;
    }

    pub fn import_bundle_for_test(&mut self, text: &str) {
        match self.add_bundle(text) {
            Ok(notice) => {
                self.error = None;
                self.info = notice;
            }
            Err(e) => self.error = Some(format!("Could not import: {e}")),
        }
    }

    pub fn demo_session_login_password(&self, id: Id) -> Option<String> {
        let resolved = self.config.resolve(id)?;
        let identity = resolved.identity(&self.config)?;
        self.vault_get(&identity.secret_key())
    }

    pub fn spec_has_password_for_test(&self, user: &str) -> bool {
        let target = Target {
            host: "somewhere".to_string(),
            ..Default::default()
        };
        self.spec_for("somewhere", None, &target, user)
            .password
            .is_some()
    }

    pub fn sheet_open_for_test(&self) -> bool {
        self.sheet_open
    }

    pub fn login_has_password_for_test(&self, name: &str) -> bool {
        self.config
            .identities
            .iter()
            .any(|i| i.name == name && i.has_password)
    }

    pub fn close_tab_for_test(&mut self, index: usize) {
        let mut panes = Vec::new();
        self.tabs()[index].layout.panes(&mut panes);
        if let Some(first) = panes.first() {
            self.remember_tab_holding(*first, false);
        }
        for pane in panes {
            self.close_pane(pane);
        }
    }

    /// Closes an extra window as its close button does.
    pub fn close_window_for_test(&mut self, index: usize) {
        self.close_window(index);
    }

    pub fn closed_tabs_for_test(&self) -> String {
        format!("{:?}", self.closed_tabs)
    }

    pub fn set_focused_setting_for_test(&mut self, key: &str, value: &str) {
        let id = self.focused_pane().unwrap();
        self.panes
            .get_mut(&id)
            .unwrap()
            .pane
            .spec
            .settings
            .set(key, value);
    }

    pub fn focused_setting_for_test(&self, key: &str) -> Option<String> {
        let id = self.focused_pane()?;
        let s = &self.panes.get(&id)?.pane.spec.settings;
        s.get(key).map(str::to_string)
    }

    /// Which pane of the tab in front has the keyboard, counting from the first.
    pub fn focused_index_in_tab_for_test(&self) -> Option<usize> {
        let tab = self.current_tab()?;
        let mut panes = Vec::new();
        tab.layout.panes(&mut panes);
        panes.iter().position(|p| *p == tab.focused)
    }

    pub fn closed_tab_count_for_test(&self) -> usize {
        self.closed_tabs.len()
    }

    pub fn set_active_tab_for_test(&mut self, index: usize) {
        self.set_active_tab(index);
    }

    pub fn active_tab_for_test(&self) -> usize {
        self.active_tab()
    }

    /// Each tab's name, left to right.
    pub fn tab_names_for_test(&self) -> Vec<String> {
        self.tabs()
            .iter()
            .map(|tab| self.panes[&tab.focused].pane.spec.name.clone())
            .collect()
    }

    /// Makes window `index` the one commands act on.
    pub fn set_current_window_for_test(&mut self, index: usize) {
        self.current = index;
    }

    /// The key of window `index`, as Move Tab to Window takes it.
    pub fn window_key_for_test(&self, index: usize) -> u64 {
        self.windows[index].key
    }

    /// Each window's tab names, main window first.
    pub fn window_tabs_for_test(&self) -> Vec<Vec<String>> {
        self.windows
            .iter()
            .map(|w| {
                w.tabs
                    .iter()
                    .map(|tab| self.panes[&tab.focused].pane.spec.name.clone())
                    .collect()
            })
            .collect()
    }

    /// Each tab of a window: its panes and the one focused.
    pub fn window_panes_for_test(&self, window: usize) -> Vec<(Vec<PaneId>, PaneId)> {
        self.windows[window]
            .tabs
            .iter()
            .map(|tab| {
                let mut panes = Vec::new();
                tab.layout.panes(&mut panes);
                (panes, tab.focused)
            })
            .collect()
    }

    /// Whether a pane draws its output less often, being out of view.
    pub fn pane_out_of_view_for_test(&self, id: PaneId) -> bool {
        self.panes[&id]
            .pane
            .shared
            .out_of_view
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether a pane's screen shows `text`.
    pub fn pane_screen_contains_for_test(&self, id: PaneId, text: &str) -> bool {
        let core = self.panes[&id].pane.shared.core.lock().unwrap();
        core.visible_lines().iter().any(|line| line.contains(text))
    }

    /// Every pane shows what is sent to it, so a test can see broadcast keys arrive.
    pub fn local_echo_everywhere_for_test(&self) {
        for entry in self.panes.values() {
            entry
                .pane
                .shared
                .local_echo
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// What has been typed into the focused pane's login card.
    pub fn focused_answers_for_test(&self) -> Vec<String> {
        self.panes[&self.focused_pane().unwrap()].answers.clone()
    }

    /// The focused pane's file browser, if open.
    pub fn focused_files_for_test(&self) -> Option<&SftpPane> {
        self.panes[&self.focused_pane().unwrap()].sftp.as_ref()
    }

    pub fn window_viewport_for_test(&self, window: usize) -> egui::ViewportId {
        self.windows[window].viewport()
    }

    pub fn front_window_for_test(&self) -> usize {
        self.front()
    }

    /// As if `command` were chosen from the native menu bar while `drawn` is being drawn.
    pub fn choose_native_menu_for_test(
        &mut self,
        ctx: &egui::Context,
        drawn: usize,
        command: Command,
    ) {
        self.current = drawn;
        self.run_menu_commands(ctx, vec![command]);
        self.current = self.front();
    }

    pub fn remembered_sessions_for_test(&self) -> Vec<Id> {
        self.remembered_now().open_sessions
    }

    pub fn bring_to_front_for_test(&mut self, window: usize) {
        self.bring_to_front(window);
    }

    pub fn window_title_for_test(&self, window: usize) -> String {
        self.window_title(window)
    }

    /// The title last sent to the main window.
    pub fn main_title_for_test(&self) -> &str {
        &self.main_title
    }

    pub fn tab_dragging_for_test(&self) -> bool {
        self.tab_drag.is_some()
    }

    /// A tab of window `src` held over window `dst`'s row at `slot`, as the pointer would
    /// put it there. It stays there until `release_tab_drag_for_test`.
    pub fn drag_tab_onto_row_for_test(&mut self, src: usize, tab: usize, dst: usize, slot: usize) {
        self.tab_drag = Some(super::TabDrag {
            window: src,
            tab,
            grab: egui::Vec2::ZERO,
            last_pos: None,
            target: super::DropTarget::Row { window: dst, slot },
            pinned: Some(false),
            pane: None,
        });
    }

    /// Holds tab `tab` of window `src` over the `side` edge ("left", "right", "top" or
    /// "bottom") of `pane` in window `dst`, until `release_tab_drag_for_test`.
    pub fn drag_tab_onto_pane_for_test(
        &mut self,
        src: usize,
        tab: usize,
        dst: usize,
        pane: PaneId,
        side: &str,
    ) {
        let side = match side {
            "left" => super::windows::Side::Left,
            "right" => super::windows::Side::Right,
            "top" => super::windows::Side::Top,
            "bottom" => super::windows::Side::Bottom,
            other => panic!("no side {other}"),
        };
        self.tab_drag = Some(super::TabDrag {
            window: src,
            tab,
            grab: egui::Vec2::ZERO,
            last_pos: None,
            target: super::DropTarget::PaneEdge {
                window: dst,
                pane,
                side,
            },
            pinned: Some(false),
            pane: None,
        });
    }

    /// Each pane of window `window`'s tab in front, and where it was last drawn.
    pub fn window_pane_rects_for_test(&self, window: usize) -> Vec<(PaneId, egui::Rect)> {
        self.windows[window].panes.clone()
    }

    /// Where tab `tab` of window `src` would land with the pointer at `pos` in that window,
    /// as the drop target's debug text.
    pub fn drop_target_for_test(&mut self, src: usize, tab: usize, pos: egui::Pos2) -> String {
        let drag = super::TabDrag {
            window: src,
            tab,
            grab: egui::Vec2::ZERO,
            last_pos: None,
            target: super::DropTarget::Nothing,
            pinned: None,
            pane: None,
        };
        let current = std::mem::replace(&mut self.current, src);
        let places = self.windows[src].row.clone();
        let target = self.drop_target(&drag, Some(pos), &places);
        self.current = current;
        format!("{target:?}")
    }

    /// Makes the drag held by `drag_tab_onto_row_for_test` or `drag_tab_onto_pane_for_test`
    /// one of `pane` alone, as its handle would.
    pub fn hold_pane_for_test(&mut self, pane: PaneId) {
        if let Some(drag) = self.tab_drag.as_mut() {
            drag.pane = Some(pane);
        }
    }

    /// Lets go of the tab held by `drag_tab_onto_row_for_test`.
    pub fn release_tab_drag_for_test(&mut self) {
        if let Some(drag) = self.tab_drag.as_mut() {
            drag.pinned = Some(true);
        }
    }

    /// Sets where each window is on screen, as the windows would report it.
    pub fn set_window_screens_for_test(&mut self, screens: Vec<Option<egui::Rect>>) {
        for (window, screen) in self.windows.iter_mut().zip(screens) {
            window.screen = screen;
        }
    }

    /// The window other than `source` under `point` on screen, `Some(None)` for none, or
    /// `None` when window positions are not known.
    pub fn window_under_for_test(&self, source: usize, point: egui::Pos2) -> Option<Option<usize>> {
        self.window_under(source, point)
    }

    pub fn tab_count(&self) -> usize {
        self.tabs().len()
    }

    pub fn pane_count(&self) -> usize {
        self.panes.len()
    }

    pub fn close_focused(&mut self) {
        let id = self.focused_pane().unwrap();
        self.close_pane(id);
    }

    /// Sets every pane live, as if each session were connected.
    pub fn set_all_live_for_test(&mut self) {
        for entry in self.panes.values() {
            *entry.pane.shared.status.lock().unwrap() = Status::Live;
        }
    }

    pub fn close_ask_pending_for_test(&self) -> bool {
        self.close_ask.is_some()
    }

    pub fn quitting_for_test(&self) -> bool {
        self.quitting
    }

    pub fn quit_for_test(&mut self) {
        self.ask_to_close(&egui::Context::default(), CloseAsk::Quit);
    }
}

pub fn log_folder_problem_for_test(dir: &std::path::Path) -> Option<String> {
    super::inspector::log_folder_problem(dir)
}

/// Asks for the folder check answer, counting how often `check` really ran.
pub fn cached_log_folder_problem_for_test(
    ctx: &egui::Context,
    shown: &str,
    runs: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> Option<String> {
    let runs = runs.clone();
    super::inspector::cached_log_folder_problem(ctx, egui::Id::unique("test"), shown, move |p| {
        runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(format!("checked {}", p.display()))
    })
}
