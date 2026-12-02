//! Who controls each seat: saved with a game so a resumed game can give the seats back, and
//! kept up to date while it runs.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

/// Who controlled a seat, so a resumed game can give it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Controller {
    /// A player at this computer.
    Local {
        /// Their name, if known.
        name: Option<String>,
    },
    /// The computer, by the game's AI identifier.
    Ai {
        /// Which AI (for example `"hard"`).
        id: String,
    },
    /// A player over the network.
    Remote {
        /// Their name, if known.
        name: Option<String>,
        /// The ticket that lets them reconnect to the seat.
        ticket: Option<u64>,
    },
}

/// One seat and who controlled it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatRecord<S> {
    /// The seat.
    pub seat: S,
    /// Who controlled it.
    pub controller: Controller,
}

/// Who controls each seat, shared between the game's owner (who changes it when a seat
/// changes hands) and the autosaver.
pub type SharedSeats<S> = Arc<Mutex<Vec<SeatRecord<S>>>>;

/// Wrap seat records for sharing.
#[must_use]
pub fn shared_seats<S>(seats: Vec<SeatRecord<S>>) -> SharedSeats<S> {
    Arc::new(Mutex::new(seats))
}
