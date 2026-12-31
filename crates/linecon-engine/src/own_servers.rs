//! Keeps test programs from connecting to anything but a server they started themselves.
//!
//! Tests open sessions on made-up addresses to look at what is on screen. On a network that
//! uses one of those addresses the connection would reach somebody's real device. Built only
//! with the `test-hooks` feature, which no release build turns on.

use std::sync::OnceLock;

/// Set for a program that a test starts, to turn the rule on in it as well. Nothing turns the
/// rule off.
pub const TURN_ON: &str = "LINECON_TEST_OWN_SERVERS_ONLY";

/// The lowest port a test's server listens on. Real services sit below it.
const FIRST_TEST_PORT: u16 = 20_000;

/// Nothing listens here, so a test that needs a refused connection gets one from this machine.
const CLOSED_PORT: u16 = 1;

/// Whether the rule is on in this program. Cargo runs test programs from its `deps` folder, so
/// a new test has it without asking, and `target/debug/linecon` run by hand still connects.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os(TURN_ON).is_some()
            || std::env::current_exe().is_ok_and(|exe| {
                exe.parent()
                    .and_then(|folder| folder.file_name())
                    .is_some_and(|folder| folder == "deps")
            })
    })
}

/// Whether a connection must not be made: the rule is on, and this can't be a test's own server.
pub(crate) fn refused(host: &str, port: u16) -> bool {
    on() && !(is_this_machine(host) && (port >= FIRST_TEST_PORT || port == CLOSED_PORT))
}

/// Whether a name must not be looked up, since that asks a real name server.
pub fn look_up_refused(host: &str) -> bool {
    on() && !is_this_machine(host)
}

fn is_this_machine(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// The error for a lookup or connection that was not made.
pub fn error(host: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("a test may not reach {host}, only servers it started"),
    )
}

/// Whether the connection these settings describe must not be made. Through a jump host or
/// proxy that is the first machine on the way, since it makes the rest.
pub(crate) fn session_refused(settings: &crate::settings::Settings) -> bool {
    if settings.get("Protocol") == Some("serial") {
        return false;
    }
    let first = |host: &str, port: &str| {
        let port = settings.get(port).and_then(|p| p.parse().ok()).unwrap_or(0);
        settings.get(host).is_some_and(|host| refused(host, port))
    };
    if settings.get("Jump.HostName").is_some() {
        first("Jump.HostName", "Jump.PortNumber")
    } else if settings.get("ProxyHost").is_some() {
        first("ProxyHost", "ProxyPort")
    } else {
        first("HostName", "PortNumber")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{JumpHost, Settings};

    #[test]
    fn the_rule_is_on_in_a_test_program() {
        assert!(on());
    }

    #[test]
    fn only_this_machine_on_a_test_port_is_let_through() {
        for host in ["127.0.0.1", "127.0.0.2", "::1", "[::1]", "localhost"] {
            assert!(!refused(host, 40000), "{host}");
            assert!(!refused(host, 1), "{host}");
            assert!(refused(host, 22), "{host}");
            assert!(!look_up_refused(host), "{host}");
        }
        for host in ["10.20.0.2", "192.0.2.1", "sw1.example", "127.0.0.1.example"] {
            assert!(refused(host, 40000), "{host}");
            assert!(refused(host, 1), "{host}");
            assert!(look_up_refused(host), "{host}");
        }
    }

    #[test]
    fn the_first_machine_on_the_way_is_the_one_that_counts() {
        let jump = |host: &str| {
            let jump = JumpHost {
                host: host.to_string(),
                port: 40000,
                user: String::new(),
            };
            let mut settings = Settings::ssh("10.20.0.2", 22, "admin");
            settings.via_jump_host(&jump, &Settings::new());
            settings
        };
        assert!(!session_refused(&jump("127.0.0.1")));
        assert!(session_refused(&jump("10.20.0.3")));
        assert!(session_refused(&Settings::ssh("10.20.0.2", 22, "admin")));
        assert!(!session_refused(&Settings::serial("COM1", 9600)));
    }

    /// Nothing is connected, and nothing is said about it: like a device that never answers.
    #[test]
    fn a_refused_session_stays_silent() {
        let settings = Settings::raw("127.0.0.1", 23);
        let session = crate::Session::open(&settings).unwrap();
        session.send(b"hello");
        assert!(matches!(
            session.recv_timeout(std::time::Duration::from_millis(300)),
            Err(crate::RecvError::Timeout)
        ));
    }
}
