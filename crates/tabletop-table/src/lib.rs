//! A front end's seat at a running game, whatever the front end looks like.
//!
//! The session runtime ([`tabletop_session`]) and the network layer ([`tabletop_net`]) give a
//! front end seat handles. This crate puts what every front end then needs in one place:
//!
//! - [`Table`] holds the seats played at this computer and ends the game when dropped. It
//!   takes moves back (at once in a local game, by asking the others in a network game),
//!   answers the others' requests, pauses and saves local games, and keeps the reconnect
//!   ticket of a joined game.
//! - [`Model`] folds the updates of those seats into what a screen shows: the latest view and
//!   status, whose input is awaited, the running game time, messages and open requests.
//! - [`setup`] sets games up in the background: hosting, continuing a hosted game once its
//!   players are back, and joining.
//!
//! Drawing and input stay with each front end.

mod model;
mod saves;
pub mod setup;
mod share;
mod table;

pub use model::{Happening, Model};
pub use saves::SaveList;
pub use share::{PublicIp, ShareInfo};
pub use table::{LEFT_GAME, Table};
