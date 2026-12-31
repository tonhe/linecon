//! The window: session sidebar, tabs and splits, and the few overlays that only
//! appear when asked for. By default it is a terminal and a sidebar.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::index::Point;
use egui::text::{CCursor, CCursorRange};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Frame, Key, Layout as UiLayout,
    Margin, Modifiers, Panel, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder,
};
use linecon_config::secrets::Vault;
use linecon_config::Snippet;
use linecon_config::{
    Appearance, Bell, Config, ConfigLocation, FlowControl, Id, Inherited, Node, Overrides, Parity,
    Protocol, Resolved, Source, Target,
};
use linecon_engine::algorithms::{AlgorithmClass, CIPHERS, HOST_KEYS, KEX};
use linecon_engine::negotiation::NegotiationFailure;
use linecon_engine::settings::Settings;
use linecon_engine::HostKeyVerdict;

use zeroize::Zeroizing;

use crate::keys;
use crate::log_writer::LogWriter;
use crate::mcp::{Access, Host, McpServer, PaneInfo};
use crate::pane::{Pane, PaneSpec, Pending, Refusal, Repaint, Status};
use crate::sftp_pane::{Question, SftpPane};
use crate::style::{self, Chrome};
use crate::terminal_view::{self, Search};
use crate::themes::{self, Theme};
use crate::update;

mod agent;
mod agent_files;
mod cards;
mod closed_tabs;
mod file_jobs;
pub(crate) mod files;
mod folder_open;
mod imported_passwords;
mod inspector;
mod key_check;
mod keyword_list;
mod leaving;
mod logins;
mod manager;
mod menus;
#[cfg_attr(not(target_os = "macos"), allow(unused_imports))]
pub(crate) use menus::RESTART_TO_UPDATE;
mod overlays;
#[cfg(test)]
pub(crate) use inspector::BUILT_IN_FONT;
#[cfg(test)]
pub(crate) use overlays::fit_place_for_test;
#[cfg(test)]
pub(crate) use overlays::unlock_error_text;
mod panes;
mod remembered;
mod saved_secrets;
mod saver;
mod secret_field;
mod sheet;
mod sidebar;
#[cfg(test)]
mod test_hooks;
#[cfg(test)]
pub use test_hooks::{cached_log_folder_problem_for_test, log_folder_problem_for_test};

use agent::*;
use cards::*;
#[cfg(not(test))]
use files::*;
use imported_passwords::*;
use leaving::*;
use logins::*;
use overlays::*;
use secret_field::*;
use updates::*;
use waits::SHOW_AFTER;
mod transfer;
mod updates;
mod waits;
mod windows;
use windows::{focus_gained, pressed_in, DropTarget, TabDrag};

pub type PaneId = u64;

/// How far one key press moves a divider, as a share of its split.
const DIVIDER_STEP: f32 = 0.05;

#[derive(Debug, Clone, PartialEq)]
pub enum Layout {
    Leaf(PaneId),
    Split {
        vertical: bool,
        ratio: f32,
        a: Box<Layout>,
        b: Box<Layout>,
    },
}

impl Layout {
    /// The least height that still gives every pane its own `leaf` height, `gap` apart.
    fn least_height(&self, leaf: &dyn Fn(PaneId) -> f32, gap: f32) -> f32 {
        match self {
            Layout::Leaf(id) => leaf(*id),
            Layout::Split { vertical, a, b, .. } => {
                let (a, b) = (a.least_height(leaf, gap), b.least_height(leaf, gap));
                if *vertical {
                    a + gap + b
                } else {
                    a.max(b)
                }
            }
        }
    }

    fn panes(&self, out: &mut Vec<PaneId>) {
        match self {
            Layout::Leaf(id) => out.push(*id),
            Layout::Split { a, b, .. } => {
                a.panes(out);
                b.panes(out);
            }
        }
    }

    fn split_in(&mut self, target: PaneId, new: PaneId, vertical: bool) -> bool {
        match self {
            Layout::Leaf(id) if *id == target => {
                *self = Layout::Split {
                    vertical,
                    ratio: 0.5,
                    a: Box::new(Layout::Leaf(target)),
                    b: Box::new(Layout::Leaf(new)),
                };
                true
            }
            Layout::Leaf(_) => false,
            Layout::Split { a, b, .. } => {
                a.split_in(target, new, vertical) || b.split_in(target, new, vertical)
            }
        }
    }

    /// Splits `target` with `new` on one side of it: first (left or above) or second.
    fn put_beside(&mut self, target: PaneId, new: &Layout, vertical: bool, first: bool) -> bool {
        match self {
            Layout::Leaf(id) if *id == target => {
                let old = Box::new(Layout::Leaf(target));
                let new = Box::new(new.clone());
                let (a, b) = if first { (new, old) } else { (old, new) };
                *self = Layout::Split {
                    vertical,
                    ratio: 0.5,
                    a,
                    b,
                };
                true
            }
            Layout::Leaf(_) => false,
            Layout::Split { a, b, .. } => {
                a.put_beside(target, new, vertical, first)
                    || b.put_beside(target, new, vertical, first)
            }
        }
    }

    /// Splits a pane. When its row (or column) already runs the same way, every pane in
    /// that run gets an equal share, instead of only the split pane being halved.
    fn split(&mut self, target: PaneId, new: PaneId, vertical: bool) -> bool {
        let done = self.split_in(target, new, vertical);
        if done {
            self.even_out(new, vertical);
        }
        done
    }

    /// Evens out the run of same-way splits the new pane's parent belongs to, and nothing else.
    fn even_out(&mut self, new: PaneId, vertical: bool) {
        if self.run_reaches(new, vertical) {
            self.equalize(vertical);
        } else if let Layout::Split { a, b, .. } = self {
            // Not this run: the one that holds the new pane is further down.
            let mut inside = Vec::new();
            a.panes(&mut inside);
            if inside.contains(&new) {
                a.even_out(new, vertical);
            } else {
                b.even_out(new, vertical);
            }
        }
    }

    /// Whether this is a split going `vertical`, and the new pane's parent is reached from it
    /// without leaving that direction: that makes this the top of the new pane's run.
    fn run_reaches(&self, new: PaneId, vertical: bool) -> bool {
        let Layout::Split {
            vertical: v, a, b, ..
        } = self
        else {
            return false;
        };
        if *v != vertical {
            return false;
        }
        if matches!(**a, Layout::Leaf(id) if id == new)
            || matches!(**b, Layout::Leaf(id) if id == new)
        {
            return true;
        }
        let mut inside = Vec::new();
        a.panes(&mut inside);
        if inside.contains(&new) {
            a.run_reaches(new, vertical)
        } else {
            b.run_reaches(new, vertical)
        }
    }

    /// Sets the ratios in a run of splits going one way, keeping its shape, so each part
    /// gets the same share. Returns how many parts the run has.
    fn equalize(&mut self, vertical: bool) -> usize {
        match self {
            Layout::Split {
                vertical: v,
                ratio,
                a,
                b,
            } if *v == vertical => {
                let (left, right) = (a.equalize(vertical), b.equalize(vertical));
                *ratio = left as f32 / (left + right) as f32;
                left + right
            }
            _ => 1,
        }
    }

    /// Where every pane sits in a 1 by 1 square, as (left, top, right, bottom).
    fn rects(&self, at: [f32; 4], out: &mut Vec<(PaneId, [f32; 4])>) {
        match self {
            Layout::Leaf(id) => out.push((*id, at)),
            Layout::Split {
                vertical,
                ratio,
                a,
                b,
            } => {
                let [l, t, r, bt] = at;
                if *vertical {
                    let y = t + (bt - t) * ratio;
                    a.rects([l, t, r, y], out);
                    b.rects([l, y, r, bt], out);
                } else {
                    let x = l + (r - l) * ratio;
                    a.rects([l, t, x, bt], out);
                    b.rects([x, t, r, bt], out);
                }
            }
        }
    }

    /// The pane next to `from` in a direction: the closest one that shares some of its edge,
    /// preferring the one level with the middle of `from`. None at the edge.
    fn neighbour(&self, from: PaneId, direction: Direction) -> Option<PaneId> {
        const EPS: f32 = 1e-4;
        let mut all = Vec::new();
        self.rects([0.0, 0.0, 1.0, 1.0], &mut all);
        let (_, me) = *all.iter().find(|(id, _)| *id == from)?;
        let horizontal = matches!(direction, Direction::Left | Direction::Right);
        // Position along the direction of travel (start, end), and across it.
        let along = |r: &[f32; 4]| {
            if horizontal {
                (r[0], r[2])
            } else {
                (r[1], r[3])
            }
        };
        let across = |r: &[f32; 4]| {
            if horizontal {
                (r[1], r[3])
            } else {
                (r[0], r[2])
            }
        };
        let forward = matches!(direction, Direction::Right | Direction::Down);
        let middle = (across(&me).0 + across(&me).1) / 2.0;
        all.iter()
            .filter(|(id, r)| {
                let gap = if forward {
                    along(r).0 - along(&me).1
                } else {
                    along(&me).0 - along(r).1
                };
                let overlap = across(r).1.min(across(&me).1) - across(r).0.max(across(&me).0);
                *id != from && gap > -EPS && overlap > EPS
            })
            .min_by(|(_, x), (_, y)| {
                let gap = |r: &[f32; 4]| {
                    if forward {
                        along(r).0 - along(&me).1
                    } else {
                        along(&me).0 - along(r).1
                    }
                };
                let off = |r: &[f32; 4]| (((across(r).0 + across(r).1) / 2.0) - middle).abs();
                (gap(x) + EPS)
                    .partial_cmp(&(gap(y) + EPS))
                    .unwrap()
                    .then(off(x).partial_cmp(&off(y)).unwrap())
            })
            .map(|(id, _)| *id)
    }

    /// Moves the divider nearest to a pane that runs the given way, by `delta` of its
    /// split, keeping both sides at least a tenth. False if the pane has no such divider.
    fn move_divider(&mut self, target: PaneId, vertical: bool, delta: f32) -> bool {
        let Layout::Split {
            vertical: v,
            ratio,
            a,
            b,
        } = self
        else {
            return false;
        };
        let mut inside = Vec::new();
        a.panes(&mut inside);
        let child = if inside.contains(&target) { a } else { b };
        if child.move_divider(target, vertical, delta) {
            return true;
        }
        if *v != vertical {
            return false;
        }
        *ratio = (*ratio + delta).clamp(0.1, 0.9);
        true
    }

    /// Evens out every run of splits in the layout.
    fn make_equal(&mut self) {
        if let Layout::Split { vertical, .. } = self {
            let dir = *vertical;
            self.equalize(dir);
            self.equal_parts(dir);
        }
    }

    /// Goes through a run of splits going `dir` and evens out whatever hangs off it.
    fn equal_parts(&mut self, dir: bool) {
        match self {
            Layout::Split { vertical, a, b, .. } if *vertical == dir => {
                a.equal_parts(dir);
                b.equal_parts(dir);
            }
            _ => self.make_equal(),
        }
    }

    /// The pane next to `target` among those that take over its space when it goes.
    fn heir(&self, target: PaneId) -> Option<PaneId> {
        let Layout::Split { a, b, .. } = self else {
            return None;
        };
        let mut before = Vec::new();
        a.panes(&mut before);
        let mut after = Vec::new();
        b.panes(&mut after);
        if matches!(**a, Layout::Leaf(id) if id == target) {
            after.first().copied()
        } else if matches!(**b, Layout::Leaf(id) if id == target) {
            before.last().copied()
        } else if before.contains(&target) {
            a.heir(target)
        } else {
            b.heir(target)
        }
    }

    /// Removes a pane, collapsing its parent. Returns false if this whole
    /// layout was that pane.
    fn remove(&mut self, target: PaneId) -> bool {
        match self {
            Layout::Leaf(id) => *id != target,
            Layout::Split { a, b, .. } => {
                if !a.remove(target) {
                    *self = (**b).clone();
                } else if !b.remove(target) {
                    *self = (**a).clone();
                }
                true
            }
        }
    }
}

struct Tab {
    layout: Layout,
    focused: PaneId,
    /// The pane filling the whole tab for now, while the rest are hidden.
    zoomed: Option<PaneId>,
}

impl Tab {
    /// The zoomed pane, if the zoom still holds: it must be the focused one.
    fn zoom(&self) -> Option<PaneId> {
        self.zoomed.filter(|id| *id == self.focused)
    }
}

struct PaneEntry {
    pane: Pane,
    /// When the watched words were last looked up from the settings.
    watch_checked: Option<Instant>,
    search: Search,
    anchor: Option<Point>,
    broadcast: bool,
    /// The output count (`TermCore::fed`) when this pane was last in view.
    seen_fed: u64,
    /// Answers being typed into a prompt card.
    answers: Vec<String>,
    /// The file browser, when opened for this pane.
    sftp: Option<SftpPane>,
    /// What an agent may do here. Starts at none and is never saved.
    agent: Access,
    /// To notice a disconnect, which takes back full control.
    agent_was_live: bool,
    /// Opened from the quick connect box, and not saved yet.
    quick: bool,
    /// What was typed into the quick connect box for this pane, so a failed first connection
    /// can put it back for editing.
    typed: Option<String>,
    /// "Remember this login" is ticked on the prompt card.
    remember_login: bool,
    /// The refusal the tick box was last set for, so it is set once per refused prompt.
    ticked_for: Refusal,
    /// What to save if the device accepts it.
    pending_login: Option<PendingLogin>,
    /// "Remember this passphrase" is ticked on the key prompt card.
    remember_key: bool,
    /// The box was ticked for the user because the saved passphrase failed; done once, so
    /// unticking it sticks.
    stale_key_ticked: bool,
    /// The key passphrase to save if the session goes live.
    pending_key_passphrase: Option<Zeroizing<String>>,
    /// The pane flashes until then, for the bell.
    bell_flash: Option<Instant>,
    /// When the bell last flashed or asked for attention, to hold back a stream of bells.
    bell_last: Option<Instant>,
    /// When a watched word last sent a system notification, to hold back a stream of them.
    notify_last: Option<Instant>,
    /// Whether the settings the pane follows ask for a system notification on a watched word.
    notify_system: bool,
    /// The bell rang out of sight and the pane has not been seen since.
    bell_unseen: bool,
}

/// A snippet taken out of a list, and where it came from.
struct RemovedSnippet {
    target: InspectTarget,
    index: usize,
    snippet: Snippet,
    at: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum InspectTarget {
    Root,
    Node(Id),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// What is waiting for the answer to the close question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAsk {
    Quit,
    Pane(PaneId),
    /// A tab, by its first pane, since tab numbers shift.
    Tab(PaneId),
    /// The other tabs of a window, or only those to the right of the one holding this pane.
    TabsAround {
        of: PaneId,
        right_only: bool,
    },
}

#[derive(Clone, PartialEq)]
pub(crate) enum Command {
    MakePanesEqual,
    MoveDivider(Direction),
    ZoomPane,
    FocusPane(Direction),
    SplitRight,
    SplitDown,
    ClosePane,
    MovePaneToNewTab,
    NextTab,
    PreviousTab,
    /// Moves the active tab one place along the tab bar.
    MoveTabLeft,
    MoveTabRight,
    MoveTabToNewWindow,
    /// Moves the active tab to the open window with this key.
    MoveTabToWindow(u64),
    NextPane,
    PreviousPane,
    Copy,
    Paste,
    ToggleSidebar,
    /// Hands the keyboard to the sidebar, which the terminal otherwise keeps for itself.
    FocusSidebar,
    /// Changes the terminal text size in this window, for this run only.
    BiggerText,
    SmallerText,
    ResetTextSize,
    ToggleBroadcast,
    BroadcastAll,
    SendBreak,
    /// Drops the lines above the screen. Nothing is sent to the device.
    ClearScrollback,
    /// Selects everything the pane holds, scrollback included.
    SelectAll,
    /// Drops the screen and the lines above it.
    ClearScreenAndScrollback,
    /// Puts the terminal state back to the start (character sets, modes, colours, cursor,
    /// tab stops), clears the screen and keeps the scrollback. Nothing is sent to the device.
    ResetTerminal,
    Reconnect,
    /// Ends the connection and keeps the tab and its text, as if the far end had closed.
    Disconnect,
    Search,
    GlobalSettings,
    /// Changes the passphrase of the encrypted file that holds saved passwords.
    ChangePassphrase,
    DecryptImported,
    SetTheme(String),
    /// Sets the theme on one saved session itself, not on its folder or the global settings.
    SetSessionTheme(Id, String),
    SetAppearance(Appearance),
    RunSnippet(String),
    ToggleFiles,
    FocusFiles,
    /// Starts or stops logging the focused pane.
    ToggleLogging,
    OpenLogFolder,
    ShowAgentLog,
    OpenCurrentLog,
    ToggleAgentServer,
    CheckForUpdates,
    /// Answers the update notice showing now with its choice at this index.
    AnswerUpdate(usize),
    ToggleUpdateChecks,
    SessionSettings,
    ExportSessions {
        with_logins: bool,
    },
    ExportSnippets,
    SetAgentAccess(Access),
    ImportSshConfig,
    /// Opens a file chooser and imports what is picked, as a drop would.
    ImportFiles,
    #[cfg(windows)]
    ImportRegistry {
        kitty: bool,
    },
    Open(Id),
    /// Connect to what was typed.
    QuickConnect(String),
    /// Find a saved session, or connect to something new.
    FindConnection,
    NewTab,
    ReopenLastSessions,
    /// Brings back the tab closed last.
    ReopenClosedTab,
    OpenPalette,
    OpenUrl(&'static str),
    About,
    /// Forget the opened saved passwords, so the next one needed asks again.
    LockPasswords,
    Quit,
    SessionManager,
    ToggleSessionManagerPreference,
    ShowSessionsInSidebar,
    ShowSessionsInWindow,
}

const SAVE_RETRY: Duration = Duration::from_secs(5);
/// How long quitting waits for the disk, for the settings and the session logs together.
const EXIT_WAIT: Duration = Duration::from_secs(10);
/// What the settings get when something else used up the whole wait.
const LAST_MOMENT: Duration = Duration::from_secs(2);

fn with_a_moment(deadline: Instant) -> Instant {
    deadline.max(Instant::now() + LAST_MOMENT)
}
/// How often a window that could not take the settings asks again.
const LOCK_RECHECK: Duration = Duration::from_secs(3);
/// A taken lock is asked for this many times, this far apart, before another window is believed to hold it.
const LOCK_TRIES: u32 = 10;
const LOCK_RETRY_GAP: Duration = Duration::from_millis(20);

/// Only one window at a time can own the config folder. The lock goes when the process does,
/// however it ends. `None` means another window holds it. A place where locks do not work at
/// all, such as some network drives, must not stop every save, so that counts as ours.
fn take_instance_lock(location: &ConfigLocation, tries: u32) -> Option<Option<InstanceLock>> {
    let path = location.config_file().with_file_name("instance.lock");
    let opened = path
        .parent()
        .map_or(Ok(()), linecon_engine::private_files::create_dir)
        .and_then(|()| linecon_engine::private_files::open_for_lock(&path));
    let Ok(file) = opened else {
        return Some(None);
    };
    // A window that is still closing, in a program that has not quite ended, holds the lock
    // for a moment, so a taken lock is asked for again briefly before it is believed.
    for attempt in 0..tries {
        match file.try_lock() {
            Ok(()) => return Some(Some(InstanceLock(file))),
            Err(std::fs::TryLockError::WouldBlock) => {
                if attempt + 1 < tries {
                    std::thread::sleep(LOCK_RETRY_GAP);
                }
            }
            Err(std::fs::TryLockError::Error(_)) => return Some(None),
        }
    }
    None
}

/// This window's hold on the config folder. It lets go when dropped, even while a program
/// started on another thread still holds a copy of the lock file: that copy lasts until the
/// program is running, which on a busy machine can take long enough for the next window to
/// believe another window owns the settings.
pub(super) struct InstanceLock(std::fs::File);

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl InstanceLock {
    #[cfg(test)]
    pub(super) fn file(&self) -> &std::fs::File {
        &self.0
    }
}

/// A settings file that could not be read, split up so it can be explained.
#[derive(Debug, Clone)]
pub(super) struct ConfigProblem {
    pub path: std::path::PathBuf,
    /// Where the parser stopped, when it said.
    pub position: Option<(usize, usize)>,
    /// What the parser or the system said, as it said it.
    pub detail: String,
}

impl ConfigProblem {
    fn from_error(error: &linecon_config::StoreError) -> Self {
        use linecon_config::StoreError;
        match error {
            StoreError::Damaged(path, detail) => Self {
                path: path.clone(),
                position: parse_position(detail),
                detail: detail.clone(),
            },
            StoreError::Io(path, e) => Self {
                path: path.clone(),
                position: None,
                detail: e.to_string(),
            },
            StoreError::Encode(e) => Self {
                path: std::path::PathBuf::new(),
                position: None,
                detail: e.clone(),
            },
        }
    }
}

/// The line and column in "TOML parse error at line 108, column 11".
fn parse_position(text: &str) -> Option<(usize, usize)> {
    let rest = text.split("at line ").nth(1)?;
    let (line, rest) = rest.split_once(", column ")?;
    let column: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((line.trim().parse().ok()?, column.parse().ok()?))
}

/// What an answer to the question about a typed, unsaved password goes on to do.
#[derive(Clone, Copy)]
enum AfterPasswordAnswer {
    /// Close the settings sheet, and connect this session.
    CloseSheet(Option<Id>),
    /// Save the session the New session dialog holds, and maybe connect it.
    SaveNewSession { connect: bool },
}

pub struct App {
    pub config: Config,
    location: ConfigLocation,
    config_error: Option<ConfigProblem>,
    save_error: Option<String>,
    /// Set while the settings could not be saved and the program is about to stop.
    unsaved: Option<UnsavedAsk>,
    /// Set while the program waits for the last changes to be saved before it stops.
    leaving: Option<Leaving>,
    /// Set until the end of that wait has been acted on. When it ends without the program
    /// stopping, the window has something to show.
    leaving_unanswered: bool,
    /// Set when the person chose to stop without the changes that are not saved.
    leave_unsaved: bool,
    last_failed_save: Option<Instant>,
    /// The clock time of the first save that failed since one worked, as `14:02`.
    unsaved_since: Option<String>,
    saver: saver::Saver,
    file_jobs: file_jobs::FileJobs,
    waits: waits::Waits,
    secrets: saved_secrets::SavedSecrets,
    /// Logs of closed tabs that may still be writing.
    closing_logs: Vec<LogWriter>,
    /// Held for as long as this window owns the config folder.
    _instance_lock: Option<InstanceLock>,
    /// Another window owns the settings, so this one cannot save.
    held_elsewhere: bool,
    /// The other window has closed and this one holds the lock, but it still has edits that
    /// reading the file again would drop, so it waits to be told.
    reload_waiting: bool,
    /// What happened when this window took over, shown in the top notice until dismissed.
    takeover_note: Option<String>,
    /// What a winget copy says once about portable files it is not using.
    winget_note: Option<String>,
    last_lock_try: Instant,
    vault: Arc<Mutex<Vault>>,
    agent_view: Arc<AgentView>,
    agent_server: Option<McpServer>,
    /// Agent access is on and the disk has not answered yet.
    agent_starting: Option<std::sync::mpsc::Receiver<agent_files::Started>>,
    /// Passphrase being typed, with the session to open once it is settled.
    unlock: Option<Unlock>,
    change_passphrase: Option<overlays::ChangePassphrase>,
    /// The passphrase is to be changed once it's known whether there is one.
    change_passphrase_asked: Option<(
        Instant,
        std::sync::mpsc::Receiver<Result<bool, linecon_config::secrets::SecretError>>,
    )>,
    /// The login a Delete is waiting on an answer for.
    delete_login_ask: Option<Id>,
    /// A typed password that closing the settings sheet would drop: the login it is for, and
    /// the session to open once the sheet has closed.
    unsaved_password_ask: Option<(Id, AfterPasswordAnswer)>,
    /// The host keys the engine checks against, for the list in the SSH settings. `None`
    /// when the file could not be read.
    known_hosts: Option<Arc<linecon_engine::hostkeys::KnownHostsFile>>,
    /// The certificates trusted for telnet over TLS. A file that cannot be read becomes an
    /// empty store that forgets, so every certificate is asked about and none is trusted unasked.
    cert_store: Arc<dyn linecon_engine::certs::CertStore>,
    /// The remembered keys as last read. `None` until the file has answered once.
    host_key_list: Option<Vec<linecon_engine::hostkeys::RememberedKey>>,
    /// The read of the remembered keys under way, and where the list arrives.
    host_key_read: Option<std::sync::mpsc::Receiver<Vec<linecon_engine::hostkeys::RememberedKey>>>,
    /// When the last read ended. `None` when the list is out of date, and so is what a read
    /// under way brings.
    host_key_read_at: Option<Instant>,
    host_key_search: String,
    /// The remembered key a Forget is waiting on an answer for.
    forget_key_ask: Option<linecon_engine::hostkeys::RememberedKey>,
    /// Remembered keys being forgotten, and where each result arrives.
    forgetting: Vec<(
        linecon_engine::hostkeys::RememberedKey,
        std::sync::mpsc::Receiver<std::io::Result<bool>>,
    )>,
    /// Logins made from the settings sheet this visit. A blank one is dropped when the sheet
    /// closes or another is made, so stray "New login" entries do not pile up.
    fresh_logins: Vec<Id>,
    /// What the last look at each key file path found, for the login form.
    key_checks: key_check::KeyChecks,
    /// A key file chooser that is open, and the login it will fill in.
    key_pick: Option<(Id, std::sync::mpsc::Receiver<std::path::PathBuf>)>,
    /// A key file the chooser picked, waiting for its login form to take it.
    key_picked: Option<(Id, String)>,
    /// What the key file chooser answers in tests, which have no dialog.
    #[cfg(test)]
    chosen_key_file_for_test: Option<std::path::PathBuf>,
    /// The login whose Username field takes the keyboard when it first shows.
    focus_new_login: Option<Id>,
    /// Saved key passphrases whose login changed key file while saved passwords were
    /// locked, removed once they are unlocked.
    stale_key_passphrases: Vec<String>,
    /// Passwords being typed into identity forms, by identity.
    password_drafts: HashMap<Id, Zeroizing<String>>,
    /// The login whose saved secret was just saved or forgotten from the keyboard, and which one.
    secret_focus: Option<(Id, inspector::SecretLine)>,
    error: Option<String>,
    /// More about `error` for its tooltip, such as a file's whole path, kept with the message
    /// it belongs to so a later error does not show it.
    error_detail: Option<(String, String)>,
    /// An import error that goes by itself, and when it appeared.
    error_expires: Option<(String, Instant)>,
    info: Option<String>,
    /// The key updates must be signed with. `None` turns updating off entirely, as in a
    /// development build.
    update_key: Option<[u8; 32]>,
    /// Where the keyboard was when the last frame ended.
    focus_last_frame: HashMap<egui::ViewportId, egui::Id>,
    /// What lay over each window when its last frame ended: a menu, and the top dialog.
    covered_last_frame: HashMap<egui::ViewportId, (bool, Option<egui::LayerId>)>,
    /// Where the keyboard goes when a dialog closes.
    under_dialog: HashMap<egui::ViewportId, overlays::UnderDialog>,
    /// A session was just opened: the keyboard goes to its terminal as soon as no prompt wants it.
    claim_keyboard: Option<PaneId>,
    /// The claim was made this frame or since the last pane draw, so a press seen now is the
    /// one that opened the session.
    claim_fresh: bool,
    imported_passwords: ImportedPasswords,
    update_state: UpdateState,
    /// The version that ran last on this machine, from the window state file.
    last_run_version: Option<String>,
    /// This program's version. Tests stand in a release version.
    running_version: String,
    /// When the "Updated to" notice first showed, so it can go away on its own.
    updated_shown: Option<std::time::Instant>,
    /// The "Updated to" notice was closed or timed out.
    updated_closed: bool,
    update_rx: Option<std::sync::mpsc::Receiver<UpdateEvent>>,
    /// How far the running install has got.
    update_progress: Option<update::Progress>,
    /// Set to stop the running install before it replaces anything.
    update_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The install card is put away while the download carries on.
    update_hidden: bool,
    update_started: bool,
    /// Frames leave the update thread's result unread, so a test can hold it.
    #[cfg(test)]
    update_results_paused: bool,
    /// The message `info` held last frame and when it appeared, so it can fade.
    info_shown: Option<(String, Instant)>,
    /// The windows tabs live in; the main window is first and always there.
    windows: Vec<windows::TabWindow>,
    /// The window being drawn; between frames, the one in front.
    current: usize,
    /// The window whose drawing pass is running now (the main one outside any other). Unlike
    /// `current`, it is not moved to the front window between passes.
    drawing: usize,
    /// The title last given to the main window, so it is sent only when it changes.
    main_title: String,
    /// The window whose pass drew an overlay last, so a test can see where it appeared.
    overlay_drawn_in: Option<usize>,
    /// Whether extra windows can open: not when drawn without a GPU.
    multi_window: bool,
    /// Counts each time a window comes to the front, for `TabWindow::front_seen`.
    front_clock: u64,
    /// The last extra window's key: keys are never reused.
    next_window_key: u64,
    panes: HashMap<PaneId, PaneEntry>,
    next_pane: PaneId,
    /// The sidebar is wanted. This is what is saved, whatever the window's width.
    sidebar_open: bool,
    /// The window is too narrow for the sidebar and a usable terminal, so the sidebar gives
    /// way, as of the last frame.
    sidebar_squeezed: bool,
    /// The sidebar was asked for while the window was narrow, so it shows anyway until the
    /// window widens or it is hidden.
    sidebar_forced: bool,
    /// The sidebar's width as last drawn.
    sidebar_width: f32,
    /// Set by Focus Sidebar; the sidebar takes the keyboard on its next frame.
    focus_sidebar: bool,
    /// The quick connect box takes the keyboard when it is next drawn.
    focus_quick_connect: bool,
    /// The tab being dragged by its label.
    tab_drag: Option<windows::TabDrag>,
    /// Saved sessions open last time, offered on the empty window until taken up.
    reopen_offer: Vec<Id>,
    /// Those still to open, after the offer was taken.
    reopening: Vec<Id>,
    /// The window as it was, when that was remembered: offered in place of the plain list.
    reopen_layout: Option<remembered::RememberedLayout>,
    /// Tabs of that layout still to rebuild, after the offer was taken. One per frame.
    restoring: Vec<remembered::RememberedTab>,
    /// The tab to bring to the front once the last one is rebuilt.
    restore_active: usize,
    /// The vault question for the whole layout was asked already.
    restore_unlock_asked: bool,
    /// Tabs closed in this run, the last one closed at the end. Never written anywhere.
    closed_tabs: Vec<closed_tabs::ClosedTab>,
    /// A closed tab being brought back, and whether its vault question was asked.
    reopening_closed: Option<(closed_tabs::ClosedTab, bool)>,
    /// Panes whose tab was recorded as closed already, so closing them records nothing more.
    recorded: HashSet<PaneId>,
    quick_connect: String,
    /// Why the last Enter in the quick connect box did nothing. Cleared on the next edit.
    quick_connect_error: Option<&'static str>,
    palette: Option<(String, usize)>,
    /// The palette is only finding connections, not commands.
    palette_connections_only: bool,
    /// Enter came in the same frame as typed text, so it waits one frame for the list to
    /// catch up with the text.
    palette_enter_pending: bool,
    about_open: bool,
    manager_open: bool,
    manager_search: String,
    /// The window just opened, and its search field should get the keyboard.
    manager_wants_focus: bool,
    /// How many tabs there were, to notice one being opened by any route.
    manager_tabs_seen: usize,
    /// The search result Enter would open.
    manager_pick: usize,
    manager_enter: bool,
    /// The id the manager's tree rows are made under, for the keyboard to reach them.
    manager_tree_base: Option<egui::Id>,
    new_session: Option<inspector::NewSessionDraft>,
    settings_section: inspector::SettingsSection,
    settings_wants_focus: bool,
    scroll_to_node: Option<Id>,
    /// Where it opened, fixed so it does not follow the main window around.
    manager_position: Option<egui::Pos2>,
    dirty_since: Option<Instant>,
    /// What is drawing the window, for telling a slow software renderer from a slow program.
    renderer_info: String,
    frame_stats: FrameStats,
    /// No GPU: every pixel is drawn by the processor, so drawing is kept to what matters.
    software_rendering: bool,
    last_frame_end: Instant,
    inspector: Option<InspectTarget>,
    /// The sheet was drawn last frame.
    sheet_open: bool,
    /// Where the keyboard goes back to when the sheet closes. None gives it to the terminal.
    sheet_return_focus: Option<egui::Id>,
    /// What had the keyboard in the sheet before a question opened over it. None when nothing
    /// had it.
    sheet_focus: Option<egui::Id>,
    /// A question is open over the sheet.
    sheet_covered: bool,
    /// Keyboard access to the menu row.
    menu_keys: menus::MenuKeys,
    renaming: Option<(Id, String)>,
    paste_confirm: Option<(PaneId, String)>,
    /// A confirmed paste being sent a line at a time.
    paste_job: Option<overlays::PasteJob>,
    /// An import with sessions that are already here, and their positions in it.
    pending_import: std::collections::VecDeque<transfer::PendingImport>,
    themes: Vec<Theme>,
    /// The theme the open Theme list is on, drawn instead of the real one until it closes.
    theme_preview: Option<String>,
    applied_chrome: Option<String>,
    /// The terminal font now installed: `None` before the first frame, `Some(None)` for the
    /// built-in font. Compared with the setting each frame.
    installed_font: Option<Option<String>>,
    /// The chosen terminal font is not installed here, so the built-in one is used.
    font_missing: bool,
    /// The fixed-width fonts on this computer, read on a thread once something needs them.
    system_fonts: Arc<std::sync::OnceLock<crate::fonts::SystemFonts>>,
    font_scan_started: bool,
    dirty: bool,
    repaint: Option<Repaint>,
    /// `--open`'s session, opened on the first frame so its connection can wake the window.
    start_open: Option<String>,
    selected_node: Option<Id>,
    /// Panes to close once drawing has finished.
    closing: Vec<PaneId>,
    /// Picks from a pane's right-click menu, run once drawing has finished, since they
    /// can change a tab's panes: (window, pane, command).
    pane_menu_picks: Vec<(usize, PaneId, Command)>,
    /// A close or quit waiting for the answer to "connected sessions will be lost".
    close_ask: Option<CloseAsk>,
    /// Chosen from the macOS menu bar while the window was hidden, to run in the next frame.
    menu_waiting: Vec<Command>,
    /// Set once a quit is decided, so the window's close request goes through.
    quitting: bool,
    last_focus: Option<egui::Id>,
    /// A sidebar row had the keyboard in the last frame.
    tree_row_focused: bool,
    last_focused_session: Option<Id>,
    pending_delete: Option<Id>,
    /// The tree's open question was asked from the keyboard, so its answer leaves the keyboard
    /// in the tree.
    tree_asked_by_key: bool,
    /// The row that gets the keyboard once the tree's question is answered, with the id its tree
    /// is made under. The rows can't hold it while the dialog is up, nor in the frame after, so
    /// it moves to `tree_row_due` for the tree's next draw.
    tree_row_next: Option<(egui::Id, Id)>,
    tree_row_due: Option<(egui::Id, Id)>,
    /// An imported colour scheme the owner asked to remove while sessions or folders use it.
    pending_theme_removal: Option<String>,
    /// The imported scheme whose files are being changed, one at a time.
    theme_change: Option<(String, transfer::ThemeChange)>,
    /// The snippet just deleted from the settings, kept a few seconds for Undo.
    removed_snippet: Option<RemovedSnippet>,
    /// Counts the times snippet rows have moved. It goes into the ids of their boxes, so a
    /// box does not take over the undo history of the one that was in its place.
    snippet_moves: u64,
    /// The imported scheme being renamed, and the name typed so far.
    renaming_theme: Option<(String, String)>,
    /// What gets the keyboard in the list of imported schemes the next time it is drawn.
    scheme_focus: Option<inspector::SchemeFocus>,
    /// Questions to draw over the settings sheet this frame, and where.
    sheet_prompts: Vec<(PaneId, Rect)>,
    /// A folder whose sessions are about to open all at once, waiting on the answer.
    pending_connect_all: Option<Id>,
    /// Rows chosen with Ctrl or Shift as well as the selected one. Moving or deleting any of
    /// them takes them all.
    marked: Vec<Id>,
    /// The last Shift+click range: the row it was taken from and the row it went to.
    mark_range: Option<(Id, Id)>,
    /// Rows copied in the tree, and the text that went on the clipboard with them, so a
    /// paste knows the clipboard still holds them.
    copied_rows: Option<(Vec<Id>, String)>,
    /// What was last opened with the system, in tests, where nothing is.
    #[cfg(test)]
    revealed: Option<std::path::PathBuf>,
    /// Folders about to be opened, once the disk has answered.
    folder_opens: folder_open::FolderOpens,
    /// The folder last picked in "Download to...", kept for the rest of the run.
    last_download_dir: Option<std::path::PathBuf>,
    /// How many bells asked for a sound, counted for tests.
    bell_sounds: u32,
    /// How many system notifications a watched word asked for, counted for tests.
    word_notices: u32,
    /// A "Download to..." chooser that is open: the pane, row and kind it is for, and its channel.
    download_pick: Option<(
        PaneId,
        String,
        bool,
        std::sync::mpsc::Receiver<std::path::PathBuf>,
    )>,
    /// The egui context of the last frame, so a dialog thread can wake the window.
    frame_ctx: Option<egui::Context>,
    /// A save dialog for an export that is open: what is being exported, and its channel.
    export_pick: Option<(
        transfer::ExportKind,
        std::sync::mpsc::Receiver<std::path::PathBuf>,
    )>,
    /// What the export save dialog answers in tests, which cannot show one. None is a cancel.
    #[cfg(test)]
    chosen_export_path_for_test: Option<std::path::PathBuf>,
    /// An Import file chooser that is open, and its channel.
    import_pick: Option<std::sync::mpsc::Receiver<Vec<std::path::PathBuf>>>,
    /// What the Import chooser answers in tests. None is a cancel.
    #[cfg(test)]
    chosen_import_paths_for_test: Option<Vec<std::path::PathBuf>>,
    /// An Upload file chooser that is open: the pane it is for, and its channel.
    upload_pick: Option<(PaneId, std::sync::mpsc::Receiver<std::path::PathBuf>)>,
    /// What the upload chooser answers in tests.
    #[cfg(test)]
    chosen_upload_file_for_test: Option<std::path::PathBuf>,
    /// What the folder chooser answers in tests, which cannot show one.
    #[cfg(test)]
    chosen_download_folder_for_test: Option<std::path::PathBuf>,
    /// A folder chooser that is open: where its answer goes, and the channel it answers on.
    folder_pick: Option<(InspectTarget, std::sync::mpsc::Receiver<std::path::PathBuf>)>,
    #[cfg(test)]
    folder_pick_asked: bool,
    /// An agent's proposal being changed before it is approved, and the text so far.
    proposal_edit: Option<(u64, String)>,
    /// The proposal whose text has been scrolled to the end, so it can be approved.
    proposal_end_seen: Option<u64>,
    proposal_scroll_end: bool,
    /// "Edit text" was just pressed: the text takes the keyboard when it is drawn.
    proposal_edit_focus: bool,
    /// A decision typed as a chord this frame: `true` approves, `false` denies.
    chord_decision: Option<bool>,
    proposal_area: egui::Rect,
    proposal_card_right: f32,
    /// The proposal the box showed last frame, and when that one first appeared.
    proposal_shown: Option<(u64, Option<std::time::Instant>)>,
    /// How long Approve stays off after the shown proposal changes. Tests set it.
    approve_hold: Duration,
}

const AUTHOR: &str = "Tony Mattke";

/// How often the window is drawing and why, since an idle window should not be drawing at all.
/// Shown in About, and written to the file named by LINECON_FRAME_STATS for tests to read.
struct FrameStats {
    window_start: Instant,
    frames: u32,
    per_second: u32,
    building: Duration,
    build_ms: f32,
    causes: String,
    file: Option<PathBuf>,
}

impl FrameStats {
    fn from_env() -> Self {
        Self {
            window_start: Instant::now(),
            frames: 0,
            per_second: 0,
            building: Duration::ZERO,
            build_ms: 0.0,
            causes: String::new(),
            file: std::env::var_os("LINECON_FRAME_STATS").map(PathBuf::from),
        }
    }

    fn count(&mut self, ctx: &egui::Context) {
        self.frames += 1;
        let elapsed = self.window_start.elapsed();
        if elapsed < Duration::from_secs(1) {
            return;
        }
        self.per_second = (self.frames as f32 / elapsed.as_secs_f32()).round() as u32;
        self.build_ms = self.building.as_secs_f32() * 1000.0 / self.frames.max(1) as f32;
        self.frames = 0;
        self.building = Duration::ZERO;
        self.window_start = Instant::now();
        let mut causes: Vec<String> = ctx
            .repaint_causes()
            .iter()
            .map(|cause| cause.to_string())
            .collect();
        causes.sort();
        causes.dedup();
        self.causes = causes.join(", ");
        if let Some(file) = &self.file {
            use std::io::Write;
            if let Ok(mut out) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
            {
                let _ = writeln!(
                    out,
                    "{} frames/s, {:.1} ms each to build: {}",
                    self.per_second, self.build_ms, self.causes
                );
            }
        }
    }
}
/// Height of the strip that names each pane of a split.
const PANE_STRIP: f32 = 20.0;
/// The least height of a stacked pane: its strip and one line of terminal. Large text needs
/// more, as `App::pane_floor` works out.
const PANE_FLOOR: f32 = PANE_STRIP + 26.0;
/// The text sizes the shortcuts keep to.
const MIN_TEXT: f32 = 6.0;
const MAX_TEXT: f32 = 72.0;
const SAVE_PAUSE: Duration = Duration::from_millis(600);

/// A shortcut as this platform writes it.
fn shortcut(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+Shift+{key}")
    }
}

fn terminal_id(pane: PaneId) -> egui::Id {
    egui::Id::unique(("linecon-terminal", pane))
}

/// One native menu item: its label, its keys, its index into the list of commands, and
/// whether it can carry a check mark. Only the macOS menu bar reads them all.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct NativeItem {
    pub label: String,
    pub keys: Option<String>,
    pub index: usize,
    pub check: bool,
}

/// A native menu's title and its items. `None` is a separator.
pub type NativeMenu = (&'static str, Vec<Option<NativeItem>>);

/// The menus, for the native menu bar to show.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn native_menu_items(updates: bool, passphrase: bool) -> Vec<NativeMenu> {
    let mut chosen = crate::native_menu::COMMANDS.lock().unwrap();
    chosen.clear();
    menus::menu_columns(updates, passphrase)
        .into_iter()
        .map(|(title, entries)| {
            let entries = entries
                .into_iter()
                .map(|entry| {
                    entry.map(|entry| {
                        let shown = entry
                            .shortcut
                            .filter(|_| !menus::window_handles_keys(&entry.command));
                        let label = match entry.shortcut {
                            Some(chord) if shown.is_none() => {
                                format!("{} ({})", entry.label, chord.text())
                            }
                            _ => entry.label.to_string(),
                        };
                        let check = menus::menu_checkable(&entry.command);
                        chosen.push(entry.command);
                        NativeItem {
                            label,
                            keys: shown.map(|chord| chord.accelerator()),
                            index: chosen.len() - 1,
                            check,
                        }
                    })
                })
                .collect();
            (title, entries)
        })
        .collect()
}

/// Whether this build carries a key for checking updates.
#[cfg(target_os = "macos")]
pub fn has_update_key() -> bool {
    update::trusted_key().is_ok() && update::Version::parse(linecon_engine::VERSION).is_some()
}

pub fn parse_quick_connect(text: &str) -> Option<(Target, String)> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.starts_with("/dev/")
        || text.to_ascii_uppercase().starts_with("COM") && text[3..].parse::<u16>().is_ok()
    {
        let target = Target {
            protocol: Protocol::Serial,
            line: text.to_string(),
            ..Default::default()
        };
        return Some((target, String::new()));
    }
    let (protocol, rest) = match text.split_once("://") {
        Some(("ssh", rest)) => (Protocol::Ssh, rest),
        Some(("telnet", rest)) => (Protocol::Telnet, rest),
        Some(("telnets", rest)) => (Protocol::Telnets, rest),
        Some(("raw", rest)) => (Protocol::Raw, rest),
        Some(_) => return None,
        None => (Protocol::Ssh, text),
    };
    let (user, host_port) = rest.rsplit_once('@').unwrap_or(("", rest));
    let (host, port) = if let Some(v6) = host_port.strip_prefix('[') {
        let (host, tail) = v6.split_once(']')?;
        (host, tail.strip_prefix(':').and_then(|p| p.parse().ok()))
    } else {
        match host_port.split_once(':') {
            Some((host, port)) => (host, Some(port.parse().ok()?)),
            None => (host_port, None),
        }
    };
    if host.is_empty() || (protocol == Protocol::Raw && port.is_none()) {
        return None;
    }
    let target = Target {
        protocol,
        host: host.to_string(),
        port,
        line: String::new(),
    };
    Some((target, user.to_string()))
}

/// Why `parse_quick_connect` turned this text down, in a few words for the box.
pub fn quick_connect_problem(text: &str) -> &'static str {
    let text = text.trim();
    if let Some((scheme, _)) = text.split_once("://") {
        if !["ssh", "telnet", "raw"].contains(&scheme) {
            return "Use ssh://, telnet:// or raw://";
        }
    }
    let rest = text.split_once("://").map_or(text, |(_, r)| r);
    let host_port = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    let tail = match host_port.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((_, tail)) => tail,
            None => return "Close the IPv6 address with ]",
        },
        None => host_port.split_once(':').map_or("", |(_, p)| p),
    };
    let tail = tail.strip_prefix(':').unwrap_or(tail);
    if !tail.is_empty() && tail.parse::<u16>().is_err() {
        return "The port must be a number from 0 to 65535";
    }
    if text.starts_with("raw://") && tail.is_empty() {
        return "raw:// needs a port, like raw://host:2000";
    }
    "Type a host, user@host:port, or a serial port"
}

/// Holds the winget note once it has been dismissed.
const WINGET_NOTE_SEEN: &str = "winget-note-shown";

impl App {
    pub fn new(location: ConfigLocation) -> Self {
        let (config, config_error) = match linecon_config::load(&location.config_file()) {
            Ok(config) => (config, None),
            Err(e) => (Config::default(), Some(ConfigProblem::from_error(&e))),
        };
        let instance_lock = take_instance_lock(&location, LOCK_TRIES);
        crate::openssh_keys::set_cache_dir(location.config_file().with_file_name("converted-keys"));
        let held_elsewhere = instance_lock.is_none();
        // Without this file a changed host key looks like a new one, so that gets said.
        let mut known_hosts = None;
        let known_hosts_error =
            match linecon_engine::hostkeys::KnownHostsFile::open(&location.known_hosts_file()) {
                Ok(store) => {
                    let store = Arc::new(store);
                    // It is one store per process, and tests run many windows side by side.
                    if !cfg!(test) {
                        linecon_engine::set_hostkey_store(store.clone());
                    };
                    known_hosts = Some(store);
                    None
                }
                Err(e) => Some(format!(
                    "Could not read known hosts, so changed host keys cannot be detected and every host key will be asked about: {e}"
                )),
            };
        let (cert_store, cert_error): (Arc<dyn linecon_engine::certs::CertStore>, Option<String>) =
            match linecon_engine::certs::CertsFile::open(&location.known_certs_file()) {
                Ok(file) => (Arc::new(file), None),
                Err(e) => (
                    Arc::new(linecon_engine::certs::MemoryCerts::default()),
                    Some(format!(
                        "Could not read the trusted certificates, so every telnet over TLS certificate will be asked about: {e}"
                    )),
                ),
            };
        let known_hosts_error = known_hosts_error.or(cert_error);
        let vault = Arc::new(Mutex::new(Vault::new(
            location.mode == linecon_config::Mode::Portable,
            location.secrets_file(),
        )));
        let mut themes = themes::builtin();
        themes.extend(themes::load_dir(&location.themes_dir()));
        let mut app = Self {
            config,
            location,
            config_error,
            save_error: None,
            unsaved: None,
            leaving: None,
            leaving_unanswered: false,
            leave_unsaved: false,
            last_failed_save: None,
            unsaved_since: None,
            saver: saver::Saver::default(),
            file_jobs: file_jobs::FileJobs::default(),
            waits: waits::Waits::default(),
            secrets: saved_secrets::SavedSecrets::default(),
            closing_logs: Vec::new(),
            _instance_lock: instance_lock.flatten(),
            held_elsewhere,
            reload_waiting: false,
            takeover_note: None,
            winget_note: None,
            last_lock_try: Instant::now(),
            error: known_hosts_error,
            info: None,
            // Tests turn this on themselves, and never reach the network by accident.
            update_key: update::trusted_key().ok().filter(|_| {
                !cfg!(test) && update::Version::parse(linecon_engine::VERSION).is_some()
            }),
            focus_last_frame: HashMap::new(),
            covered_last_frame: HashMap::new(),
            under_dialog: HashMap::new(),
            claim_keyboard: None,
            claim_fresh: false,
            imported_passwords: ImportedPasswords::default(),
            update_state: UpdateState::Idle,
            last_run_version: None,
            running_version: linecon_engine::VERSION.to_string(),
            updated_shown: None,
            updated_closed: false,
            update_rx: None,
            update_progress: None,
            update_cancel: Default::default(),
            update_hidden: false,
            update_started: false,
            #[cfg(test)]
            update_results_paused: false,
            info_shown: None,
            error_detail: None,
            error_expires: None,
            windows: vec![windows::TabWindow::new(0)],
            current: 0,
            drawing: 0,
            main_title: String::new(),
            overlay_drawn_in: None,
            multi_window: true,
            front_clock: 0,
            next_window_key: 0,
            panes: HashMap::new(),
            next_pane: 1,
            sidebar_open: true,
            sidebar_squeezed: false,
            sidebar_forced: false,
            sidebar_width: SIDEBAR_WIDTH,
            focus_sidebar: false,
            focus_quick_connect: false,
            tab_drag: None,
            reopen_offer: Vec::new(),
            reopening: Vec::new(),
            reopen_layout: None,
            restoring: Vec::new(),
            restore_active: 0,
            restore_unlock_asked: false,
            closed_tabs: Vec::new(),
            reopening_closed: None,
            recorded: HashSet::new(),
            quick_connect: String::new(),
            quick_connect_error: None,
            palette: None,
            palette_connections_only: false,
            palette_enter_pending: false,
            about_open: false,
            manager_open: false,
            manager_search: String::new(),
            manager_wants_focus: false,
            manager_tabs_seen: 0,
            manager_pick: 0,
            manager_enter: false,
            manager_tree_base: None,
            new_session: None,
            settings_section: inspector::SettingsSection::Connection,
            settings_wants_focus: false,
            scroll_to_node: None,
            manager_position: None,
            dirty_since: None,
            renderer_info: String::new(),
            frame_stats: FrameStats::from_env(),
            software_rendering: false,
            last_frame_end: Instant::now(),
            inspector: None,
            sheet_open: false,
            sheet_return_focus: None,
            sheet_focus: None,
            sheet_covered: false,
            menu_keys: Default::default(),
            renaming: None,
            paste_confirm: None,
            paste_job: None,
            pending_import: std::collections::VecDeque::new(),
            themes,
            theme_preview: None,
            applied_chrome: None,
            installed_font: None,
            font_missing: false,
            system_fonts: Arc::default(),
            font_scan_started: false,
            dirty: false,
            repaint: None,
            start_open: None,
            selected_node: None,
            closing: Vec::new(),
            pane_menu_picks: Vec::new(),
            close_ask: None,
            menu_waiting: Vec::new(),
            quitting: false,
            last_focus: None,
            tree_row_focused: false,
            last_focused_session: None,
            pending_delete: None,
            tree_asked_by_key: false,
            tree_row_next: None,
            tree_row_due: None,
            pending_theme_removal: None,
            theme_change: None,
            removed_snippet: None,
            snippet_moves: 0,
            renaming_theme: None,
            scheme_focus: None,
            sheet_prompts: Vec::new(),
            pending_connect_all: None,
            marked: Vec::new(),
            mark_range: None,
            copied_rows: None,
            #[cfg(test)]
            revealed: None,
            folder_opens: Default::default(),
            last_download_dir: None,
            bell_sounds: 0,
            word_notices: 0,
            download_pick: None,
            export_pick: None,
            frame_ctx: None,
            #[cfg(test)]
            chosen_export_path_for_test: None,
            import_pick: None,
            #[cfg(test)]
            chosen_import_paths_for_test: None,
            upload_pick: None,
            #[cfg(test)]
            chosen_upload_file_for_test: None,
            #[cfg(test)]
            chosen_download_folder_for_test: None,
            folder_pick: None,
            #[cfg(test)]
            folder_pick_asked: false,
            proposal_edit: None,
            proposal_end_seen: None,
            proposal_scroll_end: false,
            proposal_edit_focus: false,
            chord_decision: None,
            proposal_area: egui::Rect::NOTHING,
            proposal_card_right: 0.0,
            proposal_shown: None,
            approve_hold: agent::APPROVE_HOLD,
            vault,
            agent_view: Arc::default(),
            agent_server: None,
            agent_starting: None,
            unlock: None,
            change_passphrase: None,
            change_passphrase_asked: None,
            delete_login_ask: None,
            unsaved_password_ask: None,
            known_hosts,
            cert_store,
            host_key_list: None,
            host_key_read: None,
            host_key_read_at: None,
            host_key_search: String::new(),
            forget_key_ask: None,
            forgetting: Vec::new(),
            fresh_logins: Vec::new(),
            key_checks: key_check::KeyChecks::default(),
            key_pick: None,
            key_picked: None,
            #[cfg(test)]
            chosen_key_file_for_test: None,
            focus_new_login: None,
            stale_key_passphrases: Vec::new(),
            password_drafts: HashMap::new(),
            secret_focus: None,
        };
        let remembered = remembered::load(&app.location);
        app.restore_remembered(remembered);
        app
    }

    /// Shows the note until it is dismissed, and never again after that.
    pub fn set_winget_note(&mut self, note: Option<String>) {
        self.winget_note =
            note.filter(|note| linecon_config::note_unseen(&self.location, WINGET_NOTE_SEEN, note));
    }

    /// What `--open` asked for: a saved session by name, or an `ssh://`, `telnet://` or
    /// `raw://` link for a host that is not saved. A name that matches nothing says so
    /// instead of being taken for a host.
    pub fn set_start_open(&mut self, what: &str) {
        self.start_open = Some(what.to_string());
    }

    pub fn open_on_start(&mut self, what: &str) {
        fn find(nodes: &[Node], name: &str) -> Option<Id> {
            nodes.iter().find_map(|node| match node {
                Node::Session(s) if s.name == name => Some(s.id),
                Node::Folder(f) => find(&f.children, name),
                Node::Session(_) => None,
            })
        }
        if let Some(id) = find(&self.config.nodes, what) {
            self.open_saved(id);
        } else if !what.contains("://") || !self.quick_connect_to(what) {
            self.error = Some(format!("No saved session named \"{what}\"."));
        }
    }

    /// Saves shortly after a change, so typing in a field is not a disk write per key.
    fn save_after_pause(&mut self, ctx: &egui::Context) {
        if !self.dirty {
            self.dirty_since = None;
            return;
        }
        let since = *self.dirty_since.get_or_insert_with(Instant::now);
        let left = SAVE_PAUSE.saturating_sub(since.elapsed());
        if !left.is_zero() {
            ctx.request_repaint_after(left);
            return;
        }
        self.save_if_needed();
        self.dirty_since = None;
        // Still owed after a failed save. An idle window draws nothing by itself, so it asks
        // for one frame when the next try is due.
        if self.dirty && self.can_save() {
            let retry = self
                .last_failed_save
                .map_or(SAVE_RETRY, |at| SAVE_RETRY.saturating_sub(at.elapsed()));
            ctx.request_repaint_after(retry.max(SAVE_PAUSE));
        }
    }

    /// False for a damaged file (the user may want to repair it) and for a file another
    /// window owns, as saving would erase its changes.
    pub(super) fn can_save(&self) -> bool {
        self.config_error.is_none() && !self.held_elsewhere
    }

    /// Asks again for the settings once the other window may have closed. With `patient`
    /// the lock is asked for a few times, as for a window that is just starting.
    fn retake_lock(&mut self, patient: bool) {
        self.last_lock_try = Instant::now();
        if !self.held_elsewhere {
            return;
        }
        let tries = if patient { LOCK_TRIES } else { 1 };
        let Some(lock) = take_instance_lock(&self.location, tries) else {
            return;
        };
        self._instance_lock = lock;
        // With edits here, nothing is dropped until the person says so.
        if self.dirty {
            self.reload_waiting = true;
        } else {
            self.reload_settings();
        }
    }

    /// The other window may have saved since this one started, so the file is read again.
    /// Edits made here while it could not save are not kept, as keeping them would erase
    /// what the other window saved.
    pub(super) fn reload_settings(&mut self) {
        self.held_elsewhere = false;
        self.reload_waiting = false;
        let had_edits = self.dirty;
        match linecon_config::load(&self.location.config_file()) {
            Ok(config) => {
                self.replace_config(config);
                self.takeover_note = Some(if had_edits {
                    "The other window has closed. Settings were read again from the file, and \
                     changes made here before this were not saved."
                        .to_string()
                } else {
                    "The other window has closed. This window can now save settings.".to_string()
                });
            }
            Err(e) => self.config_error = Some(ConfigProblem::from_error(&e)),
        }
    }

    /// Puts the settings from the file in place of the ones here. Whatever this window added
    /// since took its numbers from its own count, and the file can use the same numbers for
    /// something else. So nothing that points at a session or login by number is carried
    /// over, except a tab whose session goes to the same place in both.
    fn replace_config(&mut self, config: Config) {
        // A window gets here only from being unable to save, when it stores and removes no
        // secrets. So none can finish later and be put down to a login in the new settings.
        debug_assert!(!self.secrets.unsettled());
        let old = std::mem::replace(&mut self.config, config);
        self.dirty = false;
        self.inspector = None;
        let new = &self.config;
        let same = |id: Id| {
            old.session(id)
                .zip(new.session(id))
                .is_some_and(|(a, b)| a.target == b.target)
        };
        for entry in self.panes.values_mut() {
            entry.pane.spec.session_id = entry.pane.spec.session_id.filter(|id| same(*id));
        }
        self.closed_tabs
            .retain(|tab| tab.session_ids().into_iter().all(same));
        self.reopening.retain(|id| same(*id));
        self.last_focused_session = self.last_focused_session.filter(|id| same(*id));
        self.password_drafts.clear();
        self.secret_focus = None;
        self.fresh_logins.clear();
        self.stale_key_passphrases.clear();
        self.imported_passwords = ImportedPasswords::default();
        self.delete_login_ask = None;
        self.unsaved_password_ask = None;
        self.key_pick = None;
        self.key_picked = None;
        self.focus_new_login = None;
        self.pending_delete = None;
        self.pending_connect_all = None;
        self.renaming = None;
        self.selected_node = None;
        self.scroll_to_node = None;
        self.marked.clear();
        self.copied_rows = None;
        if let Some(unlock) = &mut self.unlock {
            unlock.then_open = None;
            unlock.then_save = None;
            unlock.then_forget = None;
        }
    }

    /// Reads the settings file again after the person has repaired it. Edits made while it
    /// could not be read are not kept, as keeping them would replace what is in the file.
    pub(super) fn retry_config(&mut self) {
        match linecon_config::load(&self.location.config_file()) {
            Ok(config) => {
                let had_edits = self.dirty;
                self.replace_config(config);
                self.config_error = None;
                self.takeover_note = Some(if had_edits {
                    "The settings file was read. Changes made before this were not saved."
                        .to_string()
                } else {
                    "The settings file was read.".to_string()
                });
            }
            Err(e) => self.config_error = Some(ConfigProblem::from_error(&e)),
        }
    }

    fn save_if_needed(&mut self) {
        // A damaged file is never overwritten: the user may want to repair it. The same goes
        // for a file another window owns, as saving would erase its changes.
        if !self.dirty || !self.can_save() {
            return;
        }
        // A failed save is tried again, since a full disk or a locked file can clear up.
        if self
            .last_failed_save
            .is_some_and(|at| at.elapsed() < SAVE_RETRY)
        {
            return;
        }
        // Encoding is quick. The write waits for the disk, so it happens on the saver's thread.
        match linecon_config::encode(&self.config) {
            Ok(text) => {
                let repaint = self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}));
                self.saver.send(self.location.config_file(), text, repaint);
                self.dirty = false;
            }
            Err(e) => self.save_failed(e.to_string()),
        }
    }

    fn save_failed(&mut self, error: String) {
        self.last_failed_save = Some(Instant::now());
        self.save_error = Some(error);
        if self.unsaved_since.is_none() {
            let format = time::macros::format_description!("[hour]:[minute]");
            self.unsaved_since = crate::session_log::now().format(&format).ok();
        }
        // Tried again after a pause, with whatever has changed since.
        self.dirty = true;
    }

    /// Takes in how the newest save went.
    fn check_saved(&mut self) {
        self.check_secrets();
        self.check_change_passphrase();
        match self.saver.take_finished() {
            Some(Ok(())) => self.save_recovered(),
            Some(Err(e)) => self.save_failed(e),
            None => {}
        }
    }

    /// Takes in how logs started by hand went, and the logs of tabs that are gone.
    fn check_logs(&mut self) {
        for entry in self.panes.values() {
            match entry.pane.take_log_started() {
                Some(Ok(path)) => self.info = Some(format!("Logging to {}", path.display())),
                Some(Err(e)) => self.error = Some(format!("Could not start the log: {e}")),
                None => {}
            }
        }
        let error = &mut self.error;
        self.closing_logs.retain(|log| {
            let done = log.is_done();
            if let Some(failure) = log.take_late_failure() {
                *error = Some(failure);
            }
            !done
        });
    }

    /// Saves and waits for the disk.
    #[cfg(test)]
    fn save_now(&mut self) {
        self.save_by(Instant::now() + EXIT_WAIT);
    }

    /// Saves and waits for the disk, for when the program is about to stop. A drive that does
    /// not answer does not keep it from stopping.
    fn save_by(&mut self, deadline: Instant) {
        // First, since the settings say which logins have a saved password.
        self.finish_secrets(deadline);
        let deadline = with_a_moment(deadline);
        // A save under way can still fail, and is then tried once more.
        for _ in 0..2 {
            if self.dirty {
                self.save_now_or_retry();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.saver.wait(left) {
                Some(Ok(())) => self.save_recovered(),
                Some(Err(e)) => self.save_failed(e),
                None => {}
            }
            if !self.dirty {
                break;
            }
        }
        if self.saver.in_flight() {
            eprintln!("linecon: quit before the settings were saved");
        }
    }

    /// A save worked. After failures, that is said, so nobody wonders whether it did.
    pub(super) fn save_recovered(&mut self) {
        self.last_failed_save = None;
        self.unsaved_since = None;
        if self.save_error.take().is_some() {
            self.info = Some("Changes saved.".to_string());
        }
    }

    /// Tries a failed save at once, instead of at the next retry.
    pub(super) fn save_now_or_retry(&mut self) {
        self.last_failed_save = None;
        self.save_if_needed();
    }

    /// What went wrong with the save, in plain words where the cause is known.
    pub(super) fn save_failure_reason(&self) -> Option<String> {
        let error = self.save_error.as_ref()?;
        let lower = error.to_lowercase();
        Some(
            if lower.contains("permission denied")
                || lower.contains("read-only")
                || lower.contains("access is denied")
            {
                "the settings file or its folder is read-only"
            } else if lower.contains("no space") || lower.contains("disk full") {
                "the disk is full"
            } else {
                "the settings file could not be written"
            }
            .to_string(),
        )
    }

    /// The path and the system's own words, for a tooltip or a detail line.
    pub(super) fn save_failure_detail(&self) -> String {
        let error = self.save_error.clone().unwrap_or_default();
        let file = self.location.config_file();
        let prefix = format!("{}: ", file.display());
        let text = error.strip_prefix(&prefix).unwrap_or(&error);
        format!("{}: {text}", file.display())
    }

    /// Changes not yet on disk, for the "Saving…" note.
    fn saving(&self) -> bool {
        self.dirty || self.saver.in_flight()
    }

    fn focused_pane(&self) -> Option<PaneId> {
        self.current_tab().map(|t| t.focused)
    }

    /// Makes `name` the global theme and says so, and says when the session in front keeps
    /// another theme, so a command that changes nothing on screen does not look broken.
    fn set_global_theme(&mut self, name: String) {
        let note = self.global_theme_note(&name);
        self.config.settings.theme = Some(name);
        self.dirty = true;
        self.info = Some(note);
        self.error = None;
    }

    /// Gives one saved session its own theme and says so.
    fn set_session_theme(&mut self, id: Id, name: String) {
        let Some(o) = self.config.overrides_mut(id) else {
            return;
        };
        o.theme = Some(name.clone());
        self.dirty = true;
        let session = self
            .panes
            .values()
            .find(|e| e.pane.spec.session_id == Some(id))
            .map(|e| e.pane.spec.name.clone())
            .unwrap_or_else(|| "The session".into());
        self.info = Some(format!("{session} now uses the theme {name}."));
        self.error = None;
    }

    /// The notice for making `name` the global theme: `Global theme is now Nord.`, and where
    /// the focused session's own theme comes from when it differs.
    fn global_theme_note(&self, name: &str) -> String {
        let focused = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .and_then(|e| {
                let id = e.pane.spec.session_id?;
                let r = self.config.resolve(id)?;
                Some((e.pane.spec.name.clone(), r.theme.value, r.theme.source))
            });
        global_theme_notice(
            name,
            focused
                .as_ref()
                .map(|(session, theme, source)| (session.as_str(), theme.as_str(), source)),
        )
    }

    fn theme_named(&self, name: &str) -> Theme {
        self.themes
            .iter()
            .find(|t| t.name == name)
            .cloned()
            .unwrap_or_else(|| self.themes[0].clone())
    }

    /// The theme for a pane, following live edits to its saved session.
    fn pane_theme(&self, pane: &Pane) -> Theme {
        let name = pane
            .spec
            .session_id
            .and_then(|id| self.config.resolve(id))
            .map(|r| r.theme.value)
            .unwrap_or_else(|| self.config.resolve_root().theme.value);
        self.theme_named(self.theme_preview.as_deref().unwrap_or(&name))
    }

    fn chrome_theme(&self) -> Theme {
        let current = match self.focused_pane().and_then(|id| self.panes.get(&id)) {
            Some(entry) => self.pane_theme(&entry.pane),
            None => self.theme_named(
                self.theme_preview
                    .as_deref()
                    .unwrap_or(&self.config.resolve_root().theme.value),
            ),
        };
        match self.config.appearance {
            Appearance::Auto => current,
            Appearance::Dark if !current.light => current,
            Appearance::Light if current.light => current,
            Appearance::Dark => self.theme_named("One Dark"),
            Appearance::Light => self.theme_named("Catppuccin Latte"),
        }
    }

    /// Where logs go when a session does not say: its folder setting, or next to the config.
    fn log_folder(&self) -> std::path::PathBuf {
        let r = self
            .focused_pane()
            .and_then(|id| self.panes.get(&id))
            .and_then(|e| e.pane.spec.log.as_ref().map(|l| l.dir.clone()));
        r.unwrap_or_else(|| {
            let root = self.config.resolve_root();
            if root.log_dir.value.is_empty() {
                self.location.logs_dir()
            } else {
                root.log_dir.value.into()
            }
        })
    }

    /// Opens the system's folder chooser for the log folder of `target`. It runs on its own
    /// thread so the window keeps drawing; `take_picked_log_folder` collects the answer.
    fn browse_log_folder(
        &mut self,
        ctx: &egui::Context,
        target: InspectTarget,
        resolved: &linecon_config::Resolved,
    ) {
        if self.folder_pick.is_some() {
            return;
        }
        #[cfg(test)]
        {
            let _ = (ctx, resolved);
            self.folder_pick_asked = true;
            let _ = target;
        }
        #[cfg(not(test))]
        {
            let start = if resolved.log_dir.value.is_empty() {
                self.location.logs_dir()
            } else {
                resolved.log_dir.value.clone().into()
            };
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let mut dialog = rfd::FileDialog::new().set_title("Log folder");
                if start.is_dir() {
                    dialog = dialog.set_directory(&start);
                }
                if let Some(path) = dialog.pick_folder() {
                    let _ = tx.send(path);
                }
                ctx.request_repaint();
            });
            self.folder_pick = Some((target, rx));
        }
    }

    /// Stores the folder the chooser returned, if it has returned one. Called every frame,
    /// since the settings can close before the chooser does.
    fn take_picked_log_folder(&mut self, ctx: &egui::Context) {
        let Some((target, rx)) = &self.folder_pick else {
            return;
        };
        let target = *target;
        match rx.try_recv() {
            Ok(path) => {
                self.folder_pick = None;
                self.set_log_dir(target, path.display().to_string());
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.folder_pick = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
    }

    /// Sets the log folder of the root settings or of one session or folder.
    fn set_log_dir(&mut self, target: InspectTarget, dir: String) {
        let o = match target {
            InspectTarget::Root => Some(&mut self.config.settings),
            InspectTarget::Node(id) => self.config.overrides_mut(id),
        };
        if let Some(o) = o {
            o.log_dir = Some(dir);
            self.dirty = true;
        }
    }

    /// Opens the folder of a file with the file selected where the system can do that.
    fn reveal_selecting(&mut self, file: &std::path::Path) {
        #[cfg(test)]
        {
            self.revealed = Some(file.to_path_buf());
        }
        #[cfg(not(test))]
        {
            let started = if cfg!(windows) {
                let program = linecon_config::system_tool::windows_program("explorer", false);
                let mut arg = std::ffi::OsString::from("/select,");
                arg.push(file);
                std::process::Command::new(program).arg(arg).spawn()
            } else if cfg!(target_os = "macos") {
                std::process::Command::new("open")
                    .arg("-R")
                    .arg(file)
                    .spawn()
            } else {
                // xdg-open cannot select a file, so the folder opens.
                let dir = file.parent().unwrap_or(file).to_path_buf();
                return self.reveal(&dir);
            };
            if let Err(e) = started {
                self.error = Some(format!("Could not open {}: {e}", file.display()));
            }
        }
    }

    /// Opens a file or folder with whatever the system opens it with.
    fn reveal(&mut self, path: &std::path::Path) {
        #[cfg(test)]
        {
            self.revealed = Some(path.to_path_buf());
        }
        #[cfg(not(test))]
        {
            let program = if cfg!(windows) {
                linecon_config::system_tool::windows_program("explorer", false)
            } else if cfg!(target_os = "macos") {
                "open".to_string()
            } else {
                "xdg-open".to_string()
            };
            let started = std::process::Command::new(program)
                .arg(path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            if let Err(e) = started {
                self.error = Some(format!("Could not open {}: {e}", path.display()));
            }
        }
    }

    fn toggle_logging(&mut self) {
        let Some(entry) = self.focused_pane().and_then(|id| self.panes.get(&id)) else {
            self.info = Some("Open a session first.".to_string());
            return;
        };
        if entry.pane.is_log_active() {
            entry.pane.stop_log();
            self.info = Some("Stopped logging this pane.".to_string());
            return;
        }
        if let Err(e) = entry.pane.start_log() {
            self.error = Some(format!("Could not start the log: {e}"));
        }
    }

    fn spec_for(&self, name: &str, id: Option<Id>, target: &Target, user: &str) -> PaneSpec {
        let resolved = id
            .and_then(|id| self.config.resolve(id))
            .unwrap_or_else(|| self.config.resolve_root());
        let settings = resolved.engine_settings_for(&self.config, target, user);
        self.spec_resolved(name, id, &resolved, settings, user)
    }

    /// A quick connection opened again with the engine settings it had, which already say
    /// where it goes and as whom.
    fn spec_with_settings(&self, name: &str, settings: Settings) -> PaneSpec {
        let resolved = self.config.resolve_root();
        let user = settings.get("UserName").unwrap_or_default().to_string();
        self.spec_resolved(name, None, &resolved, settings, &user)
    }

    fn spec_resolved(
        &self,
        name: &str,
        id: Option<Id>,
        resolved: &Resolved,
        settings: Settings,
        user: &str,
    ) -> PaneSpec {
        let mut spec = self.spec_from(name, id, resolved, settings);
        // A saved password belongs to its username, not whoever was typed.
        let other_user = resolved
            .identity(&self.config)
            .is_some_and(|i| !user.is_empty() && i.username != user);
        if other_user {
            spec.password = None;
        }
        spec
    }

    fn spec_from(&self, name: &str, id: Option<Id>, r: &Resolved, settings: Settings) -> PaneSpec {
        let dir = if r.log_dir.value.is_empty() {
            self.location.logs_dir()
        } else {
            r.log_dir.value.clone().into()
        };
        let folder = id
            .and_then(|id| self.config.ancestors(id))
            .map(|path| {
                path.iter()
                    .map(|f| f.name.as_str())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .unwrap_or_default();
        let field = |key: &str| settings.get(key).unwrap_or_default().to_string();
        let host = match settings.get("SerialLine") {
            Some(line) => line.to_string(),
            None => field("HostName"),
        };
        let log = crate::session_log::LogOptions {
            dir,
            name: r.log_name.value.clone(),
            append: r.log_append.value,
            raw: r.log_raw.value,
            line_prefix: r.log_line_prefix.value.clone(),
            on_connect: r.log_on_connect.value.clone(),
            on_disconnect: r.log_on_disconnect.value.clone(),
            rotate: r.log_rotate.value,
            max_mb: r.log_max_mb.value,
            fields: crate::session_log::LogFields {
                session: name.to_string(),
                host,
                port: field("PortNumber"),
                user: field("UserName"),
                folder,
            },
        };
        let telnet_login = (matches!(settings.get("Protocol"), Some("telnet" | "telnets"))
            && r.telnet_auto_login.value
            && r.jump_host.value.is_empty())
        .then(|| {
            let split = |list: &[String]| -> Vec<String> {
                list.iter()
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            };
            crate::telnet_login::TelnetLogin {
                user: r
                    .identity(&self.config)
                    .map(|i| i.username.clone())
                    .unwrap_or_default(),
                user_prompts: split(&r.telnet_user_prompts.value),
                password_prompts: split(&r.telnet_password_prompts.value),
                timeout: Duration::from_secs(u64::from(r.telnet_login_timeout_secs.value)),
            }
        });
        PaneSpec {
            cert_store: Some(self.cert_store.clone()),
            telnet_login,
            name: name.to_string(),
            session_id: id,
            settings,
            policy: r.algorithm_policy(),
            log: Some(log),
            log_at_start: r.logging.value,
            scrollback: r.scrollback_lines.value as usize,
            encoding: r.encoding.value,
            copy_on_select: r.copy_on_select.value,
            auto_reconnect: r.auto_reconnect.value,
            accept_weak: r.legacy_algorithms.value,
            // Without the file every host looks new, a changed one too, so none is trusted unasked.
            trust_new_host_keys: self.config.trust_new_host_keys && self.known_hosts.is_some(),
            // The login is marked once its secret is stored. Until then it is still being saved.
            password: r
                .identity(&self.config)
                .filter(|i| i.has_password || self.secrets.saving(&i.secret_key()))
                .map(|identity| self.secret_lookup(identity.secret_key())),
            key_passphrase: r
                .identity(&self.config)
                .filter(|i| {
                    let key = i.key_passphrase_secret_key();
                    i.uses_saved_key_passphrase()
                        || (!i.key_file.is_empty() && self.secrets.saving(&key))
                })
                .map(|identity| self.secret_lookup(identity.key_passphrase_secret_key())),
        }
    }

    fn add_pane(&mut self, pane: Pane) -> PaneId {
        let id = self.next_pane;
        self.next_pane += 1;
        let seen_fed = pane.shared.core.lock().unwrap().fed;
        let entry = PaneEntry {
            pane,
            watch_checked: None,
            seen_fed,
            search: Search::default(),
            anchor: None,
            broadcast: false,
            answers: Vec::new(),
            sftp: None,
            agent: Access::None,
            agent_was_live: false,
            quick: false,
            typed: None,
            remember_login: false,
            ticked_for: Refusal::None,
            pending_login: None,
            remember_key: false,
            stale_key_ticked: false,
            pending_key_passphrase: None,
            bell_flash: None,
            bell_last: None,
            notify_last: None,
            notify_system: false,
            bell_unseen: false,
        };
        self.panes.insert(id, entry);
        id
    }

    fn open_in_new_tab(&mut self, spec: PaneSpec) {
        let repaint = self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}));
        let id = self.add_pane(Pane::new(spec, repaint));
        self.tabs_mut().push(Tab {
            layout: Layout::Leaf(id),
            focused: id,
            zoomed: None,
        });
        self.set_active_tab(self.tabs().len() - 1);
        self.claim_keyboard = Some(id);
        self.claim_fresh = true;
    }

    /// Why the vault must be open before this session connects, and what Skip does: only
    /// when it is locked and the session would use something saved in it.
    fn vault_wanted_for(&self, id: Id) -> Option<(String, &'static str)> {
        // A saved password needs the vault open first; asking now beats failing
        // over to a password prompt the user thought they had dealt with.
        // Only a connection that can use the password is worth asking for: serial never
        // does, Telnet through a jump host or with its automatic sign-in on, and Raw only
        // through a jump host.
        // A saved key passphrase likewise, for SSH straight to the device: it is never
        // used through a jump host.
        let (needs_password, needs_key) = self
            .config
            .resolve(id)
            .zip(self.config.session(id))
            .map(|(r, s)| {
                let uses_password = match s.target.protocol {
                    Protocol::Ssh => true,
                    Protocol::Telnet | Protocol::Telnets => {
                        !r.jump_host.value.is_empty() || r.telnet_auto_login.value
                    }
                    Protocol::Raw => !r.jump_host.value.is_empty(),
                    Protocol::Serial => false,
                };
                let uses_key = s.target.protocol == Protocol::Ssh && r.jump_host.value.is_empty();
                let login = r.identity(&self.config);
                (
                    uses_password && login.is_some_and(|i| i.has_password),
                    uses_key
                        && login.is_some_and(|i| i.has_key_passphrase && !i.key_file.is_empty()),
                )
            })
            .unwrap_or_default();
        if !(needs_password || needs_key) || !self.vault.lock().unwrap().is_locked() {
            return None;
        }
        let name = self
            .config
            .session(id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let (why, skip) = if needs_password {
            (
                format!("{name} signs in with a saved password, and saved passwords are locked."),
                "Skip opens the session and asks for the password there.",
            )
        } else {
            (
                format!("{name} uses a saved key passphrase, and saved passwords are locked."),
                "Skip opens the session and asks for the key passphrase there.",
            )
        };
        Some((why, skip))
    }

    fn open_saved(&mut self, id: Id) {
        // A password waiting for the unlock is stored first, so this connection has it.
        if let Some(unlock) = self.unlock.as_mut().filter(|u| u.then_save.is_some()) {
            unlock.then_open = Some(id);
            return;
        }
        if let Some((why, skip)) = self.vault_wanted_for(id) {
            self.unlock = Some(Unlock {
                then_open: Some(id),
                ..Unlock::because(why, skip)
            });
            return;
        }
        if let Some(session) = self.config.session(id).cloned() {
            let spec = self.spec_for(&session.name, Some(id), &session.target, "");
            self.open_in_new_tab(spec);
        }
    }

    fn split_focused(&mut self, vertical: bool) {
        if let Some(new) = self.split_tab(self.active_tab(), vertical) {
            // Like a new tab, the new pane gets the keyboard from whatever had it.
            self.claim_keyboard = Some(new);
            self.claim_fresh = true;
        }
    }

    /// Splits the focused pane of tab `index`, which need not be the one in front.
    fn split_tab(&mut self, index: usize, vertical: bool) -> Option<PaneId> {
        let focused = self.tabs().get(index).map(|t| t.focused)?;
        let spec = self.panes.get(&focused).map(|e| e.pane.spec.clone())?;
        let repaint = self.repaint.clone().unwrap_or_else(|| Arc::new(|| {}));
        let new = self.add_pane(Pane::new(spec, repaint));
        let tab = &mut self.tabs_mut()[index];
        tab.layout.split(focused, new, vertical);
        tab.focused = new;
        tab.zoomed = None;
        Some(new)
    }

    /// Opens the session of tab `index` again in a new tab.
    fn duplicate_tab(&mut self, index: usize) {
        let spec = self
            .tabs()
            .get(index)
            .and_then(|t| self.panes.get(&t.focused))
            .map(|e| e.pane.spec.clone());
        if let Some(spec) = spec {
            self.open_in_new_tab(spec);
        }
    }

    fn close_pane(&mut self, id: PaneId) {
        self.remember_closed_tab_of(id);
        self.recorded.remove(&id);
        if let Some(entry) = self.panes.remove(&id) {
            self.closing_logs.push(entry.pane.log_writer().clone());
        }
        if self.claim_keyboard == Some(id) {
            self.claim_keyboard = None;
        }
        let mut empty = None;
        for (w, window) in self.windows.iter_mut().enumerate() {
            for (index, tab) in window.tabs.iter_mut().enumerate() {
                let mut panes = Vec::new();
                tab.layout.panes(&mut panes);
                if panes.contains(&id) {
                    let heir = tab.layout.heir(id);
                    if !tab.layout.remove(id) {
                        empty = Some((w, index));
                    } else if tab.focused == id {
                        tab.focused = heir.expect("a pane left in the split");
                    }
                }
            }
        }
        if let Some((w, index)) = empty {
            let window = &mut self.windows[w];
            window.tabs.remove(index);
            // Stay on the same tab, since typing goes wherever this points.
            if index < window.active_tab {
                window.active_tab -= 1;
            }
            window.active_tab = window.active_tab.min(window.tabs.len().saturating_sub(1));
        }
    }

    /// Keeps tabs and panes consistent, whatever happened. A tab pointing at a pane
    /// that no longer exists would be blank and impossible to close.
    fn repair_tabs(&mut self) {
        let panes = &self.panes;
        for window in &mut self.windows {
            window.tabs.retain_mut(|tab| {
                let mut ids = Vec::new();
                tab.layout.panes(&mut ids);
                for id in ids.iter().filter(|id| !panes.contains_key(id)) {
                    if !tab.layout.remove(*id) {
                        return false;
                    }
                }
                let mut left = Vec::new();
                tab.layout.panes(&mut left);
                if !left.contains(&tab.focused) {
                    tab.focused = left[0];
                }
                true
            });
            window.active_tab = window.active_tab.min(window.tabs.len().saturating_sub(1));
        }
    }

    /// Runs what was picked from a pane's right-click menu, on that pane.
    fn run_pane_menu_picks(&mut self, ctx: &egui::Context) {
        for (window, pane, command) in std::mem::take(&mut self.pane_menu_picks) {
            let Some(tab) = self.windows.get_mut(window).and_then(|w| {
                let active = w.active_tab;
                w.tabs.get_mut(active)
            }) else {
                continue;
            };
            let mut ids = Vec::new();
            tab.layout.panes(&mut ids);
            if !ids.contains(&pane) {
                continue;
            }
            tab.focused = pane;
            self.current = window;
            self.run_command(ctx, command);
        }
    }

    fn run_command(&mut self, ctx: &egui::Context, command: Command) {
        let focused = self.focused_pane();
        match command {
            Command::SplitRight => self.split_focused(false),
            Command::SplitDown => self.split_focused(true),
            Command::ClosePane => {
                if let Some(id) = focused {
                    self.ask_to_close(ctx, CloseAsk::Pane(id));
                }
            }
            Command::MovePaneToNewTab => {
                if let Some(id) = focused {
                    self.break_pane(id);
                }
            }
            Command::NextTab => {
                if !self.tabs().is_empty() {
                    self.set_active_tab((self.active_tab() + 1) % self.tabs().len());
                }
            }
            Command::PreviousTab => {
                let count = self.tabs().len();
                if count > 0 {
                    self.set_active_tab((self.active_tab() + count - 1) % count);
                }
            }
            Command::MoveTabLeft => {
                if self.active_tab() > 0 && self.active_tab() < self.tabs().len() {
                    self.move_tab(self.active_tab(), self.active_tab() - 1);
                }
            }
            Command::MoveTabRight => {
                if self.active_tab() + 1 < self.tabs().len() {
                    self.move_tab(self.active_tab(), self.active_tab() + 1);
                }
            }
            Command::MoveTabToNewWindow => {
                self.tear_off(self.current, self.active_tab(), None);
            }
            Command::MoveTabToWindow(key) => {
                if let Some(dst) = self.windows.iter().position(|w| w.key == key) {
                    let slot = self.windows[dst].tabs.len();
                    self.move_tab_to_window(self.current, self.active_tab(), dst, slot);
                }
            }
            // There is nothing to toggle when the session manager replaces it.
            Command::ToggleSidebar => {
                if !self.config.use_session_manager {
                    if self.sidebar_showing() {
                        self.hide_sidebar();
                    } else {
                        self.show_sidebar();
                    }
                }
            }
            Command::FocusSidebar => {
                if !self.config.use_session_manager {
                    self.show_sidebar();
                    self.focus_sidebar = true;
                }
            }
            Command::BiggerText | Command::SmallerText | Command::ResetTextSize => {
                self.change_text_size(&command);
            }
            Command::CheckForUpdates => self.start_update_check(true),
            Command::AnswerUpdate(index) => {
                if let Some((_, choice, _)) = self.update_choices().into_iter().nth(index) {
                    self.run_update_choice(ctx, choice);
                }
            }
            Command::ToggleUpdateChecks => {
                let on = self.config.update_checks != Some(true);
                self.config.update_checks = Some(on);
                self.dirty = true;
                self.info = Some(if on {
                    "linecon0 will look for updates when it starts.".to_string()
                } else {
                    "linecon0 will no longer look for updates by itself.".to_string()
                });
            }
            Command::ToggleBroadcast => {
                if let Some(entry) = focused.and_then(|id| self.panes.get_mut(&id)) {
                    entry.broadcast = !entry.broadcast;
                }
            }
            Command::BroadcastAll => {
                let all_on = self.panes.values().all(|e| e.broadcast);
                for entry in self.panes.values_mut() {
                    entry.broadcast = !all_on;
                }
            }
            Command::SendBreak => {
                if let Some(entry) = focused.and_then(|id| self.panes.get(&id)) {
                    entry.pane.send_break();
                }
            }
            Command::ClearScrollback | Command::ClearScreenAndScrollback => {
                if let Some(entry) = focused.and_then(|id| self.panes.get(&id)) {
                    let screen = matches!(command, Command::ClearScreenAndScrollback);
                    entry.pane.shared.core.lock().unwrap().clear(screen);
                }
            }
            Command::ResetTerminal => {
                if let Some(entry) = focused.and_then(|id| self.panes.get(&id)) {
                    entry.pane.shared.core.lock().unwrap().reset();
                }
            }
            Command::Reconnect => {
                if let Some(entry) = focused.and_then(|id| self.panes.get_mut(&id)) {
                    entry.pane.connect();
                }
            }
            Command::Disconnect => {
                if let Some(entry) = focused.and_then(|id| self.panes.get_mut(&id)) {
                    entry.pane.disconnect();
                }
            }
            Command::Search => {
                if let Some(entry) = focused.and_then(|id| self.panes.get_mut(&id)) {
                    // Open already: the keyboard goes to the box with its text selected,
                    // as in a browser. Esc and the close button are what close it.
                    entry.search.open = true;
                    let field = panes::search_field_id(focused.unwrap());
                    let len = entry.search.query.chars().count();
                    let mut state =
                        egui::text_edit::TextEditState::load(ctx, field).unwrap_or_default();
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(len),
                        )));
                    state.store(ctx, field);
                    ctx.memory_mut(|m| m.request_focus(field));
                }
            }
            Command::GlobalSettings => self.inspector = Some(InspectTarget::Root),
            Command::ChangePassphrase => self.ask_to_change_passphrase(),
            Command::DecryptImported => self.ask_for_imported_passphrase_again(),
            Command::SetTheme(name) => self.set_global_theme(name),
            Command::SetSessionTheme(id, name) => self.set_session_theme(id, name),
            Command::SetAppearance(appearance) => {
                self.config.appearance = appearance;
                self.dirty = true;
            }
            Command::Open(id) => self.open_saved(id),
            Command::QuickConnect(text) => {
                self.quick_connect_to(&text);
            }
            // Each of these three closes what it opened, from the menu or the keyboard.
            Command::FindConnection => {
                if self.palette.is_some() && self.palette_connections_only {
                    self.palette = None;
                } else {
                    self.open_connection_finder();
                }
            }
            Command::NewTab => {
                if self.picking_new_tab() {
                    self.palette = None;
                    self.set_picking_new_tab(false);
                } else {
                    self.open_new_tab_picker();
                }
            }
            Command::ReopenLastSessions => self.reopen_last_sessions(),
            Command::ReopenClosedTab => self.reopen_closed_tab(),
            Command::OpenPalette => {
                self.palette = if self.palette.is_some() && !self.palette_connections_only {
                    None
                } else {
                    Some((String::new(), 0))
                };
                self.palette_connections_only = false;
            }
            Command::ZoomPane => {
                if let Some(tab) = self.current_tab_mut() {
                    let mut panes = Vec::new();
                    tab.layout.panes(&mut panes);
                    tab.zoomed = match tab.zoom() {
                        Some(_) => None,
                        None if panes.len() > 1 => Some(tab.focused),
                        None => None,
                    };
                }
            }
            Command::FocusPane(direction) => {
                if let Some(tab) = self.current_tab_mut() {
                    if let Some(next) = tab.layout.neighbour(tab.focused, direction) {
                        tab.focused = next;
                        tab.zoomed = None;
                    }
                }
            }
            Command::MakePanesEqual => {
                if let Some(tab) = self.current_tab_mut() {
                    tab.layout.make_equal();
                }
            }
            Command::MoveDivider(direction) => {
                if let Some(tab) = self.current_tab_mut() {
                    let (vertical, delta) = match direction {
                        Direction::Left => (false, -DIVIDER_STEP),
                        Direction::Right => (false, DIVIDER_STEP),
                        Direction::Up => (true, -DIVIDER_STEP),
                        Direction::Down => (true, DIVIDER_STEP),
                    };
                    tab.layout.move_divider(tab.focused, vertical, delta);
                }
            }
            Command::NextPane => self.step_pane(true),
            Command::PreviousPane => self.step_pane(false),
            Command::Copy => {
                if let Some(entry) = focused.and_then(|id| self.panes.get(&id)) {
                    terminal_view::copy_selection(ctx, &entry.pane);
                }
            }
            Command::SelectAll => {
                if let Some(entry) = focused.and_then(|id| self.panes.get(&id)) {
                    terminal_view::select_all(&entry.pane);
                }
            }
            Command::Paste => {
                terminal_view::request_paste(ctx);
            }
            Command::OpenUrl(url) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            Command::About => self.about_open = true,
            Command::LockPasswords => {
                self.vault.lock().unwrap().lock();
                self.info = Some("Saved passwords are locked.".to_string());
            }
            Command::SessionManager if self.manager_open => self.close_manager(ctx),
            Command::SessionManager => self.manager_open = true,
            Command::ToggleSessionManagerPreference => {
                let window = !self.config.use_session_manager;
                self.set_sessions_in_window(window);
            }
            Command::ShowSessionsInSidebar => self.set_sessions_in_window(false),
            Command::ShowSessionsInWindow => self.set_sessions_in_window(true),
            Command::Quit => self.ask_to_close(ctx, CloseAsk::Quit),

            Command::RunSnippet(text) => self.run_snippet(&text),
            Command::ToggleFiles => self.toggle_files(),
            Command::FocusFiles => self.focus_files(),
            Command::SessionSettings => {
                // An open sheet stays as it is, and another dialog keeps the keyboard.
                if self.inspector.is_some()
                    || self.new_session.is_some()
                    || self.pending_delete.is_some()
                {
                    return;
                }
                let scope = self.snippet_scope();
                self.inspector = Some(scope.map_or(InspectTarget::Root, InspectTarget::Node));
                self.settings_wants_focus = true;
            }
            Command::ExportSnippets => self.export_snippets(),
            Command::ExportSessions { with_logins } => self.export_sessions(None, with_logins),
            Command::ToggleLogging => self.toggle_logging(),
            Command::OpenLogFolder => {
                let dir = self.log_folder();
                self.open_folder(dir);
            }
            Command::OpenCurrentLog => {
                match focused
                    .and_then(|id| self.panes.get(&id))
                    .and_then(|e| e.pane.log_file())
                {
                    Some(path) => self.reveal(&path),
                    None => self.info = Some("This pane has no log yet.".to_string()),
                }
            }
            Command::ShowAgentLog => self.show_agent_log(),
            Command::ToggleAgentServer => {
                self.config.mcp_enabled = !self.config.mcp_enabled;
                self.dirty = true;
            }
            Command::SetAgentAccess(access) => {
                if let Some(entry) = focused.and_then(|id| self.panes.get_mut(&id)) {
                    entry.agent = access;
                }
            }
            Command::ImportFiles => self.ask_import_paths(),
            Command::ImportSshConfig => {
                let path =
                    directories::BaseDirs::new().map(|d| d.home_dir().join(".ssh").join("config"));
                match path {
                    Some(path) => {
                        let says = format!("Reading {}\u{2026}", path.display());
                        self.start_file_job(Some(says), move || {
                            file_jobs::Done::SshConfig(file_jobs::read_ssh_config(&path))
                        });
                    }
                    None => self.error = Some("no home directory".to_string()),
                }
            }
            #[cfg(windows)]
            Command::ImportRegistry { kitty } => {
                match linecon_config::import::read_windows_registry(kitty) {
                    Ok(result) => self.finish_import(result),
                    Err(e) => self.error = Some(e),
                }
            }
        }
    }

    /// An import error stays long enough to read, then goes, unless something replaced it.
    fn expire_error(&mut self, ctx: &egui::Context) {
        const SHOWN_FOR: Duration = Duration::from_secs(30);
        // A question about another file of the same import covers it: its time starts after.
        if !self.pending_import.is_empty() {
            if let Some((_, since)) = &mut self.error_expires {
                *since = Instant::now();
            }
        }
        let Some((message, since)) = &self.error_expires else {
            return;
        };
        if self.error.as_ref() != Some(message) {
            self.error_expires = None;
            return;
        }
        let shown = since.elapsed();
        if shown >= SHOWN_FOR {
            self.error = None;
            self.error_detail = None;
            self.error_expires = None;
        } else {
            ctx.request_repaint_after(SHOWN_FOR - shown);
        }
    }

    /// Status messages say what just happened, then get out of the way.
    fn expire_info(&mut self, ctx: &egui::Context) {
        const SHOWN_FOR: Duration = Duration::from_secs(8);
        match (&self.info, &self.info_shown) {
            (None, _) => self.info_shown = None,
            (Some(now), Some((shown, since))) if now == shown => {
                if since.elapsed() >= SHOWN_FOR {
                    self.info = None;
                    self.info_shown = None;
                }
            }
            (Some(now), _) => {
                self.info_shown = Some((now.clone(), Instant::now()));
                ctx.request_repaint_after(SHOWN_FOR);
            }
        }
    }

    /// Moving to a field selects what is in it, so typing replaces it.
    fn select_all_on_focus(&mut self, ctx: &egui::Context) {
        let focused = ctx.memory(|m| m.focused());
        if focused != self.last_focus {
            self.last_focus = focused;
            if let Some(id) = focused {
                if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
                    state.cursor.set_char_range(Some(CCursorRange::two(
                        CCursor::new(0),
                        CCursor::new(usize::MAX / 2),
                    )));
                    egui::TextEdit::store_state(ctx, id, state);
                }
            }
        }
    }

    fn run_snippet(&mut self, text: &str) {
        let Some(focused) = self.focused_pane() else {
            return;
        };
        let mut bytes = text
            .trim_end_matches(['\r', '\n'])
            .replace("\r\n", "\r")
            .replace('\n', "\r");
        bytes.push('\r');
        if let Some(entry) = self.panes.get(&focused) {
            if matches!(entry.pane.status(), crate::pane::Status::Closed { .. }) {
                self.info = Some(format!(
                    "{} is disconnected. The snippet was not sent to it.",
                    entry.pane.spec.name
                ));
            }
        }
        let broadcasting = self.panes.get(&focused).is_some_and(|e| e.broadcast);
        for (id, entry) in &self.panes {
            if *id == focused || (broadcasting && overlays::takes_broadcast(focused, *id, entry)) {
                entry.pane.send(bytes.as_bytes());
            }
        }
    }

    /// Bigger, smaller or the saved size, for the window in front, for this run only. The saved
    /// size is untouched.
    fn change_text_size(&mut self, command: &Command) {
        let Some(id) = self.focused_pane() else {
            return;
        };
        let base = self
            .panes
            .get(&id)
            .and_then(|e| e.pane.spec.session_id)
            .and_then(|s| self.config.resolve(s))
            .unwrap_or_else(|| self.config.resolve_root())
            .font_size
            .value as i16;
        let Some(window) = self.windows.get_mut(self.current) else {
            return;
        };
        let delta = match command {
            Command::BiggerText => window.text_delta + 1,
            Command::SmallerText => window.text_delta - 1,
            _ => 0,
        };
        let size = (base + delta).clamp(MIN_TEXT as i16, MAX_TEXT as i16);
        window.text_delta = size - base;
        self.info = Some(format!("{size} pt"));
    }

    /// Ctrl+wheel (Command+wheel on macOS) over a pane, and the plain = key beside the plus
    /// sign, which is how the shortcut is typed on most keyboards.
    fn handle_text_size_input(&mut self, ctx: &egui::Context) {
        let mods = if cfg!(target_os = "macos") {
            Modifiers::MAC_CMD
        } else {
            Modifiers::CTRL | Modifiers::SHIFT
        };
        if ctx.input_mut(|i| i.consume_key(mods, Key::Equals)) {
            self.run_command(ctx, Command::BiggerText);
        }
        let (wheel, pos) = ctx.input(|i| {
            (
                i.events
                    .iter()
                    .map(|e| match e {
                        egui::Event::MouseWheel {
                            delta, modifiers, ..
                        } if modifiers.command => delta.y,
                        _ => 0.0,
                    })
                    .sum::<f32>(),
                i.pointer.hover_pos(),
            )
        });
        let over_pane = pos.is_some_and(|p| {
            self.windows
                .get(self.current)
                .is_some_and(|w| w.panes.iter().any(|(_, r)| r.contains(p)))
        });
        // A touchpad swipe sends many small events: they add up, and one step is taken
        // for each 8 points, at most one a frame.
        if over_pane {
            let key = egui::Id::NULL.with("text-wheel");
            let total = ctx.data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0) + wheel;
            if total.abs() < 8.0 {
                ctx.data_mut(|d| d.insert_temp(key, total));
                return;
            }
            ctx.data_mut(|d| d.insert_temp(key, 0.0f32));
            let wheel = total;
            self.run_command(
                ctx,
                if wheel > 0.0 {
                    Command::BiggerText
                } else {
                    Command::SmallerText
                },
            );
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        self.take_decision_chords(ctx);
        if self.new_session.is_some()
            || self.pending_delete.is_some()
            || self.pending_connect_all.is_some()
            || !self.pending_import.is_empty()
            || self.close_ask.is_some()
            || self.unsaved.is_some()
        {
            return;
        }
        self.handle_text_size_input(ctx);
        let pressed = |key: Key, mods: Modifiers| ctx.input_mut(|i| i.consume_key(mods, key));
        let mut entries: Vec<_> = self
            .menu_columns()
            .into_iter()
            .flat_map(|(_, e)| e)
            .flatten()
            .filter(|entry| entry.shortcut.is_some())
            .collect();
        // egui lets a chord match a press with more Shift or Alt held than it names, so
        // the chord naming more goes first: Ctrl+Shift+Alt+T is not taken as Ctrl+Shift+T.
        entries.sort_by_key(|entry| {
            let mods = entry.shortcut.map(|c| c.modifiers()).unwrap_or_default();
            std::cmp::Reverse(u8::from(mods.shift) + u8::from(mods.alt))
        });
        for entry in entries {
            let Some(chord) = entry.shortcut else {
                continue;
            };
            let Some(key) = chord.key() else { continue };
            // A held key repeats. One break is what is wanted, since a stream of them
            // during a boot drops the device into its monitor.
            let fresh = !matches!(entry.command, Command::SendBreak)
                || ctx.input(|i| menus::has_fresh_press(&i.events, key));
            if pressed(key, chord.modifiers()) && fresh {
                self.run_command(ctx, entry.command);
            }
        }
        // The menu names one key for each direction.
        for (key, direction) in [
            (Key::ArrowDown, Direction::Down),
            (Key::ArrowUp, Direction::Up),
        ] {
            if pressed(key, Modifiers::ALT | Modifiers::SHIFT) {
                self.run_command(ctx, Command::MoveDivider(direction));
            }
        }
        // With a sidebar row focused the same keys move the row.
        let row_has_keys = std::mem::take(&mut self.tree_row_focused);
        if !row_has_keys && pressed(Key::ArrowDown, Modifiers::ALT) {
            self.run_command(ctx, Command::NextPane);
        }
        if !row_has_keys && pressed(Key::ArrowUp, Modifiers::ALT) {
            self.run_command(ctx, Command::PreviousPane);
        }
    }

    /// Puts the tab at `from` at `to`. The active tab stays the same tab, wherever it lands,
    /// so typing keeps going to the device it was going to.
    fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs().len() || to >= self.tabs().len() || from == to {
            return;
        }
        let tab = self.tabs_mut().remove(from);
        self.tabs_mut().insert(to, tab);
        let active = self.active_tab();
        self.set_active_tab(if active == from {
            to
        } else if from < active && to >= active {
            active - 1
        } else if from > active && to <= active {
            active + 1
        } else {
            active
        });
    }

    /// Puts the sessions in the separate window or in the sidebar. Choosing where they
    /// already are changes nothing.
    fn set_sessions_in_window(&mut self, window: bool) {
        if self.config.use_session_manager == window {
            return;
        }
        self.config.use_session_manager = window;
        self.manager_open = window;
        self.dirty = true;
    }

    fn step_pane(&mut self, forward: bool) {
        if let Some(tab) = self.current_tab_mut() {
            let mut panes = Vec::new();
            tab.layout.panes(&mut panes);
            if let Some(pos) = panes.iter().position(|p| *p == tab.focused) {
                let step = if forward { 1 } else { panes.len() - 1 };
                tab.focused = panes[(pos + step) % panes.len()];
                tab.zoomed = None;
            }
        }
    }

    /// True when saved passwords are kept in the encrypted file, which has a passphrase.
    pub fn vault_uses_file(&self) -> bool {
        self.vault.lock().unwrap().uses_file()
    }

    pub fn set_renderer_info(&mut self, info: String) {
        self.renderer_info = info;
    }

    /// Set once, when the window opens on a machine with no usable GPU, like a cloud desktop.
    #[cfg(not(target_os = "macos"))]
    pub fn set_software_rendering(&mut self, _ctx: &egui::Context) {
        self.software_rendering = true;
    }

    #[cfg(test)]
    pub fn save_before_exit(&mut self) {
        self.save_all_by(Instant::now() + EXIT_WAIT);
    }

    /// Saves everything the program would lose by stopping.
    fn save_all_by(&mut self, deadline: Instant) {
        // First, so the disk works on them during the wait for the saves.
        let agent_files = self.end_agent_files();
        let save_by = if self.leave_unsaved {
            deadline.min(Instant::now() + LAST_MOMENT)
        } else {
            deadline
        };
        self.take_file_jobs();
        self.save_by(save_by);
        self.save_remembered(with_a_moment(save_by));
        let changing_theme = self.theme_change.is_some();
        if !self.file_jobs.wait_unfinished(with_a_moment(save_by)) {
            eprintln!("linecon: quit before an export or a colour scheme was finished");
        }
        self.take_file_jobs();
        if changing_theme && self.theme_change.is_none() && self.dirty {
            // The settings have to name the scheme as its file now does.
            self.save_by(with_a_moment(save_by));
        }
        self.finish_forgets(deadline);
        self.finish_agent_files(agent_files, deadline);
    }

    /// Saves, ends every session and waits for their logs. A drive that does not answer gets
    /// `EXIT_WAIT` for all of it together.
    pub fn finish_before_exit(&mut self) {
        self.finish_by(Instant::now() + EXIT_WAIT);
    }

    fn finish_by(&mut self, deadline: Instant) {
        // First, so the logs are finished during the wait for the saves.
        for entry in self.panes.values() {
            entry.pane.begin_close();
        }
        self.save_all_by(deadline);
        for (_, entry) in std::mem::take(&mut self.panes) {
            self.closing_logs.push(entry.pane.log_writer().clone());
        }
        for log in std::mem::take(&mut self.closing_logs) {
            if !log.wait_done(deadline) {
                eprintln!(
                    "quit before the session log was finished: {}",
                    log.newest().display()
                );
            }
        }
    }

    /// Draws everything. Separate from the eframe trait so tests can drive it.
    pub fn show(&mut self, ui: &mut Ui) {
        self.theme_preview = ui
            .ctx()
            .data_mut(|d| d.remove_temp::<String>(inspector::theme_preview_id()));
        self.take_picked_log_folder(ui.ctx());
        self.tree_row_due = self.tree_row_next.take();
        let started = Instant::now();
        self.show_frame(ui);
        #[cfg(test)]
        if !self.secrets.in_background {
            self.finish_secrets(Instant::now() + EXIT_WAIT);
        }
        self.frame_stats.building += started.elapsed();
        // Input arriving faster than this is drawn together, instead of each mouse move
        // costing a whole window painted by the processor.
        const SOFTWARE_FRAME: Duration = Duration::from_millis(33);
        if self.software_rendering {
            if let Some(left) = SOFTWARE_FRAME.checked_sub(self.last_frame_end.elapsed()) {
                std::thread::sleep(left);
            }
            self.last_frame_end = Instant::now();
        }
    }

    /// Starts reading the installed fonts, once, and returns them when they are ready.
    fn system_fonts(&mut self, ctx: &egui::Context) -> Option<&crate::fonts::SystemFonts> {
        if !self.font_scan_started {
            self.font_scan_started = true;
            let cell = self.system_fonts.clone();
            let ctx = ctx.clone();
            let read = move || {
                let _ = cell.set(crate::fonts::SystemFonts::scan());
                ctx.request_repaint();
            };
            // Without the thread, the terminal keeps the built-in font.
            let _ = std::thread::Builder::new().name("fonts".into()).spawn(read);
        }
        self.system_fonts.get()
    }

    /// Installs the terminal font the settings name, once it has changed. Until the installed
    /// fonts have been read, and when the chosen one is not installed, the built-in font is used.
    fn apply_terminal_font(&mut self, ctx: &egui::Context) {
        let wanted = self.config.terminal_font.clone();
        if self.installed_font.as_ref() == Some(&wanted) {
            return;
        }
        let Some(name) = wanted.as_deref() else {
            style::install_fonts(ctx, None);
            self.font_missing = false;
            self.installed_font = Some(None);
            return;
        };
        match self.system_fonts(ctx).map(|fonts| fonts.load(name)) {
            Some(faces) => {
                self.font_missing = faces.is_none();
                style::install_fonts(ctx, faces.as_ref());
                self.installed_font = Some(wanted);
            }
            None if self.installed_font.is_none() => {
                style::install_fonts(ctx, None);
                self.installed_font = Some(None);
            }
            None => {}
        }
    }

    /// The work `show_frame` does that is not drawing, for when there is no ui pass because
    /// the window is hidden. Sessions reconnect, agent input reaches its pane, changes are
    /// saved, bells are answered, update checks finish, and closing the window or choosing from
    /// the macOS menu bar still works. Each of these is safe to run twice in
    /// one frame, which happens when another window keeps the ui pass running.
    pub(crate) fn tick_while_hidden(&mut self, ctx: &egui::Context) {
        if self.repaint.is_none() {
            let repaint_ctx = ctx.clone();
            self.repaint = Some(Arc::new(move || repaint_ctx.request_repaint()));
        }
        if let Some(what) = self.start_open.take() {
            self.open_on_start(&what);
        }
        self.check_saved();
        self.open_answered_folders();
        self.continue_leaving(ctx);
        self.check_logs();
        self.continue_reopening();
        for entry in self.panes.values_mut() {
            entry.pane.tick_reconnect();
            if entry.pane.reconnect_at.is_some() {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            if let Some(left) = entry.pane.slow_key_in() {
                ctx.request_repaint_after(left);
            }
        }
        if self.held_elsewhere && !self.reload_waiting {
            if self.last_lock_try.elapsed() >= LOCK_RECHECK {
                self.retake_lock(false);
            }
            ctx.request_repaint_after(LOCK_RECHECK);
        }
        self.commit_logins();
        self.ring_bells(ctx);
        self.sync_agent_server(ctx);
        self.take_file_jobs();
        self.poll_imported_passwords();
        self.window_close_request_while_hidden(ctx);
        self.poll_native_menu_while_hidden(ctx);
        self.poll_updates();
        self.poll_forgets(ctx);
        self.poll_unsaved_host_key();
        self.save_after_pause(ctx);
    }

    fn show_frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.frame_stats.count(&ctx);
        if self.repaint.is_none() {
            let repaint_ctx = ctx.clone();
            self.repaint = Some(Arc::new(move || repaint_ctx.request_repaint()));
        }
        if let Some(what) = self.start_open.take() {
            self.open_on_start(&what);
        }
        self.apply_terminal_font(&ctx);
        let chrome_theme = self.chrome_theme();
        if self.applied_chrome.as_deref() != Some(chrome_theme.name.as_str()) {
            style::apply(&ctx, &chrome_theme);
            if self.software_rendering {
                style::for_software_rendering(&ctx);
            }
            self.applied_chrome = Some(chrome_theme.name.clone());
        }
        let chrome = Chrome::from_theme(&chrome_theme);
        let background = style::color(chrome_theme.background);

        // The main window is drawn first, then any others. Each one is `current` while drawn.
        self.current = 0;
        if !ctx.embed_viewports() && focus_gained(&ctx) {
            self.bring_to_front(0);
        }
        // The sheet has closed: the widget it took the keyboard from gets it back once nothing
        // in front stops it taking it. egui keeps a closed modal in front for one more frame.
        if !self.sheet_open && self.sheet_return_focus.is_some() {
            if ctx.input(|i| i.pointer.any_pressed()) {
                self.sheet_return_focus = None;
            } else if ctx.memory(|m| m.top_modal_layer()).is_none() {
                let id = self.sheet_return_focus.take().unwrap();
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }
        self.keep_focus_under_dialogs(&ctx);
        self.check_saved();
        self.open_answered_folders();
        self.check_logs();
        if self.front() == 0 {
            // Shown inside this window, the manager has the keys unless a terminal has them.
            if ctx.embed_viewports() && !self.terminal_has_keyboard(&ctx) {
                self.manager_keys(&ctx);
            }
            self.handle_shortcuts(&ctx);
            // A command may have moved a tab out, which makes the new window current.
            self.current = 0;
        }
        self.take_file_jobs();
        self.import_dropped_themes(&ctx);
        self.show_drop_hint(&ctx, &chrome);
        self.continue_reopening();
        for entry in self.panes.values_mut() {
            entry.pane.tick_reconnect();
            if entry.pane.reconnect_at.is_some() {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            if let Some(left) = entry.pane.slow_key_in() {
                ctx.request_repaint_after(left);
            }
        }

        if !cfg!(target_os = "macos") {
            let rows = self.menu_bar_rows(&ctx, ctx.content_rect().width() - 12.0);
            let menus = Panel::top("menus")
                .exact_size(26.0 + 28.0 * (rows.len() - 1) as f32)
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::symmetric(6, 1)),
                )
                .show(ui, |ui| self.menu_bar(ui, &rows));
            overlays::set_menus_bottom(&ctx, menus.response.rect.bottom());
            self.current = 0;
        }
        if self.held_elsewhere && !self.reload_waiting {
            if self.last_lock_try.elapsed() >= LOCK_RECHECK {
                self.retake_lock(false);
            }
            ctx.request_repaint_after(LOCK_RECHECK);
        }
        if self.has_settings_notice() {
            Panel::top("settings-notice")
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::symmetric(10, 5)),
                )
                .show(ui, |ui| self.settings_notice(ui, &chrome));
        }
        if self.config.mcp_enabled {
            Panel::bottom("agent-access")
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::symmetric(10, 2)),
                )
                .show(ui, |ui| self.agent_access_mark(ui, &chrome));
        }
        let use_sidebar = !self.config.use_session_manager;
        self.fit_sidebar(ui);
        if self.has_status_messages() {
            // One fixed place for notices, so they never push the session list around and are
            // seen with the sidebar hidden too. It takes no room while there is nothing to say.
            Panel::bottom("status")
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::symmetric(10, 4)),
                )
                .show(ui, |ui| self.status_messages(ui, &chrome));
        }
        if use_sidebar && !self.sidebar_showing() {
            Panel::left("sidebar-handle")
                .exact_size(30.0)
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::same(3)),
                )
                .show(ui, |ui| {
                    if ui.button("›").on_hover_text("Show the sidebar").clicked() {
                        self.show_sidebar();
                    }
                });
        }
        if use_sidebar && self.sidebar_showing() {
            let drawn = Panel::left("sidebar")
                .resizable(true)
                .default_size(SIDEBAR_WIDTH)
                .size_range(180.0..=480.0)
                .frame(
                    Frame::new()
                        .fill(chrome.sidebar)
                        .inner_margin(Margin::same(10)),
                )
                .show(ui, |ui| self.sidebar(ui, &chrome));
            self.sidebar_width = drawn.response.rect.width();
        }
        // Asked for once: unlike a new window, this one is already there to come forward.
        if std::mem::take(&mut self.windows[0].wants_focus) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        self.windows[0].last_rect = Some(ui.max_rect());
        self.windows[0].screen = ui.input(|i| i.viewport().inner_rect);
        // The tab row shows once a session is open, so the window names what it is
        // connected to. Also while a tab from another window, or a pane of a split, is
        // dragged, as somewhere to drop it.
        let tab_row = !self.tabs().is_empty()
            || self.picking_new_tab()
            || self
                .tab_drag
                .is_some_and(|d| d.window != 0 || d.pane.is_some());
        self.drawing = 0;
        self.name_main_window(&ctx);
        self.window_body(ui, &chrome, background, tab_row);
        if pressed_in(ui) {
            self.bring_to_front(0);
        }
        self.extra_windows(&ctx, &chrome, background);
        self.drawing = 0;
        for id in std::mem::take(&mut self.closing) {
            self.close_pane(id);
        }
        self.repair_tabs();
        self.run_pane_menu_picks(&ctx);
        self.drop_empty_windows();
        // Between frames, commands and overlays act on the window in front.
        self.current = self.front();
        self.mark_out_of_view();
        self.ring_bells(&ctx);

        // The sidebar shows where you are as you change tabs and panes.
        let focused_session = self.snippet_scope();
        if focused_session != self.last_focused_session {
            self.last_focused_session = focused_session;
            if focused_session.is_some() {
                self.selected_node = focused_session;
            }
        }
        self.commit_logins();
        self.expire_info(&ctx);
        if let Some(due) = self.waits.tidy() {
            ctx.request_repaint_after(due);
        }
        self.expire_error(&ctx);
        self.select_all_on_focus(&ctx);
        self.sync_agent_server(&ctx);
        // Overlays belong to the window in front. When that is not the main window, its own
        // pass draws them, so they open where the user asked for them.
        if self.current == 0 {
            self.front_overlays_a(&ctx, &chrome);
        }
        self.note_focus(&ctx);
        // A field closed by this click or key keeps the keyboard until a frame has been drawn
        // without it. Waiting for the next key to draw that frame would lose the key.
        let acted = ctx.input(|i| {
            i.pointer.any_released()
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        });
        if acted {
            ctx.request_repaint();
        }
        self.poll_imported_passwords();
        self.continue_leaving(&ctx);
        self.window_close_request(&ctx);
        if self.current == 0 {
            self.front_overlays_b(&ctx, &chrome);
        }
        self.session_manager(&ctx, &chrome);
        self.poll_native_menu(&ctx);
        self.poll_updates();
        self.poll_forgets(&ctx);
        self.poll_unsaved_host_key();
        self.save_after_pause(&ctx);
        self.refresh_native_menu();
    }
}

/// The sidebar's width until the user drags it.
const SIDEBAR_WIDTH: f32 = 250.0;

/// The fewest terminal columns worth keeping the sidebar for. Below this the sidebar gives
/// way in a narrow window.
const SIDEBAR_MIN_COLUMNS: usize = 60;

impl App {
    /// Notes which widget has the keyboard as this window's frame ends. Each window has a
    /// focus of its own.
    pub(super) fn note_focus(&mut self, ctx: &egui::Context) {
        let window = ctx.viewport_id();
        match ctx.memory(|m| m.focused()) {
            Some(id) => self.focus_last_frame.insert(window, id),
            None => self.focus_last_frame.remove(&window),
        };
        let over = (
            egui::Popup::is_any_open(ctx),
            ctx.memory(|m| m.top_modal_layer()),
        );
        self.covered_last_frame.insert(window, over);
    }

    /// Whether a menu or a dialog lay over `layer` when this window's last frame ended.
    /// Escape pressed then is for what is on top.
    pub(super) fn covered_last_frame(&self, ctx: &egui::Context, layer: egui::LayerId) -> bool {
        self.covered_last_frame
            .get(&ctx.viewport_id())
            .is_some_and(|(menu, dialog)| *menu || dialog.is_some_and(|d| d != layer))
    }

    /// Whether a menu in this window takes the keys pressed this frame. One that was open when
    /// the last frame ended counts, since Escape may have closed it before the pane is drawn.
    pub(super) fn menu_has_keys(&self, ctx: &egui::Context) -> bool {
        egui::Popup::is_any_open(ctx)
            || self
                .covered_last_frame
                .get(&ctx.viewport_id())
                .is_some_and(|(menu, _)| *menu)
    }

    /// The widget that had the keyboard in this window when its last frame ended.
    pub(super) fn focus_last_frame(&self, ctx: &egui::Context) -> Option<egui::Id> {
        self.focus_last_frame.get(&ctx.viewport_id()).copied()
    }

    /// Whether the sidebar is drawn this frame: wanted, and not giving way to a narrow
    /// window unless it was asked for there.
    pub(super) fn sidebar_showing(&self) -> bool {
        self.sidebar_open && (!self.sidebar_squeezed || self.sidebar_forced)
    }

    /// Shows the sidebar, even in a window too narrow for it.
    pub(super) fn show_sidebar(&mut self) {
        self.sidebar_open = true;
        self.sidebar_forced = self.sidebar_squeezed;
    }

    /// Hides the sidebar until it is asked for again.
    pub(super) fn hide_sidebar(&mut self) {
        self.sidebar_open = false;
        self.sidebar_forced = false;
    }

    /// Works out whether the window has room for the sidebar beside a terminal of
    /// `SIDEBAR_MIN_COLUMNS` at the global font size. Widening the window again brings back
    /// a sidebar that gave way, and ends one shown anyway.
    fn fit_sidebar(&mut self, ui: &Ui) {
        let font_size = self.config.resolve_root().font_size.value as f32;
        let terminal = terminal_view::width_for_columns(ui, font_size, SIDEBAR_MIN_COLUMNS);
        // With no tab open there is no terminal to make room for, and the welcome text
        // points at the sidebar.
        let squeezed =
            !self.tabs().is_empty() && ui.max_rect().width() - self.sidebar_width < terminal;
        if !squeezed {
            self.sidebar_forced = false;
        }
        self.sidebar_squeezed = squeezed;
    }

    /// The palette, the paste question and the vault unlock box.
    pub(super) fn front_overlays_a(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        self.overlay_drawn_in = Some(self.drawing);
        if !self.manager_open {
            self.settings_sheet(ctx, chrome);
        }
        self.sheet_prompt_cards(ctx, chrome);
        self.palette_overlay(ctx, chrome);
        self.paste_overlay(ctx, chrome);
        self.import_again_overlay(ctx, chrome);
        self.unlock_overlay(ctx, chrome);
        self.change_passphrase_overlay(ctx, chrome);
    }

    /// The other overlays that open over the window in front.
    pub(super) fn front_overlays_b(&mut self, ctx: &egui::Context, chrome: &Chrome) {
        self.imported_passphrase_overlay(ctx, chrome);
        self.agent_proposal_overlay(ctx, chrome);
        self.delete_login_overlay(ctx, chrome);
        // New session draws its own, in whichever window it is in.
        if let Some((_, AfterPasswordAnswer::CloseSheet(_))) = self.unsaved_password_ask {
            self.unsaved_password_overlay(ctx, chrome);
        }
        self.forget_key_overlay(ctx, chrome);
        self.close_ask_overlay(ctx, chrome);
        self.unsaved_overlay(ctx, chrome);
        self.leaving_overlay(ctx, chrome);
        self.about_overlay(ctx, chrome);
        if self
            .new_session
            .as_ref()
            .is_some_and(|d| !d.in_manager || !self.manager_open)
        {
            self.new_session_dialog(ctx, chrome);
        }
        overlays::settle_window_dialogs(ctx);
        self.settle_focus_under_dialogs(ctx);
    }
}

impl eframe::App for App {
    // eframe calls this before every `ui`, and alone while the window is minimized or covered.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().visible()) == Some(false) {
            self.tick_while_hidden(ctx);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.take_picked_download_folder(ui.ctx());
        self.frame_ctx = Some(ui.ctx().clone());
        self.take_picked_export_path(ui.ctx());
        self.take_picked_import_paths(ui.ctx());
        self.take_picked_key_file(ui.ctx());
        self.take_picked_upload_file(ui.ctx());
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.finish_before_exit();
    }

    // Only the window's place is kept, by eframe. Widget state from a past run, such as
    // where the session manager was, has no business coming back.
    fn persist_egui_memory(&self) -> bool {
        false
    }
}

/// What to say when `name` becomes the global theme. `focused` is the session in front, the
/// theme it shows and where that comes from.
pub(crate) fn global_theme_notice(name: &str, focused: Option<(&str, &str, &Source)>) -> String {
    let base = format!("Global theme is now {name}.");
    match focused {
        Some((session, theme, source)) if theme != name => {
            let from = match source {
                Source::Folder { name, .. } => format!(" from the folder {name}"),
                Source::Own => ", set on the session".to_owned(),
                _ => String::new(),
            };
            format!("{base} {session} uses {theme}{from}.")
        }
        _ => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> (Protocol, String, Option<u16>, String) {
        let (t, user) = parse_quick_connect(text).unwrap();
        (t.protocol, t.host, t.port, user)
    }

    #[test]
    fn quick_connect_forms() {
        assert_eq!(parse("sw1"), (Protocol::Ssh, "sw1".into(), None, "".into()));
        assert_eq!(
            parse("admin@sw1"),
            (Protocol::Ssh, "sw1".into(), None, "admin".into())
        );
        assert_eq!(
            parse("admin@sw1:2222"),
            (Protocol::Ssh, "sw1".into(), Some(2222), "admin".into())
        );
        assert_eq!(
            parse("telnet://10.0.0.1:2001"),
            (Protocol::Telnet, "10.0.0.1".into(), Some(2001), "".into())
        );
        assert_eq!(
            parse("raw://10.0.0.1:9100"),
            (Protocol::Raw, "10.0.0.1".into(), Some(9100), "".into())
        );
        assert_eq!(
            parse("admin@[fe80::1]:22"),
            (Protocol::Ssh, "fe80::1".into(), Some(22), "admin".into())
        );
        let (serial, _) = parse_quick_connect("/dev/ttyUSB0").unwrap();
        assert_eq!(serial.protocol, Protocol::Serial);
        let (com, _) = parse_quick_connect("COM3").unwrap();
        assert_eq!(com.line, "COM3");
    }

    #[test]
    fn quick_connect_rejects_nonsense() {
        assert!(parse_quick_connect("").is_none());
        assert!(parse_quick_connect("ftp://x").is_none());
        assert!(parse_quick_connect("raw://x").is_none());
        assert!(parse_quick_connect("x:notaport").is_none());
        // Names that merely start with COM are hosts.
        assert_eq!(
            parse_quick_connect("compute1").unwrap().0.protocol,
            Protocol::Ssh
        );
    }

    #[test]
    fn splitting_and_closing_panes() {
        let mut l = Layout::Leaf(1);
        assert!(l.split(1, 2, false));
        assert!(l.split(2, 3, true));
        assert!(!l.split(9, 4, true));
        let mut panes = Vec::new();
        l.panes(&mut panes);
        assert_eq!(panes, [1, 2, 3]);
        assert!(l.remove(2));
        let mut panes = Vec::new();
        l.panes(&mut panes);
        assert_eq!(panes, [1, 3]);
        assert!(l.remove(1));
        assert_eq!(l, Layout::Leaf(3));
        assert!(!l.remove(3));
    }

    /// How much of the width (or height, for `vertical`) a pane gets, as a fraction.
    fn share(layout: &Layout, id: PaneId, vertical: bool) -> f32 {
        match layout {
            Layout::Leaf(_) => 1.0,
            Layout::Split {
                vertical: v,
                ratio,
                a,
                b,
            } => {
                let mut in_a = Vec::new();
                a.panes(&mut in_a);
                let (child, part) = if in_a.contains(&id) {
                    (a, *ratio)
                } else {
                    (b, 1.0 - *ratio)
                };
                share(child, id, vertical) * if *v == vertical { part } else { 1.0 }
            }
        }
    }

    #[test]
    fn splitting_the_same_way_again_shares_the_space_equally() {
        let mut l = Layout::Leaf(1);
        for new in 2..=4 {
            assert!(l.split(new - 1, new, false));
        }
        for id in 1..=4 {
            assert!((share(&l, id, false) - 0.25).abs() < 1e-5, "pane {id}");
        }
    }

    #[test]
    fn splitting_a_middle_pane_the_same_way_shares_equally_too() {
        let mut l = Layout::Leaf(1);
        assert!(l.split(1, 2, false));
        assert!(l.split(2, 3, false));
        assert!(l.split(1, 4, false));
        for id in 1..=4 {
            assert!((share(&l, id, false) - 0.25).abs() < 1e-5, "pane {id}");
        }
    }

    #[test]
    fn splitting_the_other_way_halves_only_that_pane() {
        let mut l = Layout::Leaf(1);
        assert!(l.split(1, 2, false));
        assert!(l.split(2, 3, true));
        assert!((share(&l, 1, false) - 0.5).abs() < 1e-5);
        assert!((share(&l, 2, false) - 0.5).abs() < 1e-5);
        assert!((share(&l, 2, true) - 0.5).abs() < 1e-5);
        assert!((share(&l, 3, true) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn evening_out_touches_only_the_run_the_new_pane_is_in() {
        // Side by side: a column of panes 1 and 2, then pane 3, with the divider dragged.
        let mut l = Layout::Leaf(1);
        assert!(l.split(1, 3, false));
        assert!(l.split(1, 2, true));
        let Layout::Split { ratio, .. } = &mut l else {
            panic!("a split");
        };
        *ratio = 0.7;
        // Splitting pane 1 side by side again, twice, evens only the run inside the column.
        assert!(l.split(1, 4, false));
        let Layout::Split { ratio, .. } = &l else {
            panic!("a split");
        };
        assert!(
            (ratio - 0.7).abs() < 1e-5,
            "the dragged divider moved to {ratio}"
        );
        assert!(l.split(1, 5, false));
        for id in [1, 4, 5] {
            assert!((share(&l, id, false) - 0.7 / 3.0).abs() < 1e-5, "pane {id}");
        }
        assert!((share(&l, 3, false) - 0.3).abs() < 1e-5);
    }

    fn two_by_two() -> Layout {
        // 1 | (2 over 3), then 4 beside 1.
        let mut l = Layout::Leaf(1);
        assert!(l.split(1, 2, false));
        assert!(l.split(2, 3, true));
        l
    }

    #[test]
    fn a_divider_moves_a_step_and_stops_before_the_edge() {
        let mut l = two_by_two();
        assert!(l.move_divider(1, false, 0.05));
        let Layout::Split { ratio, .. } = &l else {
            panic!("a split");
        };
        assert!((ratio - 0.55).abs() < 1e-5);
        for _ in 0..20 {
            l.move_divider(1, false, 0.05);
        }
        let Layout::Split { ratio, .. } = &l else {
            panic!("a split");
        };
        assert!((ratio - 0.9).abs() < 1e-5, "{ratio}");
    }

    #[test]
    fn a_pane_moves_the_nearest_divider_going_its_way() {
        let mut l = two_by_two();
        // Pane 3 sits under pane 2, so up and down move their divider, not the outer one.
        assert!(l.move_divider(3, true, -0.1));
        // Left and right reach past it to the outer divider.
        assert!(l.move_divider(3, false, 0.1));
        let Layout::Split { ratio, b, .. } = &l else {
            panic!("a split");
        };
        assert!((ratio - 0.6).abs() < 1e-5);
        let Layout::Split { ratio, .. } = &**b else {
            panic!("a split");
        };
        assert!((ratio - 0.4).abs() < 1e-5);
        // Pane 1 has no divider going up or down.
        assert!(!l.move_divider(1, true, 0.1));
    }

    #[test]
    fn making_panes_equal_evens_every_run_in_the_tab() {
        let mut l = Layout::Leaf(1);
        for new in 2..=4 {
            assert!(l.split(new - 1, new, false));
        }
        assert!(l.split(4, 5, true));
        // Drag everything out of shape.
        fn skew(l: &mut Layout) {
            if let Layout::Split { ratio, a, b, .. } = l {
                *ratio = 0.8;
                skew(a);
                skew(b);
            }
        }
        skew(&mut l);
        l.make_equal();
        for id in 1..=3 {
            assert!((share(&l, id, false) - 0.25).abs() < 1e-5, "pane {id}");
        }
        for id in [4, 5] {
            assert!((share(&l, id, false) - 0.25).abs() < 1e-5, "pane {id}");
            assert!((share(&l, id, true) - 0.5).abs() < 1e-5, "pane {id}");
        }
    }

    #[test]
    fn focus_goes_to_the_pane_next_to_it_in_that_direction() {
        // 1 | (2 over 3)
        let l = two_by_two();
        use Direction::*;
        assert_eq!(l.neighbour(1, Right), Some(2));
        assert_eq!(l.neighbour(3, Left), Some(1));
        assert_eq!(l.neighbour(3, Up), Some(2));
        assert_eq!(l.neighbour(2, Down), Some(3));
        // Nothing past an edge, and nothing above a pane that spans the height.
        assert_eq!(l.neighbour(2, Right), None);
        assert_eq!(l.neighbour(1, Left), None);
        assert_eq!(l.neighbour(1, Up), None);
        assert_eq!(l.neighbour(2, Up), None);
        assert_eq!(l.neighbour(3, Down), None);
    }

    #[test]
    fn focus_prefers_the_pane_level_with_the_middle() {
        // (1 over 2) | (3 over 4), the left column split low, so pane 2 is short.
        let mut l = Layout::Leaf(1);
        assert!(l.split(1, 3, false));
        assert!(l.split(1, 2, true));
        assert!(l.split(3, 4, true));
        let Layout::Split { a, .. } = &mut l else {
            panic!("a split");
        };
        let Layout::Split { ratio, .. } = &mut **a else {
            panic!("a split");
        };
        *ratio = 0.8;
        // Pane 3 spans down to the middle: the middle of 3 is level with pane 1, not 2.
        assert_eq!(l.neighbour(3, Direction::Left), Some(1));
        assert_eq!(l.neighbour(4, Direction::Left), Some(2));
    }
}
