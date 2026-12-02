//! Saved games: where they live and how seats map to players.

use counterplay::{Counterplay, Player};
use tabletop_save::{Controller, GameId, SaveDir, SaveFile, SeatRecord};

/// The saves of this game.
pub(crate) const GAME: GameId = GameId {
    id: crate::setup::GAME_ID,
    rules_version: 1,
};

/// The save folder, if the system has one.
pub(crate) fn dir() -> Option<SaveDir> {
    SaveDir::for_app("counterplay", GAME).ok()
}

/// Seat records for a local game: `me` plays, the computer player `ai` has the other seats.
pub(crate) fn seats(all: &[Player], me: Player, ai: &str) -> Vec<SeatRecord<Player>> {
    all.iter()
        .map(|&seat| SeatRecord {
            seat,
            controller: if seat == me {
                Controller::Local { name: None }
            } else {
                Controller::Ai { id: ai.to_owned() }
            },
        })
        .collect()
}

/// The seat the player at this computer had in a saved game.
pub(crate) fn me(file: &SaveFile<Counterplay>) -> Option<Player> {
    file.seats
        .iter()
        .find(|record| matches!(record.controller, Controller::Local { .. }))
        .map(|record| record.seat)
}

/// The computer player recorded for `seat` (empty if none).
pub(crate) fn ai_of(seats: &[SeatRecord<Player>], seat: Player) -> &str {
    seats
        .iter()
        .find(|record| record.seat == seat)
        .and_then(|record| match &record.controller {
            Controller::Ai { id } => Some(id.as_str()),
            _ => None,
        })
        .unwrap_or_default()
}

/// A name describing a local game, for its autosave.
pub(crate) fn describe(players: usize) -> String {
    format!("You and {} computer players", players.saturating_sub(1))
}

/// A name describing a hosted game, for its autosave.
pub(crate) fn describe_hosted(players: usize) -> String {
    format!("Hosted game, {players} players")
}
