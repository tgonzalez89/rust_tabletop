//! AI controllers.

use std::panic::{self, AssertUnwindSafe};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rand::SeedableRng;
use rand::seq::IndexedRandom;
use tabletop_core::{Game, GameRng, LegalActions};

use crate::{Notice, SeatHandle, SeatStatus, Update};

/// A decision-maker for one seat. It only ever sees that seat's view.
pub trait Strategy<G: Game>: Send + 'static {
    /// Choose an action, or `None` if there is nothing to do.
    fn choose(&mut self, view: &G::View, status: &SeatStatus<G>) -> Option<G::Action>;
}

impl<G: Game> Strategy<G> for Box<dyn Strategy<G>> {
    fn choose(&mut self, view: &G::View, status: &SeatStatus<G>) -> Option<G::Action> {
        (**self).choose(view, status)
    }
}

/// One of a game's computer players, for menus and saves.
pub struct AiProfile<G: Game> {
    /// Stable identifier, stored in saves.
    pub id: &'static str,
    /// Name shown to players.
    pub name: &'static str,
    /// Build a fresh strategy.
    pub make: fn() -> Box<dyn Strategy<G>>,
}

#[expect(
    clippy::expl_impl_clone_on_copy,
    reason = "deriving would require the game itself to be `Copy`"
)]
impl<G: Game> Clone for AiProfile<G> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<G: Game> Copy for AiProfile<G> {}

impl<G: Game> std::fmt::Debug for AiProfile<G> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiProfile")
            .field("id", &self.id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The profile with this id in a catalogue, or `default` if there is none.
#[must_use]
pub fn find_ai_or<G: Game>(
    catalogue: &[AiProfile<G>],
    id: &str,
    default: AiProfile<G>,
) -> AiProfile<G> {
    find_ai(catalogue, id).unwrap_or(default)
}

/// The profile with this id in a catalogue.
#[must_use]
pub fn find_ai<G: Game>(catalogue: &[AiProfile<G>], id: &str) -> Option<AiProfile<G>> {
    catalogue.iter().find(|profile| profile.id == id).copied()
}

/// Picks a uniformly random legal action. Works for any game whose view implements
/// [`LegalActions`].
#[derive(Debug, Clone)]
pub struct RandomStrategy {
    rng: GameRng,
}

impl RandomStrategy {
    /// A random strategy with a fixed seed (reproducible).
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            rng: GameRng::seed_from_u64(seed),
        }
    }
}

impl<G> Strategy<G> for RandomStrategy
where
    G: Game,
    G::View: LegalActions<Action = G::Action>,
{
    fn choose(&mut self, view: &G::View, _status: &SeatStatus<G>) -> Option<G::Action> {
        view.legal_actions().choose(&mut self.rng).cloned()
    }
}

/// How often an AI tries again after an action of it was rejected, before it waits for the
/// state to change.
const MAX_RETRIES: u32 = 3;

/// Drive `handle`'s seat with `strategy` on a new thread.
///
/// `delay` is waited before each move so humans can follow the game. The thread ends when the
/// game is over or the session closes. After a rejected action the strategy is asked again
/// (up to three times per state). If the strategy panics, the seat leaves the game.
pub fn spawn_ai<G, S>(handle: SeatHandle<G>, mut strategy: S, delay: Duration) -> JoinHandle<()>
where
    G: Game,
    S: Strategy<G>,
{
    thread::spawn(move || {
        let mut last: Option<(G::View, SeatStatus<G>)> = None;
        let mut retries = 0;
        while let Ok(update) = handle.recv() {
            match update {
                Update::State { view, status, .. } => {
                    if status.is_over() {
                        return;
                    }
                    last = Some((view, status));
                    retries = 0;
                }
                // Retry with the last known state; randomised strategies may pick differently.
                // A strategy that keeps picking illegal actions waits for the next state.
                Update::Rejected { .. } => {
                    retries += 1;
                    if retries > MAX_RETRIES {
                        continue;
                    }
                }
                // A computer player agrees to whatever a person asks for.
                Update::Notice(Notice::Proposed { id, .. }) => {
                    if handle.answer(id, true).is_err() {
                        return;
                    }
                    continue;
                }
                // Session news; the state that goes with it follows.
                Update::Notice(_) => continue,
            }
            if let Some((view, status)) = &last
                && status.your_turn
                && !status.paused
            {
                thread::sleep(delay);
                let chosen =
                    panic::catch_unwind(AssertUnwindSafe(|| strategy.choose(view, status)));
                let Ok(chosen) = chosen else {
                    // A broken computer player gives up its seat rather than hold the game up.
                    handle.leave();
                    return;
                };
                if let Some(action) = chosen
                    && handle.submit(action).is_err()
                {
                    return;
                }
            }
        }
    })
}
