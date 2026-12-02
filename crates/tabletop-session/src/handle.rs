//! Messages exchanged with a session and the per-seat handle.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tabletop_core::{Game, NetGame, Replay, Status};

/// The session (or the connection to it) has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the session has closed")]
pub struct SessionClosed;

/// What a seat needs to know about whose input is awaited.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(serialize = "G: NetGame", deserialize = "G: NetGame"))]
pub struct SeatStatus<G: Game> {
    /// This seat is expected to act.
    pub your_turn: bool,
    /// All seats expected to act.
    pub awaiting: Vec<G::Seat>,
    /// The final outcome, once the game is over.
    pub outcome: Option<G::Outcome>,
    /// Game time of the next deadline (a clock or timer running out), if any. Compare with
    /// the update's `at` to know how much time is left.
    pub deadline: Option<Duration>,
    /// The game is paused: game time stands still (clocks do not run) and actions are
    /// rejected until it goes on.
    #[serde(default)]
    pub paused: bool,
}

impl<G: Game> SeatStatus<G> {
    /// Build the status for `seat` from the game status.
    pub fn new(
        seat: G::Seat,
        status: Status<G::Seat, G::Outcome>,
        deadline: Option<Duration>,
    ) -> Self {
        match status {
            Status::Awaiting(awaiting) => Self {
                your_turn: awaiting.contains(&seat),
                awaiting,
                outcome: None,
                deadline,
                paused: false,
            },
            Status::Finished(outcome) => Self {
                your_turn: false,
                awaiting: Vec::new(),
                outcome: Some(outcome),
                deadline: None,
                paused: false,
            },
        }
    }

    /// Whether the game is over.
    pub const fn is_over(&self) -> bool {
        self.outcome.is_some()
    }
}

/// A message from the session to one seat.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(serialize = "G: NetGame", deserialize = "G: NetGame"))]
pub enum Update<G: Game> {
    /// The state changed (or this is the initial state).
    State {
        /// Sequence number, increasing with every state change.
        seq: u64,
        /// Increases whenever the game was set back or changed hands (going on after a
        /// pause, an undo, a seat changing controller). Actions are checked against it, so
        /// one chosen for an older state is rejected rather than applied to the new one.
        epoch: u64,
        /// Game time when this update was produced. Front ends count clocks down from here.
        at: Duration,
        /// This seat's view of the new state.
        view: G::View,
        /// Events since the previous update that this seat may see.
        events: Vec<G::Event>,
        /// Whose input is awaited.
        status: SeatStatus<G>,
    },
    /// This seat's last action was rejected; the state did not change.
    Rejected {
        /// Human-readable reason.
        error: String,
    },
    /// Something happened to the session (not the game) that players should be told about.
    Notice(Notice<G::Seat>),
}

/// Session news for players, beyond the game's own events. More kinds may be added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Notice<S> {
    /// The game was paused.
    Paused,
    /// The game goes on after a pause.
    Resumed,
    /// The host stopped the game; it can be continued later (the host has it saved).
    Suspended,
    /// A player asks for something everyone else must agree to; answer with
    /// [`SeatHandle::answer`].
    Proposed {
        /// Answer with this.
        id: u64,
        /// Who asks.
        by: S,
        /// What they ask for.
        ask: Ask,
    },
    /// A request was turned down (or not answered in time).
    Declined {
        /// The request's id.
        id: u64,
        /// What was asked for.
        ask: Ask,
    },
    /// A request lapsed: the game moved on, or the player who asked left.
    Withdrawn {
        /// The request's id.
        id: u64,
        /// What was asked for.
        ask: Ask,
    },
    /// Moves were taken back.
    Undone,
    /// Moves taken back were played again.
    Redone,
}

/// What a player can ask for during a game (see [`SeatHandle::propose`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ask {
    /// Take back my latest move (and everything after it). Needs everyone's agreement, and
    /// the table must allow takebacks.
    Undo,
    /// Play again what I took back, if nothing happened since. No agreement needed.
    Redo,
    /// Pause the game. Needs everyone's agreement.
    Pause,
    /// Go on after a pause. No agreement needed.
    Resume,
    /// Stop the game for now; the host keeps it saved. Needs everyone's agreement.
    Stop,
}

impl fmt::Display for Ask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Undo => "take back a move",
            Self::Redo => "play the move again",
            Self::Pause => "pause the game",
            Self::Resume => "go on",
            Self::Stop => "save the game and stop for now",
        })
    }
}

impl<S: fmt::Display> fmt::Display for Notice<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Paused => f.write_str("The game is paused."),
            Self::Resumed => f.write_str("The game goes on."),
            Self::Suspended => f.write_str("The host stopped the game; it can be continued later."),
            Self::Proposed { by, ask, .. } => write!(f, "{by} asks to {ask}."),
            Self::Declined { ask, .. } => write!(f, "The request to {ask} was turned down."),
            Self::Withdrawn { ask, .. } => write!(f, "The request to {ask} lapsed."),
            Self::Undone => f.write_str("A move was taken back."),
            Self::Redone => f.write_str("The move was played again."),
        }
    }
}

/// An action submitted by a seat.
#[derive(Debug, Clone)]
pub struct Submission<G: Game> {
    /// The seat submitting.
    pub seat: G::Seat,
    /// The action.
    pub action: G::Action,
    /// The [epoch](Update::State::epoch) of the state the action was chosen for; the
    /// session rejects it if the game has moved to another epoch since. `None` skips the
    /// check.
    pub epoch: Option<u64>,
}

/// What travels on a session's input channel. `Stop` and `Leave` can only be sent through
/// the session's control.
#[derive(Debug)]
pub(crate) enum Input<G: Game> {
    /// A seat's action.
    Submit(Submission<G>),
    /// A seat left the game.
    Leave(G::Seat),
    /// End the session now.
    Stop,
    /// Stop game time and refuse actions.
    Pause,
    /// Go on after a pause.
    Unpause,
    /// Send back the game record and the current game time.
    Snapshot(Sender<Snapshot<G>>),
    /// Give the seat a new update stream (its old controller is cut off) and send it back.
    Reassign(G::Seat, Sender<Receiver<Update<G>>>),
    /// Send back a read-only copy of the seat's updates.
    Watch(G::Seat, Sender<Receiver<Update<G>>>),
    /// Tell every seat.
    Announce(Notice<G::Seat>),
    /// A seat asks for something.
    Propose(G::Seat, Ask),
    /// A seat answers request `id`.
    Answer(G::Seat, u64, bool),
    /// Take back the latest move of any of these seats, without asking anyone.
    Undo(Vec<G::Seat>, Sender<Result<(), String>>),
    /// Play again what was taken back, without asking anyone.
    Redo(Sender<Result<(), String>>),
}

/// What a seat sends, as a relay (such as a network client) sees it.
#[derive(Debug, Clone)]
pub enum SeatInput<G: Game> {
    /// An action.
    Submit(Submission<G>),
    /// A request (see [`SeatHandle::propose`]).
    Propose(Ask),
    /// An answer to a request (see [`SeatHandle::answer`]).
    Answer {
        /// The request.
        id: u64,
        /// Whether they agree.
        accept: bool,
    },
}

/// A copy of a running game's record, enough to save it.
#[derive(Debug, Clone)]
pub struct Snapshot<G: Game> {
    /// The game so far.
    pub replay: Replay<G>,
    /// Game time when the copy was taken (resume from here).
    pub at: Duration,
    /// Whether the game is over.
    pub finished: bool,
}

/// The sending half of a seat's action channel.
#[derive(Debug)]
pub struct ActionSender<G: Game>(pub(crate) Sender<Input<G>>);

impl<G: Game> Clone for ActionSender<G> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<G: Game> ActionSender<G> {
    /// Send a submission.
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] if the receiving side is gone.
    pub fn send(&self, submission: Submission<G>) -> Result<(), SessionClosed> {
        self.0
            .send(Input::Submit(submission))
            .map_err(|_| SessionClosed)
    }

    /// Send `seat`'s request.
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] if the receiving side is gone.
    pub fn propose(&self, seat: G::Seat, ask: Ask) -> Result<(), SessionClosed> {
        self.0
            .send(Input::Propose(seat, ask))
            .map_err(|_| SessionClosed)
    }

    /// Send `seat`'s answer to request `id`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] if the receiving side is gone.
    pub fn answer(&self, seat: G::Seat, id: u64, accept: bool) -> Result<(), SessionClosed> {
        self.0
            .send(Input::Answer(seat, id, accept))
            .map_err(|_| SessionClosed)
    }

    /// Ask the receiving session to stop. Only the session owner gets to call this.
    pub(crate) fn stop(&self) {
        // Nothing to do if the session already ended.
        let _ = self.0.send(Input::Stop);
    }

    /// Tell the receiving session that `seat` left (on a relayed channel, such as a network
    /// client's, nothing happens).
    pub fn leave(&self, seat: G::Seat) {
        // Nothing to do if the session already ended.
        let _ = self.0.send(Input::Leave(seat));
    }

    /// Send a control input; `false` if the session has ended.
    pub(crate) fn control(&self, input: Input<G>) -> bool {
        self.0.send(input).is_ok()
    }
}

/// The receiving half of an action channel, for code that relays actions (such as a network
/// client).
#[derive(Debug)]
pub struct ActionReceiver<G: Game>(pub(crate) Receiver<Input<G>>);

impl<G: Game> ActionReceiver<G> {
    /// Block until the next thing a seat sends. Returns `None` once every sender is gone.
    #[must_use]
    pub fn recv(&self) -> Option<SeatInput<G>> {
        loop {
            match self.0.recv() {
                Ok(Input::Submit(submission)) => return Some(SeatInput::Submit(submission)),
                Ok(Input::Propose(_, ask)) => return Some(SeatInput::Propose(ask)),
                Ok(Input::Answer(_, id, accept)) => {
                    return Some(SeatInput::Answer { id, accept });
                }
                // Session controls have no meaning on a relayed channel.
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }
}

/// A new action channel.
#[must_use]
pub fn action_channel<G: Game>() -> (ActionSender<G>, ActionReceiver<G>) {
    let (tx, rx) = mpsc::channel();
    (ActionSender(tx), ActionReceiver(rx))
}

/// Controls one seat of a session. Whoever holds it is that seat's player.
///
/// It remembers the [epoch](Update::State::epoch) of the last state received through it and
/// sends it with every action.
#[derive(Debug)]
pub struct SeatHandle<G: Game> {
    seat: G::Seat,
    updates: Receiver<Update<G>>,
    actions: ActionSender<G>,
    epoch: AtomicU64,
}

impl<G: Game> SeatHandle<G> {
    /// Build a handle from raw channels. Used by session runtimes and network clients.
    pub const fn new(
        seat: G::Seat,
        updates: Receiver<Update<G>>,
        actions: ActionSender<G>,
    ) -> Self {
        Self {
            seat,
            updates,
            actions,
            epoch: AtomicU64::new(0),
        }
    }

    /// Note the epoch of an update passing through.
    fn seen(&self, update: Update<G>) -> Update<G> {
        if let Update::State { epoch, .. } = &update {
            self.epoch.store(*epoch, Ordering::Relaxed);
        }
        update
    }

    /// The seat this handle controls.
    pub const fn seat(&self) -> G::Seat {
        self.seat
    }

    /// Split into the raw channels, e.g. so separate threads can relay each direction.
    #[must_use]
    pub fn into_parts(self) -> (G::Seat, Receiver<Update<G>>, ActionSender<G>) {
        (self.seat, self.updates, self.actions)
    }

    /// Submit an action. The result arrives later as an [`Update`].
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] if the session has ended.
    pub fn submit(&self, action: G::Action) -> Result<(), SessionClosed> {
        self.actions.send(Submission {
            seat: self.seat,
            action,
            epoch: Some(self.epoch.load(Ordering::Relaxed)),
        })
    }

    /// Ask for something the other players must agree to (or that needs no agreement, see
    /// [`Ask`]). The answer arrives as notices: the state changes, or [`Notice::Declined`].
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] if the session has ended.
    pub fn propose(&self, ask: Ask) -> Result<(), SessionClosed> {
        self.actions.propose(self.seat, ask)
    }

    /// Answer request `id` (from a [`Notice::Proposed`]).
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] if the session has ended.
    pub fn answer(&self, id: u64, accept: bool) -> Result<(), SessionClosed> {
        self.actions.answer(self.seat, id, accept)
    }

    /// Leave the game for good (see [`Game::on_leave`](tabletop_core::Game::on_leave)), as a
    /// player resigning would. Only for seats of a session on this machine.
    pub fn leave(&self) {
        self.actions.leave(self.seat);
    }

    /// Next update if one is ready, without blocking.
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] once the session has ended and all updates were received.
    pub fn try_recv(&self) -> Result<Option<Update<G>>, SessionClosed> {
        match self.updates.try_recv() {
            Ok(update) => Ok(Some(self.seen(update))),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(SessionClosed),
        }
    }

    /// Block until the next update.
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] once the session has ended and all updates were received.
    pub fn recv(&self) -> Result<Update<G>, SessionClosed> {
        self.updates
            .recv()
            .map(|update| self.seen(update))
            .map_err(|_| SessionClosed)
    }

    /// Block until the next update or until `timeout` elapses.
    ///
    /// # Errors
    ///
    /// Returns [`SessionClosed`] once the session has ended and all updates were received.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<Update<G>>, SessionClosed> {
        match self.updates.recv_timeout(timeout) {
            Ok(update) => Ok(Some(self.seen(update))),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(SessionClosed),
        }
    }
}
