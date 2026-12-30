//! Command-line access to the protocol engine, for scripts and for debugging a
//! device without the UI.

use std::io::{IsTerminal, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use linecon_config::{ConfigLocation, NO_USER_FOLDER};
use linecon_engine::hostkeys::KnownHostsFile;
use zeroize::Zeroize;

use linecon_engine::algorithms::{AlgorithmPolicy, SshVersion};
use linecon_engine::negotiation::{self, NegotiationFailure};
use linecon_engine::settings::Settings;
use linecon_engine::{Event, HostKeyVerdict, RecvError, Session, Special};

const USAGE: &str = "\
linecon0 (line con 0)

usage:
  linecon --help | -h | help
  linecon --version
  linecon --licenses
  linecon ssh <host> [port] <user> [--legacy] [--ssh1]
  linecon ssh [user@]host[:port] [user] [-p <port>] [--legacy] [--ssh1]
  linecon telnet <host>[:port] | <host> [port] | <host> -p <port>
  linecon raw <host> <port>
  linecon serial <line> <baud>
  linecon probe <host> [port]
  linecon mcp                     stdio bridge for an MCP client
  linecon --open <session name or link>   start the window with that session open

At the start of a line, ~. disconnects, ~b sends a break and ~~ types a tilde.
";

/// A mistake on the command line: the line that says what was wrong, and where the usage is.
fn bad(what: &str) -> i32 {
    eprintln!("{what}\nsee linecon --help");
    2
}

const SSH_FORM: &str = "linecon ssh <host> [port] <user>";

fn port_text(word: &str) -> Option<u16> {
    word.parse::<u16>().ok().filter(|p| *p != 0)
}

fn not_a_port(word: &str) -> String {
    format!("{word} is not a port (1 to 65535)")
}

pub fn run(args: Vec<String>) -> i32 {
    let flags: Vec<&str> = args
        .iter()
        .filter(|a| a.starts_with("--"))
        .map(String::as_str)
        .collect();
    let words: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(String::as_str)
        .collect();
    if words.as_slice() == ["mcp"] {
        let Some(location) = ConfigLocation::detect() else {
            eprintln!("{NO_USER_FOLDER}");
            return 1;
        };
        let path = location.mcp_rendezvous_file();
        return match crate::mcp::bridge(&path, std::io::stdin(), std::io::stdout()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    if flags.contains(&"--help")
        || words.as_slice() == ["help"]
        || args
            .iter()
            .any(|a| a == "-h" || (cfg!(windows) && a == "/?"))
    {
        print!("{USAGE}");
        return 0;
    }
    if flags.contains(&"--licenses") {
        print!("{}", licenses());
        return 0;
    }
    if flags.contains(&"--version") {
        println!("{}", version_line());
        return 0;
    }
    if let Some(bad) = unknown_option(&args) {
        eprintln!("{bad}");
        return 2;
    }
    let mut policy = if flags.contains(&"--legacy") {
        AlgorithmPolicy::legacy()
    } else {
        AlgorithmPolicy::modern()
    };
    if flags.contains(&"--ssh1") {
        policy.version = SshVersion::V1;
    }
    let (words, dash_p) = match take_dash_p(&words) {
        Ok(found) => found,
        Err(Refused::Form(what)) => return bad(&what),
        Err(Refused::Twice) => return bad("port given twice"),
    };
    let settings = match words.as_slice() {
        ["ssh", rest @ ..] => match ssh_target(rest, dash_p) {
            Ok((host, port, user)) => ssh(&host, port, &user, &policy),
            Err(Refused::Twice) => return bad("port given twice"),
            Err(Refused::Form(what)) => return bad(&what),
        },
        ["telnet", rest @ ..] => match telnet_target(rest, dash_p) {
            Ok((host, port)) => Settings::telnet(&host, port),
            Err(Refused::Twice) => return bad("port given twice"),
            Err(Refused::Form(what)) => return bad(&what),
        },
        ["raw", host, port] if dash_p.is_none() => match port_text(port) {
            Some(port) => Settings::raw(host, port),
            None => return bad(&not_a_port(port)),
        },
        ["serial", line, baud] if dash_p.is_none() => match baud.parse() {
            Ok(baud) => Settings::serial(line, baud),
            Err(_) => {
                return bad(&format!(
                    "{baud} is not a baud rate (a number such as 9600)"
                ))
            }
        },
        ["probe", host] if dash_p.is_none() => return probe(host, 22),
        ["probe", host, port] if dash_p.is_none() => match port_text(port) {
            Some(port) => return probe(host, port),
            None => return bad(&not_a_port(port)),
        },
        [] => return bad("no command given"),
        [command @ ("raw" | "serial" | "probe"), ..] => {
            let form = match *command {
                "raw" => "raw needs a host and a port: linecon raw <host> <port>",
                "serial" => "serial needs a line and a baud rate: linecon serial <line> <baud>",
                _ => "probe needs a host: linecon probe <host> [port]",
            };
            return bad(if dash_p.is_some() {
                "-p only goes with ssh and telnet"
            } else {
                form
            });
        }
        [command, ..] => return bad(&format!("unknown command {command}")),
    };
    connect(&settings, &policy)
}

const OPTIONS: [&str; 5] = ["--help", "--licenses", "--version", "--legacy", "--ssh1"];

/// The first option that is not one of ours, as the line to print: what it was, and the
/// real option it is close to when there is one.
fn unknown_option(args: &[String]) -> Option<String> {
    let bad = args.iter().find(|a| {
        a.starts_with("--") && !OPTIONS.contains(&a.as_str())
            || a.starts_with('-')
                && !a.starts_with("--")
                && !["-p", "-h"].contains(&a.as_str())
                && a.len() > 1
    })?;
    let near = OPTIONS
        .iter()
        .map(|o| (edit_distance(bad, o), o))
        .filter(|(d, _)| *d <= 2)
        .min()
        .map(|(_, o)| *o);
    Some(match near {
        Some(o) => format!("unknown option {bad}; did you mean {o}?"),
        None => format!("unknown option {bad}"),
    })
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = (diag + usize::from(ca != *cb)).min(row[j] + 1).min(up + 1);
            diag = up;
        }
    }
    row[b.len()]
}

enum Refused {
    /// Not a form we know, with the line that says what was wrong.
    Form(String),
    /// The port was given in two places.
    Twice,
}

/// Takes `-p <port>` out of the words. A `-p` with no usable number is a wrong form.
fn take_dash_p<'a>(words: &[&'a str]) -> Result<(Vec<&'a str>, Option<u16>), Refused> {
    let mut rest = Vec::new();
    let mut port = None;
    let mut it = words.iter();
    while let Some(word) = it.next() {
        if *word == "-p" {
            let n = it
                .next()
                .ok_or_else(|| Refused::Form("-p needs a port number".to_owned()))?;
            let n = port_text(n).ok_or_else(|| Refused::Form(not_a_port(n)))?;
            if port.replace(n).is_some() {
                return Err(Refused::Twice);
            }
        } else {
            rest.push(*word);
        }
    }
    Ok((rest, port))
}

/// Splits `[user@]host[:port]`, with `[2001:db8::1]:2222` for an IPv6 address. A bare
/// IPv6 address (more than one colon, no brackets) is all host.
fn split_target(spec: &str) -> Option<(Option<&str>, &str, Option<u16>)> {
    let (user, rest) = match spec.rfind('@') {
        Some(at) => (Some(&spec[..at]).filter(|u| !u.is_empty()), &spec[at + 1..]),
        None => (None, spec),
    };
    if spec.contains('@') && user.is_none() {
        return None;
    }
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (host, after) = inner.split_once(']')?;
        match after {
            "" => (host, None),
            _ => (host, Some(after.strip_prefix(':')?.parse().ok()?)),
        }
    } else if rest.matches(':').count() == 1 {
        let (host, port) = rest.split_once(':')?;
        (host, Some(port.parse().ok()?))
    } else {
        (rest, None)
    };
    (!host.is_empty()).then_some((user, host, port))
}

fn port_word(word: &str) -> Result<u16, Refused> {
    port_text(word).ok_or_else(|| Refused::Form(not_a_port(word)))
}

/// `ssh <host> [port] <user>` as before, and `[user@]host[:port] [user]` with `-p`.
fn ssh_target(rest: &[&str], dash_p: Option<u16>) -> Result<(String, u16, String), Refused> {
    let (spec, more) = rest
        .split_first()
        .ok_or_else(|| Refused::Form(format!("ssh needs a host and a user: {SSH_FORM}")))?;
    let (at_user, host, spec_port) = split_target(spec)
        .ok_or_else(|| Refused::Form(format!("{spec} is not a host: {SSH_FORM}")))?;
    let mut port = spec_port;
    let mut set_port = |p: u16| match port.replace(p) {
        Some(_) => Err(Refused::Twice),
        None => Ok(()),
    };
    if let Some(p) = dash_p {
        set_port(p)?;
    }
    let mut user = at_user.map(str::to_owned);
    match (more, at_user) {
        ([], _) => {}
        ([word], None) => user = Some((*word).to_owned()),
        ([word], Some(_)) => set_port(port_word(word)?)?,
        ([p, word], None) => {
            set_port(port_word(p)?)?;
            user = Some((*word).to_owned());
        }
        _ => {
            return Err(Refused::Form(format!(
                "too many words after ssh: {SSH_FORM}"
            )))
        }
    }
    let user = user
        .filter(|u| !u.is_empty())
        .ok_or_else(|| Refused::Form(format!("ssh needs a user: {SSH_FORM}")))?;
    Ok((host.to_owned(), port.unwrap_or(22), user))
}

/// `telnet <host> [port]`, and `host:port` or `-p`.
fn telnet_target(rest: &[&str], dash_p: Option<u16>) -> Result<(String, u16), Refused> {
    let form = "linecon telnet <host>[:port] | <host> [port]";
    let (spec, more) = rest
        .split_first()
        .ok_or_else(|| Refused::Form(format!("telnet needs a host: {form}")))?;
    let (user, host, spec_port) =
        split_target(spec).ok_or_else(|| Refused::Form(format!("{spec} is not a host: {form}")))?;
    if user.is_some() {
        return Err(Refused::Form(format!("telnet takes no user: {form}")));
    }
    let mut port = spec_port;
    let mut set_port = |p: u16| match port.replace(p) {
        Some(_) => Err(Refused::Twice),
        None => Ok(()),
    };
    if let Some(p) = dash_p {
        set_port(p)?;
    }
    match more {
        [] => {}
        [word] => set_port(port_word(word)?)?,
        _ => {
            return Err(Refused::Form(format!(
                "too many words after telnet: {form}"
            )))
        }
    }
    Ok((host.to_owned(), port.unwrap_or(23)))
}

fn ssh(host: &str, port: u16, user: &str, policy: &AlgorithmPolicy) -> Settings {
    let mut settings = Settings::ssh(host, port, user);
    settings.algorithms(policy).terminal_size(80, 24);
    settings
}

fn probe(host: &str, port: u16) -> i32 {
    match negotiation::probe(host, port, Duration::from_secs(10)) {
        Ok(offer) => {
            println!("server:       {}", offer.banner);
            println!("key exchange: {}", offer.kex.join(","));
            println!("host key:     {}", offer.host_keys.join(","));
            println!("cipher:       {}", offer.ciphers_c2s.join(","));
            println!("mac:          {}", offer.macs_c2s.join(","));
            0
        }
        Err(e) => {
            eprintln!("probe failed: {e}");
            1
        }
    }
}

/// Puts the local terminal in raw mode for the life of a session, so keys reach
/// the device as typed. Input that is not a terminal is left alone.
struct RawMode {
    active: bool,
}

impl RawMode {
    fn enable() -> Self {
        let active =
            std::io::stdin().is_terminal() && crossterm::terminal::enable_raw_mode().is_ok();
        Self { active }
    }

    fn restore(&self) {
        if self.active {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Writes local text, with the carriage returns raw mode no longer adds for us.
fn say(text: &str) {
    let mut err = std::io::stderr();
    let _ = err.write_all(text.replace('\n', "\r\n").as_bytes());
    let _ = err.flush();
}

/// Decides where typed bytes go: one thread reads stdin, so a question and the
/// session can never compete for the same keystroke.
struct Input {
    answering: AtomicBool,
    local_echo: AtomicBool,
    answers: Mutex<Option<mpsc::Sender<u8>>>,
    /// Nothing more will be typed, so a question must not wait for an answer.
    closed: AtomicBool,
}

/// Reads one answer from the keyboard while the session waits.
fn ask(input: &Input, question: &str, echo: bool) -> Option<String> {
    // Ready before asking: an answer typed the moment the question appears must not
    // go to the session instead.
    let (tx, rx) = mpsc::channel();
    {
        let mut answers = input.answers.lock().unwrap();
        // Checked under the same lock the reader closes with, so an end of input that
        // happens now is not missed.
        if input.closed.load(Ordering::SeqCst) {
            return None;
        }
        *answers = Some(tx);
    }
    input.answering.store(true, Ordering::SeqCst);
    say(question);
    let mut line: Vec<u8> = Vec::new();
    let answer = loop {
        match rx.recv() {
            Ok(b'\r' | b'\n') => break Some(line.clone()),
            Ok(0x03 | 0x04) | Err(_) => break None,
            Ok(0x7f | 0x08) => {
                if line.pop().is_some() && echo {
                    say("\u{8} \u{8}");
                }
            }
            Ok(byte) => {
                line.push(byte);
                if echo {
                    let _ = std::io::stderr().write_all(&[byte]);
                    let _ = std::io::stderr().flush();
                }
            }
        }
    };
    input.answering.store(false, Ordering::SeqCst);
    *input.answers.lock().unwrap() = None;
    say("\n");
    let text = answer.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    line.zeroize();
    text
}

/// Handles `~.` and `~b` at the start of a line, as ssh does with its escape.
#[derive(Default)]
struct Escapes {
    mid_line: bool,
    tilde: bool,
}

enum Typed {
    Data(Vec<u8>),
    Break,
    Quit,
}

impl Escapes {
    fn feed(&mut self, bytes: &[u8]) -> Vec<Typed> {
        let mut out = Vec::new();
        let mut data = Vec::new();
        for &byte in bytes {
            if self.tilde {
                self.tilde = false;
                match byte {
                    b'.' | b'b' => {
                        if !data.is_empty() {
                            out.push(Typed::Data(std::mem::take(&mut data)));
                        }
                        out.push(if byte == b'.' {
                            Typed::Quit
                        } else {
                            Typed::Break
                        });
                        continue;
                    }
                    b'~' => {
                        data.push(b'~');
                        self.mid_line = true;
                        continue;
                    }
                    _ => data.push(b'~'),
                }
            } else if byte == b'~' && !self.mid_line {
                self.tilde = true;
                continue;
            }
            data.push(byte);
            self.mid_line = !matches!(byte, b'\r' | b'\n');
        }
        if !data.is_empty() {
            out.push(Typed::Data(data));
        }
        out
    }
}

fn connect(settings: &Settings, policy: &AlgorithmPolicy) -> i32 {
    let mut policy = policy.clone();
    // "Trust and remember" has to outlive this process.
    let Some(location) = ConfigLocation::detect() else {
        eprintln!("{NO_USER_FOLDER}");
        return 1;
    };
    if let Some(note) = linecon_config::winget_note(&location) {
        if linecon_config::note_unseen(&location, "winget-note-cli", &note) {
            eprintln!("{note}");
            linecon_config::note_seen(&location, "winget-note-cli", &note);
        }
    }
    match KnownHostsFile::open(&location.known_hosts_file()) {
        Ok(store) => linecon_engine::set_hostkey_store(Arc::new(store)),
        Err(e) => eprintln!("known hosts unavailable, keys will not be remembered: {e}"),
    }

    let mut settings = settings.clone();
    if let Ok((cols, rows)) = crossterm::terminal::size() {
        settings.terminal_size(cols, rows);
    }
    let mut session = match Session::open(&settings) {
        Ok(session) => Arc::new(session),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    // The reader thread sends to whichever session is current, so reconnecting
    // for SSH-1 does not need a second reader competing for the keyboard.
    let current = Arc::new(Mutex::new(session.clone()));
    let raw = Arc::new(RawMode::enable());
    let input = Arc::new(Input {
        answering: AtomicBool::new(false),
        local_echo: AtomicBool::new(false),
        answers: Mutex::new(None),
        closed: AtomicBool::new(false),
    });

    {
        let current = current.clone();
        let input = input.clone();
        let raw = raw.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 4096];
            let mut escapes = Escapes::default();
            while let Ok(n) = stdin.read(&mut buf) {
                let session = current.lock().unwrap().clone();
                if n == 0 {
                    session.special(Special::Eof);
                    break;
                }
                if input.answering.load(Ordering::SeqCst) {
                    if let Some(tx) = input.answers.lock().unwrap().as_ref() {
                        for &byte in &buf[..n] {
                            let _ = tx.send(byte);
                        }
                    }
                    continue;
                }
                for typed in escapes.feed(&buf[..n]) {
                    match typed {
                        Typed::Data(data) => {
                            session.send(&data);
                            if input.local_echo.load(Ordering::Relaxed) {
                                let mut out = std::io::stdout();
                                let _ = out.write_all(&data);
                                let _ = out.flush();
                            }
                        }
                        Typed::Break => session.special(Special::Break),
                        Typed::Quit => {
                            raw.restore();
                            std::process::exit(0);
                        }
                    }
                }
            }
            // No more input: a question waiting for an answer gets none instead of
            // waiting forever, and so does any asked later.
            let mut answers = input.answers.lock().unwrap();
            input.closed.store(true, Ordering::SeqCst);
            answers.take();
        });
    }

    let mut stdout = std::io::stdout();
    let mut failure = None;
    let mut size = crossterm::terminal::size().ok();
    loop {
        let new_size = crossterm::terminal::size().ok();
        if new_size != size {
            size = new_size;
            if let Some((cols, rows)) = size {
                session.resize(cols, rows);
            }
        }
        match session.recv_timeout(Duration::from_millis(250)) {
            Ok(Event::Output {
                data,
                stderr: false,
            }) => {
                let _ = stdout.write_all(&data);
                let _ = stdout.flush();
            }
            Ok(Event::Output { data, stderr: true }) => {
                say(&String::from_utf8_lossy(&data));
            }
            Ok(Event::EchoEdit { echo, .. }) => input.local_echo.store(echo, Ordering::Relaxed),
            Ok(Event::Prompt(prompt)) => {
                if let Some(text) = prompt.instruction.as_ref().filter(|t| !t.is_empty()) {
                    say(&format!("{text}\n"));
                }
                let mut answers = Vec::new();
                for field in &prompt.fields {
                    match ask(&input, &field.text, field.echo) {
                        Some(answer) => answers.push(answer),
                        None => break,
                    }
                }
                if answers.len() == prompt.fields.len() {
                    let refs: Vec<&str> = answers.iter().map(String::as_str).collect();
                    session.answer_prompt(&refs);
                } else {
                    session.cancel_prompt();
                }
                for answer in &mut answers {
                    answer.zeroize();
                }
            }
            Ok(Event::HostKey(key)) => {
                if !key.known_types.is_empty() {
                    say(&other_type_warning(&key.known_types, &key.key_type));
                }
                if key.unread {
                    say(
                        "The file with the remembered host keys could not be read, so this host \
                         may have a saved key that is not shown here.\n",
                    );
                }
                say(&format!("{}\n", key.description));
                let answer = ask(&input, "Trust this key? [y]es/[o]nce/[n]o: ", true);
                let verdict = match answer.as_deref().map(str::trim) {
                    Some("y" | "yes") => HostKeyVerdict::AcceptAndStore,
                    Some("o" | "once") => HostKeyVerdict::AcceptOnce,
                    _ => HostKeyVerdict::Reject,
                };
                if verdict == HostKeyVerdict::Reject {
                    failure.get_or_insert_with(|| "the host key was not trusted".to_string());
                }
                session.answer_hostkey(verdict);
            }
            Ok(Event::WeakCrypto { description }) => {
                if negotiation::weak_is_acceptable(&description) {
                    session.answer_weak(true);
                } else {
                    // Reported once, with the rest of the failure, when it closes.
                    failure = Some(description);
                    session.answer_weak(false);
                }
            }
            Ok(Event::Fatal(reason)) => {
                failure.get_or_insert(reason);
            }
            Ok(Event::Closed {
                exit_code, reason, ..
            }) => {
                let reason = failure.take().or(reason);
                if let Some(reason) = &reason {
                    if negotiation::should_fall_back_to_ssh1(reason, &policy) {
                        eprint!(
                            "WARNING: this device only offered SSH-1, which is weak. Falling \
                             back to SSH-1 because --legacy is on.\r\n"
                        );
                        // Same reader thread, new session: it follows `current`.
                        policy.version = SshVersion::V1;
                        settings.algorithms(&policy);
                        match Session::open(&settings) {
                            Ok(new) => {
                                session = Arc::new(new);
                                *current.lock().unwrap() = session.clone();
                                continue;
                            }
                            Err(e) => {
                                raw.restore();
                                eprintln!("{e}");
                                return 1;
                            }
                        }
                    }
                    raw.restore();
                    report_failure(reason, &settings, &policy);
                }
                raw.restore();
                // PuTTY reports 0 for a connection it abandoned, so a failure has to win.
                return match exit_code {
                    Some(code) if code != 0 => code,
                    _ => i32::from(reason.is_some()),
                };
            }
            Ok(_) | Err(RecvError::Timeout) => {}
            Err(RecvError::Disconnected) => {
                raw.restore();
                eprintln!("the protocol engine stopped");
                return 1;
            }
        }
    }
}

fn report_failure(reason: &str, settings: &Settings, policy: &AlgorithmPolicy) {
    if !negotiation::is_negotiation_failure(reason) {
        eprintln!("{reason}");
        return;
    }
    let host = settings.get("HostName").unwrap_or_default();
    let port = settings
        .get("PortNumber")
        .and_then(|p| p.parse().ok())
        .unwrap_or(22);
    let offer = negotiation::probe(host, port, Duration::from_secs(5)).ok();
    eprint!("{}", NegotiationFailure::new(reason, policy, offer));
}

/// Said when a host offers a key of a type other than the ones trusted for it before.
fn other_type_warning(known: &[String], offered: &str) -> String {
    use linecon_engine::hostkeys::type_label;
    let known: Vec<_> = known.iter().map(|t| type_label(t)).collect();
    format!(
        "WARNING: this host is known with a different key ({}), and is now offering {}. This \
         is also what someone intercepting the connection would do.\n",
        known.join(", "),
        type_label(offered)
    )
}

#[cfg(test)]
mod licence_tests {
    #[test]
    fn the_notices_are_in_the_program() {
        let text = super::licenses();
        assert!(text.contains("Simon Tatham"));
        assert!(text.contains("Permission is hereby granted"));
        assert!(text.contains("SIL OPEN FONT LICENSE"));
        assert!(text.contains("alacritty_terminal"));
    }
}

#[cfg(test)]
mod target_tests {
    use super::*;

    fn ssh_of(words: &[&str], p: Option<u16>) -> Option<(String, u16, String)> {
        ssh_target(words, p).ok()
    }

    #[test]
    fn ssh_keeps_the_old_form_and_takes_the_usual_ones() {
        let want = |h: &str, p: u16, u: &str| Some((h.to_owned(), p, u.to_owned()));
        assert_eq!(ssh_of(&["h", "admin"], None), want("h", 22, "admin"));
        assert_eq!(
            ssh_of(&["h", "2222", "admin"], None),
            want("h", 2222, "admin")
        );
        assert_eq!(ssh_of(&["admin@h"], None), want("h", 22, "admin"));
        assert_eq!(ssh_of(&["admin@h"], Some(2222)), want("h", 2222, "admin"));
        assert_eq!(ssh_of(&["h:2222", "admin"], None), want("h", 2222, "admin"));
        assert_eq!(ssh_of(&["admin@h:2222"], None), want("h", 2222, "admin"));
        assert_eq!(
            ssh_of(&["admin@[2001:db8::1]:2222"], None),
            want("2001:db8::1", 2222, "admin")
        );
        assert_eq!(
            ssh_of(&["2001:db8::1", "admin"], None),
            want("2001:db8::1", 22, "admin")
        );
    }

    #[test]
    fn ssh_refuses_what_it_cannot_read() {
        assert!(ssh_of(&["h"], None).is_none(), "no user");
        assert!(ssh_of(&[], None).is_none());
        assert!(ssh_of(&["@h"], None).is_none());
        assert!(ssh_of(&["h:x", "admin"], None).is_none());
        assert!(ssh_of(&["[::1", "admin"], None).is_none());
        assert!(matches!(
            ssh_target(&["a@h:1"], Some(2)),
            Err(Refused::Twice)
        ));
        assert!(matches!(
            ssh_target(&["h:1", "2", "a"], None),
            Err(Refused::Twice)
        ));
    }

    #[test]
    fn telnet_takes_host_port_in_any_of_three_ways() {
        let t = |w: &[&str], p| telnet_target(w, p).ok();
        assert_eq!(t(&["h"], None), Some(("h".into(), 23)));
        assert_eq!(t(&["h", "2323"], None), Some(("h".into(), 2323)));
        assert_eq!(t(&["h:2323"], None), Some(("h".into(), 2323)));
        assert_eq!(t(&["h"], Some(2323)), Some(("h".into(), 2323)));
        assert!(t(&["a@h"], None).is_none());
    }

    #[test]
    fn dash_p_needs_a_number() {
        assert!(take_dash_p(&["ssh", "h", "-p"]).is_err());
        assert!(take_dash_p(&["ssh", "h", "-p", "x"]).is_err());
        let (rest, p) = take_dash_p(&["ssh", "h", "-p", "22"]).ok().unwrap();
        assert_eq!((rest, p), (vec!["ssh", "h"], Some(22)));
    }

    #[test]
    fn a_close_option_is_suggested() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            unknown_option(&args(&["ssh", "--legcy"])).as_deref(),
            Some("unknown option --legcy; did you mean --legacy?")
        );
        assert_eq!(
            unknown_option(&args(&["--ssh-1"])).as_deref(),
            Some("unknown option --ssh-1; did you mean --ssh1?")
        );
        assert_eq!(unknown_option(&args(&["--legacy", "-p", "1"])), None);
        assert_eq!(
            unknown_option(&args(&["-x"])).as_deref(),
            Some("unknown option -x")
        );
    }
}

/// What `--version` prints. Test builds that can be pointed at another update feed say so.
fn version_line() -> String {
    let marker = if cfg!(feature = "update-test-feed") {
        " (update-test-feed)"
    } else {
        ""
    };
    format!(
        "linecon {} (PuTTY {}){marker}",
        linecon_engine::VERSION,
        linecon_engine::PUTTY_COMMIT
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_different_key_type_warning_keeps_the_ecdsa_size() {
        let known = ["ecdsa-sha2-nistp256".to_string(), "rsa2".to_string()];
        let said = other_type_warning(&known, "ecdsa-sha2-nistp384");
        assert!(
            said.contains("(ECDSA 256, RSA), and is now offering ECDSA 384."),
            "{said}"
        );
    }

    fn run(e: &mut Escapes, bytes: &[u8]) -> String {
        let mut text = String::new();
        for typed in e.feed(bytes) {
            match typed {
                Typed::Data(d) => text.push_str(&String::from_utf8_lossy(&d)),
                Typed::Break => text.push_str("<BREAK>"),
                Typed::Quit => text.push_str("<QUIT>"),
            }
        }
        text
    }

    #[test]
    fn version_names_the_test_feed_only_in_test_builds() {
        let line = version_line();
        assert!(line.starts_with("linecon "), "{line}");
        assert_eq!(
            line.ends_with(" (update-test-feed)"),
            cfg!(feature = "update-test-feed"),
            "{line}"
        );
    }

    #[test]
    fn escapes_only_work_at_line_start() {
        let mut e = Escapes::default();
        assert_eq!(run(&mut e, b"~."), "<QUIT>");
        let mut e = Escapes::default();
        assert_eq!(run(&mut e, b"ls ~.\r~b"), "ls ~.\r<BREAK>");
    }

    #[test]
    fn tilde_passes_through_otherwise() {
        let mut e = Escapes::default();
        assert_eq!(run(&mut e, b"~~x"), "~x");
        let mut e = Escapes::default();
        assert_eq!(run(&mut e, b"~x"), "~x");
        // Split across reads.
        let mut e = Escapes::default();
        assert_eq!(run(&mut e, b"~"), "");
        assert_eq!(run(&mut e, b"."), "<QUIT>");
    }
}

/// Everything that has to travel with the program, all inside the one file it ships as.
pub fn licenses() -> String {
    format!(
        "linecon0\n--------\n{}\n\nPuTTY\n-----\n{}\n\n{}",
        include_str!("../../../LICENSE").trim(),
        include_str!("../../../vendor/putty/LICENCE").trim(),
        include_str!("../assets/NOTICES.txt"),
    )
}
