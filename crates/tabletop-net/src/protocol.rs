//! Messages exchanged between client and host.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tabletop_core::NetGame;
use tabletop_session::{Ask, Update};

use crate::diff::Patch;

/// Bumped whenever the message format changes incompatibly.
pub const PROTOCOL_VERSION: u32 = 7;

/// Client → host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(serialize = "G: NetGame", deserialize = "G: NetGame"))]
pub enum ClientMsg<G: NetGame> {
    /// First message of a new player: which game and protocol version the client speaks.
    Hello {
        /// Game identifier (e.g. `"tic-tac-toe"`).
        game: String,
        /// Must equal [`PROTOCOL_VERSION`].
        version: u32,
        /// The player's name, if they gave one (a host going on with a saved game uses it
        /// to find their seat).
        #[serde(default)]
        name: String,
    },
    /// First message of a player reconnecting to the seat it was given.
    Rejoin {
        /// Game identifier.
        game: String,
        /// Must equal [`PROTOCOL_VERSION`].
        version: u32,
        /// The ticket from the original [`ServerMsg::Welcome`].
        ticket: u64,
    },
    /// Submit an action for the client's seat.
    Submit {
        /// The action.
        action: G::Action,
        /// The epoch of the state it was chosen for (see
        /// [`Submission::epoch`](tabletop_session::Submission::epoch)).
        epoch: Option<u64>,
    },
    /// Ask for something (see
    /// [`SeatHandle::propose`](tabletop_session::SeatHandle::propose)).
    Propose {
        /// What.
        ask: Ask,
    },
    /// Answer a request.
    Answer {
        /// The request.
        id: u64,
        /// Whether the player agrees.
        accept: bool,
    },
    /// Answer to [`ServerMsg::Ping`].
    Pong,
    /// The player leaves the game on purpose (no reconnection grace).
    Leave,
}

/// Host → client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(serialize = "G: NetGame", deserialize = "G: NetGame"))]
pub enum ServerMsg<G: NetGame> {
    /// Handshake accepted; the client controls `seat`.
    Welcome {
        /// The seat assigned to the client.
        seat: G::Seat,
        /// Secret that lets this client reconnect to the seat after a network failure.
        ticket: u64,
        /// How often the host pings; the client treats three missed pings as a lost
        /// connection. `None` if the host does not ping.
        heartbeat: Option<Duration>,
    },
    /// Handshake accepted; waiting for more players before the game starts.
    Lobby {
        /// Players in the lobby, including this one.
        joined: usize,
        /// Players needed to start.
        needed: usize,
        /// How often the host pings while waiting (see [`ServerMsg::Welcome`]).
        heartbeat: Option<Duration>,
    },
    /// Handshake rejected.
    Refused {
        /// Human-readable reason.
        reason: String,
    },
    /// A session update for the client's seat.
    Update(Update<G>),
    /// The next state update, as a change to the previous state update on this connection
    /// (a full [`ServerMsg::Update`] always comes first).
    Patch(Patch),
    /// Are you still there? Answer with [`ClientMsg::Pong`].
    Ping,
    /// The game is over and the host closes the connection (do not reconnect).
    Bye,
}
