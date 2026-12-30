//! Click times when a frame is slow to draw.
//!
//! egui gives every event in a frame the time the frame started, and counts a double-click
//! from those times. When a frame is slow, the second click of a quick double-click can wait
//! for a frame that starts more than egui's double-click limit after the first one did, and the
//! two clicks count as two single clicks. This keeps the time each mouse button event was made
//! and gives the frame that time instead, so the clicks are as far apart as they were when they
//! were made. The window drawn on the processor notes the time itself. The window eframe draws
//! does it on macOS only, where the system says when each event was made.

#[cfg(target_os = "macos")]
use std::time::Duration;
use std::time::Instant;

#[derive(Default)]
pub struct ClickTimes {
    /// When the last mouse button event since the previous frame arrived.
    button: Option<Instant>,
    /// The time the previous frame was given, which a frame never goes back before.
    last: f64,
}

impl ClickTimes {
    /// Notes that a mouse button went down or up at `at`.
    pub fn button(&mut self, at: Instant) {
        self.button = Some(at);
    }

    /// Moves the frame's time back to when its last mouse button event arrived. `now` is when
    /// egui read the frame's time.
    pub fn stamp(&mut self, input: &mut egui::RawInput, now: Instant) {
        if let (Some(time), Some(at)) = (input.time, self.button.take()) {
            let waited = now.saturating_duration_since(at).as_secs_f64();
            input.time = Some((time - waited).max(self.last));
        }
        if let Some(time) = input.time {
            self.last = self.last.max(time);
        }
    }
}

/// [`ClickTimes`] for a window eframe draws, as an egui plugin: that reaches torn-off windows
/// too, which eframe's own input hook does not.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct WindowClicks {
    /// When the latest button event was made, until the frame that carries it.
    made: Option<Instant>,
    /// Each window has its own clock.
    windows: std::collections::HashMap<egui::ViewportId, ClickTimes>,
}

#[cfg(any(target_os = "macos", test))]
impl egui::Plugin for WindowClicks {
    fn debug_name(&self) -> &'static str {
        "click times"
    }

    fn input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        let clicks = self.windows.entry(input.viewport_id).or_default();
        // Another window's frame can come first; only the one with the click takes its time.
        let carries_it = input
            .events
            .iter()
            .any(|e| matches!(e, egui::Event::PointerButton { .. }));
        if let Some(at) = carries_it.then(|| self.made.take()).flatten() {
            clicks.button(at);
        }
        clicks.stamp(input, Instant::now());
    }
}

/// Notes that a mouse button event made at `at` is on its way to a frame of `ctx`.
#[cfg(any(target_os = "macos", test))]
fn button_made(ctx: &egui::Context, at: Instant) {
    ctx.with_plugin(|clicks: &mut WindowClicks| clicks.made = Some(at));
}

/// Watches the application's mouse button events, so the clicks in `ctx` keep the time they
/// were made. Call once, on the main thread.
#[cfg(target_os = "macos")]
pub fn watch(ctx: &egui::Context) {
    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    /// NSEventMask: left, right and other mouse buttons, down and up.
    const BUTTONS: u64 = 1 << 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 25 | 1 << 26;

    ctx.add_plugin(WindowClicks::default());
    let ctx = ctx.clone();
    let seen = RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
        // SAFETY: AppKit hands the monitor a live NSEvent, and `timestamp` and
        // `systemUptime` are both seconds since the machine started.
        let age: f64 = unsafe {
            let made: f64 = msg_send![event, timestamp];
            let process: *mut AnyObject = msg_send![class!(NSProcessInfo), processInfo];
            let now: f64 = msg_send![process, systemUptime];
            now - made
        };
        // An age out of range is a timestamp that cannot be trusted.
        if (0.0..5.0).contains(&age) {
            if let Some(at) = Instant::now().checked_sub(Duration::from_secs_f64(age)) {
                button_made(&ctx, at);
            }
        }
        event
    });
    // SAFETY: a class method that copies the block and returns the event unchanged from it. The
    // monitor is never removed: it lasts as long as the application.
    let _: *mut AnyObject = unsafe {
        msg_send![
            class!(NSEvent),
            addLocalMonitorForEventsMatchingMask: BUTTONS,
            handler: &*seen
        ]
    };
}

#[cfg(test)]
mod tests {
    use super::{button_made, ClickTimes, WindowClicks};
    use std::time::{Duration, Instant};

    /// A click that arrived before the previous frame started never moves time backwards.
    #[test]
    fn a_frame_never_goes_back_before_the_one_before() {
        let start = Instant::now();
        let at = |s: f64| start + Duration::from_secs_f64(s);
        let mut clicks = ClickTimes::default();
        let mut input = egui::RawInput {
            time: Some(2.0),
            ..Default::default()
        };
        clicks.stamp(&mut input, at(2.0));
        clicks.button(at(1.0));
        input.time = Some(3.0);
        clicks.stamp(&mut input, at(3.0));
        assert_eq!(input.time, Some(2.0));
        // With no click since, the next frame keeps its own time.
        input.time = Some(3.5);
        clicks.stamp(&mut input, at(3.5));
        assert_eq!(input.time, Some(3.5));
    }

    /// One frame of a window that is all one clickable area; says whether it was double-clicked.
    fn frame(ctx: &egui::Context, began: f64, events: Vec<egui::Event>) -> bool {
        let input = egui::RawInput {
            time: Some(began),
            events,
            ..Default::default()
        };
        let mut double = false;
        let mut output = ctx.run_ui(input, |ui| {
            double |= ui
                .allocate_response(ui.available_size(), egui::Sense::click())
                .double_clicked();
        });
        output.textures_delta.clear();
        double
    }

    fn click() -> Vec<egui::Event> {
        let pos = egui::pos2(50.0, 50.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    /// The window drawn by the graphics card has the same trouble as the one drawn on the
    /// processor: a second click that waits for a slow frame must keep its own time (#776).
    #[test]
    fn a_double_click_counts_when_the_second_click_waits_for_a_slow_frame() {
        let ctx = egui::Context::default();
        ctx.add_plugin(WindowClicks::default());
        frame(&ctx, 0.5, Vec::new());
        button_made(&ctx, Instant::now());
        frame(&ctx, 1.0, click());
        // Made 0.05 s after the first, seen by a frame that starts 0.4 s after it.
        button_made(&ctx, Instant::now() - Duration::from_millis(350));
        assert!(frame(&ctx, 1.4, click()));
    }
}
