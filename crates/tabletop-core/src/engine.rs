//! The synchronous, transactional engine.

use std::time::Duration;

use rand::SeedableRng;

use crate::{Ctx, Events, Game, GameRng, Replay, ReplayStep, Reversal, Status};

/// Upper bound on timeouts fired by one [`Engine::advance`], against games whose deadline does
/// not move after a timeout.
const MAX_TIMEOUTS_PER_ADVANCE: usize = 64;

/// Why the engine rejected an action.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError<E> {
    /// The game has already finished.
    #[error("the game is over")]
    GameOver,
    /// The seat is not expected to act right now.
    #[error("it is not your turn")]
    NotAwaiting,
    /// The seat left the game.
    #[error("you left the game")]
    Left,
    /// The game rules rejected the action.
    #[error("{0}")]
    Rules(E),
}

/// Why a move cannot be taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UndoError {
    /// There is no such move.
    #[error("there is no move to take back")]
    Nothing,
    /// A later step can never be taken back.
    #[error("that move cannot be taken back any more")]
    Never,
    /// Time ran out since (a deadline fired).
    #[error("time ran out since that move")]
    TimedOut,
    /// A player left since.
    #[error("a player left since that move")]
    Left,
}

/// Owns a game's state and RNG and is the only way to change them.
///
/// Every input carries its game time. Call [`Engine::advance`] with the current time before
/// submitting, so deadlines that already passed take effect first.
#[derive(Debug, Clone)]
pub struct Engine<G: Game> {
    state: G,
    rng: GameRng,
    seats: Vec<G::Seat>,
    left: Vec<G::Seat>,
    now: Duration,
    replay: Replay<G>,
    /// How each step of the replay may be taken back.
    reversals: Vec<Reversal>,
}

impl<G: Game> Engine<G> {
    /// Start a new game at game time zero.
    ///
    /// # Errors
    ///
    /// Returns the game's error if the configuration is invalid.
    pub fn new(config: G::Config, seed: u64) -> Result<(Self, Events<G>), G::Error> {
        let seats = G::seats(&config)?;
        let mut rng = GameRng::seed_from_u64(seed);
        let setup = G::new(
            &config,
            &mut Ctx {
                rng: &mut rng,
                now: Duration::ZERO,
            },
        )?;
        let engine = Self {
            state: setup.state,
            rng,
            seats,
            left: Vec::new(),
            now: Duration::ZERO,
            replay: Replay::new(config, seed),
            reversals: Vec::new(),
        };
        Ok((engine, setup.events))
    }

    /// The seats, in the game's order.
    pub fn seats(&self) -> &[G::Seat] {
        &self.seats
    }

    /// Whether `seat` left the game.
    pub fn has_left(&self, seat: G::Seat) -> bool {
        self.left.contains(&seat)
    }

    /// Game time of the latest input.
    pub const fn now(&self) -> Duration {
        self.now
    }

    /// Who must act now, or the final outcome.
    pub fn status(&self) -> Status<G::Seat, G::Outcome> {
        self.state.status()
    }

    /// Whether the game has finished.
    pub fn is_finished(&self) -> bool {
        matches!(self.status(), Status::Finished(_))
    }

    /// The view of the state for `seat`.
    pub fn view(&self, seat: G::Seat) -> G::View {
        self.state.view(seat)
    }

    /// The full state. Intended for tests and tools; never send it to players.
    pub const fn state(&self) -> &G {
        &self.state
    }

    /// The record of everything needed to reproduce this game.
    pub const fn replay(&self) -> &Replay<G> {
        &self.replay
    }

    /// The game time of the next deadline, if any (none once the game is over).
    pub fn deadline(&self) -> Option<Duration> {
        if self.is_finished() {
            None
        } else {
            self.state.deadline()
        }
    }

    /// Move game time forward to `now`, firing [`Game::on_timeout`] for every deadline that
    /// has passed. Returns the events produced (empty if nothing was due).
    pub fn advance(&mut self, now: Duration) -> Events<G> {
        let now = self.tick(now);
        let mut events = Vec::new();
        let mut fired = false;
        for _ in 0..MAX_TIMEOUTS_PER_ADVANCE {
            let Some(deadline) = self.deadline().filter(|d| *d <= now) else {
                break;
            };
            fired = true;
            events.extend(self.state.on_timeout(&mut Ctx {
                rng: &mut self.rng,
                now,
            }));
            if self.deadline() == Some(deadline) {
                // The game did not react to the timeout; do not spin.
                break;
            }
        }
        if fired {
            self.replay.push(ReplayStep::Advance { at: now });
            self.reversals.push(Reversal::Never);
        }
        events
    }

    /// Submit an action for `seat` at game time `now`.
    ///
    /// The action is applied to a copy of the state and RNG; the copy is committed only on
    /// success, so a rejected action has no side effects.
    ///
    /// # Errors
    ///
    /// Returns [`EngineError::GameOver`], [`EngineError::Left`] or
    /// [`EngineError::NotAwaiting`] if the seat may not act, or [`EngineError::Rules`] if the
    /// game rejected the action.
    pub fn submit(
        &mut self,
        seat: G::Seat,
        action: G::Action,
        now: Duration,
    ) -> Result<Events<G>, EngineError<G::Error>> {
        match self.state.status() {
            Status::Finished(_) => return Err(EngineError::GameOver),
            _ if self.has_left(seat) => return Err(EngineError::Left),
            Status::Awaiting(seats) if !seats.contains(&seat) => {
                return Err(EngineError::NotAwaiting);
            }
            Status::Awaiting(_) => {}
        }
        let now = now.max(self.now);
        let reversal = self.state.reversal(seat, &action);
        let mut next = self.state.clone();
        let mut rng = self.rng.clone();
        let events = next
            .apply(seat, action.clone(), &mut Ctx { rng: &mut rng, now })
            .map_err(EngineError::Rules)?;
        self.state = next;
        self.rng = rng;
        self.now = now;
        self.replay.push(ReplayStep::Action {
            seat,
            action,
            at: now,
        });
        self.reversals.push(reversal);
        Ok(events)
    }

    /// `seat` left the game at `now`. Calls [`Game::on_leave`] once per seat, even after the
    /// game ended (so the seat is marked as gone), but only asks the game while it is running.
    pub fn leave(&mut self, seat: G::Seat, now: Duration) -> Events<G> {
        if !self.seats.contains(&seat) || self.has_left(seat) {
            return Vec::new();
        }
        let now = self.tick(now);
        self.left.push(seat);
        self.replay.push(ReplayStep::Leave { seat, at: now });
        self.reversals.push(Reversal::Never);
        if self.is_finished() {
            return Vec::new();
        }
        self.state.on_leave(
            seat,
            &mut Ctx {
                rng: &mut self.rng,
                now,
            },
        )
    }

    /// How step `index` of the replay may be taken back.
    pub fn reversal(&self, index: usize) -> Reversal {
        self.reversals
            .get(index)
            .copied()
            .unwrap_or(Reversal::Never)
    }

    /// Taking back the latest action of any of `seats`: how many steps of the replay stay
    /// (everything after them is taken back too). Every step taken back must allow it (see
    /// [`Game::reversal`]); no deadline may have fired and nobody may have left since.
    ///
    /// # Errors
    ///
    /// Returns why it cannot be done.
    pub fn undo_point(&self, seats: &[G::Seat]) -> Result<usize, UndoError> {
        let steps = self.replay.steps();
        let keep = steps
            .iter()
            .rposition(
                |step| matches!(step, ReplayStep::Action { seat, .. } if seats.contains(seat)),
            )
            .ok_or(UndoError::Nothing)?;
        for (index, step) in steps.iter().enumerate().skip(keep) {
            match step {
                ReplayStep::Advance { .. } => return Err(UndoError::TimedOut),
                ReplayStep::Leave { .. } => return Err(UndoError::Left),
                ReplayStep::Action { .. } if self.reversal(index) == Reversal::Never => {
                    return Err(UndoError::Never);
                }
                ReplayStep::Action { .. } => {}
            }
        }
        Ok(keep)
    }

    /// This game rebuilt from its first `keep` steps, and the steps left out.
    ///
    /// # Errors
    ///
    /// Returns an error if the shorter record does not rebuild (it always should).
    #[expect(
        clippy::type_complexity,
        reason = "a pair of the engine and its removed steps"
    )]
    pub fn rewound(
        &self,
        keep: usize,
    ) -> Result<(Self, Vec<ReplayStep<G::Seat, G::Action>>), EngineError<G::Error>> {
        let engine = self.replay.truncated(keep).run()?;
        let removed = self.replay.steps().iter().skip(keep).cloned().collect();
        Ok((engine, removed))
    }

    fn tick(&mut self, now: Duration) -> Duration {
        self.now = self.now.max(now);
        self.now
    }
}
