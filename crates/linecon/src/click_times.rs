//! Click times for the window drawn without a graphics card.
//!
//! egui gives every event in a frame the time the frame started, and counts a double-click
//! from those times. When drawing a frame is slow, as it can be on the processor, the second
//! click of a quick double-click can wait for a frame that starts more than egui's double-click
//! limit after the first one did, and the two clicks count as two single clicks. This keeps the
//! time each mouse button event arrived and gives the frame that time instead, so the clicks
//! are as far apart as they were when they were made.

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

#[cfg(test)]
mod tests {
    use super::ClickTimes;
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
}
