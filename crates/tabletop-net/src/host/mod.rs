//! Host side: gather remote players in a lobby and lend each one a seat of a local session.
//!
//! Typical flow for an N-player game:
//!
//! 1. [`gather`] accepts clients until enough have joined (each waiting client is told how
//!    many players are in). Nothing has started yet, so no game clock is running.
//! 2. Spawn the session, then give each [`Guest`] a seat with [`Guest::start_with`].
//! 3. To let players come back after a network failure, give every seat the same
//!    [`Rejoins`] and run [`serve_rejoins`] on the listener while the game lasts.
//!
//! The host pings every client (see [`NetConfig::heartbeat`](crate::NetConfig::heartbeat)); a client that stays silent for
//! three intervals has lost its connection. Its seat then waits [`NetConfig::reconnect`](crate::NetConfig::reconnect) for
//! it to come back before reporting that it left.

mod accept;
mod rejoin;
mod relay;

use std::time::Duration;

pub(crate) use self::accept::{Handshakes, accept_now, handshake_in_background};
pub use self::accept::{accept_until, gather, listen};
pub use self::rejoin::{OpenSeat, Rejoins, serve_rejoins};
pub use self::relay::{Guest, serve_seat};
pub use crate::seating::{
    Departure, Hold, OnSeatChange, Returning, SeatChange, SeatHost, Substitute, computer_seat,
    gather_returning, host_seat, returning, track_seats,
};

/// How long a connecting client has to complete the handshake, in total.
pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Largest accepted handshake message (it only holds a game name and a few numbers).
pub(super) const MAX_HELLO_LEN: usize = 4096;

/// Most handshakes in progress at once; connections beyond that are closed right away.
pub(super) const MAX_HANDSHAKES: usize = 8;

/// Most handshakes in progress from one address (other than this computer), so a few idle
/// connections from one place cannot keep everyone else out.
pub(super) const MAX_HANDSHAKES_PER_PEER: usize = 2;

/// The longest player name kept, in characters.
pub(super) const MAX_NAME: usize = 40;

/// Failed accepts in a row after which the rejoin listener gives up (about ten seconds).
pub(super) const MAX_ACCEPT_FAILURES: u32 = 50;

/// How long a write to a client may block (a client that stops reading is dropped).
pub(crate) const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// How often [`accept_until`] checks whether it should give up.
pub(crate) const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// How often a relay checks on its connection and a waiting seat checks for a reconnection.
pub(super) const RELAY_POLL: Duration = Duration::from_millis(100);

/// How long a lost player still gets to reconnect after the game ended, to see how it ended.
pub(super) const FINAL_STATE_WAIT: Duration = Duration::from_secs(5);

/// How long [`listen`] keeps retrying a port that is still in use (longer than
/// [`FINAL_STATE_WAIT`], after which the previous game's [`serve_rejoins`] stops).
pub(super) const LISTEN_RETRY: Duration = Duration::from_secs(8);
