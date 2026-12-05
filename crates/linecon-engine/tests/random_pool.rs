//! PuTTY's random pool outlives the sessions that use it. Building the pool runs slow
//! system commands on some machines, and while it is built no session reads or writes.
//! It is built only when something needs it, so a run with no SSH never pays for it.
//! This file holds a single test so no other session can keep the pool up for it.

use std::time::{Duration, Instant};

use linecon_engine::settings::Settings;
use linecon_engine::{random_pool_live, Event, RecvError, Session};

#[test]
fn the_random_pool_is_built_on_first_use_and_stays_up_after_the_last_ssh_session_closes() {
    assert!(
        !random_pool_live(),
        "the random pool was built before anything needed it"
    );
    // Nothing listens on this port, so the session closes as soon as it starts.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let session = Session::open(&Settings::ssh("127.0.0.1", port, "nobody")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "the session never closed");
        match session.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Closed { .. }) | Err(RecvError::Disconnected) => break,
            Ok(_) | Err(RecvError::Timeout) => {}
        }
    }
    drop(session);
    assert!(
        random_pool_live(),
        "the random pool was torn down with the last session and must be built again"
    );
}
