//! Whether Caps Lock is on. egui does not report it, so each system is asked its own way.
//! Linux has no portable answer (Wayland hides it from programs), so it says no there.

#[cfg(test)]
pub static FORCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True while the Caps Lock light is on.
pub fn is_on() -> bool {
    #[cfg(test)]
    if FORCED.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    system_state()
}

#[cfg(windows)]
fn system_state() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn GetKeyState(key: i32) -> i16;
    }
    const VK_CAPITAL: i32 = 0x14;
    // SAFETY: GetKeyState takes a key code and returns a number. It touches no memory of ours.
    // The low bit is the toggle state.
    unsafe { GetKeyState(VK_CAPITAL) & 1 != 0 }
}

#[cfg(target_os = "macos")]
fn system_state() -> bool {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGEventSourceFlagsState(state: i32) -> u64;
    }
    const COMBINED_SESSION_STATE: i32 = 1;
    const ALPHA_SHIFT_MASK: u64 = 0x0001_0000;
    // SAFETY: CGEventSourceFlagsState takes a state id and returns the modifier flags as a
    // number. It touches no memory of ours.
    unsafe { CGEventSourceFlagsState(COMBINED_SESSION_STATE) & ALPHA_SHIFT_MASK != 0 }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_state() -> bool {
    false
}
