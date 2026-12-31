//! Waiting for a test container's SSH server, instead of for a fixed time.

use std::io::Read;
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// Waits until the container's SSH server answers. Docker opens the port before the
/// server behind it is listening, so being able to connect is not enough.
#[track_caller]
pub fn wait_for_ssh(port: u16) {
    let answers = || {
        let mut said = [0; 4];
        let mut server = TcpStream::connect(("127.0.0.1", port))?;
        server.set_read_timeout(Some(Duration::from_secs(1)))?;
        server.read_exact(&mut said)?;
        std::io::Result::Ok(said == *b"SSH-")
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while !answers().unwrap_or(false) {
        assert!(Instant::now() < deadline, "the SSH server never answered");
        std::thread::sleep(Duration::from_millis(20));
    }
}
