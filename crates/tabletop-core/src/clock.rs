//! Time-keeping building blocks, all in *game time* (see [`Ctx::now`](crate::Ctx::now)).
//!
//! Games keep these in their state, update them in [`Game::apply`](crate::Game::apply) /
//! [`Game::on_timeout`](crate::Game::on_timeout), and report the next expiry from
//! [`Game::deadline`](crate::Game::deadline) (use [`earliest`] when several are running):
//!
//! - [`ChessClock`]: a time bank per seat; only the seat to move is running.
//! - [`Timer`]: one countdown, for a per-turn, per-phase or per-step limit.
//! - [`ResponseWindow`]: a timed chance for several seats to respond to something (for example
//!   to cancel a card just played), resolved fairly by priority order, not by arrival order.
//!
//! Everything is serializable, so views can include clocks for display; front ends count down
//! locally from the game time the update was sent at.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The earliest of several optional deadlines.
pub fn earliest(deadlines: impl IntoIterator<Item = Option<Duration>>) -> Option<Duration> {
    deadlines.into_iter().flatten().min()
}

/// A countdown that ends at a fixed game time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timer {
    ends_at: Option<Duration>,
}

impl Timer {
    /// A timer that is not running.
    #[must_use]
    pub const fn stopped() -> Self {
        Self { ends_at: None }
    }

    /// A timer running for `limit` from `now`; not running if `limit` is `None`.
    #[must_use]
    pub fn starting(now: Duration, limit: Option<Duration>) -> Self {
        Self {
            ends_at: limit.map(|limit| now.saturating_add(limit)),
        }
    }

    /// (Re)start for `limit` from `now`; stops the timer if `limit` is `None`.
    pub fn start(&mut self, now: Duration, limit: Option<Duration>) {
        *self = Self::starting(now, limit);
    }

    /// Stop the timer.
    pub const fn stop(&mut self) {
        self.ends_at = None;
    }

    /// When it runs out, if running.
    #[must_use]
    pub const fn deadline(&self) -> Option<Duration> {
        self.ends_at
    }

    /// Whether it is running and has run out at `now`.
    #[must_use]
    pub fn expired(&self, now: Duration) -> bool {
        self.ends_at.is_some_and(|end| now >= end)
    }

    /// Time left at `now`, if running.
    #[must_use]
    pub fn remaining(&self, now: Duration) -> Option<Duration> {
        self.ends_at.map(|end| end.saturating_sub(now))
    }
}

/// A chess clock: each seat has a time bank, and only the running seat's bank goes down.
///
/// Supports a Fischer increment (time added after each completed move).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChessClock<S> {
    banks: Vec<(S, Duration)>,
    running: Option<(S, Duration)>,
    increment: Duration,
}

impl<S: Copy + PartialEq> ChessClock<S> {
    /// A stopped clock giving every seat `initial`, adding `increment` after each move.
    pub fn new(seats: &[S], initial: Duration, increment: Duration) -> Self {
        Self {
            banks: seats.iter().map(|&seat| (seat, initial)).collect(),
            running: None,
            increment,
        }
    }

    /// Stop whoever is running (finishing their move, so they get the increment) and start
    /// `seat`'s clock at `now`. If `seat` is the one running, that counts as a finished move
    /// too (they get the increment); to keep their clock running untouched, do not call this.
    pub fn start(&mut self, seat: S, now: Duration) {
        self.stop(now);
        self.running = Some((seat, now));
    }

    /// Finish the running seat's move: charge the time used and add the increment.
    pub fn stop(&mut self, now: Duration) {
        if let Some(seat) = self.charge(now) {
            let increment = self.increment;
            if let Some(bank) = self.bank_mut(seat)
                && !bank.is_zero()
            {
                *bank = bank.saturating_add(increment);
            }
        }
    }

    /// Stop the clock without an increment (for example when the game ends or is paused).
    pub fn pause(&mut self, now: Duration) {
        self.charge(now);
    }

    /// The seat whose time is running.
    pub fn running(&self) -> Option<S> {
        self.running.map(|(seat, _)| seat)
    }

    /// `seat`'s time left at `now`.
    pub fn remaining(&self, seat: S, now: Duration) -> Duration {
        let bank = self
            .banks
            .iter()
            .find(|(s, _)| *s == seat)
            .map_or(Duration::ZERO, |(_, bank)| *bank);
        match self.running {
            Some((running, since)) if running == seat => {
                bank.saturating_sub(now.saturating_sub(since))
            }
            _ => bank,
        }
    }

    /// When the running seat runs out of time.
    pub fn deadline(&self) -> Option<Duration> {
        let (seat, since) = self.running?;
        Some(since.saturating_add(self.remaining(seat, since)))
    }

    /// The running seat, if its time is up at `now`.
    pub fn flagged(&self, now: Duration) -> Option<S> {
        let seat = self.running()?;
        self.remaining(seat, now).is_zero().then_some(seat)
    }

    /// Stop the clock, charging the running seat. Returns that seat.
    fn charge(&mut self, now: Duration) -> Option<S> {
        let (seat, since) = self.running.take()?;
        let used = now.saturating_sub(since);
        if let Some(bank) = self.bank_mut(seat) {
            *bank = bank.saturating_sub(used);
        }
        Some(seat)
    }

    fn bank_mut(&mut self, seat: S) -> Option<&mut Duration> {
        self.banks
            .iter_mut()
            .find(|(s, _)| *s == seat)
            .map(|(_, bank)| bank)
    }
}

/// Why a response was not accepted by a [`ResponseWindow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WindowError {
    /// The seat may not respond in this window.
    #[error("you cannot respond now")]
    NotEligible,
    /// The seat already responded or passed.
    #[error("you already answered")]
    AlreadyAnswered,
}

/// A timed chance for several seats to respond to something.
///
/// Seats answer with a response (`Some`) or pass (`None`). The window closes when everyone
/// has answered, when the timer runs out (silent seats pass), or as soon as the result is
/// certain. The winning response is the one from the seat **earliest in priority order**, not
/// the one that arrived first, so network speed does not decide who reacts first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseWindow<S, R> {
    order: Vec<S>,
    answers: Vec<(S, Option<R>)>,
    timer: Timer,
}

impl<S: Copy + PartialEq, R> ResponseWindow<S, R> {
    /// Open a window for `order` (eligible seats, highest priority first), running for
    /// `limit` from `now` (no time limit if `None`).
    #[must_use]
    pub fn open(order: Vec<S>, now: Duration, limit: Option<Duration>) -> Self {
        Self {
            order,
            answers: Vec::new(),
            timer: Timer::starting(now, limit),
        }
    }

    /// The eligible seats, in priority order.
    #[must_use]
    pub fn order(&self) -> &[S] {
        &self.order
    }

    /// Eligible seats that have not answered yet.
    #[must_use]
    pub fn awaiting(&self) -> Vec<S> {
        self.order
            .iter()
            .copied()
            .filter(|seat| !self.has_answered(*seat))
            .collect()
    }

    /// Whether `seat` has answered.
    pub fn has_answered(&self, seat: S) -> bool {
        self.answers.iter().any(|(s, _)| *s == seat)
    }

    /// Record `seat`'s answer: a response, or `None` to pass.
    ///
    /// # Errors
    ///
    /// Returns an error if `seat` is not eligible or already answered.
    pub fn answer(&mut self, seat: S, response: Option<R>) -> Result<(), WindowError> {
        if !self.order.contains(&seat) {
            return Err(WindowError::NotEligible);
        }
        if self.has_answered(seat) {
            return Err(WindowError::AlreadyAnswered);
        }
        self.answers.push((seat, response));
        Ok(())
    }

    /// `seat` can no longer answer (it left the game): drop it and any answer it gave.
    pub fn remove(&mut self, seat: S) {
        self.order.retain(|s| *s != seat);
        self.answers.retain(|(s, _)| *s != seat);
    }

    /// When the window times out, if it has a limit and is not closed already.
    #[must_use]
    pub fn deadline(&self) -> Option<Duration> {
        self.timer.deadline()
    }

    /// Time left at `now`, if the window has a limit.
    #[must_use]
    pub fn remaining(&self, now: Duration) -> Option<Duration> {
        self.timer.remaining(now)
    }

    /// Whether the window is over at `now`: time is up, everyone answered, or the winner is
    /// already certain (every seat with a higher priority than the best responder passed).
    #[must_use]
    pub fn is_closed(&self, now: Duration) -> bool {
        self.timer.expired(now) || self.awaiting().is_empty() || self.is_decided()
    }

    /// The winning response so far: from the highest-priority seat that responded.
    #[must_use]
    pub fn winner(&self) -> Option<(S, &R)> {
        self.order.iter().find_map(|&seat| {
            self.answers
                .iter()
                .find(|(s, _)| *s == seat)
                .and_then(|(_, response)| response.as_ref().map(|r| (seat, r)))
        })
    }

    /// Every response (not passes), in priority order.
    #[must_use]
    pub fn responses(&self) -> Vec<(S, &R)> {
        self.order
            .iter()
            .filter_map(|&seat| {
                self.answers
                    .iter()
                    .find(|(s, _)| *s == seat)
                    .and_then(|(_, response)| response.as_ref().map(|r| (seat, r)))
            })
            .collect()
    }

    fn is_decided(&self) -> bool {
        for &seat in &self.order {
            match self.answers.iter().find(|(s, _)| *s == seat) {
                Some((_, Some(_))) => return true,
                Some((_, None)) => {}
                None => return false,
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn timer_counts_down() {
        let mut timer = Timer::starting(secs(10), Some(secs(5)));
        assert_eq!(timer.deadline(), Some(secs(15)));
        assert_eq!(timer.remaining(secs(12)), Some(secs(3)));
        assert!(!timer.expired(secs(14)));
        assert!(timer.expired(secs(15)));
        timer.stop();
        assert!(!timer.expired(secs(100)));
        assert_eq!(Timer::starting(secs(1), None).deadline(), None);
    }

    #[test]
    fn earliest_ignores_stopped_clocks() {
        assert_eq!(
            earliest([None, Some(secs(9)), Some(secs(4))]),
            Some(secs(4))
        );
        assert_eq!(earliest([None, None]), None);
    }

    #[test]
    fn chess_clock_charges_only_the_running_seat() {
        let mut clock = ChessClock::new(&['a', 'b'], secs(60), secs(2));
        clock.start('a', secs(0));
        assert_eq!(clock.deadline(), Some(secs(60)));
        clock.start('b', secs(10)); // a used 10 s, gets +2
        assert_eq!(clock.remaining('a', secs(30)), secs(52));
        assert_eq!(clock.remaining('b', secs(30)), secs(40));
        assert_eq!(clock.deadline(), Some(secs(70)));
        assert_eq!(clock.flagged(secs(69)), None);
        assert_eq!(clock.flagged(secs(70)), Some('b'));
        clock.pause(secs(70));
        assert_eq!(clock.running(), None);
        assert_eq!(clock.remaining('b', secs(99)), Duration::ZERO);
    }

    #[test]
    fn window_picks_priority_not_arrival() -> Result<(), WindowError> {
        let mut window = ResponseWindow::open(vec![1, 2, 3], secs(0), Some(secs(5)));
        window.answer(3, Some("three"))?; // arrives first, lowest priority
        assert!(
            !window.is_closed(secs(1)),
            "seat 1 or 2 could still respond"
        );
        window.answer(2, Some("two"))?;
        assert!(!window.is_closed(secs(1)), "seat 1 could still respond");
        window.answer(1, None)?;
        assert!(window.is_closed(secs(1)));
        assert_eq!(window.winner(), Some((2, &"two")));
        assert_eq!(window.responses().len(), 2);
        assert_eq!(window.answer(1, None), Err(WindowError::AlreadyAnswered));
        assert_eq!(window.answer(9, None), Err(WindowError::NotEligible));
        Ok(())
    }

    #[test]
    fn window_closes_early_when_decided_or_on_timeout() -> Result<(), WindowError> {
        let mut window = ResponseWindow::open(vec![1, 2, 3], secs(0), Some(secs(5)));
        window.answer(1, Some('x'))?;
        assert!(window.is_closed(secs(0)), "the top seat responded");

        let mut window: ResponseWindow<u8, char> =
            ResponseWindow::open(vec![1, 2], secs(0), Some(secs(5)));
        window.answer(2, None)?;
        assert!(!window.is_closed(secs(4)));
        assert!(window.is_closed(secs(5)));
        assert_eq!(window.winner(), None);

        let mut window = ResponseWindow::open(vec![1, 2], secs(0), None);
        window.answer(2, Some('y'))?;
        window.remove(1);
        assert!(window.is_closed(secs(0)));
        assert_eq!(window.winner(), Some((2, &'y')));
        Ok(())
    }
}
