//! A real sshd for tests, run as the current user on a loopback port.

use std::path::Path;

/// Ports to try sshd on, below the range the system hands out to outgoing connections, so
/// one that was free a moment ago is not taken by another test's connection meanwhile.
pub(crate) fn sshd_ports() -> impl Iterator<Item = u16> {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let seed = std::process::id() as u16 ^ NEXT.fetch_add(97, Ordering::SeqCst);
    (0..50u16).map(move |step| 20_000 + seed.wrapping_mul(31).wrapping_add(step * 7) % 10_000)
}

/// Starts sshd from the files in `dir`, on the first of `ports` that it gets. sshd says
/// itself when it is listening: a connection that succeeds may have reached something else.
/// `extra` goes at the end of its config.
pub(crate) fn start_sshd(
    dir: &Path,
    ports: impl Iterator<Item = u16>,
    extra: &str,
) -> (std::process::Child, u16) {
    let start = std::time::Instant::now();
    for port in ports {
        std::fs::write(
            dir.join("conf"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}/host\nStrictModes no\n\
                 UsePAM no\nPasswordAuthentication yes\nPidFile none\n{extra}",
                dir.display()
            ),
        )
        .unwrap();
        let mut sshd = std::process::Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(dir.join("conf"))
            .stderr(std::fs::File::create(dir.join("log")).unwrap())
            .spawn()
            .unwrap();
        let listening = format!("Server listening on 127.0.0.1 port {port}.");
        loop {
            // Read the exit first, so a log read after it is complete.
            let ended = sshd.try_wait().unwrap().is_some();
            let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
            if log.contains(&listening) {
                return (sshd, port);
            }
            if ended {
                break;
            }
            assert!(start.elapsed().as_secs() < 20, "sshd did not start: {log}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    // A bad config or key ends sshd too, and only its log tells that from a taken port.
    let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
    panic!("sshd got none of the ports: {log}");
}
