//! Frame pacing for the TUI main loop (epic #288, TTY-2 #290).
//!
//! The loop draws as soon as something changed, but never more often than
//! once per [`MIN_FRAME_INTERVAL`]. A change that arrives inside the interval
//! is not dropped: the loop is told when the deferred frame is due.
//!
//! Uses `tokio::time::Instant` so tests can drive it with a paused clock.

use std::time::Duration;

use tokio::time::Instant;

/// Minimum time between two frames (~60 fps).
pub const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// What the main loop should do about drawing right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Draw {
    /// Draw immediately.
    Now,
    /// Something changed, but the last frame was too recent: draw at this
    /// instant unless another event arrives first.
    At(Instant),
    /// Nothing to draw.
    Idle,
}

/// Decides when the next frame may be drawn.
#[derive(Debug, Clone)]
pub struct FramePacer {
    last_draw: Option<Instant>,
    min_interval: Duration,
}

impl Default for FramePacer {
    fn default() -> Self {
        Self::new(MIN_FRAME_INTERVAL)
    }
}

impl FramePacer {
    /// A pacer that allows one frame per `min_interval`.
    pub fn new(min_interval: Duration) -> Self {
        Self {
            last_draw: None,
            min_interval,
        }
    }

    /// Decide whether to draw at `now`, given whether the UI is `dirty`.
    pub fn decide(&self, now: Instant, dirty: bool) -> Draw {
        if !dirty {
            return Draw::Idle;
        }
        match self.last_draw {
            Some(last) if now < last + self.min_interval => Draw::At(last + self.min_interval),
            _ => Draw::Now,
        }
    }

    /// Record that a frame was drawn at `at`.
    pub fn drew(&mut self, at: Instant) {
        self.last_draw = Some(at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn frame_pacer_idle_when_clean() {
        let p = FramePacer::default();
        assert_eq!(p.decide(Instant::now(), false), Draw::Idle);
    }

    #[tokio::test(start_paused = true)]
    async fn frame_pacer_draws_now_when_dirty_and_never_drawn() {
        let p = FramePacer::default();
        assert_eq!(p.decide(Instant::now(), true), Draw::Now);
    }

    #[tokio::test(start_paused = true)]
    async fn frame_pacer_defers_inside_interval() {
        let mut p = FramePacer::default();
        let t0 = Instant::now();
        p.drew(t0);
        let t1 = t0 + Duration::from_millis(5);
        assert_eq!(p.decide(t1, true), Draw::At(t0 + MIN_FRAME_INTERVAL));
        // Clean stays idle even inside the interval.
        assert_eq!(p.decide(t1, false), Draw::Idle);
    }

    #[tokio::test(start_paused = true)]
    async fn frame_pacer_draws_now_after_interval() {
        let mut p = FramePacer::default();
        let t0 = Instant::now();
        p.drew(t0);
        assert_eq!(p.decide(t0 + MIN_FRAME_INTERVAL, true), Draw::Now);
        assert_eq!(p.decide(t0 + Duration::from_secs(1), true), Draw::Now);
    }
}
