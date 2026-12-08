//! The terminal emulator: alacritty_terminal plus the glue it expects.

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// What the terminal asked of the outside world while parsing.
#[derive(Default)]
struct Outbox {
    /// Replies owed to the remote side, such as cursor position reports.
    replies: Vec<u8>,
    title: Option<String>,
    bell: bool,
    clipboard: Option<String>,
}

/// Collects terminal requests until the pane handles them.
#[derive(Clone)]
pub struct Listener {
    outbox: Arc<Mutex<Outbox>>,
    size: TermSize,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let mut outbox = self.outbox.lock().unwrap();
        match event {
            Event::PtyWrite(text) => outbox.replies.extend(text.into_bytes()),
            Event::Title(title) => outbox.title = Some(title),
            Event::ResetTitle => outbox.title = Some(String::new()),
            Event::Bell => outbox.bell = true,
            Event::ClipboardStore(_, text) => outbox.clipboard = Some(text),
            Event::TextAreaSizeRequest(format) => {
                let reply = format(WindowSize {
                    num_lines: self.size.rows as u16,
                    num_cols: self.size.cols as u16,
                    cell_width: 8,
                    cell_height: 16,
                });
                outbox.replies.extend(reply.into_bytes());
            }
            _ => {}
        }
    }
}

/// Things to act on after feeding bytes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TermOutput {
    pub replies: Vec<u8>,
    pub title: Option<String>,
    pub bell: bool,
    pub clipboard: Option<String>,
}

pub struct TermCore {
    pub term: Term<Listener>,
    parser: Processor,
    outbox: Arc<Mutex<Outbox>>,
    size: TermSize,
    strings: StringLimit,
    /// How many times output has arrived. A tab compares it with what was last shown.
    pub fed: u64,
}

/// The longest operating-system command (a title, a link) let through. The parser would
/// otherwise collect one without end, and the terminal keeps thousands of saved titles.
const MAX_OSC: usize = 2048;

/// Cuts operating-system commands short before the parser sees them. What is over the limit
/// is dropped, so a title is truncated and a string that never ends cannot grow.
#[derive(Default)]
struct StringLimit {
    /// Bytes of the command being read, if one is open.
    osc: Option<usize>,
    /// The last byte was an escape.
    after_esc: bool,
    /// Bytes of a control sequence being read since its `[`, held back until its last byte
    /// shows whether it is "repeat the last character".
    csi: Option<Vec<u8>>,
}

/// The longest run of parameter bytes held back; a longer sequence is cancelled.
const MAX_CSI: usize = 256;

impl StringLimit {
    /// `cap` is the most characters one "repeat the last character" may ask for.
    fn filter(&mut self, data: &[u8], cap: usize, out: &mut Vec<u8>) {
        for &b in data {
            if let Some(held) = &mut self.csi {
                match b {
                    0x18 | 0x1a => {
                        out.append(held);
                        out.push(b);
                        self.csi = None;
                    }
                    0x1b => {
                        out.append(held);
                        out.push(b);
                        self.csi = None;
                        self.after_esc = true;
                    }
                    _ if held.len() >= MAX_CSI => {
                        held.clear();
                        out.push(0x18);
                        self.csi = None;
                    }
                    // Parameters, and controls that act in the middle of a sequence.
                    0x00..=0x1f | 0x30..=0x3f => held.push(b),
                    // A private marker makes it some other sequence, not a repeat.
                    b'b' if !held.iter().any(|c| matches!(c, 0x3c..=0x3f)) => {
                        // The first parameter is the count; no digits means the default.
                        let digits = held
                            .iter()
                            .filter(|c| !matches!(c, 0x00..=0x1f))
                            .take_while(|c| c.is_ascii_digit());
                        let count = digits.fold(0usize, |n, c| {
                            n.saturating_mul(10).saturating_add((c - b'0') as usize)
                        });
                        out.extend(held.iter().filter(|c| matches!(c, 0x00..=0x1f)));
                        out.extend(count.min(cap).to_string().bytes());
                        out.push(b);
                        self.csi = None;
                    }
                    _ => {
                        out.append(held);
                        out.push(b);
                        self.csi = None;
                    }
                }
                continue;
            }
            if let Some(len) = self.osc {
                match b {
                    0x07 | 0x18 | 0x1a => self.osc = None,
                    0x1b => {
                        self.osc = None;
                        self.after_esc = true;
                    }
                    _ if len >= MAX_OSC => continue,
                    _ => self.osc = Some(len + 1),
                }
            } else if self.after_esc {
                self.after_esc = b == 0x1b;
                if b == b']' {
                    self.osc = Some(0);
                } else if b == b'[' {
                    self.csi = Some(Vec::new());
                }
            } else {
                self.after_esc = b == 0x1b;
            }
            out.push(b);
        }
    }
}

impl TermCore {
    pub fn new(size: TermSize, scrollback: usize) -> Self {
        let size = TermSize {
            cols: size.cols.max(2),
            ..size
        };
        let outbox = Arc::new(Mutex::new(Outbox::default()));
        let config = Config {
            scrolling_history: scrollback,
            // A device should not be able to change what the next paste sends elsewhere.
            osc52: alacritty_terminal::term::Osc52::Disabled,
            // The default also ends a word at a colon, which splits a MAC or IPv6 address.
            semantic_escape_chars: ",│`|\"' ()[]{}<>\t".into(),
            ..Config::default()
        };
        let listener = Listener {
            outbox: outbox.clone(),
            size,
        };
        Self {
            term: Term::new(config, &size, listener),
            parser: Processor::new(),
            outbox,
            size,
            strings: StringLimit::default(),
            fed: 0,
        }
    }

    /// Ends a hold on the screen that has run past its time limit. A device asks for a hold
    /// while it redraws; one that never ends it must not freeze the screen. True if a hold
    /// was ended, so the screen needs drawing again.
    pub fn release_overdue_hold(&mut self) -> bool {
        let overdue = self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|at| at <= std::time::Instant::now());
        if overdue {
            self.parser.stop_sync(&mut self.term);
        }
        overdue
    }

    pub fn feed(&mut self, data: &[u8]) -> TermOutput {
        self.release_overdue_hold();
        if !data.is_empty() {
            self.fed += 1;
        }
        let mut limited = Vec::with_capacity(data.len());
        let cap = self.size.cols * self.size.rows;
        self.strings.filter(data, cap, &mut limited);
        self.parser.advance(&mut self.term, &limited);
        let mut outbox = self.outbox.lock().unwrap();
        TermOutput {
            replies: std::mem::take(&mut outbox.replies),
            title: outbox.title.take(),
            bell: std::mem::take(&mut outbox.bell),
            clipboard: outbox.clipboard.take(),
        }
    }

    pub fn size(&self) -> TermSize {
        self.size
    }

    pub fn resize(&mut self, size: TermSize) {
        // The terminal library cannot hold a double-width character in one column.
        if size != self.size && size.cols >= 2 && size.rows > 0 {
            self.size = size;
            self.term.resize(size);
        }
    }

    /// Leaves whatever mode the last connection set, keeping the text on screen. A link that
    /// dropped inside vim or tmux would otherwise turn pastes and clicks into garbage.
    pub fn reset_modes(&mut self) {
        // A hold from the last connection must not hide the next one.
        self.parser.stop_sync(&mut self.term);
        self.strings = StringLimit::default();
        let _ = self.feed(
            b"\x1b[?1049l\x1b[?1l\x1b>\x1b[?25h\x1b[?7h\x1b[?2004l\
              \x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[0m\r\n",
        );
    }

    /// A full reset of the terminal state: character sets, modes, colours, cursor, scroll region
    /// and tab stops go back to the start, and the screen is cleared. The scrollback stays
    /// (a plain `ESC c` would drop it), and nothing goes to the device.
    pub fn reset(&mut self) {
        self.parser.stop_sync(&mut self.term);
        self.strings = StringLimit::default();
        let _ = self.feed(
            // Leave the alternate screen, then: character sets G0 to G3 back to ASCII and shifted
            // in; attributes; cursor shown, home, default shape; wrap on, origin and insert off,
            // no scroll region; cursor keys and keypad normal; mouse, paste and focus reporting
            // off; reverse video off; palette and default colours back; default tab stops.
            b"\x1b[?1049l\x1b(B\x1b)B\x1b*B\x1b+B\x0f\x1b[0m\x1b[?25h\x1b[0 q\
              \x1b[?7h\x1b[?6l\x1b[4l\x1b[r\x1b[?1l\x1b>\x1b[?2004l\x1b[?1004l\
              \x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?5l\
              \x1b]104\x07\x1b]110\x07\x1b]111\x07\x1b]112\x07\x1b[3g\x1b[H\x1b[2J",
        );
        // The default tab stops: every eighth column.
        for col in (8..self.size.cols).step_by(8) {
            let _ = self.feed(format!("\x1b[1;{}H\x1bH", col + 1).as_bytes());
        }
        let _ = self.feed(b"\x1b[H");
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        self.term.scroll_display(scroll);
    }

    /// How many lines are kept above the screen.
    #[cfg(test)]
    pub fn history_len(&self) -> usize {
        self.term.grid().history_size()
    }

    /// Drops the lines above the screen, and with `screen` the screen too, leaving the
    /// cursor at the top. Nothing goes to the device.
    pub fn clear(&mut self, screen: bool) {
        self.feed(if screen {
            b"\x1b[H\x1b[2J\x1b[3J"
        } else {
            b"\x1b[3J"
        });
    }

    /// The screen as text, preceded by up to `scrollback` lines of history.
    pub fn text_with_scrollback(&self, scrollback: usize) -> String {
        use alacritty_terminal::index::{Column, Line};
        let grid = self.term.grid();
        let history = grid.history_size().min(scrollback) as i32;
        let mut out = String::new();
        for row in -history..self.size.rows as i32 {
            let line = &grid[Line(row)];
            let text: String = (0..self.size.cols).map(|c| line[Column(c)].c).collect();
            out.push_str(text.trim_end());
            out.push('\n');
        }
        out.truncate(out.trim_end_matches('\n').len());
        out
    }

    /// The visible text, one string per row. Used by tests and search display.
    #[cfg(test)]
    pub fn visible_lines(&self) -> Vec<String> {
        use alacritty_terminal::index::{Column, Line};
        let grid = self.term.grid();
        (0..self.size.rows as i32)
            .map(|row| {
                let line = &grid[Line(row)];
                let text: String = (0..self.size.cols).map(|c| line[Column(c)].c).collect();
                text.trim_end().to_string()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> TermCore {
        TermCore::new(TermSize { cols: 20, rows: 4 }, 1000)
    }

    #[test]
    fn text_includes_only_the_scrollback_asked_for() {
        let mut t = core();
        for i in 0..20 {
            t.feed(format!("line {i}\r\n").as_bytes());
        }
        let screen = t.text_with_scrollback(0);
        assert!(
            screen.contains("line 19") && !screen.contains("line 10"),
            "{screen}"
        );
        let more = t.text_with_scrollback(5);
        assert!(
            more.contains("line 12") && !more.contains("line 10\n"),
            "{more}"
        );
        // Asking for more than exists is fine.
        assert!(t.text_with_scrollback(9999).contains("line 0"));
    }

    /// A device can leave the terminal drawing lines, with the cursor hidden and colours set.
    /// Reset puts all of that back and keeps the history.
    #[test]
    fn reset_clears_the_state_a_device_left_and_keeps_the_scrollback() {
        let mut t = core();
        for i in 0..10 {
            t.feed(format!("line {i}\r\n").as_bytes());
        }
        let history = t.history_len();
        assert!(history > 0);
        t.feed(b"\x1b(0\x1b[?25l\x1b[31m\x1b[?1000h\x1b[?2004h\x1b[?1h\x1b[?5h");
        t.feed(b"\x1b[1;3r\x1b]4;1;rgb:00/ff/00\x07");
        let mode = t.mode();
        assert!(
            !mode.contains(TermMode::SHOW_CURSOR) && mode.contains(TermMode::MOUSE_REPORT_CLICK)
        );
        t.reset();
        let mode = t.mode();
        assert!(mode.contains(TermMode::SHOW_CURSOR), "{mode:?}");
        assert!(
            !mode.intersects(
                TermMode::MOUSE_MODE | TermMode::BRACKETED_PASTE | TermMode::APP_CURSOR
            ),
            "{mode:?}"
        );
        // Clearing the screen may push its rows into the history; none is lost.
        assert!(t.history_len() >= history);
        // Plain text again: no line drawing, no colour, no scroll region.
        t.feed(b"q\r\n\r\n\r\nz");
        let text = t.text_with_scrollback(0);
        assert!(text.contains('q') && !text.contains('\u{2500}'), "{text}");
        let cell = &t.term.grid()[alacritty_terminal::index::Line(3)]
            [alacritty_terminal::index::Column(0)];
        assert_eq!(cell.c, 'z');
        assert_eq!(
            cell.fg,
            alacritty_terminal::vte::ansi::Color::Named(
                alacritty_terminal::vte::ansi::NamedColor::Foreground
            )
        );
    }

    #[test]
    fn a_device_cannot_write_the_clipboard() {
        let mut core = TermCore::new(TermSize { cols: 80, rows: 24 }, 100);
        assert_eq!(core.feed(b"\x1b]52;c;d3JpdGUgZXJhc2U=\x07").clipboard, None);
    }

    /// "Repeat the last character" costs no more than filling the screen, whatever
    /// count the device asks for.
    #[test]
    fn a_repeat_count_is_limited_to_the_screen() {
        let time = |count: usize| {
            let mut t = TermCore::new(TermSize { cols: 80, rows: 24 }, 1000);
            t.feed(b"a");
            let data = format!("\x1b[{count}b").repeat(256);
            let start = std::time::Instant::now();
            t.feed(data.as_bytes());
            start.elapsed()
        };
        // Warm up, then compare a screenful with the largest count.
        time(80 * 24);
        let screen = time(80 * 24);
        let most = time(65535);
        assert!(
            most < screen * 8,
            "256 repeats of 65535 took {most:?}, 256 repeats of one screen took {screen:?}"
        );
    }

    /// A normal repeat still works, also when the sequence arrives in pieces or has a
    /// control character in the middle.
    #[test]
    fn a_repeat_within_the_screen_is_carried_out() {
        let row = |t: &TermCore| {
            (0..8)
                .map(|c| {
                    t.term.grid()[alacritty_terminal::index::Line(0)]
                        [alacritty_terminal::index::Column(c)]
                    .c
                })
                .collect::<String>()
        };
        let mut t = TermCore::new(TermSize { cols: 80, rows: 24 }, 1000);
        t.feed(b"a\x1b[3");
        t.feed(b"b");
        assert_eq!(row(&t), "aaaa    ");
        // Not a repeat: left alone.
        let mut t = TermCore::new(TermSize { cols: 80, rows: 24 }, 1000);
        t.feed(b"x\x1b[2Cy");
        assert_eq!(row(&t), "x  y    ");
    }

    /// A control character in the middle of the count does not get past the limit, and
    /// stays where it was.
    #[test]
    fn a_repeat_count_split_by_a_control_is_limited_too() {
        let mut out = Vec::new();
        StringLimit::default().filter(b"\x1b[6\x005535b", 1920, &mut out);
        assert_eq!(out, b"\x1b[\x001920b");
    }

    /// A sequence with a private marker is not a repeat, so it goes through as it came.
    #[test]
    fn a_private_sequence_ending_in_b_is_left_alone() {
        for seq in [&b"\x1b[?3b"[..], b"\x1b[>b", b"\x1b[<5b", b"\x1b[=70000b"] {
            let mut out = Vec::new();
            StringLimit::default().filter(seq, 1920, &mut out);
            assert_eq!(out, seq);
        }
    }

    /// A device may ask the screen to hold still while it redraws, for a moment only.
    #[test]
    fn a_device_cannot_hold_the_screen_still_for_long() {
        let mut t = core();
        t.feed(b"\x1b[?2026h");
        t.feed(b"router# ");
        // Well past the 150 ms a hold is allowed.
        std::thread::sleep(std::time::Duration::from_millis(400));
        t.feed(b"show run");
        assert!(
            t.visible_lines()[0].contains("router# show run"),
            "the screen is still held: {:?}",
            t.visible_lines()
        );
    }

    /// A link that dropped during a hold must not leave the next connection invisible.
    #[test]
    fn a_hold_does_not_outlive_its_connection() {
        let mut t = core();
        t.feed(b"\x1b[?2026h");
        t.reset_modes();
        t.feed(b"login: ");
        assert!(
            t.visible_lines().iter().any(|l| l.contains("login:")),
            "the new connection's text is not shown: {:?}",
            t.visible_lines()
        );
    }

    #[test]
    fn reset_leaves_modes_from_the_last_connection() {
        let mut core = TermCore::new(TermSize { cols: 80, rows: 24 }, 100);
        core.feed(b"kept\r\n\x1b[?1h\x1b[?2004h\x1b[?1002h\x1b[?1049h");
        assert!(core.mode().contains(TermMode::ALT_SCREEN));
        core.reset_modes();
        let mode = core.mode();
        for gone in [
            TermMode::ALT_SCREEN,
            TermMode::APP_CURSOR,
            TermMode::BRACKETED_PASTE,
            TermMode::MOUSE_DRAG,
        ] {
            assert!(!mode.contains(gone), "{gone:?}");
        }
        assert!(core.visible_lines().iter().any(|l| l.contains("kept")));
    }

    #[test]
    fn prints_and_wraps() {
        let mut t = core();
        t.feed(b"hello\r\nworld");
        assert_eq!(t.visible_lines()[..2], ["hello", "world"]);
    }

    #[test]
    fn answers_cursor_position_report() {
        let mut t = core();
        t.feed(b"abc");
        assert_eq!(t.feed(b"\x1b[6n").replies, b"\x1b[1;4R");
    }

    #[test]
    fn reports_title_and_bell() {
        let mut t = core();
        let out = t.feed(b"\x1b]0;sw1#\x07\x07");
        assert_eq!(out.title.as_deref(), Some("sw1#"));
        assert!(out.bell);
    }

    /// A title is a few words. One a megabyte long is kept whole, and the device can then
    /// have the terminal keep thousands of copies of it.
    #[test]
    fn a_title_from_a_device_is_kept_short() {
        let mut t = core();
        let mut bytes = b"\x1b]0;".to_vec();
        bytes.extend(std::iter::repeat_n(b'a', 1 << 20));
        bytes.push(7);
        let title = t.feed(&bytes).title.expect("a title");
        assert!(
            title.len() <= 4096,
            "a title of {} bytes was kept",
            title.len()
        );
    }

    #[test]
    fn scrollback_keeps_history() {
        let mut t = core();
        for i in 0..50 {
            t.feed(format!("line {i}\r\n").as_bytes());
        }
        assert_eq!(t.term.grid().history_size(), 47);
        t.scroll(Scroll::Top);
        assert_eq!(t.term.grid().display_offset(), 47);
    }

    #[test]
    fn tracks_modes_that_key_encoding_needs() {
        let mut t = core();
        assert!(!t.mode().contains(TermMode::APP_CURSOR));
        t.feed(b"\x1b[?1h\x1b[?2004h\x1b[?1000;1006h");
        let mode = t.mode();
        assert!(mode.contains(TermMode::APP_CURSOR));
        assert!(mode.contains(TermMode::BRACKETED_PASTE));
        assert!(mode.contains(TermMode::MOUSE_REPORT_CLICK));
        assert!(mode.contains(TermMode::SGR_MOUSE));
    }

    /// The terminal library cannot hold a double-width character in a single column: it
    /// panics when one arrives, and resizing a screen that already shows one never returns.
    /// The window never asks for one column today, but nothing here stops the next caller.
    #[test]
    fn resize_refuses_a_single_column() {
        let mut t = core();
        t.resize(TermSize { cols: 1, rows: 4 });
        assert_eq!(t.size(), TermSize { cols: 20, rows: 4 });
    }

    /// A string that never ends must not be collected without limit, and text after a
    /// string that does end must come through untouched.
    #[test]
    fn an_unended_string_is_cut_and_later_text_is_kept() {
        let mut t = core();
        let mut bytes = b"\x1b]0;".to_vec();
        bytes.extend(std::iter::repeat_n(b'a', 10 * MAX_OSC));
        let out = t.feed(&bytes);
        assert!(out.title.is_none());
        // The string ends with a bell, even though most of it was dropped.
        let out = t.feed(b"\x07ok");
        assert!(out.title.expect("a title").len() <= MAX_OSC);
        assert!(t.visible_lines()[0].starts_with("ok"));
        // An escape and a backslash end one as well.
        t.feed(b"\x1b]0;x\x1b\\more");
        assert!(t.visible_lines()[0].contains("okmore"));
    }

    #[test]
    fn releasing_an_overdue_hold_says_so() {
        let mut t = core();
        assert!(!t.release_overdue_hold());
        t.feed(b"\x1b[?2026h");
        t.feed(b"held");
        assert!(!t.release_overdue_hold());
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(t.release_overdue_hold());
        assert!(t.visible_lines()[0].contains("held"));
        assert!(!t.release_overdue_hold());
    }

    #[test]
    fn a_one_column_terminal_is_made_two() {
        let t = TermCore::new(TermSize { cols: 1, rows: 4 }, 10);
        assert_eq!(t.size().cols, 2);
    }

    #[test]
    fn resize_ignores_nonsense() {
        let mut t = core();
        t.resize(TermSize { cols: 0, rows: 0 });
        assert_eq!(t.size(), TermSize { cols: 20, rows: 4 });
        t.resize(TermSize { cols: 40, rows: 10 });
        assert_eq!(t.term.columns(), 40);
    }
}
