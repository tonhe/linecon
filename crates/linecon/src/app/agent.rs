//! Lets an agent work in sessions, on the terms set for each pane.

use super::agent_files::{AgentFiles, Start};
use super::*;
use std::sync::mpsc::{Receiver, TryRecvError};

pub(super) struct AgentPane {
    pub(super) info: PaneInfo,
    pub(super) shared: Arc<crate::pane::PaneShared>,
    /// Changes when access to the pane is taken away or lowered, so a call that began before
    /// that is not carried out under access given later. `AgentView::update` sets it.
    pub(super) grant: u64,
}

#[derive(Clone)]
pub(super) struct Proposal {
    pub(super) id: u64,
    pub(super) pane: u64,
    pub(super) pane_name: String,
    pub(super) text: String,
    pub(super) status: &'static str,
    pub(super) asked: Instant,
}

/// How long a proposal waits. Past this, what it was meant for may have moved on.
pub(super) const PROPOSAL_LIFETIME: Duration = Duration::from_secs(300);

/// How long Approve stays off after a different proposal takes the box.
pub(super) const APPROVE_HOLD: Duration = Duration::from_millis(500);

pub(super) const MAX_PENDING_PROPOSALS: usize = 5;

pub(super) const MAX_REMEMBERED_PROPOSALS: usize = 100;

#[derive(Default)]
pub(super) struct Proposals {
    pub(super) next: u64,
    pub(super) list: Vec<Proposal>,
}

/// What the agent server sees of the window: a copy refreshed each frame, plus a
/// queue of input the window applies itself after checking access once more.
#[derive(Default)]
pub(super) struct AgentView {
    pub(super) panes: Mutex<Vec<AgentPane>>,
    last_grant: std::sync::atomic::AtomicU64,
    pub(super) input: Mutex<Vec<(u64, Vec<u8>)>>,
    pub(super) proposals: Mutex<Proposals>,
    pub(super) wake: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// The log of what agents did and the token file, both kept off the window's thread.
    pub(super) files: AgentFiles,
    /// Set once a token file left by an earlier run has been looked for.
    pub(super) stale_token_checked: std::sync::atomic::AtomicBool,
}

/// Past this the log starts over, keeping the previous one beside it.
const MAX_LOG: u64 = 10 * 1024 * 1024;

/// Opens the agent log for adding to. Screens an agent reads are not copied into it, only
/// that it read them: they can hold anything.
pub(super) fn open_log(path: &std::path::Path) -> std::io::Result<AgentLog> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG) {
        let _ = std::fs::rename(path, path.with_extension("1.jsonl"));
    }
    if let Some(dir) = path.parent() {
        linecon_engine::private_files::create_dir(dir)?;
    }
    let file = linecon_engine::private_files::append(path)?;
    let size = file.metadata().map_or(0, |m| m.len());
    Ok(AgentLog {
        file,
        path: path.to_path_buf(),
        size,
    })
}

/// The open agent log, with what it needs to start over when it is full.
pub(super) struct AgentLog {
    file: std::fs::File,
    path: std::path::PathBuf,
    size: u64,
}

impl AgentLog {
    pub(super) fn write(&mut self, line: &str) -> std::io::Result<()> {
        if self.size > MAX_LOG {
            // Full while access stays on: start over, keeping the previous log beside it.
            *self = open_log(&self.path)?;
        }
        std::io::Write::write_all(&mut self.file, line.as_bytes())?;
        self.size += line.len() as u64;
        Ok(())
    }
}

/// An entry as it goes in the log, with the time and without what looks like a password.
fn log_line(mut entry: serde_json::Value) -> String {
    let time = crate::session_log::now()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    entry["time"] = serde_json::Value::String(time);
    if let Some(text) = entry.get("text").and_then(|t| t.as_str()) {
        entry["text"] = serde_json::Value::String(redact_secrets(text));
    }
    format!("{entry}\n")
}

/// True when the pane's last line on screen asks for a password or similar, so whatever is
/// typed next is an answer to keep out of the log.
fn at_secret_prompt(screen: &str) -> bool {
    let Some(line) = screen.lines().rev().find(|l| !l.trim().is_empty()) else {
        return false;
    };
    let line = line.trim_end().to_ascii_lowercase();
    [
        "assword:",
        "assphrase:",
        "secret:",
        "pin:",
        "token:",
        "code:",
    ]
    .iter()
    .any(|end| line.ends_with(end))
}

fn grant_in(panes: &[AgentPane], id: u64) -> Option<u64> {
    panes
        .iter()
        .find(|p| p.info.id == id && p.info.access != Access::None)
        .map(|p| p.grant)
}

impl AgentView {
    /// Adds what the window did to the log, without waiting for the disk.
    pub(super) fn record(&self, entry: serde_json::Value) {
        self.files.add_line(log_line(entry));
    }

    /// Adds what an agent asked for to the log. It is written before the call is carried out,
    /// so this waits for the disk and is only for the server's own threads.
    fn record_call(&self, entry: serde_json::Value) {
        self.files.add_line_and_wait(log_line(entry));
    }

    /// True when the pane is showing a password prompt.
    pub(super) fn pane_wants_secret(&self, id: u64) -> bool {
        let panes = self.panes.lock().unwrap();
        let Some(pane) = panes.iter().find(|p| p.info.id == id) else {
            return false;
        };
        let screen = pane.shared.core.lock().unwrap().text_with_scrollback(0);
        at_secret_prompt(&screen)
    }

    fn pane_name(&self, id: u64) -> String {
        self.panes
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.info.id == id)
            .map(|p| p.info.name.clone())
            .unwrap_or_default()
    }

    pub(super) fn update(&self, mut panes: Vec<AgentPane>) {
        let mut shown = self.panes.lock().unwrap();
        for pane in &mut panes {
            let before = shown.iter().find(|p| p.info.id == pane.info.id);
            pane.grant = match before {
                Some(before) if pane.info.access >= before.info.access => before.grant,
                _ => {
                    let last = &self.last_grant;
                    last.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
                }
            };
        }
        *shown = panes;
    }

    /// Hides every pane and drops the input that waits for the window.
    fn withdraw(&self) {
        self.update(Vec::new());
        self.input.lock().unwrap().clear();
        self.expire_proposals(|_| false);
    }

    /// The access a call to this pane starts with. The call can wait long for the log, so it
    /// checks this again before it does anything.
    fn grant(&self, id: u64) -> Option<u64> {
        grant_in(&self.panes.lock().unwrap(), id)
    }

    /// Notes that a call already in the log was not carried out.
    fn record_withdrawn(&self, event: &str, id: u64) {
        self.record(serde_json::json!({
            "event": event, "session": id, "refused": "access withdrawn",
        }));
    }

    pub(super) fn take_input(&self) -> Vec<(u64, Vec<u8>)> {
        std::mem::take(&mut *self.input.lock().unwrap())
    }

    /// Ends proposals that have waited too long, or whose pane has gone or disconnected.
    pub(super) fn expire_proposals(&self, open: impl Fn(u64) -> bool) {
        let mut proposals = self.proposals.lock().unwrap();
        let mut expired = Vec::new();
        for proposal in &mut proposals.list {
            let stale = proposal.asked.elapsed() > PROPOSAL_LIFETIME || !open(proposal.pane);
            if proposal.status == "pending" && stale {
                proposal.status = "expired";
                expired.push(proposal.id);
            }
        }
        drop(proposals);
        for id in expired {
            self.record(
                serde_json::json!({ "event": "answer", "proposal": id, "answer": "expired" }),
            );
        }
    }

    pub(super) fn next_pending(&self) -> Option<Proposal> {
        let proposals = self.proposals.lock().unwrap();
        proposals
            .list
            .iter()
            .find(|p| p.status == "pending")
            .cloned()
    }

    /// How many requests wait for an answer.
    pub(super) fn pending_count(&self) -> usize {
        let proposals = self.proposals.lock().unwrap();
        proposals
            .list
            .iter()
            .filter(|p| p.status == "pending")
            .count()
    }

    /// Settles a proposal. `sent` is the text that went to the device, when the person
    /// changed it first. `secret` says the device was asking for a password when it went,
    /// read before sending: the prompt is gone afterwards.
    pub(super) fn resolve_proposal(
        &self,
        id: u64,
        status: &'static str,
        sent: Option<&str>,
        secret: bool,
    ) {
        let mut proposals = self.proposals.lock().unwrap();
        if let Some(proposal) = proposals.list.iter_mut().find(|p| p.id == id) {
            proposal.status = status;
        }
        drop(proposals);
        let mut entry = serde_json::json!({ "event": "answer", "proposal": id, "answer": status });
        if let Some(text) = sent {
            let text = if secret { "<redacted>" } else { text };
            entry["text"] = serde_json::Value::String(text.to_string());
        }
        self.record(entry);
    }
}

impl Host for AgentView {
    fn note(&self, entry: serde_json::Value) {
        self.record_call(entry);
    }

    fn panes(&self) -> Vec<PaneInfo> {
        self.panes
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.info.clone())
            .collect()
    }

    fn read_screen(&self, id: u64, scrollback: usize) -> Option<String> {
        let grant = self.grant(id);
        self.record_call(serde_json::json!({
            "event": "read_screen",
            "session": id,
            "name": self.pane_name(id),
            "scrollback": scrollback,
        }));
        let panes = self.panes.lock().unwrap();
        if grant.is_none() || grant_in(&panes, id) != grant {
            drop(panes);
            self.record_withdrawn("read_screen", id);
            return None;
        }
        let pane = panes.iter().find(|p| p.info.id == id)?;
        let core = pane.shared.core.lock().unwrap();
        Some(core.text_with_scrollback(scrollback))
    }

    fn queue_input(&self, id: u64, data: Vec<u8>) -> bool {
        let grant = self.grant(id);
        self.record_call(serde_json::json!({
            "event": "send_text",
            "session": id,
            "name": self.pane_name(id),
            "text": if self.pane_wants_secret(id) {
                "<redacted>".into()
            } else {
                String::from_utf8_lossy(&data).into_owned()
            },
        }));
        // Held while the input is queued, so access can't be withdrawn in between.
        let panes = self.panes.lock().unwrap();
        if grant.is_none() || grant_in(&panes, id) != grant {
            drop(panes);
            self.record_withdrawn("send_text", id);
            return false;
        }
        self.input.lock().unwrap().push((id, data));
        drop(panes);
        if let Some(wake) = self.wake.lock().unwrap().as_ref() {
            wake();
        }
        true
    }

    fn propose_input(&self, id: u64, text: String) -> Result<u64, String> {
        let grant = self.grant(id);
        let pane_name = self.pane_name(id);
        let text_for_log = if self.pane_wants_secret(id) {
            "<redacted>".to_string()
        } else {
            text.clone()
        };
        let proposal = {
            let mut proposals = self.proposals.lock().unwrap();
            let waiting = proposals
                .list
                .iter()
                .filter(|p| p.pane == id && p.status == "pending")
                .count();
            if waiting >= MAX_PENDING_PROPOSALS {
                drop(proposals);
                self.record_call(serde_json::json!({
                    "event": "propose",
                    "session": id,
                    "text": text_for_log,
                    "refused": "too many waiting",
                }));
                return Err("Too many proposals are waiting for the user already.".to_string());
            }
            proposals.next += 1;
            let proposal = proposals.next;
            proposals.list.push(Proposal {
                id: proposal,
                pane: id,
                pane_name,
                text,
                status: "pending",
                asked: Instant::now(),
            });
            if proposals.list.len() > MAX_REMEMBERED_PROPOSALS {
                proposals.list.remove(0);
            }
            proposal
        };
        self.record_call(serde_json::json!({
            "event": "propose",
            "session": id,
            "name": self.pane_name(id),
            "text": text_for_log,
            "proposal": proposal,
        }));
        if grant.is_none() || self.grant(id) != grant {
            let mut proposals = self.proposals.lock().unwrap();
            let asked = proposals.list.iter_mut().find(|p| p.id == proposal);
            // One a person answered before access went stands.
            if let Some(asked) = asked.filter(|p| matches!(p.status, "pending" | "expired")) {
                asked.status = "expired";
                drop(proposals);
                self.record_withdrawn("propose", id);
                return Err(crate::mcp::NO_ACCESS.to_string());
            }
        }
        if let Some(wake) = self.wake.lock().unwrap().as_ref() {
            wake();
        }
        Ok(proposal)
    }

    fn proposal_status(&self, proposal: u64) -> Option<&'static str> {
        let proposals = self.proposals.lock().unwrap();
        let found = proposals.list.iter().find(|p| p.id == proposal)?;
        Some(found.status)
    }
}

/// The keys that answer the approval box. Never plain Enter, which is also what a
/// terminal wants.
fn decide_modifiers() -> egui::Modifiers {
    if cfg!(target_os = "macos") {
        egui::Modifiers::MAC_CMD
    } else {
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT
    }
}

fn decide_shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+Shift+{key}")
    }
}

impl App {
    /// The pane the open approval box is about.
    pub(super) fn proposal_target(&self) -> Option<PaneId> {
        self.agent_view.next_pending().map(|p| p.pane)
    }

    /// Brings a pane's tab and window to the front and gives the pane the keyboard.
    pub(super) fn show_pane(&mut self, id: PaneId) {
        let mut found = None;
        for (w, window) in self.windows.iter().enumerate() {
            for (t, tab) in window.tabs.iter().enumerate() {
                let mut ids = Vec::new();
                tab.layout.panes(&mut ids);
                if ids.contains(&id) {
                    found = Some((w, t));
                }
            }
        }
        if let Some((w, t)) = found {
            self.bring_to_front(w);
            let window = &mut self.windows[w];
            window.active_tab = t;
            window.tabs[t].focused = id;
        }
    }

    /// Opens the folder of the agent log with the log selected, or the folder alone when
    /// there is no log yet.
    pub(super) fn show_agent_log(&mut self) {
        let file = self.agent_log_file();
        self.open_folder_at(self.location.dir.clone(), Some(file));
    }

    pub(super) fn agent_log_file(&self) -> std::path::PathBuf {
        self.location.dir.join("agent-log.jsonl")
    }

    /// What a pane says about agent access, and the level it stands for. Never anything
    /// the agent could not really do right now.
    pub(super) fn agent_mark(&self, id: PaneId) -> Option<(&'static str, Access)> {
        if !self.config.mcp_enabled || self.agent_server.is_none() {
            return None;
        }
        let access = self.panes.get(&id).map_or(Access::None, |e| e.agent);
        let text = match access {
            Access::None => return None,
            Access::Control => "agent can type here",
            Access::Ask => "agent can read this and ask to type",
            _ => "agent can read this",
        };
        Some((text, access))
    }

    /// The most an agent can do in any pane of a tab, while agent access is on.
    pub(super) fn tab_agent_level(&self, index: usize) -> Access {
        let Some(tab) = self
            .tabs()
            .get(index)
            .filter(|_| self.config.mcp_enabled && self.agent_server.is_some())
        else {
            return Access::None;
        };
        let mut ids = Vec::new();
        tab.layout.panes(&mut ids);
        ids.iter()
            .filter_map(|id| self.panes.get(id))
            .map(|e| e.agent)
            .max()
            .unwrap_or(Access::None)
    }

    /// A small steady mark while agent access is on, with a way to turn it off.
    pub(super) fn agent_access_mark(&mut self, ui: &mut egui::Ui, chrome: &Chrome) {
        ui.horizontal(|ui| {
            ui.menu_button(
                egui::RichText::new(if self.agent_starting.is_some() {
                    "Agent access is starting"
                } else {
                    "Agent access on"
                })
                .color(chrome.accent),
                |ui| {
                    if ui.button("Turn off").clicked() {
                        self.config.mcp_enabled = false;
                        self.dirty = true;
                        ui.close();
                    }
                },
            );
        });
    }

    /// Starts or stops the agent server, and shares the current panes with it.
    pub(super) fn sync_agent_server(&mut self, ctx: &egui::Context) {
        if !self.config.mcp_enabled {
            // A window that was killed leaves its token file and port behind. With access off
            // nothing is listening, so the file only invites something else to take the port.
            if !self
                .agent_view
                .stale_token_checked
                .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                self.agent_view
                    .files
                    .remove_token(self.location.mcp_rendezvous_file());
            }
            let (server, starting) = (self.agent_server.take(), self.agent_starting.take());
            if server.is_some() || starting.is_some() {
                self.agent_view.files.end(server, starting);
                self.withdraw_agent_access();
                self.agent_view
                    .record(serde_json::json!({ "event": "access_off" }));
                self.agent_view.files.close_log();
            }
            return;
        }
        if self.agent_server.is_none() && self.agent_starting.is_none() {
            let wake_ctx = ctx.clone();
            *self.agent_view.wake.lock().unwrap() =
                Some(Box::new(move || wake_ctx.request_repaint()));
            let started_ctx = ctx.clone();
            self.agent_starting = Some(self.agent_view.files.start(Start {
                log: self.agent_log_file(),
                token: self.location.mcp_rendezvous_file(),
                first: log_line(serde_json::json!({ "event": "access_on" })),
                host: self.agent_view.clone(),
                wake: Box::new(move || started_ctx.request_repaint()),
            }));
        }
        if let Some(starting) = &self.agent_starting {
            let started = match starting.try_recv() {
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("Could not start agent access.".to_string()))
                }
                Ok(started) => Some(started),
            };
            if let Some(started) = started {
                self.agent_starting = None;
                match started {
                    Ok(server) => self.agent_server = Some(server),
                    Err(e) => {
                        self.error = Some(e);
                        self.config.mcp_enabled = false;
                        self.withdraw_agent_access();
                        return;
                    }
                }
            }
        }
        for entry in self.panes.values_mut() {
            let live = entry.pane.status() == Status::Live;
            // Full control was given to this connection, not the next one.
            if entry.agent_was_live && !live && entry.agent == Access::Control {
                entry.agent = Access::Ask;
            }
            entry.agent_was_live = live;
        }
        let panes = self
            .panes
            .iter()
            .map(|(id, entry)| AgentPane {
                info: PaneInfo {
                    id: *id,
                    name: entry.pane.spec.name.clone(),
                    access: entry.agent,
                    connected: entry.pane.status() == Status::Live,
                    waiting_for_user: entry.pane.shared.pending.lock().unwrap().is_some(),
                },
                shared: entry.pane.shared.clone(),
                grant: 0,
            })
            .collect();
        self.agent_view.update(panes);
        let open = |id: u64| {
            self.panes
                .get(&id)
                .is_some_and(|e| e.agent != Access::None && e.pane.status() == Status::Live)
        };
        self.agent_view.expire_proposals(open);
        for (id, data) in self.agent_view.take_input() {
            // Checked again here: access may have been withdrawn since it was queued.
            if let Some(entry) = self.panes.get(&id).filter(|e| e.agent == Access::Control) {
                if entry.pane.shared.pending.lock().unwrap().is_none() {
                    entry.pane.send(&data);
                }
            }
        }
    }

    /// Hides every pane from agents. Turning access back on must not hand a pane its old
    /// access again.
    fn withdraw_agent_access(&mut self) {
        self.agent_view.withdraw();
        for entry in self.panes.values_mut() {
            entry.agent = Access::None;
        }
    }

    /// Ends the agent server before linecon quits. The answer comes once the disk has taken the
    /// last lines of the log and the token file is gone.
    pub(super) fn end_agent_files(&mut self) -> Option<Receiver<()>> {
        let (server, starting) = (self.agent_server.take(), self.agent_starting.take());
        if server.is_none() && starting.is_none() {
            return None;
        }
        self.agent_view.files.end(server, starting);
        Some(self.agent_view.files.flushed())
    }

    pub(super) fn finish_agent_files(&mut self, ended: Option<Receiver<()>>, deadline: Instant) {
        let end = deadline.min(Instant::now() + Duration::from_secs(2));
        let left = end.saturating_duration_since(Instant::now());
        if ended.is_some_and(|ended| ended.recv_timeout(left).is_err()) {
            eprintln!("linecon: quit before the agent log was finished and the token file removed");
        }
    }

    /// Takes the approve and deny chords while a proposal waits. This runs before the
    /// terminals are drawn, so a terminal with the keyboard never sends them to the device.
    pub(super) fn take_decision_chords(&mut self, ctx: &egui::Context) {
        if self.agent_view.next_pending().is_none() {
            self.chord_decision = None;
            return;
        }
        let mods = decide_modifiers();
        if ctx.input_mut(|i| i.consume_key(mods, egui::Key::Backspace)) {
            self.chord_decision = Some(false);
        }
        if self.chord_decision != Some(false)
            && ctx.input_mut(|i| i.consume_key(mods, egui::Key::Enter))
        {
            self.chord_decision = Some(true);
        }
    }

    /// A person's answer to input an agent proposed. The buttons (reachable with Tab) and
    /// two chords answer it; plain Enter never does, so nothing typed at a device can
    /// approve it by accident.
    pub(super) fn agent_proposal_overlay(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        let Some(proposal) = self.agent_view.next_pending() else {
            self.proposal_shown = None;
            return;
        };
        // When one proposal gives way to the next in the same place, a click meant for the
        // first must not land on the second: its buttons stay off for a moment.
        // `None` is the first proposal shown, which has nothing to be mistaken for.
        let swapped_at = match self.proposal_shown {
            Some((id, at)) if id == proposal.id => at,
            previous => {
                let at = previous.map(|_| std::time::Instant::now());
                self.proposal_shown = Some((proposal.id, at));
                at
            }
        };
        let held = swapped_at.is_some_and(|at| at.elapsed() < self.approve_hold);
        if held {
            ctx.request_repaint_after(self.approve_hold);
        }
        let mut approved = None;
        // A person can change the text first. What they approve is what is sent.
        if self
            .proposal_edit
            .as_ref()
            .is_some_and(|(id, _)| *id != proposal.id)
        {
            self.proposal_edit = None;
        }
        let mut start_edit = false;
        let mut stop_edit = false;
        let mut show = false;
        let mut can_approve = false;
        let pending = self.agent_view.pending_count();
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("linecon-agent-proposal"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - 240.0, screen.bottom() - 300.0))
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(chrome.raised)
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(460.0);
                        self.proposal_card_right = ui.max_rect().right();
                        ui.label(
                            RichText::new(format!(
                                "An agent wants to send this to {}",
                                proposal.pane_name
                            ))
                            .size(15.0),
                        );
                        let shown_text = match &self.proposal_edit {
                            Some((_, text)) => text.as_str(),
                            None => proposal.text.as_str(),
                        };
                        let lines = shown_text.lines().count().max(1);
                        ui.label(
                            RichText::new(format!(
                                "{lines} line{}, {} bytes",
                                if lines == 1 { "" } else { "s" },
                                shown_text.len()
                            ))
                            .weak()
                            .size(12.0),
                        );
                        ui.add_space(4.0);
                        let mut area = egui::ScrollArea::vertical()
                            .max_height(160.0)
                            .auto_shrink([false, true]);
                        if std::mem::take(&mut self.proposal_scroll_end) {
                            area = area.vertical_scroll_offset(1.0e7);
                        }
                        let scope = ui.scope(|ui| {
                            area.show(ui, |ui| match &mut self.proposal_edit {
                                Some((_, text)) => {
                                    let mut field = TextEdit::multiline(text)
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(3)
                                        .show(ui);
                                    // The keyboard comes along, or what is typed next goes to
                                    // the device. Typing scrolls to the cursor, so in a text
                                    // nobody has read to the end it starts at the top.
                                    if std::mem::take(&mut self.proposal_edit_focus) {
                                        let at = if self.proposal_end_seen == Some(proposal.id) {
                                            field.galley.end()
                                        } else {
                                            egui::text::CCursor::default()
                                        };
                                        field.state.cursor.set_char_range(Some(
                                            egui::text::CCursorRange::one(at),
                                        ));
                                        field.state.store(ui.ctx(), field.response.id);
                                        field.response.request_focus();
                                        // Keep `select_all_on_focus` off it: one key would
                                        // replace the whole text.
                                        self.last_focus = Some(field.response.id);
                                    }
                                }
                                None => {
                                    ui.label(
                                        RichText::new(crate::mcp::display_input(&proposal.text))
                                            .monospace()
                                            .size(12.0),
                                    );
                                }
                            })
                        });
                        let scrolled = scope.inner;
                        self.proposal_area = scope.response.rect;
                        // Approving needs the whole text to have been on screen.
                        let visible = scrolled.inner_rect.height();
                        let end_in_view = scrolled.content_size.y <= visible + 1.0
                            || scrolled.state.clamped_offset().y + visible
                                >= scrolled.content_size.y - 1.0;
                        if end_in_view && self.proposal_edit.is_none() {
                            self.proposal_end_seen = Some(proposal.id);
                        }
                        let all_seen = if self.proposal_edit.is_some() {
                            end_in_view
                        } else {
                            self.proposal_end_seen == Some(proposal.id)
                        };
                        if !all_seen {
                            ui.label(
                                RichText::new(format!(
                                    "There is more below. Scroll to the end to {}.",
                                    if self.proposal_edit.is_some() {
                                        "send"
                                    } else {
                                        "approve"
                                    }
                                ))
                                .color(ui.visuals().warn_fg_color)
                                .size(12.0),
                            );
                        }
                        ui.add_space(8.0);
                        // Buttons and chords only: plain Enter, here or at a device, approves nothing.
                        ui.horizontal(|ui| {
                            let editing = self.proposal_edit.is_some();
                            let approve = if editing { "Send edited" } else { "Approve" };
                            can_approve = all_seen && !held;
                            let ok = ui.add_enabled(
                                all_seen && !held,
                                egui::Button::new(approve).shortcut_text(decide_shortcut("Enter")),
                            );
                            if ok.clicked() {
                                approved = Some(true);
                            }
                            // Escape itself takes the focus off a widget, so losing it counts.
                            let mut focused = ok.has_focus() || ok.lost_focus();
                            if editing {
                                if ui.button("Undo changes").clicked() {
                                    stop_edit = true;
                                }
                            } else if ui.button("Edit text").clicked() {
                                start_edit = true;
                            }
                            let deny = ui.add(
                                egui::Button::new("Deny")
                                    .shortcut_text(decide_shortcut("Backspace")),
                            );
                            if deny.clicked() {
                                approved = Some(false);
                            }
                            focused |= deny.has_focus() || deny.lost_focus();
                            if ui.button("Show pane").clicked() {
                                show = true;
                            }
                            if pending > 1 {
                                ui.label(RichText::new(format!("1 of {pending} waiting")).weak());
                            }
                            // Escape denies once a person has moved onto the box; with the
                            // keyboard in a terminal it stays the terminal's.
                            if focused
                                && ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                })
                            {
                                approved = Some(false);
                            }
                        });
                    });
            });
        // The chords work wherever the keyboard is, but only on what is allowed.
        match self.chord_decision.take() {
            Some(false) => approved = Some(false),
            Some(true) if can_approve => approved = Some(true),
            _ => {}
        }
        if show {
            self.show_pane(proposal.pane);
        }
        if start_edit {
            // Someone who has read to the end should not have to scroll again.
            self.proposal_scroll_end = self.proposal_end_seen == Some(proposal.id);
            self.proposal_edit = Some((proposal.id, proposal.text.clone()));
            self.proposal_edit_focus = true;
        }
        if stop_edit {
            self.proposal_edit = None;
        }
        match approved {
            Some(true) => {
                let edited = self
                    .proposal_edit
                    .take()
                    .map(|(_, text)| text)
                    .filter(|text| *text != proposal.text);
                let text = edited.as_deref().unwrap_or(&proposal.text);
                let secret = self.agent_view.pane_wants_secret(proposal.pane);
                // Checked once more now that it matters.
                let sent = self.panes.get(&proposal.pane).filter(|e| {
                    matches!(e.agent, Access::Ask | Access::Control)
                        && e.pane.status() == Status::Live
                        && e.pane.shared.pending.lock().unwrap().is_none()
                });
                let status = match (sent, &edited) {
                    (Some(entry), _) => {
                        let data = text.replace("\r\n", "\r").replace('\n', "\r");
                        entry.pane.send(data.as_bytes());
                        if edited.is_some() {
                            "sent_edited"
                        } else {
                            "sent"
                        }
                    }
                    (None, _) => "expired",
                };
                self.agent_view
                    .resolve_proposal(proposal.id, status, edited.as_deref(), secret);
            }
            Some(false) => {
                self.proposal_edit = None;
                self.agent_view
                    .resolve_proposal(proposal.id, "denied", None, false);
            }
            None => {}
        }
    }
}

/// Words in device configuration that a password, key or community string follows. What an
/// agent types often configures devices, and the log should not keep those values.
const SECRET_WORDS: [&str; 14] = [
    "password",
    "secret",
    "key-string",
    "community",
    "pre-shared-key",
    "authentication-key",
    "encrypted-password",
    "plain-text-password-value",
    "md5",
    "key",
    "psk",
    "passphrase",
    "pass",
    "passwd",
];

/// Encryption or hash types that can come between such a word and its value: "secret 5 ...",
/// "secret sha512 ...", "key 7 ...".
fn is_secret_type(word: &str) -> bool {
    (word.len() == 1 && word.as_bytes()[0].is_ascii_digit())
        || matches!(
            word.to_ascii_lowercase().as_str(),
            "sha512" | "sha256" | "nopassword-type" | "encrypted" | "hidden"
        )
}

/// The text with the values after `SECRET_WORDS`, and after `password=`-style assignments,
/// replaced by `<redacted>`. Spacing and everything else stay as they were.
pub(super) fn redact_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // 0: nothing pending; 1: the next word is a value, unless it is a type; 2: it is a value.
    let mut pending = 0u8;
    let mut rest = text;
    while !rest.is_empty() {
        let space = rest
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(rest.len());
        let (gap, after) = rest.split_at(space);
        out.push_str(gap);
        if gap.contains(['\r', '\n']) {
            pending = 0;
        }
        let end = after.find(char::is_whitespace).unwrap_or(after.len());
        let (word, tail) = after.split_at(end);
        rest = tail;
        if word.is_empty() {
            break;
        }
        let lower = word.to_ascii_lowercase();
        if pending == 1 && is_secret_type(word) {
            out.push_str(word);
            pending = 2;
            continue;
        }
        if pending > 0 {
            out.push_str("<redacted>");
            pending = 0;
            continue;
        }
        if let Some((name, value)) = word.split_once('=') {
            let name = name.trim_start_matches('-').to_ascii_lowercase();
            if !value.is_empty()
                && SECRET_WORDS
                    .iter()
                    .any(|w| (name.ends_with(w) && *w != "key") || name == *w)
            {
                out.push_str(&word[..word.len() - value.len()]);
                out.push_str("<redacted>");
                continue;
            }
        }
        out.push_str(word);
        if SECRET_WORDS.contains(&lower.trim_matches('"')) {
            pending = 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::redact_secrets;
    use super::{open_log, AgentView, MAX_LOG};
    use crate::mcp::Host;

    fn logged_view(name: &str) -> (AgentView, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("linecon-agent-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("agent-log.jsonl");
        let view = AgentView::default();
        *view.files.log.lock().unwrap() = Some(open_log(&path).unwrap());
        (view, path)
    }

    fn call(view: &AgentView, name: &str, arguments: serde_json::Value) {
        crate::mcp::handle(
            view,
            &serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": name, "arguments": arguments } }),
        );
    }

    fn events(path: &std::path::Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn the_agent_log_starts_over_when_it_is_full_while_access_is_on() {
        let (view, path) = logged_view("full");
        let text = "show clock\r".repeat(5_000);
        let mut written = 0;
        while written < MAX_LOG + 4 * 1024 * 1024 {
            view.queue_input(1, text.clone().into_bytes());
            written += text.len() as u64;
        }
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(
            size <= MAX_LOG + 1024 * 1024,
            "the log grew to {size} bytes while access stayed on"
        );
    }

    #[test]
    fn a_refused_call_is_in_the_agent_log() {
        let (view, path) = logged_view("refused");
        call(&view, "read_screen", serde_json::json!({ "session": 7 }));
        call(
            &view,
            "send_text",
            serde_json::json!({ "session": 7, "text": "reload\n" }),
        );
        let log = events(&path);
        for wanted in ["read_screen", "send_text"] {
            assert!(
                log.iter()
                    .any(|e| e["event"] == wanted && e["session"] == 7),
                "no {wanted} for session 7 in {log:?}"
            );
        }
        assert!(
            !log.iter().any(|e| e["event"] == "list_sessions"),
            "the log says sessions were listed, and they were not: {log:?}"
        );
    }

    #[test]
    fn values_after_secret_words_are_hidden() {
        let cases = [
            (
                "username admin secret 0 Cisco123\r",
                "username admin secret 0 <redacted>\r",
            ),
            (
                "username admin privilege 15 password hunter2",
                "username admin privilege 15 password <redacted>",
            ),
            (
                "enable secret sha512 $6$abc",
                "enable secret sha512 <redacted>",
            ),
            (
                "snmp-server community public RO",
                "snmp-server community <redacted> RO",
            ),
            (" key-string 7 0822455D0A16", " key-string 7 <redacted>"),
            (
                "set authentication-key \"s3cret\"",
                "set authentication-key <redacted>",
            ),
            ("PGPASSWORD=hunter2 psql", "PGPASSWORD=<redacted> psql"),
            ("tool --password=hunter2 x", "tool --password=<redacted> x"),
            ("show ip interface brief\r", "show ip interface brief\r"),
            (
                "show run | include secret\r\nshow clock",
                "show run | include secret\r\nshow clock",
            ),
        ];
        for (text, wanted) in cases {
            assert_eq!(redact_secrets(text), wanted, "{text:?}");
        }
    }
}
