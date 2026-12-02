//! AI strategies. The easy AI is the generic [`tabletop_session::RandomStrategy`].

use std::hash::{BuildHasher, RandomState};

use tabletop_session::{AiProfile, RandomStrategy, SeatStatus, Strategy};

use crate::board::{Board, Cell, Mark};
use crate::game::{TicTacToe, View};

const CENTER: Cell = Cell::new(1, 1);
const CORNERS: [Cell; 4] = [
    Cell::new(0, 0),
    Cell::new(0, 2),
    Cell::new(2, 0),
    Cell::new(2, 2),
];
const SIDES: [Cell; 4] = [
    Cell::new(0, 1),
    Cell::new(1, 0),
    Cell::new(1, 2),
    Cell::new(2, 1),
];

/// Rule-based player following the classic optimal heuristics:
/// win, block, fork, block a fork, center, opposite corner, corner, side.
#[derive(Debug, Clone, Copy, Default)]
pub struct HardStrategy;

impl Strategy<TicTacToe> for HardStrategy {
    fn choose(&mut self, view: &View, status: &SeatStatus<TicTacToe>) -> Option<Cell> {
        if !status.your_turn {
            return None;
        }
        best_move(&view.board, view.me)
    }
}

/// The heuristic choice for `me` on `board`, or `None` if the board is full.
#[must_use]
pub fn best_move(board: &Board, me: Mark) -> Option<Cell> {
    let free = board.free_cells();
    let opponent = me.other();

    // 1) Win.
    if let Some(cell) = winning_move(board, me) {
        return Some(cell);
    }
    // 2) Block.
    if let Some(cell) = winning_move(board, opponent) {
        return Some(cell);
    }
    // 3) Fork.
    if let Some(&cell) = fork_moves(board, me).first() {
        return Some(cell);
    }
    // 4) Block the opponent's fork: block a single fork directly; with several, force the
    //    opponent to defend without handing them a fork, or else block one of them.
    let opponent_forks = fork_moves(board, opponent);
    if let [only] = opponent_forks.as_slice() {
        return Some(*only);
    }
    if let Some(&first) = opponent_forks.first() {
        return forcing_move(board, me).or(Some(first));
    }
    // 5) Center.
    if free.contains(&CENTER) {
        return Some(CENTER);
    }
    // 6) Opposite corner.
    for corner in CORNERS {
        let opposite = Cell::new(2 - corner.row, 2 - corner.col);
        if board.get(corner) == Some(Some(opponent)) && free.contains(&opposite) {
            return Some(opposite);
        }
    }
    // 7) Empty corner, 8) empty side, then anything left.
    CORNERS
        .into_iter()
        .chain(SIDES)
        .find(|cell| free.contains(cell))
        .or_else(|| free.first().copied())
}

/// A move that immediately wins for `mark`.
fn winning_move(board: &Board, mark: Mark) -> Option<Cell> {
    board
        .free_cells()
        .into_iter()
        .find(|&cell| board.with(cell, mark).winner() == Some(mark))
}

/// Number of distinct immediate wins `mark` would have on `board`.
fn winning_move_count(board: &Board, mark: Mark) -> usize {
    board
        .free_cells()
        .into_iter()
        .filter(|&cell| board.with(cell, mark).winner() == Some(mark))
        .count()
}

/// Moves that leave `mark` with at least two ways to win.
fn fork_moves(board: &Board, mark: Mark) -> Vec<Cell> {
    board
        .free_cells()
        .into_iter()
        .filter(|&cell| winning_move_count(&board.with(cell, mark), mark) >= 2)
        .collect()
}

/// A move creating exactly one threat, such that the opponent's forced block does not leave
/// them with two threats of their own (a fork we could no longer stop).
///
/// Note: the Python original checked whether the opponent could build a fork with yet another
/// move after blocking, which rejected every candidate and fell back to a losing corner.
fn forcing_move(board: &Board, me: Mark) -> Option<Cell> {
    let opponent = me.other();
    board.free_cells().into_iter().find(|&cell| {
        let after = board.with(cell, me);
        let threats: Vec<Cell> = after
            .free_cells()
            .into_iter()
            .filter(|&next| after.with(next, me).winner() == Some(me))
            .collect();
        match threats.as_slice() {
            [block] => winning_move_count(&after.with(*block, opponent), opponent) < 2,
            _ => false,
        }
    })
}

const EASY: AiProfile<TicTacToe> = AiProfile {
    id: "easy",
    name: "Easy",
    make: || Box::new(RandomStrategy::new(RandomState::new().hash_one(0_u8))),
};

const HARD: AiProfile<TicTacToe> = AiProfile {
    id: "hard",
    name: "Hard",
    make: || Box::new(HardStrategy),
};

/// The computer players of Tic-Tac-Toe, easiest first.
#[must_use]
pub fn ais() -> &'static [AiProfile<TicTacToe>] {
    const AIS: &[AiProfile<TicTacToe>] = &[EASY, HARD];
    AIS
}

/// The computer player used when none is chosen (the strongest).
#[must_use]
pub const fn default_ai() -> AiProfile<TicTacToe> {
    HARD
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(rows: [&str; 3]) -> Board {
        let mut board = Board::new();
        for (r, row) in (0u8..).zip(rows) {
            for (c, ch) in (0u8..).zip(row.chars()) {
                let mark = match ch {
                    'X' => Some(Mark::X),
                    'O' => Some(Mark::O),
                    _ => None,
                };
                if let Some(mark) = mark {
                    board.place(Cell::new(r, c), mark);
                }
            }
        }
        board
    }

    #[test]
    fn takes_the_win() {
        let b = board(["XX.", "OO.", "..."]);
        assert_eq!(best_move(&b, Mark::X), Some(Cell::new(0, 2)));
    }

    #[test]
    fn blocks_the_opponent() {
        let b = board(["XX.", "O..", "..."]);
        assert_eq!(best_move(&b, Mark::O), Some(Cell::new(0, 2)));
    }

    #[test]
    fn opens_in_the_center() {
        assert_eq!(best_move(&Board::new(), Mark::X), Some(CENTER));
    }

    #[test]
    fn avoids_corner_trap_with_opposite_corners() {
        // X on opposite corners, O in the center: O must play a side, not a corner.
        let b = board(["X..", ".O.", "..X"]);
        let choice = best_move(&b, Mark::O);
        assert!(choice.is_some_and(|c| SIDES.contains(&c)), "got {choice:?}");
    }

    #[test]
    fn never_loses_against_itself() {
        let mut b = Board::new();
        let mut mark = Mark::X;
        while b.winner().is_none() && !b.is_full() {
            let Some(cell) = best_move(&b, mark) else {
                break;
            };
            assert!(b.place(cell, mark));
            mark = mark.other();
        }
        assert_eq!(b.winner(), None, "perfect play must end in a draw");
    }
}
