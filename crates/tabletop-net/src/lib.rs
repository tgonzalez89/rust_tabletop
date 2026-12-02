//! Host-authoritative networking for [`tabletop_core`] games.
//!
//! The host runs the only engine (a normal [`tabletop_session`] session) and lends seats to
//! remote players (see [`host`]). The client calls [`client::connect`] and gets a
//! [`SeatHandle`](tabletop_session::SeatHandle) that behaves exactly like a local one, so UIs and
//! AIs do not know whether they play locally or over the network.
//!
//! The wire format is length-prefixed JSON over TCP, using only the standard library's
//! sockets. Clients only ever receive their own seat's views, so hidden information stays hidden.

pub mod address;
pub mod client;
mod config;
pub mod diff;
mod error;
mod frame;
pub mod host;
mod protocol;
mod seating;

pub use config::{Encoding, NetConfig};
pub use error::NetError;
pub use frame::{FrameReader, FrameWriter, MAX_FRAME_LEN};
pub use protocol::{ClientMsg, PROTOCOL_VERSION, ServerMsg};
