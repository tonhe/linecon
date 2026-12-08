//! Optional sign-in for a telnet session: wait for the user name prompt, send the user
//! name, wait for the password prompt, send the password.
//!
//! The matcher is plain data in and out so it can be tested without a socket. It sends the
//! password at most once per connection, and only after a password prompt was seen on the
//! current line of the device's output.

use std::time::{Duration, Instant};

/// What the matcher wants done after it saw output or time pass.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Send the user name (and a carriage return).
    SendUser,
    /// Send the saved password (and a carriage return).
    SendPassword,
}

/// The settings for one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelnetLogin {
    /// Empty when the login has no user name: only the password prompt is waited for.
    pub user: String,
    pub user_prompts: Vec<String>,
    pub password_prompts: Vec<String>,
    pub timeout: Duration,
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    /// Waiting for the connection to come up.
    Idle,
    WaitUser(Instant),
    WaitPassword(Instant),
    /// The password went out. Watching for the device asking again, which means it refused.
    Sent(Instant),
    Done,
}

/// The longest stretch of the current line that is kept. A prompt is short.
const LINE_CAP: usize = 256;

pub struct Matcher {
    cfg: TelnetLogin,
    state: State,
    line: Vec<u8>,
    /// Where in an escape sequence the stripper is, kept across reads.
    esc: Esc,
    refused: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Esc {
    None,
    Start,
    Csi,
    Osc,
    OscEnd,
}

impl Matcher {
    pub fn new(cfg: TelnetLogin) -> Self {
        Matcher {
            cfg,
            state: State::Idle,
            line: Vec::new(),
            esc: Esc::None,
            refused: false,
        }
    }

    /// True once the password went out and the device then asked for a user name or a
    /// password again: it was refused, and sending it again could lock the account.
    pub fn refused(&self) -> bool {
        self.refused
    }

    /// True once it has sent what it will send, or given up.
    pub fn finished(&self) -> bool {
        self.state == State::Done
    }

    /// The connection is up: start the clock.
    ///
    /// The device may have spoken first, so what was seen so far is checked at once.
    pub fn started(&mut self, now: Instant) -> Step {
        if self.state != State::Idle {
            return Step::Nothing;
        }
        self.state = if self.cfg.user.is_empty() {
            State::WaitPassword(now)
        } else {
            State::WaitUser(now)
        };
        self.check(now)
    }

    /// The user typed or pasted something: they are signing in themselves.
    pub fn user_took_over(&mut self) {
        self.state = State::Done;
    }

    /// Time passing with no output. Gives up when a prompt took too long.
    pub fn tick(&mut self, now: Instant) {
        match self.state {
            State::WaitUser(since) | State::WaitPassword(since) | State::Sent(since)
                if now.duration_since(since) >= self.cfg.timeout =>
            {
                self.state = State::Done;
            }
            _ => {}
        }
    }

    pub fn feed(&mut self, data: &[u8], now: Instant) -> Step {
        self.tick(now);
        let mut step = Step::Nothing;
        for &b in data {
            if !self.strip(b) {
                continue;
            }
            match b {
                b'\n' => self.line.clear(),
                b'\r' | 0 => {}
                b if b < 0x20 && b != b'\t' => {}
                b => {
                    self.line.push(b);
                    if self.line.len() > LINE_CAP {
                        self.line.drain(..self.line.len() - LINE_CAP);
                    }
                    // Each chunk is checked at its end: a prompt is the tail of a line.
                }
            }
        }
        if !data.is_empty() {
            step = self.check(now);
        }
        step
    }

    /// Moves the escape-sequence parser; true when `b` is ordinary text.
    fn strip(&mut self, b: u8) -> bool {
        match self.esc {
            Esc::None => {
                if b == 0x1b {
                    self.esc = Esc::Start;
                    false
                } else {
                    true
                }
            }
            Esc::Start => {
                self.esc = match b {
                    b'[' => Esc::Csi,
                    b']' => Esc::Osc,
                    // A two-byte sequence such as ESC c or ESC =.
                    _ => Esc::None,
                };
                false
            }
            Esc::Csi => {
                if (0x40..=0x7e).contains(&b) {
                    self.esc = Esc::None;
                }
                false
            }
            Esc::Osc => {
                self.esc = match b {
                    0x07 => Esc::None,
                    0x1b => Esc::OscEnd,
                    _ => Esc::Osc,
                };
                false
            }
            Esc::OscEnd => {
                self.esc = Esc::None;
                false
            }
        }
    }

    fn line_ends_with(&self, prompts: &[String]) -> bool {
        let line = String::from_utf8_lossy(&self.line).to_lowercase();
        let line = line.trim_end();
        prompts.iter().any(|p| {
            let p = p.trim().to_lowercase();
            !p.is_empty() && line.ends_with(&p)
        })
    }

    fn check(&mut self, now: Instant) -> Step {
        match self.state {
            State::WaitUser(_) if self.line_ends_with(&self.cfg.user_prompts) => {
                self.line.clear();
                self.state = State::WaitPassword(now);
                Step::SendUser
            }
            State::WaitPassword(_) if self.line_ends_with(&self.cfg.password_prompts) => {
                self.line.clear();
                self.state = State::Sent(now);
                Step::SendPassword
            }
            State::Sent(_)
                if self.line_ends_with(&self.cfg.password_prompts)
                    || self.line_ends_with(&self.cfg.user_prompts) =>
            {
                self.refused = true;
                self.state = State::Done;
                Step::Nothing
            }
            // The device asked for the user name again: the login restarted, so leave it.
            State::WaitPassword(_) if self.line_ends_with(&self.cfg.user_prompts) => {
                self.state = State::Done;
                Step::Nothing
            }
            _ => Step::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> TelnetLogin {
        TelnetLogin {
            user: "admin".into(),
            user_prompts: vec!["login:".into(), "username:".into()],
            password_prompts: vec!["password:".into()],
            timeout: Duration::from_secs(10),
        }
    }

    fn live() -> (Matcher, Instant) {
        let t = Instant::now();
        let mut m = Matcher::new(cfg());
        let _ = m.started(t);
        (m, t)
    }

    /// The device can speak before the "connected" event is handled. The prompt it already
    /// sent must not be lost.
    #[test]
    fn a_prompt_that_arrived_before_the_connection_came_up_is_answered_then() {
        let t = Instant::now();
        let mut m = Matcher::new(cfg());
        assert_eq!(m.feed(b"Welcome\r\nlogin: ", t), Step::Nothing);
        assert_eq!(m.started(t), Step::SendUser);
        assert_eq!(m.feed(b"admin\r\nPassword: ", t), Step::SendPassword);
    }

    #[test]
    fn user_then_password_each_after_its_prompt() {
        let (mut m, t) = live();
        assert_eq!(m.feed(b"Welcome\r\nlogin: ", t), Step::SendUser);
        assert_eq!(m.feed(b"admin\r\nPassword: ", t), Step::SendPassword);
        assert!(!m.finished());
    }

    #[test]
    fn the_password_is_never_asked_for_when_its_prompt_never_appeared() {
        let (mut m, t) = live();
        assert_eq!(m.feed(b"login: ", t), Step::SendUser);
        // The password prompt never comes. Time runs out, then it shows up late.
        m.tick(t + Duration::from_secs(11));
        assert_eq!(
            m.feed(b"Password: ", t + Duration::from_secs(12)),
            Step::Nothing
        );
    }

    #[test]
    fn no_prompt_at_all_sends_nothing() {
        let (mut m, t) = live();
        assert_eq!(m.feed(b"some banner\r\n", t), Step::Nothing);
        m.tick(t + Duration::from_secs(11));
        assert!(m.finished());
        assert_eq!(
            m.feed(b"login: ", t + Duration::from_secs(12)),
            Step::Nothing
        );
    }

    #[test]
    fn a_repeated_password_prompt_after_a_failed_login_sends_nothing() {
        let (mut m, t) = live();
        m.feed(b"login: ", t);
        assert_eq!(m.feed(b"Password: ", t), Step::SendPassword);
        assert_eq!(m.feed(b"\r\nLogin incorrect\r\nlogin: ", t), Step::Nothing);
        assert_eq!(m.feed(b"Password: ", t), Step::Nothing);
    }

    #[test]
    fn a_prompt_after_the_password_was_sent_means_it_was_refused() {
        let (mut m, t) = live();
        m.feed(b"login: ", t);
        assert_eq!(m.feed(b"Password: ", t), Step::SendPassword);
        assert!(!m.finished() && !m.refused());
        assert_eq!(m.feed(b"\r\nLogin incorrect\r\nlogin: ", t), Step::Nothing);
        assert!(m.finished() && m.refused());
    }

    #[test]
    fn a_login_that_works_is_not_called_refused() {
        let (mut m, t) = live();
        m.feed(b"login: ", t);
        m.feed(b"Password: ", t);
        m.feed(b"\r\nLast login: today\r\nrouter# ", t);
        m.tick(t + Duration::from_secs(11));
        assert!(m.finished() && !m.refused());
    }

    #[test]
    fn a_banner_line_that_only_mentions_a_password_does_not_count() {
        let (mut m, t) = live();
        m.feed(b"login: ", t);
        assert_eq!(
            m.feed(b"Password: policy applies to all users\r\n", t),
            Step::Nothing
        );
        assert_eq!(m.feed(b"Password expires in 3 days\r\n", t), Step::Nothing);
        assert_eq!(m.feed(b"Password: ", t), Step::SendPassword);
    }

    #[test]
    fn a_prompt_split_across_reads_and_wrapped_in_colour_matches() {
        let (mut m, t) = live();
        assert_eq!(m.feed(b"\x1b[1mLog", t), Step::Nothing);
        assert_eq!(m.feed(b"in:\x1b[0m ", t), Step::SendUser);
        assert_eq!(m.feed(b"\x1b[3", t), Step::Nothing);
        assert_eq!(m.feed(b"1mPASS", t), Step::Nothing);
        assert_eq!(m.feed(b"WORD:", t), Step::SendPassword);
    }

    #[test]
    fn the_user_typing_first_cancels_it() {
        let (mut m, t) = live();
        m.user_took_over();
        assert_eq!(m.feed(b"login: ", t), Step::Nothing);
    }

    #[test]
    fn a_login_with_no_user_name_waits_only_for_the_password() {
        let t = Instant::now();
        let mut m = Matcher::new(TelnetLogin {
            user: String::new(),
            ..cfg()
        });
        let _ = m.started(t);
        assert_eq!(m.feed(b"Password: ", t), Step::SendPassword);
    }

    #[test]
    fn the_user_name_prompt_coming_back_while_waiting_for_the_password_gives_up() {
        let (mut m, t) = live();
        m.feed(b"login: ", t);
        assert_eq!(m.feed(b"\r\nlogin: ", t), Step::Nothing);
        assert_eq!(m.feed(b"Password: ", t), Step::Nothing);
    }

    #[test]
    fn nothing_is_matched_before_the_connection_is_up() {
        let t = Instant::now();
        let mut m = Matcher::new(cfg());
        assert_eq!(m.feed(b"login: ", t), Step::Nothing);
    }

    #[test]
    fn a_flood_of_text_keeps_the_line_short() {
        let (mut m, t) = live();
        m.feed(&vec![b'x'; 100_000], t);
        assert!(m.line.len() <= LINE_CAP);
        assert_eq!(m.feed(b" login: ", t), Step::SendUser);
    }
}
