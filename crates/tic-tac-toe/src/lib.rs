//! Tic-Tac-Toe built on the `tabletop-*` crates.
//!
//! This crate is the reference implementation of [`tabletop_core::Game`]: the rules live in
//! [`TicTacToe`], the per-seat projection in [`View`], and the AI strategies in [`ai`].

pub mod ai;
mod board;
mod game;

pub use board::{BOARD_SIZE, Board, Cell, Mark};
pub use game::{ClockConfig, Config, Event, MoveError, Outcome, TicTacToe, View, WinBy};
