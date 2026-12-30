//! Tabs closed in this run, so the last one can be brought back. Kept in memory only: a
//! quick connection's settings stay as they were, a serial line's speed and parity with
//! them, and nothing typed at a prompt is ever part of them.

use super::*;

/// How many closed tabs are kept. Closing one more drops the oldest.
pub(super) const KEPT: usize = 10;

/// A pane, or a split of two, as it was when its tab closed.
#[derive(Debug, Clone)]
pub(crate) enum ClosedNode {
    Session {
        id: Id,
    },
    /// A connection typed in: its name and the engine settings it was opened with, which
    /// hold where it went and how, never a password.
    Quick {
        name: String,
        settings: Settings,
    },
    Split {
        vertical: bool,
        ratio: f32,
        a: Box<ClosedNode>,
        b: Box<ClosedNode>,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct ClosedTab {
    pub root: ClosedNode,
    /// Which pane had the keyboard, counting panes from the first.
    pub focused: usize,
}

impl ClosedNode {
    /// Keeps what can still be opened, counting what cannot in `dropped`. `seen` and `kept`
    /// count leaves, so the focused one can be found again.
    fn pruned(&self, config: &Config, p: &mut Prune) -> Option<Self> {
        match self {
            Self::Split {
                vertical,
                ratio,
                a,
                b,
            } => match (a.pruned(config, p), b.pruned(config, p)) {
                (Some(a), Some(b)) => Some(Self::Split {
                    vertical: *vertical,
                    ratio: *ratio,
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (one, other) => one.or(other),
            },
            leaf => {
                let index = p.seen;
                p.seen += 1;
                if let Self::Session { id } = leaf {
                    if config.session(*id).is_none() {
                        p.dropped += 1;
                        return None;
                    }
                }
                if index == p.focus {
                    p.new_focus = p.kept;
                }
                p.kept += 1;
                Some(leaf.clone())
            }
        }
    }

    fn sessions(&self, out: &mut Vec<Id>) {
        match self {
            Self::Session { id } => out.push(*id),
            Self::Quick { .. } => {}
            Self::Split { a, b, .. } => {
                a.sessions(out);
                b.sessions(out);
            }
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

impl ClosedTab {
    /// The saved sessions this tab held.
    pub(super) fn session_ids(&self) -> Vec<Id> {
        let mut ids = Vec::new();
        self.root.sessions(&mut ids);
        ids
    }

    /// What can still be opened, and how many panes cannot. None if nothing can.
    fn pruned(&self, config: &Config) -> (Option<Self>, usize) {
        let mut p = Prune {
            focus: self.focused,
            ..Prune::default()
        };
        let root = self.root.pruned(config, &mut p);
        let tab = root.map(|root| Self {
            root,
            focused: p.new_focus,
        });
        (tab, p.dropped)
    }
}

impl App {
    fn closed_node(
        &self,
        layout: &Layout,
        focused: PaneId,
        n: &mut usize,
        at: &mut usize,
    ) -> Option<ClosedNode> {
        match layout {
            Layout::Leaf(id) => {
                let spec = &self.panes.get(id)?.pane.spec;
                let node = match spec.session_id {
                    Some(id) => ClosedNode::Session { id },
                    None => ClosedNode::Quick {
                        name: spec.name.clone(),
                        settings: spec.settings.clone(),
                    },
                };
                if *id == focused {
                    *at = *n;
                }
                *n += 1;
                Some(node)
            }
            Layout::Split {
                vertical,
                ratio,
                a,
                b,
            } => {
                let a = self.closed_node(a, focused, n, at);
                let b = self.closed_node(b, focused, n, at);
                match (a, b) {
                    (Some(a), Some(b)) => Some(ClosedNode::Split {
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

    /// Records a tab of a window as closed, before its panes go. Its panes are noted, so
    /// closing them one by one records nothing more.
    pub(super) fn remember_closed_tab(&mut self, window: usize, index: usize) {
        let Some(tab) = self.windows.get(window).and_then(|w| w.tabs.get(index)) else {
            return;
        };
        let mut panes = Vec::new();
        tab.layout.panes(&mut panes);
        let (mut n, mut focused) = (0, 0);
        let root = self.closed_node(&tab.layout, tab.focused, &mut n, &mut focused);
        self.recorded.extend(panes);
        if let Some(root) = root {
            self.closed_tabs.push(ClosedTab { root, focused });
            if self.closed_tabs.len() > KEPT {
                self.closed_tabs.remove(0);
            }
        }
    }

    /// Closing the last pane of a tab closes the tab: records it, unless it was recorded
    /// already.
    pub(super) fn remember_closed_tab_of(&mut self, pane: PaneId) {
        self.remember_tab_holding(pane, true);
    }

    /// Records the tab that holds `pane`, as a whole tab is about to close. With `lone`,
    /// only a tab that is that pane alone.
    pub(super) fn remember_tab_holding(&mut self, pane: PaneId, lone: bool) {
        if self.recorded.contains(&pane) {
            return;
        }
        let found = self.windows.iter().enumerate().find_map(|(w, window)| {
            let index = window.tabs.iter().position(|tab| {
                if lone {
                    return tab.layout == Layout::Leaf(pane);
                }
                let mut panes = Vec::new();
                tab.layout.panes(&mut panes);
                panes.contains(&pane)
            })?;
            Some((w, index))
        });
        if let Some((w, index)) = found {
            self.remember_closed_tab(w, index);
        }
    }

    /// A window closing closes its tabs: records each, then closes their panes.
    pub(super) fn close_window(&mut self, index: usize) {
        let count = self.windows.get(index).map_or(0, |w| w.tabs.len());
        let mut panes = Vec::new();
        for t in 0..count {
            self.remember_closed_tab(index, t);
            self.windows[index].tabs[t].layout.panes(&mut panes);
        }
        self.closing.extend(panes);
    }

    /// Brings back the tab closed last, at the end of this window's tab row.
    pub(super) fn reopen_closed_tab(&mut self) {
        if self.reopening_closed.is_some() {
            return;
        }
        while let Some(tab) = self.closed_tabs.pop() {
            let (tab, dropped) = tab.pruned(&self.config);
            if dropped > 0 {
                self.info = Some(if dropped == 1 {
                    "1 pane was not brought back: its saved session was deleted.".to_string()
                } else {
                    format!(
                        "{dropped} panes were not brought back: their saved sessions were deleted."
                    )
                });
            }
            if let Some(tab) = tab {
                self.reopening_closed = Some((tab, false));
                self.continue_reopening();
                return;
            }
        }
    }

    /// Rebuilds the tab being brought back, after one vault question for all of it.
    /// Returns false when there is none, true when it rebuilt it or now waits for the vault.
    pub(super) fn continue_reopening_closed(&mut self) -> bool {
        let Some((tab, asked)) = self.reopening_closed.as_mut() else {
            return false;
        };
        if !*asked {
            *asked = true;
            let mut sessions = Vec::new();
            tab.root.sessions(&mut sessions);
            let wanted = sessions.iter().find_map(|id| self.vault_wanted_for(*id));
            if let Some((why, skip)) = wanted {
                self.unlock = Some(Unlock::because(why, skip));
                return true;
            }
        }
        let Some((tab, _)) = self.reopening_closed.take() else {
            return false;
        };
        let repaint = self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}));
        let mut ids = Vec::new();
        if let Some(layout) = self.rebuild_closed(&tab.root, &repaint, &mut ids) {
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
        true
    }

    fn rebuild_closed(
        &mut self,
        node: &ClosedNode,
        repaint: &Arc<dyn Fn() + Send + Sync>,
        ids: &mut Vec<PaneId>,
    ) -> Option<Layout> {
        let (spec, quick) = match node {
            ClosedNode::Split {
                vertical,
                ratio,
                a,
                b,
            } => {
                let a = self.rebuild_closed(a, repaint, ids);
                let b = self.rebuild_closed(b, repaint, ids);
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
            ClosedNode::Session { id } => {
                let session = self.config.session(*id).cloned()?;
                (
                    self.spec_for(&session.name, Some(*id), &session.target, ""),
                    false,
                )
            }
            ClosedNode::Quick { name, settings } => {
                (self.spec_with_settings(name, settings.clone()), true)
            }
        };
        let id = self.add_pane(Pane::new(spec, repaint.clone()));
        if let Some(entry) = self.panes.get_mut(&id) {
            entry.quick = quick;
        }
        ids.push(id);
        Some(Layout::Leaf(id))
    }
}
