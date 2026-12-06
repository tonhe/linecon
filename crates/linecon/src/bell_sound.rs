//! The terminal bell's sound. Each system is asked its own way for its alert sound. It never
//! waits and never fails loudly: a system with no sound simply stays quiet.

/// Plays the system alert sound without blocking.
pub fn play() {
    play_system();
}

#[cfg(windows)]
fn play_system() {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBeep(kind: u32) -> i32;
    }
    // SAFETY: MessageBeep takes a number and plays a sound. It touches no memory of ours.
    // 0 is the default beep.
    unsafe {
        MessageBeep(0);
    }
}

#[cfg(target_os = "macos")]
fn play_system() {
    #[link(name = "AppKit", kind = "framework")]
    extern "C" {
        fn NSBeep();
    }
    // SAFETY: NSBeep takes nothing and plays the alert sound.
    unsafe {
        NSBeep();
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn play_system() {
    // No sound API is always present, so try the common players, the first that starts wins.
    // Each child is reaped on its own thread so none lingers.
    const PLAYERS: [(&str, &[&str]); 3] = [
        ("canberra-gtk-play", &["-i", "bell"]),
        ("paplay", &["/usr/share/sounds/freedesktop/stereo/bell.oga"]),
        (
            "pw-play",
            &["/usr/share/sounds/freedesktop/stereo/bell.oga"],
        ),
    ];
    std::thread::spawn(|| {
        for (program, args) in PLAYERS {
            let child = std::process::Command::new(program)
                .args(args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            if let Ok(mut child) = child {
                let _ = child.wait();
                return;
            }
        }
    });
}
