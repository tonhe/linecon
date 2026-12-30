//! How the window was left: the selected row, the sidebar, and which saved sessions were open.
//! Window size and position are kept by the runner, which knows the monitors.
//!
//! This sits beside the config rather than in it, because it describes one machine's window
//! and the config may be shared or synced.

use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Remembered {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected: Option<Id>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sidebar_hidden: bool,
    /// Saved sessions that were open, in tab order. They are offered again, never reconnected
    /// on their own: a device should not see a login nobody asked for.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open_sessions: Vec<Id>,
    /// The tabs and splits as they were. A file from an older version has none, and one
    /// that cannot be read is treated as none: the list above still works.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub layout: Option<RememberedLayout>,
    /// The version that last ran here, so the first start of a newer one can say so. A file
    /// without it says nothing, as on a first install.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_version: Option<String>,
}

/// Every tab of the window, in order, and which one was in front.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RememberedLayout {
    pub tabs: Vec<RememberedTab>,
    pub active: usize,
    /// Serial quick panes that were open but are not kept, so the offer can say so.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub serial_not_kept: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RememberedTab {
    pub root: RememberedNode,
    /// Which pane had the keyboard, counting panes from the first.
    pub focused: usize,
}

/// A pane, or a split of two. A quick connection keeps where it went and as whom, and never
/// a password or anything typed at a prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum RememberedNode {
    Session {
        id: Id,
    },
    Quick {
        protocol: String,
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default)]
        user: String,
        #[serde(default)]
        line: String,
    },
    Split {
        vertical: bool,
        ratio: f32,
        a: Box<RememberedNode>,
        b: Box<RememberedNode>,
    },
}

fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<RememberedLayout>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

impl RememberedNode {
    fn quick_target(&self) -> Option<(Target, String)> {
        let Self::Quick {
            protocol,
            host,
            port,
            user,
            line,
        } = self
        else {
            return None;
        };
        let protocol = match protocol.as_str() {
            "telnet" => Protocol::Telnet,
            "telnets" => Protocol::Telnets,
            "raw" => Protocol::Raw,
            "serial" => Protocol::Serial,
            _ => Protocol::Ssh,
        };
        if host.is_empty() && line.is_empty() {
            return None;
        }
        let target = Target {
            protocol,
            host: host.clone(),
            port: *port,
            line: line.clone(),
        };
        Some((target, user.clone()))
    }

    /// Keeps what can still be opened. Counts leaves from `seen`, and notes where the
    /// focused one ended up.
    fn prune(&self, config: &Config, p: &mut Prune) -> Option<Self> {
        match self {
            Self::Split {
                vertical,
                ratio,
                a,
                b,
            } => match (a.prune(config, p), b.prune(config, p)) {
                (Some(a), Some(b)) => Some(Self::Split {
                    vertical: *vertical,
                    // A hand-edited or damaged file can hold anything; keep what a drag allows.
                    ratio: if ratio.is_finite() {
                        ratio.clamp(0.1, 0.9)
                    } else {
                        0.5
                    },
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (one, other) => one.or(other),
            },
            leaf => {
                let index = p.seen;
                p.seen += 1;
                let keep = match leaf {
                    Self::Session { id } => config.session(*id).is_some(),
                    _ => leaf.quick_target().is_some(),
                };
                if !keep {
                    p.dropped += 1;
                    return None;
                }
                if index == p.focus {
                    p.new_focus = p.kept;
                }
                p.kept += 1;
                Some(leaf.clone())
            }
        }
    }

    fn leaves<'a>(&'a self, out: &mut Vec<&'a Self>) {
        match self {
            Self::Split { a, b, .. } => {
                a.leaves(out);
                b.leaves(out);
            }
            leaf => out.push(leaf),
        }
    }
}

#[derive(Default)]
struct Prune {
    focus: usize,
    seen: usize,
    kept: usize,
    new_focus: usize,
    dropped: usize,
}

impl RememberedLayout {
    /// What can still be brought back, and how many panes cannot. None if nothing can.
    pub(super) fn pruned(&self, config: &Config) -> (Option<Self>, usize) {
        let mut dropped = 0;
        let mut tabs = Vec::new();
        let mut active = 0;
        for (index, tab) in self.tabs.iter().enumerate() {
            let mut p = Prune {
                focus: tab.focused,
                ..Prune::default()
            };
            let root = tab.root.prune(config, &mut p);
            dropped += p.dropped;
            if index == self.active {
                active = tabs.len();
            }
            if let Some(root) = root {
                tabs.push(RememberedTab {
                    root,
                    focused: p.new_focus,
                });
            }
        }
        if tabs.is_empty() {
            return (None, dropped);
        }
        let active = active.min(tabs.len() - 1);
        let layout = Self {
            tabs,
            active,
            serial_not_kept: self.serial_not_kept,
        };
        (Some(layout), dropped)
    }
}

pub(crate) fn file(location: &ConfigLocation) -> std::path::PathBuf {
    location.dir.join("window-state.json")
}

/// Anything unreadable is treated as nothing remembered: this is a convenience.
pub(crate) fn load(location: &ConfigLocation) -> Remembered {
    std::fs::read(file(location))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(location: &ConfigLocation, remembered: &Remembered) -> std::io::Result<()> {
    let path = file(location);
    #[cfg(test)]
    {
        use crate::session_log::gate;
        gate::pass(&path, gate::Step::Write)?;
    }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_vec_pretty(remembered).map_err(std::io::Error::other)?;
    linecon_engine::private_files::create_dir(&location.dir)?;
    let mut out = linecon_engine::private_files::create(&tmp)?;
    std::io::Write::write_all(&mut out, &text)?;
    drop(out);
    std::fs::rename(tmp, path)
}

impl App {
    /// Puts back the selection and sidebar, and keeps the open sessions to offer.
    pub(super) fn restore_remembered(&mut self, remembered: Remembered) {
        self.sidebar_open = !remembered.sidebar_hidden;
        self.last_run_version = remembered.last_version;
        if let Some(id) = remembered
            .selected
            .filter(|id| self.config.find(*id).is_some())
        {
            self.selected_node = Some(id);
            self.reveal_in_tree(id);
        }
        let mut offer: Vec<Id> = Vec::new();
        for id in remembered.open_sessions {
            if self.config.session(id).is_some() && !offer.contains(&id) {
                offer.push(id);
            }
        }
        self.reopen_offer = offer;
        // The layout is offered only if something in it can still be opened.
        self.reopen_layout = remembered
            .layout
            .filter(|layout| layout.pruned(&self.config).0.is_some());
    }

    /// A pane as it should be remembered: its saved session, or where a quick connection
    /// went. None for one with nowhere to go.
    fn remembered_pane(&self, pane: PaneId) -> Option<RememberedNode> {
        let spec = &self.panes.get(&pane)?.pane.spec;
        if let Some(id) = spec.session_id {
            return Some(RememberedNode::Session { id });
        }
        let settings = &spec.settings;
        let protocol = match settings.get("Protocol") {
            Some("telnet") => ("telnet", Protocol::Telnet),
            Some("telnets") => ("telnets", Protocol::Telnets),
            Some("raw") => ("raw", Protocol::Raw),
            Some("serial") => ("serial", Protocol::Serial),
            _ => ("ssh", Protocol::Ssh),
        };
        if self.is_quick_serial(pane) {
            // Only the line is kept for a quick pane, so the baud rate and the other serial
            // settings would be lost on the way back. Better not to offer a wrong one.
            return None;
        }
        let host = settings.get("HostName").unwrap_or_default().to_string();
        let line = settings.get("SerialLine").unwrap_or_default().to_string();
        if host.is_empty() && line.is_empty() {
            return None;
        }
        Some(RememberedNode::Quick {
            protocol: protocol.0.to_string(),
            host,
            port: settings
                .get("PortNumber")
                .and_then(|p| p.parse().ok())
                .filter(|p| *p != protocol.1.default_port()),
            user: settings.get("UserName").unwrap_or_default().to_string(),
            line,
        })
    }

    /// A quick pane on a serial line. Only the line could be kept, so it is not remembered.
    fn is_quick_serial(&self, pane: PaneId) -> bool {
        self.panes.get(&pane).is_some_and(|e| {
            e.pane.spec.session_id.is_none()
                && e.pane.spec.settings.get("Protocol") == Some("serial")
        })
    }

    fn remembered_node(
        &self,
        layout: &Layout,
        focused: PaneId,
        kept: &mut usize,
        focus_at: &mut usize,
    ) -> Option<RememberedNode> {
        match layout {
            Layout::Leaf(id) => {
                let node = self.remembered_pane(*id)?;
                if *id == focused {
                    *focus_at = *kept;
                }
                *kept += 1;
                Some(node)
            }
            Layout::Split {
                vertical,
                ratio,
                a,
                b,
            } => {
                let a = self.remembered_node(a, focused, kept, focus_at);
                let b = self.remembered_node(b, focused, kept, focus_at);
                match (a, b) {
                    (Some(a), Some(b)) => Some(RememberedNode::Split {
                        vertical: *vertical,
                        ratio: *ratio,
                        a: Box::new(a),
                        b: Box::new(b),
                    }),
                    (one, other) => one.or(other),
                }
            }
        }
    }

    /// The tabs of every window in order, main window first, with the one in front there.
    fn remembered_layout(&self) -> Option<RememberedLayout> {
        let mut tabs = Vec::new();
        let mut active = 0;
        let mut serial_not_kept = 0;
        for (w, window) in self.windows.iter().enumerate() {
            for (index, tab) in window.tabs.iter().enumerate() {
                let mut panes = Vec::new();
                tab.layout.panes(&mut panes);
                serial_not_kept += panes.iter().filter(|p| self.is_quick_serial(**p)).count();
                let (mut kept, mut focused) = (0, 0);
                let Some(root) =
                    self.remembered_node(&tab.layout, tab.focused, &mut kept, &mut focused)
                else {
                    continue;
                };
                if w == 0 && index == window.active_tab {
                    active = tabs.len();
                }
                tabs.push(RememberedTab { root, focused });
            }
        }
        (!tabs.is_empty()).then_some(RememberedLayout {
            tabs,
            active,
            serial_not_kept,
        })
    }

    pub(super) fn remembered_now(&self) -> Remembered {
        let mut open_sessions = Vec::new();
        // Every window, main window first. Which window held which tab is not kept: all of
        // them reopen in the main window.
        for tab in self.windows.iter().flat_map(|w| &w.tabs) {
            let mut panes = Vec::new();
            tab.layout.panes(&mut panes);
            for pane in panes {
                let session = self.panes.get(&pane).and_then(|e| e.pane.spec.session_id);
                if let Some(id) = session.filter(|id| !open_sessions.contains(id)) {
                    open_sessions.push(id);
                }
            }
        }
        // Not yet taken up, so still worth offering next time.
        if self.tab_total() == 0 {
            open_sessions.clone_from(&self.reopen_offer);
        }
        let layout = if self.tab_total() == 0 {
            self.reopen_layout.clone()
        } else {
            self.remembered_layout()
        };
        Remembered {
            selected: self.selected_node,
            sidebar_hidden: !self.sidebar_open,
            open_sessions,
            layout,
            last_version: Some(self.running_version.clone()),
        }
    }

    /// Saves it on its own thread, since the drive may not answer.
    pub(super) fn save_remembered(&self, deadline: Instant) {
        // A second window has read-only settings, and must not overwrite the first one's.
        if self._instance_lock.is_none() {
            return;
        }
        // The settings go to the same folder and are still waiting for it.
        if self.saver.in_flight() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (location, remembered) = (self.location.clone(), self.remembered_now());
        let started = std::thread::Builder::new()
            .name("window-state".into())
            .spawn(move || {
                let _ = save(&location, &remembered);
                let _ = tx.send(());
            });
        let left = deadline.saturating_duration_since(Instant::now());
        if started.is_err() || rx.recv_timeout(left).is_err() {
            eprintln!("linecon: quit before the open tabs were remembered");
        }
    }

    /// Opens the sessions that were open last time, one per frame, so a vault prompt for one
    /// of them holds the rest until it is answered. A remembered layout comes back one tab
    /// per frame, after one vault question for all of it.
    pub(super) fn continue_reopening(&mut self) {
        if self.unlock.is_some() {
            return;
        }
        if self.continue_reopening_closed() {
            return;
        }
        if !self.restoring.is_empty() {
            self.continue_restoring();
            return;
        }
        if self.reopening.is_empty() {
            return;
        }
        let id = self.reopening.remove(0);
        self.open_saved(id);
    }

    pub(super) fn reopen_last_sessions(&mut self) {
        let layout = self
            .reopen_layout
            .take()
            .and_then(|l| l.pruned(&self.config).0);
        if let Some(layout) = layout {
            self.restore_active = self.tabs().len() + layout.active;
            self.restoring = layout.tabs;
            self.restore_unlock_asked = false;
            self.reopen_offer.clear();
            self.continue_reopening();
            return;
        }
        self.reopening = self.pending_reopen();
        self.reopen_offer.clear();
        self.continue_reopening();
    }

    fn continue_restoring(&mut self) {
        if !self.restore_unlock_asked {
            self.restore_unlock_asked = true;
            let mut leaves = Vec::new();
            for tab in &self.restoring {
                tab.root.leaves(&mut leaves);
            }
            let wanted = leaves.iter().find_map(|leaf| match leaf {
                RememberedNode::Session { id } => self.vault_wanted_for(*id),
                _ => None,
            });
            if let Some((why, skip)) = wanted {
                self.unlock = Some(Unlock::because(why, skip));
                return;
            }
        }
        let tab = self.restoring.remove(0);
        let repaint = self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}));
        let mut ids = Vec::new();
        if let Some(layout) = self.rebuild_node(&tab.root, &repaint, &mut ids) {
            let focused = ids[tab.focused.min(ids.len() - 1)];
            self.tabs_mut().push(Tab {
                layout,
                focused,
                zoomed: None,
            });
            self.set_active_tab(self.tabs().len() - 1);
            self.claim_keyboard = Some(focused);
            self.claim_fresh = true;
        }
        if self.restoring.is_empty() {
            let last = self.tabs().len().saturating_sub(1);
            self.set_active_tab(self.restore_active.min(last));
        }
    }

    fn rebuild_node(
        &mut self,
        node: &RememberedNode,
        repaint: &Arc<dyn Fn() + Send + Sync>,
        ids: &mut Vec<PaneId>,
    ) -> Option<Layout> {
        if let RememberedNode::Split {
            vertical,
            ratio,
            a,
            b,
        } = node
        {
            let a = self.rebuild_node(a, repaint, ids);
            let b = self.rebuild_node(b, repaint, ids);
            return match (a, b) {
                (Some(a), Some(b)) => Some(Layout::Split {
                    vertical: *vertical,
                    ratio: *ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (one, other) => one.or(other),
            };
        }
        let (spec, quick) = match node {
            RememberedNode::Session { id } => {
                let session = self.config.session(*id).cloned()?;
                (
                    self.spec_for(&session.name, Some(*id), &session.target, ""),
                    false,
                )
            }
            quick => {
                let (target, user) = quick.quick_target()?;
                let name = if target.protocol == Protocol::Serial {
                    target.line.clone()
                } else {
                    target.host.clone()
                };
                (self.spec_for(&name, None, &target, &user), true)
            }
        };
        let id = self.add_pane(Pane::new(spec, repaint.clone()));
        if let Some(entry) = self.panes.get_mut(&id) {
            entry.quick = quick;
        }
        ids.push(id);
        Some(Layout::Leaf(id))
    }

    /// The sessions that are open in some pane now.
    fn open_session_ids(&self) -> Vec<Id> {
        self.panes
            .values()
            .filter_map(|e| e.pane.spec.session_id)
            .collect()
    }

    /// What is still on offer: the remembered sessions that are not open already.
    pub(super) fn pending_reopen(&self) -> Vec<Id> {
        let open = self.open_session_ids();
        self.reopen_offer
            .iter()
            .copied()
            .filter(|id| !open.contains(id) && self.config.session(*id).is_some())
            .collect()
    }

    /// What the offer would open, by name.
    fn offer_names(&self) -> Vec<String> {
        if let Some((layout, _)) = self
            .reopen_layout
            .as_ref()
            .map(|l| l.pruned(&self.config))
            .and_then(|(l, n)| l.map(|l| (l, n)))
        {
            let mut leaves = Vec::new();
            for tab in &layout.tabs {
                tab.root.leaves(&mut leaves);
            }
            let mut names: Vec<String> = Vec::new();
            for leaf in leaves {
                let name = match leaf {
                    RememberedNode::Session { id } => {
                        self.config.session(*id).map(|s| s.name.clone())
                    }
                    quick => quick.quick_target().map(|(t, _)| {
                        if t.protocol == Protocol::Serial {
                            t.line
                        } else {
                            t.host
                        }
                    }),
                };
                if let Some(name) = name.filter(|n| !names.contains(n)) {
                    names.push(name);
                }
            }
            return names;
        }
        self.pending_reopen()
            .iter()
            .filter_map(|id| self.config.session(*id).map(|s| s.name.clone()))
            .collect()
    }

    /// Whether there is anything to offer.
    pub(super) fn reopen_offer_available(&self) -> bool {
        !self.offer_names().is_empty()
    }

    /// The offer, for the empty window.
    pub(super) fn reopen_offer_text(&self) -> Option<String> {
        let names = self.offer_names();
        match names.as_slice() {
            [] => None,
            [one] => Some(format!("Open {one} again")),
            [a, b] => Some(format!("Open {a} and {b} again")),
            [a, b, rest @ ..] => Some(format!("Open {a}, {b} and {} more again", rest.len())),
        }
    }

    /// What the layout cannot bring back, said under the offer.
    pub(super) fn reopen_not_kept_text(&self) -> Option<String> {
        let layout = self.reopen_layout.as_ref()?;
        let (_, dropped) = layout.pruned(&self.config);
        let mut lines = Vec::new();
        match dropped {
            0 => {}
            1 => lines.push("1 pane was not kept: its saved session was deleted".to_string()),
            n => lines.push(format!(
                "{n} panes were not kept: their saved sessions were deleted"
            )),
        }
        match layout.serial_not_kept {
            0 => {}
            1 => lines.push("1 serial quick connection was not kept".to_string()),
            n => lines.push(format!("{n} serial quick connections were not kept")),
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}
