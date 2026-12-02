//! Saved games: where they live and how seats map to players.

use tabletop_save::{Controller, GameId, SaveDir, SeatRecord};
use tic_tac_toe::Mark;

use crate::setup::PlayerKind;

/// The saves of this game.
pub(crate) const GAME: GameId = GameId {
    id: crate::setup::GAME_ID,
    rules_version: 1,
};

/// The save folder, if the system has one.
pub(crate) fn dir() -> Option<SaveDir> {
    SaveDir::for_app("tic-tac-toe", GAME).ok()
}

fn controller(kind: PlayerKind) -> Controller {
    match kind {
        PlayerKind::Human => Controller::Local { name: None },
        PlayerKind::Ai(id) => Controller::Ai { id: id.to_owned() },
    }
}

fn kind(controller: &Controller) -> PlayerKind {
    match controller {
        Controller::Ai { id } => PlayerKind::ai(id),
        _ => PlayerKind::Human,
    }
}

/// Seat records for a local game.
pub(crate) fn seats(x: PlayerKind, o: PlayerKind) -> Vec<SeatRecord<Mark>> {
    [(Mark::X, x), (Mark::O, o)]
        .into_iter()
        .map(|(seat, kind)| SeatRecord {
            seat,
            controller: controller(kind),
        })
        .collect()
}

/// Who plays `mark` (a human where the records do not say).
pub(crate) fn kinds(seats: &[SeatRecord<Mark>], mark: Mark) -> PlayerKind {
    seats
        .iter()
        .find(|record| record.seat == mark)
        .map_or(PlayerKind::Human, |record| kind(&record.controller))
}

/// Record that `kind` plays `mark` now.
pub(crate) fn set(seats: &mut [SeatRecord<Mark>], mark: Mark, kind: PlayerKind) {
    if let Some(record) = seats.iter_mut().find(|record| record.seat == mark) {
        record.controller = controller(kind);
    }
}

/// A name describing a local game, for its autosave.
pub(crate) fn describe(x: PlayerKind, o: PlayerKind) -> String {
    format!("{} vs {}", x.label(), o.label())
}

/// A name describing a hosted game, for its autosave.
pub(crate) fn describe_hosted(guest: &str) -> String {
    if guest.is_empty() {
        "Hosted game".to_owned()
    } else {
        format!("Hosted game with {guest}")
    }
}
