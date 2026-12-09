//! The system notification for a watched word (#706). It never waits and never fails loudly: a
//! system with no notification service simply stays quiet, and the tab mark still shows.

use std::sync::atomic::{AtomicBool, Ordering};

/// The words of the notification for a session. It names the session and nothing the device
/// printed, so a notification on the lock screen shows no device output.
pub fn text(session: &str) -> (String, String) {
    let body = if session.trim().is_empty() {
        "A word you are watching showed up".to_string()
    } else {
        format!("A word you are watching showed up in {session}")
    };
    ("linecon".to_string(), body)
}

/// Whether a failure has been reported yet, so a system without a service says so once.
#[cfg(not(test))]
static REPORTED: AtomicBool = AtomicBool::new(false);

/// Says a failure once on the error stream and stays quiet after that.
fn report_once(reported: &AtomicBool, error: &str) -> bool {
    if reported.swap(true, Ordering::Relaxed) {
        return false;
    }
    eprintln!("system notifications are unavailable: {error}");
    true
}

/// Shows the notification on its own short-lived thread, since some systems take a while to
/// answer.
#[cfg(not(test))]
pub fn word_seen(session: &str) {
    let (title, body) = text(session);
    let spawned = std::thread::Builder::new()
        .name("notify".into())
        .spawn(move || {
            let shown = notify_rust::Notification::new()
                .summary(&title)
                .body(&body)
                .show();
            if let Err(e) = shown {
                report_once(&REPORTED, &e.to_string());
            }
        });
    if let Err(e) = spawned {
        report_once(&REPORTED, &e.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_names_the_session_and_no_device_output() {
        let (title, body) = text("core-sw1");
        assert_eq!(title, "linecon");
        assert!(body.contains("core-sw1"), "{body}");
        let (_, body) = text("  ");
        assert!(!body.contains("  "), "{body}");
    }

    #[test]
    fn a_failure_is_reported_once() {
        let flag = AtomicBool::new(false);
        assert!(report_once(&flag, "no service"));
        assert!(!report_once(&flag, "no service"));
        assert!(!report_once(&flag, "still none"));
    }
}
