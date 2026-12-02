//! Game time, which stands still while the game is paused.

use std::time::{Duration, Instant};

/// Game time: wall-clock time since the start, minus pauses.
#[derive(Debug)]
pub(super) struct GameClock {
    /// When the clock last started running.
    origin: Instant,
    /// Game time at `origin`.
    base: Duration,
    pub(super) paused: bool,
}

impl GameClock {
    pub(super) fn starting_at(base: Duration, paused: bool) -> Self {
        Self {
            origin: Instant::now(),
            base,
            paused,
        }
    }

    pub(super) fn now(&self) -> Duration {
        if self.paused {
            self.base
        } else {
            self.base.saturating_add(self.origin.elapsed())
        }
    }

    pub(super) fn pause(&mut self) {
        self.base = self.now();
        self.paused = true;
    }

    pub(super) fn unpause(&mut self) {
        self.origin = Instant::now();
        self.paused = false;
    }

    /// Set game time to `at` (running on from there unless paused).
    pub(super) fn set(&mut self, at: Duration) {
        self.base = at;
        self.origin = Instant::now();
    }
}
