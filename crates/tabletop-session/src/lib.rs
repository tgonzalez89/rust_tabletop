//! Threaded runtime for [`tabletop_core`] games.
//!
//! [`spawn_session`] runs an [`Engine`](tabletop_core::Engine) on its own thread and returns one
//! [`SeatHandle`] per seat. Whoever holds a seat's handle controls that seat:
//!
//! - a UI (a human player) polls [`SeatHandle::try_recv`] and calls [`SeatHandle::submit`];
//! - [`spawn_ai`] drives a seat with a [`Strategy`];
//! - a network bridge relays the handle over a socket (see `tabletop-net`).
//!
//! Every seat receives only its own view and the events it is allowed to see.

mod ai;
mod handle;
mod observe;
mod seats;
mod session;

pub use ai::{AiProfile, RandomStrategy, Strategy, find_ai, find_ai_or, spawn_ai};
pub use handle::{
    ActionReceiver, ActionSender, Ask, Notice, SeatHandle, SeatInput, SeatStatus, SessionClosed,
    Snapshot, Submission, Update, action_channel,
};
pub use observe::tee;
pub use seats::{Controller, SeatRecord, SharedSeats, shared_seats};
pub use session::{
    Record, Recorder, Session, SessionControl, SessionOptions, Spawned, resume_session,
    spawn_session, spawn_session_with,
};
