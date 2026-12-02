//! Game-agnostic core for turn-based games (anything that waits for players' decisions, not
//! real-time action games).
//!
//! A game is a *state type* that implements [`Game`]. The [`Engine`] owns that state and a
//! seeded RNG, enforces whose input is awaited, and applies actions transactionally: an action
//! that fails validation leaves both the state and the RNG untouched.
//!
//! **Time** is *game time*: a [`Duration`] since the game started, passed in by whoever drives
//! the engine (a session uses the wall clock; tests pass any value they like). Every input is
//! recorded with its time, so games with clocks replay exactly. The [`clock`] module has
//! building blocks for chess clocks, turn or phase limits, and response windows.
//!
//! This crate has no I/O and no threads. Runtimes (threads, networking, UIs) are built on top.

pub mod choice;
pub mod clock;
mod engine;
mod replay;

use std::fmt::Debug;
use std::hash::Hash;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use engine::{Engine, EngineError, UndoError};
pub use replay::{Replay, ReplayStep};

/// Deterministic RNG used by every game. Seedable and cloneable, so replays are exact.
pub type GameRng = rand_chacha::ChaCha8Rng;

/// Events produced by a single state transition, each tagged with its audience.
pub type Events<G> = Vec<Visible<<G as Game>::Seat, <G as Game>::Event>>;

/// What a game may use while changing state: the RNG and the current game time.
#[derive(Debug)]
pub struct Ctx<'a> {
    /// All randomness must come from here.
    pub rng: &'a mut GameRng,
    /// Game time of this input (time since the game started). Never decreases.
    pub now: Duration,
}

/// The rules of a turn-based game. `Self` is the complete game state.
///
/// Implementations must be deterministic given the [`Ctx`]: all randomness has to come from
/// `ctx.rng` and all time from `ctx.now`.
pub trait Game: Clone + Debug + Send + 'static {
    /// Identifies a participant (for example a mark or a seat at the table).
    type Seat: Copy + Eq + Hash + Debug + Send + 'static;
    /// Everything needed to start a game (number of players, options, ...).
    type Config: Clone + Debug + Send + 'static;
    /// An input that a seat can submit.
    type Action: Clone + Debug + Send + 'static;
    /// A fact about something that happened, for UIs and logs.
    type Event: Clone + Debug + Send + 'static;
    /// What a single seat is allowed to see of the state. Comparable, so a seat whose view
    /// did not change is not sent the same view again.
    type View: Clone + PartialEq + Debug + Send + 'static;
    /// The final result of a game.
    type Outcome: Clone + Debug + Send + 'static;
    /// Why an action was rejected.
    type Error: std::error::Error + Clone + Send + 'static;

    /// The seats of a game with this configuration, in a stable order.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration is invalid (for example an unsupported number of
    /// players).
    fn seats(config: &Self::Config) -> Result<Vec<Self::Seat>, Self::Error>;

    /// Create the initial state (at game time zero).
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration is invalid.
    fn new(config: &Self::Config, ctx: &mut Ctx<'_>) -> Result<Setup<Self>, Self::Error>;

    /// Who must act now, or the final outcome.
    fn status(&self) -> Status<Self::Seat, Self::Outcome>;

    /// Validate and apply one action submitted by `seat`.
    ///
    /// The engine only calls this when `seat` is awaited by [`Game::status`] and has not left.
    /// If this returns an error the engine discards the state, so the implementation may
    /// mutate before failing.
    ///
    /// # Errors
    ///
    /// Returns an error if the action is not legal.
    fn apply(
        &mut self,
        seat: Self::Seat,
        action: Self::Action,
        ctx: &mut Ctx<'_>,
    ) -> Result<Events<Self>, Self::Error>;

    /// Project the state for one seat, hiding everything that seat must not know.
    fn view(&self, seat: Self::Seat) -> Self::View;

    /// The game time at which [`Game::on_timeout`] must be called, if any. Use the [`clock`]
    /// helpers to combine several clocks (return the earliest).
    fn deadline(&self) -> Option<Duration> {
        None
    }

    /// Called once game time reaches [`Game::deadline`] (`ctx.now` is at least the deadline).
    fn on_timeout(&mut self, _ctx: &mut Ctx<'_>) -> Events<Self> {
        Vec::new()
    }

    /// `seat` left the game for good (disconnected, quit). Decide what happens: forfeit, drop
    /// out and let the others continue, hand the seat to an AI elsewhere, ...
    ///
    /// Called at most once per seat; afterwards the engine rejects that seat's actions.
    fn on_leave(&mut self, seat: Self::Seat, ctx: &mut Ctx<'_>) -> Events<Self>;

    /// Whether `seat` taking `action` in this state (before applying it) could be taken back
    /// later. The default is [`Reversal::Never`]: a game opts in, because only its rules know
    /// what an action reveals (a drawn card cannot be unseen).
    fn reversal(&self, _seat: Self::Seat, _action: &Self::Action) -> Reversal {
        Reversal::Never
    }
}

/// Whether an accepted action may be taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reversal {
    /// Never: it revealed something, or cannot be undone for another reason.
    Never,
    /// Only if the other players agree (a takeback).
    WithConsent,
    /// Freely: it revealed nothing to anyone.
    Free,
}

/// A [`Game`] whose types can be sent over the wire.
///
/// Implemented automatically for every game whose associated types are serializable.
pub trait NetGame:
    Game<
        Seat: Serialize + DeserializeOwned,
        Config: Serialize + DeserializeOwned,
        Action: Serialize + DeserializeOwned,
        Event: Serialize + DeserializeOwned,
        View: Serialize + DeserializeOwned,
        Outcome: Serialize + DeserializeOwned,
    >
{
}

impl<G> NetGame for G where
    G: Game<
            Seat: Serialize + DeserializeOwned,
            Config: Serialize + DeserializeOwned,
            Action: Serialize + DeserializeOwned,
            Event: Serialize + DeserializeOwned,
            View: Serialize + DeserializeOwned,
            Outcome: Serialize + DeserializeOwned,
        >
{
}

/// The initial state and the events produced while creating it.
#[derive(Debug, Clone)]
pub struct Setup<G: Game> {
    /// Initial game state.
    pub state: G,
    /// Events produced during setup (for example dealing cards).
    pub events: Events<G>,
}

impl<G: Game> Setup<G> {
    /// A setup that produced no events.
    pub fn quiet(state: G) -> Self {
        Self {
            state,
            events: Vec::new(),
        }
    }
}

/// What the game is waiting for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status<S, O> {
    /// These seats may act. One seat is a normal turn; several is a simultaneous decision or a
    /// response window.
    Awaiting(Vec<S>),
    /// The game is over.
    Finished(O),
}

impl<S: PartialEq, O> Status<S, O> {
    /// Whether `seat` is expected to act.
    pub fn awaits(&self, seat: &S) -> bool {
        match self {
            Self::Awaiting(seats) => seats.contains(seat),
            Self::Finished(_) => false,
        }
    }

    /// The outcome, if the game is over.
    pub const fn outcome(&self) -> Option<&O> {
        match self {
            Self::Awaiting(_) => None,
            Self::Finished(outcome) => Some(outcome),
        }
    }
}

/// Who may see an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Audience<S> {
    /// Every seat.
    All,
    /// Only this seat.
    Only(S),
    /// Every seat except this one.
    AllExcept(S),
    /// Exactly these seats (for example the two players in a trade, or a team).
    Seats(Vec<S>),
    /// Every seat except these.
    AllExceptSeats(Vec<S>),
}

impl<S: PartialEq> Audience<S> {
    /// Whether `seat` may see an event with this audience.
    pub fn includes(&self, seat: &S) -> bool {
        match self {
            Self::All => true,
            Self::Only(only) => only == seat,
            Self::AllExcept(except) => except != seat,
            Self::Seats(seats) => seats.contains(seat),
            Self::AllExceptSeats(seats) => !seats.contains(seat),
        }
    }
}

/// An event tagged with its audience.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visible<S, E> {
    /// Who may see the event.
    pub audience: Audience<S>,
    /// The event itself.
    pub event: E,
}

impl<S, E> Visible<S, E> {
    /// An event every seat may see.
    pub const fn public(event: E) -> Self {
        Self {
            audience: Audience::All,
            event,
        }
    }

    /// An event only `seat` may see.
    pub const fn private(seat: S, event: E) -> Self {
        Self {
            audience: Audience::Only(seat),
            event,
        }
    }

    /// An event only `seats` may see.
    pub const fn to_seats(seats: Vec<S>, event: E) -> Self {
        Self {
            audience: Audience::Seats(seats),
            event,
        }
    }

    /// An event everyone except `seats` may see (for example the public half of a secret
    /// exchange between them).
    pub const fn except_seats(seats: Vec<S>, event: E) -> Self {
        Self {
            audience: Audience::AllExceptSeats(seats),
            event,
        }
    }
}

/// Implemented by views that can list the legal actions from their seat's perspective.
///
/// Optional: it enables generic tools such as a random AI or move highlighting. For actions
/// made of several decisions, see [`choice::ActionTree`].
pub trait LegalActions {
    /// The action type of the game.
    type Action;

    /// All legal actions for the viewing seat right now (empty if it may not act).
    fn legal_actions(&self) -> Vec<Self::Action>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audiences() {
        let two = Audience::Seats(vec![1, 2]);
        assert!(two.includes(&1) && two.includes(&2) && !two.includes(&3));
        let others = Audience::AllExceptSeats(vec![1, 2]);
        assert!(!others.includes(&1) && others.includes(&3));
        assert!(Audience::AllExcept(1).includes(&2));
        assert!(!Audience::Only(1).includes(&2));
    }
}
