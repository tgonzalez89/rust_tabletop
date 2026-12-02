//! Setting a game up: in the background ([`Pending`]), hosting (with returning players) and
//! joining ([`Online`]).

mod online;
mod pending;

use std::sync::Arc;
use std::time::Duration;

use tabletop_core::NetGame;
use tabletop_net::NetConfig;
use tabletop_net::host::{Departure, Substitute};
use tabletop_save::{SaveDir, SharedSeats, autosaver};
use tabletop_session::{AiProfile, SessionOptions};

pub use online::{HostOptions, Hosted, JoinTarget, JoinedTable, Online, Started};
pub use pending::{Pending, SetupCtx};

use crate::Table;

/// How long a hosted game waits for a player who lost the connection, if told to wait.
pub const LONG_WAIT: Duration = Duration::from_hours(24);

/// What setting a game up comes to: the table, `Ok(None)` if cancelled, or a message.
pub type SetupResult<G> = Result<Option<Table<G>>, String>;

/// What happens when a remote player of a hosted game leaves for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeavePolicy {
    /// They are out (in a two-player game, they lose).
    Forfeit,
    /// The computer plays on for them; a new player may take the seat.
    TakeOver,
    /// Their seat waits a day for them to reconnect.
    Wait,
}

impl LeavePolicy {
    /// Every choice, with its label.
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Forfeit, "They are out"),
        (Self::TakeOver, "The computer takes over"),
        (Self::Wait, "Wait a day for them"),
    ];

    /// The choice at `index` into [`LeavePolicy::ALL`] (forfeit if out of range).
    #[must_use]
    pub fn at(index: usize) -> Self {
        Self::ALL
            .get(index)
            .map_or(Self::Forfeit, |(policy, _)| *policy)
    }

    /// `base` with the reconnect window this policy needs.
    #[must_use]
    pub const fn net(self, base: NetConfig) -> NetConfig {
        match self {
            Self::Wait => NetConfig {
                reconnect: Some(LONG_WAIT),
                ..base
            },
            Self::Forfeit | Self::TakeOver => base,
        }
    }

    /// What becomes of a departed player's seat: `ai` takes over (after `delay` per move) if
    /// the policy says so and there is one.
    #[must_use]
    pub const fn departure<G: NetGame>(
        self,
        ai: Option<AiProfile<G>>,
        delay: Duration,
    ) -> Departure<G> {
        match (self, ai) {
            (Self::TakeOver, Some(ai)) => Departure::TakeOver(Substitute { ai, delay }),
            _ => Departure::Forfeit,
        }
    }
}

/// Autosave options: into `saves` (the network slot if `network`), under `name`, with the
/// record of who plays each seat.
#[must_use]
pub fn autosave<G: NetGame>(
    saves: Option<SaveDir>,
    network: bool,
    name: &str,
    seats: &SharedSeats<G::Seat>,
) -> SessionOptions<G> {
    SessionOptions {
        recorder: saves.map(|dir| autosaver(dir, network, name.to_owned(), Arc::clone(seats))),
        ..SessionOptions::default()
    }
}
