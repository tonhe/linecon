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

    pub fn inspect_root_for_test(&mut self) {
        self.inspector = Some(InspectTarget::Root);
    }

    pub fn inspect(&mut self, id: Id) {
        self.inspector = Some(InspectTarget::Node(id));
    }

    pub fn config_for_test(&self) -> &Config {
        &self.config
    }

    pub fn config_file_for_test(&self) -> std::path::PathBuf {
        self.location.config_file()
    }

    pub fn imported_passwords_busy(&self) -> bool {
        let state = &self.imported_passwords;
        state.running > 0 || !state.ready.is_empty()
    }

    pub fn set_update_key(&mut self, key: [u8; 32]) {
        self.update_key = Some(key);
    }

    pub fn set_update_checks(&mut self, on: Option<bool>) {
        self.config.update_checks = on;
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
            page: String::new(),
        });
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

    /// Waits for the running update thread to report, and leaves what it sent waiting
    /// for the next frame to pick up.
    pub fn hold_update_thread_result_for_test(&mut self) {
        let rx = self.update_rx.take().expect("no update thread is running");
        let event = rx.recv().expect("the update thread sent nothing");
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(event).expect("the channel is open");
        self.update_rx = Some(rx);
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

    pub fn update_installed(&mut self, version: &str) {
        self.offer_update(version, true);
        let UpdateState::Offered(offer) =
            std::mem::replace(&mut self.update_state, UpdateState::Idle)
        else {
            unreachable!()
        };
        self.update_state = UpdateState::Installed(offer);
    }

    pub fn info_for_test(&self) -> Option<&str> {
        self.info.as_deref()
    }

    pub fn show_info_for_test(&mut self, text: &str) {
        self.info = Some(text.to_string());
    }

    pub fn manager_open_for_test(&self) -> bool {
        self.manager_open
    }

    pub fn run_command_for_test(&mut self, ctx: &egui::Context, command: Command) {
        self.run_command(ctx, command);
    }

    pub fn open_about_for_test(&mut self) {
        self.about_open = true;
    }

    pub fn focused_is_quick_for_test(&self) -> bool {
        self.panes[&self.focused_pane().unwrap()].quick
    }

    pub fn palette_labels_for_test(&self) -> Vec<String> {
        self.palette_items().into_iter().map(|i| i.label).collect()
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
        *self.panes[&id].pane.shared.status.lock().unwrap() = Status::Closed {
            reason: Some(reason.into()),
        };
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
        self.panes[&self.focused_pane().unwrap()].pane.start_log()
    }

    pub fn focused_log_for_test(&self) -> (bool, Option<std::path::PathBuf>) {
        let entry = &self.panes[&self.focused_pane().unwrap()];
        (entry.pane.is_logging(), entry.pane.log_file())
    }

    pub fn folder_pick_asked_for_test(&self) -> bool {
        self.folder_pick_asked
    }

    pub fn set_root_log_dir_for_test(&mut self, dir: &str) {
        self.set_log_dir(InspectTarget::Root, dir.to_string());
    }

    pub fn root_log_dir_for_test(&self) -> Option<String> {
        self.config.settings.log_dir.clone()
    }

    pub fn revealed_for_test(&self) -> Option<std::path::PathBuf> {
        self.revealed.clone()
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
    pub fn demo_files(&mut self, sftp: SftpPane) {
        let id = self.focused_pane().unwrap();
        self.panes.get_mut(&id).unwrap().sftp = Some(sftp);
    }

    /// True while the focused pane's file browser has a command in flight.
    pub fn files_pane_busy(&self) -> bool {
        let id = self.focused_pane().unwrap();
        self.panes[&id]
            .sftp
            .as_ref()
            .is_some_and(|s| s.state.lock().unwrap().busy)
    }

    pub fn files_open(&self) -> bool {
        let id = self.focused_pane().unwrap();
        self.panes.get(&id).unwrap().sftp.is_some()
    }

    /// Open the rename form on the focused pane's file browser.
    pub fn demo_start_rename(&mut self, name: &str) {
        let id = self.focused_pane().unwrap();
        let sftp = self.panes.get_mut(&id).unwrap().sftp.as_mut().unwrap();
        sftp.renaming = Some((name.into(), name.into()));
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

    pub fn open_manager_for_test(&mut self) {
        self.manager_open = true;
    }

    pub fn agent_log_for_test(&self) -> std::path::PathBuf {
        self.agent_log_file()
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
        self.sidebar_open = false;
    }

    pub fn open_unlock_for_test(&mut self) {
        self.unlock = Some(Unlock::default());
    }

    pub fn unlock_error_for_test(&self) -> Option<String> {
        self.unlock.as_ref().and_then(|u| u.error.clone())
    }

    pub fn vault_locked_for_test(&self) -> bool {
        self.vault.lock().unwrap().is_locked()
    }

    pub fn error_for_test(&self) -> Option<String> {
        self.error.clone()
    }

    pub fn ask_paste_for_test(&mut self, text: &str) {
        if let Some(id) = self.focused_pane() {
            self.paste_confirm = Some((id, text.to_string()));
        }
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

    pub fn mark_dirty_for_test(&mut self) {
        self.dirty = true;
    }

    /// The ordinary save, through the saver's thread, then waits for it.
    pub fn save_for_test(&mut self) {
        self.save_if_needed();
        match self.saver.wait(std::time::Duration::from_secs(10)) {
            Some(Ok(())) => {
                self.save_error = None;
                self.last_failed_save = None;
            }
            Some(Err(e)) => self.save_failed(e),
            None => {}
        }
    }

    pub fn config_has_folder_for_test(&self, name: &str) -> bool {
        self.config.nodes.iter().any(|n| n.name() == name)
    }

    pub fn can_save_for_test(&self) -> bool {
        self.can_save()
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

    pub fn vault_get(&self, key: &str) -> Option<String> {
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
        self.panes.get_mut(&id).unwrap().quick = true;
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
        self.import_bundle(text);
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

    pub fn close_tab_for_test(&mut self, index: usize) {
        let mut panes = Vec::new();
        self.tabs()[index].layout.panes(&mut panes);
        for pane in panes {
            self.close_pane(pane);
        }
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
        };
        let current = std::mem::replace(&mut self.current, src);
        let places = self.windows[src].row.clone();
        let target = self.drop_target(&drag, Some(pos), &places);
        self.current = current;
        format!("{target:?}")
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
