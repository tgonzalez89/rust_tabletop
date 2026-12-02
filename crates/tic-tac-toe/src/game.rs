//! Tic-Tac-Toe as a [`tabletop_core::Game`], with an optional chess clock.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tabletop_core::clock::ChessClock;
use tabletop_core::{Ctx, Events, Game, LegalActions, Reversal, Setup, Status, Visible};

use crate::board::{Board, Cell, Mark};

/// A chess clock setting: each player's time bank, plus time added after each move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockConfig {
    /// Time each player starts with.
    pub initial: Duration,
    /// Time added after each completed move (Fischer increment).
    pub increment: Duration,
}

/// Game options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Who moves first.
    pub first: Mark,
    /// Chess clock, if the game is timed.
    pub clock: Option<ClockConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            first: Mark::X,
            clock: None,
        }
    }
}

/// How a game was won.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WinBy {
    /// Three in a row.
    Line,
    /// The opponent's clock ran out.
    Time,
    /// The opponent left the game.
    Forfeit,
}

/// How a game ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// This mark won.
    Winner(Mark, WinBy),
    /// The board filled up with no winner.
    Draw,
}

impl Outcome {
    /// The winning mark, if any.
    #[must_use]
    pub const fn winner(self) -> Option<Mark> {
        match self {
            Self::Winner(mark, _) => Some(mark),
            Self::Draw => None,
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Winner(mark, WinBy::Line) => write!(f, "Winner: {mark}"),
            Self::Winner(mark, WinBy::Time) => {
                write!(f, "Winner: {mark} ({} ran out of time)", mark.other())
            }
            Self::Winner(mark, WinBy::Forfeit) => {
                write!(f, "Winner: {mark} ({} left the game)", mark.other())
            }
            Self::Draw => f.write_str("It's a draw"),
        }
    }
}

/// Something that happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// A mark was placed.
    Placed {
        /// Who placed it.
        mark: Mark,
        /// Where.
        cell: Cell,
    },
    /// This mark's clock ran out.
    Flagged(Mark),
    /// This mark's player left.
    Left(Mark),
    /// The game ended.
    GameOver(Outcome),
}

/// Why a move was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MoveError {
    /// The cell is not on the board.
    #[error("cell is off the board")]
    OutOfBounds,
    /// The cell already holds a mark.
    #[error("cell is already occupied")]
    Occupied,
}

/// What one seat sees. Tic-Tac-Toe has no hidden information, so this is the whole state plus
/// the viewer's identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    /// The viewing seat.
    pub me: Mark,
    /// The board.
    pub board: Board,
    /// Whose turn it is (`None` once the game is over).
    pub to_move: Option<Mark>,
    /// The result, once the game is over.
    pub outcome: Option<Outcome>,
    /// The chess clock, if the game is timed. Read it with the update's game time.
    pub clock: Option<ChessClock<Mark>>,
}

impl LegalActions for View {
    type Action = Cell;

    fn legal_actions(&self) -> Vec<Cell> {
        if self.to_move == Some(self.me) {
            self.board.free_cells()
        } else {
            Vec::new()
        }
    }
}

/// The complete game state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicTacToe {
    board: Board,
    to_move: Mark,
    clock: Option<ChessClock<Mark>>,
    /// Set when the game ends other than on the board (time, forfeit).
    ended: Option<Outcome>,
}

impl TicTacToe {
    /// The board.
    #[must_use]
    pub const fn board(&self) -> &Board {
        &self.board
    }

    /// The chess clock, if the game is timed.
    #[must_use]
    pub const fn clock(&self) -> Option<&ChessClock<Mark>> {
        self.clock.as_ref()
    }

    fn outcome(&self) -> Option<Outcome> {
        self.ended.or_else(|| match self.board.winner() {
            Some(mark) => Some(Outcome::Winner(mark, WinBy::Line)),
            None if self.board.is_full() => Some(Outcome::Draw),
            None => None,
        })
    }

    /// End the game with `outcome` (not decided on the board), stopping the clock.
    fn end(&mut self, outcome: Outcome, now: Duration) -> Visible<Mark, Event> {
        self.ended = Some(outcome);
        if let Some(clock) = &mut self.clock {
            clock.pause(now);
        }
        Visible::public(Event::GameOver(outcome))
    }
}

const SEATS: [Mark; 2] = [Mark::X, Mark::O];

impl Game for TicTacToe {
    type Seat = Mark;
    type Config = Config;
    type Action = Cell;
    type Event = Event;
    type View = View;
    type Outcome = Outcome;
    type Error = MoveError;

    fn seats(_config: &Config) -> Result<Vec<Mark>, MoveError> {
        Ok(SEATS.to_vec())
    }

    fn new(config: &Config, ctx: &mut Ctx<'_>) -> Result<Setup<Self>, MoveError> {
        let clock = config.clock.map(|c| {
            let mut clock = ChessClock::new(&SEATS, c.initial, c.increment);
            clock.start(config.first, ctx.now);
            clock
        });
        Ok(Setup::quiet(Self {
            board: Board::new(),
            to_move: config.first,
            clock,
            ended: None,
        }))
    }

    fn status(&self) -> Status<Mark, Outcome> {
        match self.outcome() {
            Some(outcome) => Status::Finished(outcome),
            None => Status::Awaiting(vec![self.to_move]),
        }
    }

    fn apply(
        &mut self,
        seat: Mark,
        cell: Cell,
        ctx: &mut Ctx<'_>,
    ) -> Result<Events<Self>, MoveError> {
        // A move made after the clock ran out loses on time (normally the engine has already
        // fired the timeout before this move arrives).
        if self.clock.as_ref().and_then(|c| c.flagged(ctx.now)) == Some(seat) {
            return Ok(self.on_timeout(ctx));
        }
        match self.board.get(cell) {
            None => return Err(MoveError::OutOfBounds),
            Some(Some(_)) => return Err(MoveError::Occupied),
            Some(None) => {}
        }
        self.board.place(cell, seat);
        self.to_move = seat.other();
        let mut events = vec![Visible::public(Event::Placed { mark: seat, cell })];
        let over = self.outcome();
        if let Some(clock) = &mut self.clock {
            if over.is_some() {
                clock.pause(ctx.now);
            } else {
                clock.start(self.to_move, ctx.now);
            }
        }
        if let Some(outcome) = over {
            events.push(Visible::public(Event::GameOver(outcome)));
        }
        Ok(events)
    }

    fn view(&self, seat: Mark) -> View {
        let outcome = self.outcome();
        View {
            me: seat,
            board: self.board,
            to_move: outcome.is_none().then_some(self.to_move),
            outcome,
            clock: self.clock.clone(),
        }
    }

    fn deadline(&self) -> Option<Duration> {
        if self.outcome().is_some() {
            return None;
        }
        self.clock.as_ref().and_then(ChessClock::deadline)
    }

    fn on_timeout(&mut self, ctx: &mut Ctx<'_>) -> Events<Self> {
        let Some(flagged) = self.clock.as_ref().and_then(|c| c.flagged(ctx.now)) else {
            return Vec::new();
        };
        let over = self.end(Outcome::Winner(flagged.other(), WinBy::Time), ctx.now);
        vec![Visible::public(Event::Flagged(flagged)), over]
    }

    fn reversal(&self, _seat: Mark, _action: &Cell) -> Reversal {
        // Everything is in plain sight and nothing is random.
        Reversal::Free
    }

    fn on_leave(&mut self, seat: Mark, ctx: &mut Ctx<'_>) -> Events<Self> {
        if self.outcome().is_some() {
            return Vec::new();
        }
        let over = self.end(Outcome::Winner(seat.other(), WinBy::Forfeit), ctx.now);
        vec![Visible::public(Event::Left(seat)), over]
    }
}
