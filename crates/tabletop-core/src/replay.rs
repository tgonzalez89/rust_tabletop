//! Reproducible game records.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Engine, EngineError, Game, NetGame};

/// One accepted input to the engine, with its game time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplayStep<S, A> {
    /// An action accepted from a seat.
    Action {
        /// The seat that acted.
        seat: S,
        /// The action it submitted.
        action: A,
        /// Game time.
        at: Duration,
    },
    /// Game time advanced past one or more deadlines.
    Advance {
        /// Game time.
        at: Duration,
    },
    /// A seat left the game.
    Leave {
        /// The seat that left.
        seat: S,
        /// Game time.
        at: Duration,
    },
}

impl<S, A> ReplayStep<S, A> {
    /// The step's game time.
    pub const fn at(&self) -> Duration {
        match self {
            Self::Action { at, .. } | Self::Advance { at } | Self::Leave { at, .. } => *at,
        }
    }
}

/// Everything needed to rebuild a game exactly: configuration, seed and timed inputs.
///
/// Serializable for games whose types are (see [`NetGame`]), which is how games are saved:
/// loading rebuilds the state by replaying every step, so every move is checked again.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(serialize = "G: NetGame", deserialize = "G: NetGame"))]
pub struct Replay<G: Game> {
    config: G::Config,
    seed: u64,
    steps: Vec<ReplayStep<G::Seat, G::Action>>,
}

impl<G: Game> Replay<G> {
    /// An empty record for a new game.
    pub const fn new(config: G::Config, seed: u64) -> Self {
        Self {
            config,
            seed,
            steps: Vec::new(),
        }
    }

    /// The configuration the game started with.
    pub const fn config(&self) -> &G::Config {
        &self.config
    }

    /// The RNG seed.
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// Accepted inputs, in order.
    pub fn steps(&self) -> &[ReplayStep<G::Seat, G::Action>] {
        &self.steps
    }

    pub(crate) fn push(&mut self, step: ReplayStep<G::Seat, G::Action>) {
        self.steps.push(step);
    }

    /// The same record with only its first `keep` steps.
    #[must_use]
    pub fn truncated(&self, keep: usize) -> Self {
        Self {
            config: self.config.clone(),
            seed: self.seed,
            steps: self.steps.iter().take(keep).cloned().collect(),
        }
    }

    /// Rebuild the game by replaying every step on a fresh engine.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration is invalid or a step is rejected (which means the
    /// rules changed since the record was made).
    pub fn run(&self) -> Result<Engine<G>, EngineError<G::Error>> {
        let (mut engine, _) =
            Engine::new(self.config.clone(), self.seed).map_err(EngineError::Rules)?;
        for step in &self.steps {
            match step {
                ReplayStep::Action { seat, action, at } => {
                    engine.submit(*seat, action.clone(), *at)?;
                }
                ReplayStep::Advance { at } => {
                    engine.advance(*at);
                }
                ReplayStep::Leave { seat, at } => {
                    engine.leave(*seat, *at);
                }
            }
        }
        Ok(engine)
    }
}
