//! Pure active-time frame clock for the embedded preview loop.
use std::time::Duration;

pub struct FrameClock {
    frames: usize,
    fps: u32,
    // Nanoseconds multiplied by FPS: avoids accumulating per-tick rounding.
    phase: u128,
}
impl FrameClock {
    pub fn new(frames: usize, fps: u32) -> Self {
        assert!(frames > 0 && fps > 0, "nonempty sequence and positive fps required");
        Self { frames, fps, phase: 0 }
    }
    pub fn advance(&mut self, dt: Duration, playing: bool) -> usize {
        if playing {
            let cycle = self.frames as u128 * 1_000_000_000;
            self.phase = (self.phase + dt.as_nanos() * self.fps as u128) % cycle;
        }
        (self.phase / 1_000_000_000) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn advances_at_the_encoded_frame_rate() {
        let mut clock = FrameClock::new(153, 16);
        assert_eq!(clock.advance(Duration::from_millis(61), true), 0);
        assert_eq!(clock.advance(Duration::from_micros(1500), true), 1);
        assert_eq!(clock.advance(Duration::from_millis(125), true), 3);
    }
    #[test]
    fn paused_time_is_not_played_or_caught_up() {
        let mut clock = FrameClock::new(153, 16);
        assert_eq!(clock.advance(Duration::from_millis(125), true), 2);
        assert_eq!(clock.advance(Duration::from_secs(100), false), 2);
        assert_eq!(clock.advance(Duration::from_micros(62500), true), 3);
    }
    #[test]
    fn wraps_without_duplicating_last_frame() {
        let mut clock = FrameClock::new(153, 16);
        assert_eq!(clock.advance(Duration::from_millis(9500), true), 152);
        assert_eq!(clock.advance(Duration::from_micros(62500), true), 0);
        assert_eq!(clock.advance(Duration::from_secs(1000), true), 88);
    }
    #[test]
    #[should_panic]
    fn rejects_empty_sequence() { FrameClock::new(0, 16); }
    #[test]
    #[should_panic]
    fn rejects_zero_frame_rate() { FrameClock::new(153, 0); }
}
