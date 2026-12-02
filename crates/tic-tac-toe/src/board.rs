//! The 3×3 board.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Board side length.
pub const BOARD_SIZE: u8 = 3;

const CELL_COUNT: usize = 9;

/// Every winning line, as cell indices.
const LINES: [[usize; 3]; 8] = [
    [0, 1, 2],
    [3, 4, 5],
    [6, 7, 8],
    [0, 3, 6],
    [1, 4, 7],
    [2, 5, 8],
    [0, 4, 8],
    [2, 4, 6],
];

/// A player's mark. Also used as the seat identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mark {
    /// The X player.
    X,
    /// The O player.
    O,
}

impl Mark {
    /// The other mark.
    #[must_use]
    pub const fn other(self) -> Self {
        match self {
            Self::X => Self::O,
            Self::O => Self::X,
        }
    }
}

impl fmt::Display for Mark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::X => f.write_str("X"),
            Self::O => f.write_str("O"),
        }
    }
}

/// A board position. Rows and columns are zero-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cell {
    /// Row, `0..BOARD_SIZE`.
    pub row: u8,
    /// Column, `0..BOARD_SIZE`.
    pub col: u8,
}

impl Cell {
    /// A cell from row and column (not checked against the board size).
    #[must_use]
    pub const fn new(row: u8, col: u8) -> Self {
        Self { row, col }
    }

    /// The cell with the given index in row-major order, if it is on the board.
    #[must_use]
    pub const fn from_index(index: usize) -> Option<Self> {
        if index >= CELL_COUNT {
            return None;
        }
        // Both values are < 3, so the conversions cannot truncate.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "index < 9, so row and column are < 3"
        )]
        let cell = Self::new((index / 3) as u8, (index % 3) as u8);
        Some(cell)
    }

    /// Row-major index, if the cell is on the board.
    #[must_use]
    pub const fn index(self) -> Option<usize> {
        if self.row < BOARD_SIZE && self.col < BOARD_SIZE {
            Some(self.row as usize * BOARD_SIZE as usize + self.col as usize)
        } else {
            None
        }
    }
}

/// The board contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Board {
    cells: [Option<Mark>; CELL_COUNT],
}

impl Board {
    /// An empty board.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cells: [None; CELL_COUNT],
        }
    }

    /// The mark at `cell`: `None` if off the board, `Some(None)` if empty.
    #[must_use]
    pub fn get(&self, cell: Cell) -> Option<Option<Mark>> {
        cell.index().and_then(|i| self.cells.get(i).copied())
    }

    /// Whether `cell` is on the board and empty.
    #[must_use]
    pub fn is_free(&self, cell: Cell) -> bool {
        self.get(cell) == Some(None)
    }

    /// Put `mark` on `cell`. Returns `false` (and changes nothing) if the cell is off the board
    /// or occupied.
    pub fn place(&mut self, cell: Cell, mark: Mark) -> bool {
        match cell.index().and_then(|i| self.cells.get_mut(i)) {
            Some(slot @ None) => {
                *slot = Some(mark);
                true
            }
            _ => false,
        }
    }

    /// A copy of the board with `mark` on `cell` (unchanged if the move is not possible).
    #[must_use]
    pub fn with(mut self, cell: Cell, mark: Mark) -> Self {
        self.place(cell, mark);
        self
    }

    /// All empty cells, in row-major order.
    #[must_use]
    pub fn free_cells(&self) -> Vec<Cell> {
        self.cells
            .iter()
            .enumerate()
            .filter(|(_, mark)| mark.is_none())
            .filter_map(|(i, _)| Cell::from_index(i))
            .collect()
    }

    /// Whether every cell is filled.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.cells.iter().all(Option::is_some)
    }

    /// The mark that owns a complete line, if any.
    #[must_use]
    pub fn winner(&self) -> Option<Mark> {
        LINES.iter().find_map(|line| {
            let [a, b, c] = line.map(|i| self.cells.get(i).copied().flatten());
            match (a, b, c) {
                (Some(a), Some(b), Some(c)) if a == b && b == c => Some(a),
                _ => None,
            }
        })
    }
}
