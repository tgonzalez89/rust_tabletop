//! The seats of a hosted game over its lifetime: who holds them, what happens when a remote
//! player leaves, and getting players back when a saved game goes on.

use std::fmt;
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::PoisonError;
use std::sync::mpsc::{self, SendError};
use std::thread;
use std::time::{Duration, Instant};

use tabletop_core::NetGame;
use tabletop_session::{AiProfile, SeatHandle, SessionControl, spawn_ai};
use tabletop_session::{Controller, SeatRecord, SharedSeats};

use crate::host::{ACCEPT_POLL, Guest, Handshakes, Rejoins, accept_now, handshake_in_background};
use crate::{NetConfig, NetError, ServerMsg};

/// How long a claim thread waits between checks that the game still runs.
const CLAIM_POLL: Duration = Duration::from_millis(250);

/// A computer player standing in for a person.
#[derive(Debug)]
pub struct Substitute<G: NetGame> {
    /// The computer player.
    pub ai: AiProfile<G>,
    /// Pause before its moves.
    pub delay: Duration,
}

impl<G: NetGame> Clone for Substitute<G> {
    fn clone(&self) -> Self {
        Self {
            ai: self.ai,
            delay: self.delay,
        }
    }
}

/// What becomes of a remote player's seat once they left for good.
#[derive(Debug)]
pub enum Departure<G: NetGame> {
    /// They leave the game (see [`Game::on_leave`](tabletop_core::Game::on_leave)).
    Forfeit,
    /// This computer player takes the seat, until a new player connects and claims it.
    TakeOver(Substitute<G>),
}

impl<G: NetGame> Clone for Departure<G> {
    fn clone(&self) -> Self {
        match self {
            Self::Forfeit => Self::Forfeit,
            Self::TakeOver(substitute) => Self::TakeOver(substitute.clone()),
        }
    }
}

/// A seat changed hands, for example to keep a save's seat records current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatChange<S> {
    /// A remote player has the seat.
    Remote {
        /// The seat.
        seat: S,
        /// The name they gave.
        name: String,
        /// Their ticket.
        ticket: u64,
    },
    /// A computer player has the seat.
    Computer {
        /// The seat.
        seat: S,
        /// Which one (see [`AiProfile::id`]).
        ai: &'static str,
    },
    /// The seat's player left the game.
    Left {
        /// The seat.
        seat: S,
    },
}

/// Told about every [`SeatChange`].
pub type OnSeatChange<S> = Arc<dyn Fn(SeatChange<S>) + Send + Sync>;

/// Keeps `seats` (for example an autosave's seat records) up to date with every change. A
/// player who left stays on record.
#[must_use]
pub fn track_seats<S: PartialEq + Send + 'static>(seats: &SharedSeats<S>) -> OnSeatChange<S> {
    let seats = Arc::clone(seats);
    Arc::new(move |change| {
        let (seat, controller) = match change {
            SeatChange::Remote { seat, name, ticket } => (
                seat,
                Controller::Remote {
                    name: (!name.is_empty()).then_some(name),
                    ticket: Some(ticket),
                },
            ),
            SeatChange::Computer { seat, ai } => (seat, Controller::Ai { id: ai.to_owned() }),
            SeatChange::Left { .. } => return,
        };
        let mut seats = seats.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(record) = seats.iter_mut().find(|record| record.seat == seat) {
            record.controller = controller;
        }
    })
}

/// The remote players of a saved hosted game, with their seats, to wait for with
/// [`gather_returning`].
#[must_use]
pub fn returning<S: Copy>(seats: &[SeatRecord<S>]) -> Vec<(S, Returning)> {
    seats
        .iter()
        .filter_map(|record| match &record.controller {
            Controller::Remote { name, ticket } => Some((
                record.seat,
                Returning {
                    // Without a ticket they can only come back by name.
                    ticket: ticket.unwrap_or_else(rand::random),
                    name: name.clone().unwrap_or_default(),
                    by_name: ticket.is_none(),
                },
            )),
            _ => None,
        })
        .collect()
}

/// Everything needed to look after the remote seats of a hosted game. Cheap to clone.
pub struct SeatHost<G: NetGame> {
    /// Connection settings for the remote players.
    pub config: NetConfig,
    /// Where reconnecting (and claiming) players are sent; run
    /// [`serve_rejoins`](crate::host::serve_rejoins) on it.
    pub rejoins: Rejoins<G>,
    /// The session.
    pub control: SessionControl<G>,
    /// What happens when a remote player leaves for good.
    pub departure: Departure<G>,
    /// Told whenever a seat changes hands.
    pub on_change: Option<OnSeatChange<G::Seat>>,
}

impl<G: NetGame> Clone for SeatHost<G> {
    fn clone(&self) -> Self {
        Self {
            config: self.config,
            rejoins: self.rejoins.clone(),
            control: self.control.clone(),
            departure: self.departure.clone(),
            on_change: self.on_change.clone(),
        }
    }
}

impl<G: NetGame> fmt::Debug for SeatHost<G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeatHost")
            .field("config", &self.config)
            .field("departure", &self.departure)
            .finish_non_exhaustive()
    }
}

impl<G: NetGame> SeatHost<G> {
    fn report(&self, change: SeatChange<G::Seat>) {
        if let Some(on_change) = &self.on_change {
            on_change(change);
        }
    }
}

/// Give `guest` the seat of `handle` (see [`Guest::start_with_ticket`]; a new ticket unless
/// `ticket` is given) and deal with their leaving as [`SeatHost::departure`] says. For
/// [`Departure::TakeOver`], call [`Rejoins::keep_open`] and run
/// [`serve_rejoins`](crate::host::serve_rejoins) so new players can claim the seat.
///
/// # Errors
///
/// Returns an error if the client is gone or the socket fails (the seat is then dealt with
/// as if they had left).
pub fn host_seat<G: NetGame>(
    guest: Guest<G>,
    handle: SeatHandle<G>,
    ticket: Option<u64>,
    host: &SeatHost<G>,
) -> Result<(), NetError> {
    let seat = handle.seat();
    seat_guest(guest, handle, ticket, host).inspect_err(|_| depart(seat, None, host))
}

/// [`host_seat`], without dealing with the seat if starting fails.
fn seat_guest<G: NetGame>(
    guest: Guest<G>,
    handle: SeatHandle<G>,
    ticket: Option<u64>,
    host: &SeatHost<G>,
) -> Result<(), NetError> {
    let seat = handle.seat();
    let ticket = ticket.unwrap_or_else(rand::random);
    let name = guest.name().to_owned();
    let after = host.clone();
    let thread = guest.start_with_ticket(
        handle,
        ticket,
        &host.config,
        Some(&host.rejoins),
        move || depart(seat, Some(ticket), &after),
    )?;
    drop(thread);
    host.report(SeatChange::Remote { seat, name, ticket });
    Ok(())
}

/// `seat`'s remote player (who had `ticket`) left: carry out the departure.
fn depart<G: NetGame>(seat: G::Seat, ticket: Option<u64>, host: &SeatHost<G>) {
    match &host.departure {
        Departure::Forfeit => {
            host.control.leave(seat);
            host.report(SeatChange::Left { seat });
        }
        Departure::TakeOver(substitute) => {
            if let Some(handle) = host.control.reassign(seat) {
                computer_seat(handle, substitute, ticket, host);
            }
        }
    }
}

/// Let `substitute` play `handle`'s seat, and offer the seat to new players (and to the
/// player with `reserved`, reconnecting): the first who connects takes it over. Run
/// [`serve_rejoins`](crate::host::serve_rejoins) with [`Rejoins::keep_open`] so they can.
pub fn computer_seat<G: NetGame>(
    handle: SeatHandle<G>,
    substitute: &Substitute<G>,
    reserved: Option<u64>,
    host: &SeatHost<G>,
) {
    let seat = handle.seat();
    drop(spawn_ai(handle, (substitute.ai.make)(), substitute.delay));
    host.report(SeatChange::Computer {
        seat,
        ai: substitute.ai.id,
    });
    let open = host.rejoins.offer_seat_for(reserved);
    let (substitute, host) = (substitute.clone(), host.clone());
    thread::spawn(move || {
        while host.control.is_running() {
            let Some(guest) = open.claim_timeout(CLAIM_POLL) else {
                continue;
            };
            drop(open);
            let ticket = guest.ticket();
            let Some(handle) = host.control.reassign(seat) else {
                guest.refuse("the game is over");
                return;
            };
            // If starting them fails, the computer plays on.
            if seat_guest(guest, handle, ticket, &host).is_err()
                && let Some(handle) = host.control.reassign(seat)
            {
                computer_seat(handle, &substitute, reserved, &host);
            }
            return;
        }
    });
}

/// A remote player expected back when a saved game goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Returning {
    /// The ticket they were given.
    pub ticket: u64,
    /// The name they gave (empty if none).
    pub name: String,
    /// They may come back by name alone. Only for players without a ticket: names are easy
    /// to guess, a ticket is not.
    pub by_name: bool,
}

/// What the host wants while waiting for players to come back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Keep waiting.
    Wait,
    /// Go on without the players still missing.
    Start,
    /// Give up.
    Cancel,
}

/// Wait on `listener` for the players of a saved game to come back: each is recognised by
/// their ticket or, failing that, by their name (ignoring case). Anyone else is refused.
/// Waiting players are told how many are back and pinged as `config` says.
///
/// Returns one entry per expected player, in order: their connection, or `None` if the game
/// starts without them (when every player is back, or `hold` says [`Hold::Start`]).
/// Returns `Ok(None)` if `hold` says [`Hold::Cancel`]. `on_join` is called with the name of
/// each player who comes back.
///
/// # Errors
///
/// Returns an error if the listener fails.
pub fn gather_returning<G: NetGame>(
    listener: &TcpListener,
    game_id: &str,
    expected: &[Returning],
    config: &NetConfig,
    mut hold: impl FnMut() -> Hold,
    mut on_join: impl FnMut(&str),
) -> Result<Option<Vec<Option<Guest<G>>>>, NetError> {
    let heartbeat = config.heartbeat;
    let game_id: Arc<str> = Arc::from(game_id);
    let running = Arc::new(Handshakes::default());
    let (arrived_tx, arrived) = mpsc::channel::<Guest<G>>();
    let mut back: Vec<Option<Guest<G>>> = expected.iter().map(|_| None).collect();
    let mut last_ping = Instant::now();
    listener.set_nonblocking(true)?;
    let outcome = loop {
        if back.iter().all(Option::is_some) {
            break Ok(true);
        }
        match accept_now(listener) {
            Ok(Some(stream)) => {
                let arrived_tx = arrived_tx.clone();
                handshake_in_background(stream, &game_id, &running, move |guest: Guest<G>| {
                    if let Err(SendError(guest)) = arrived_tx.send(guest) {
                        guest.refuse("the game has already started");
                    }
                });
                continue;
            }
            Ok(None) => {}
            Err(error) => break Err(error),
        }
        while let Ok(guest) = arrived.try_recv() {
            match place(expected, &back, &guest) {
                Ok(index) => {
                    on_join(guest.name());
                    if let Some(entry) = back.get_mut(index) {
                        *entry = Some(guest);
                    }
                    tell_returning(&mut back, heartbeat);
                }
                Err(reason) => guest.refuse(reason),
            }
        }
        if let Some(interval) = heartbeat
            && last_ping.elapsed() >= interval
        {
            last_ping = Instant::now();
            for entry in &mut back {
                if entry
                    .as_mut()
                    .is_some_and(|guest| guest.writer.write(&ServerMsg::<G>::Ping).is_err())
                {
                    *entry = None;
                }
            }
        }
        match hold() {
            Hold::Wait => {}
            Hold::Start => break Ok(true),
            Hold::Cancel => break Ok(false),
        }
        thread::sleep(ACCEPT_POLL);
    };
    drop(arrived_tx);
    for guest in arrived.try_iter() {
        guest.refuse("the game has already started");
    }
    listener.set_nonblocking(false)?;
    Ok(outcome?.then_some(back))
}

/// Which expected player `guest` is: by ticket, then by name.
fn place<G: NetGame>(
    expected: &[Returning],
    back: &[Option<Guest<G>>],
    guest: &Guest<G>,
) -> Result<usize, &'static str> {
    let by_ticket = expected
        .iter()
        .position(|player| guest.ticket() == Some(player.ticket));
    let by_name = || {
        let name = guest.name();
        (!name.is_empty())
            .then(|| {
                expected.iter().enumerate().position(|(index, player)| {
                    player.by_name
                        && player.name.eq_ignore_ascii_case(name)
                        && back.get(index).is_some_and(Option::is_none)
                })
            })
            .flatten()
    };
    let index = by_ticket
        .or_else(by_name)
        .ok_or("you are not a player of this saved game")?;
    if back.get(index).is_some_and(Option::is_some) {
        return Err("that player is already back");
    }
    Ok(index)
}

/// Tell every waiting player how many are back; drops those who left.
fn tell_returning<G: NetGame>(back: &mut [Option<Guest<G>>], heartbeat: Option<Duration>) {
    let needed = back.len();
    loop {
        let joined = back.iter().filter(|entry| entry.is_some()).count();
        for entry in back.iter_mut() {
            if entry
                .as_mut()
                .is_some_and(|guest| guest.notify_with(joined, needed, heartbeat).is_err())
            {
                *entry = None;
            }
        }
        if back.iter().filter(|entry| entry.is_some()).count() == joined {
            break;
        }
    }
}
