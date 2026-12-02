//! Counterplay: a small shedding card game for 2 to 5 players, built to exercise the
//! `tabletop-*` crates.
//!
//! It uses everything the framework offers for turn-based games:
//!
//! - **Seats from the configuration** (2 to 5 players).
//! - **Private and group audiences**: dealt and drawn cards are private; a Gift's card is
//!   shown only to the giver and the receiver while everyone else sees that a gift happened.
//! - **Leaving**: a player who leaves has their hand discarded; the last player left wins.
//! - **Clocks**: a per-turn timer (running out draws a card) and timed, fair response windows
//!   for Cancels (see [`game`]).
//!
//! The rules are in [`game`]; [`ai::SimpleStrategy`] is a computer player.

pub mod ai;
pub mod cards;
pub mod game;

pub use ai::Step;
pub use cards::{Card, Color};
pub use game::{
    Action, Config, Counterplay, Event, Outcome, Player, RuleError, View, WinBy, WindowView,
};
