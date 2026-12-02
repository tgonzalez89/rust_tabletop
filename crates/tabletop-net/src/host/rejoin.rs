//! Seats that remote players can come back to, or new players can take.

use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SendError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tabletop_core::NetGame;

use super::accept::{Handshakes, accept_until, handshake_in_background};
use super::relay::Guest;
use super::{ACCEPT_POLL, MAX_ACCEPT_FAILURES};
use crate::NetError;

/// One seat waiting for reconnections.
#[derive(Debug)]
pub(super) struct Slot<G: NetGame> {
    ticket: u64,
    connect: Sender<Guest<G>>,
}

/// A seat any new player may take (or its earlier player, with their ticket).
#[derive(Debug)]
pub(super) struct Open<G: NetGame> {
    id: u64,
    ticket: Option<u64>,
    connect: Sender<Guest<G>>,
}

/// The seats that remote players can reconnect to, by ticket, and the seats open to new
/// players. Cheap to clone; all clones share the same seats.
#[derive(Debug)]
pub struct Rejoins<G: NetGame> {
    slots: Arc<Mutex<Vec<Slot<G>>>>,
    open: Arc<Mutex<Vec<Open<G>>>>,
    kept_open: Arc<AtomicBool>,
}

impl<G: NetGame> Clone for Rejoins<G> {
    fn clone(&self) -> Self {
        Self {
            slots: Arc::clone(&self.slots),
            open: Arc::clone(&self.open),
            kept_open: Arc::clone(&self.kept_open),
        }
    }
}

impl<G: NetGame> Default for Rejoins<G> {
    fn default() -> Self {
        Self {
            slots: Arc::new(Mutex::new(Vec::new())),
            open: Arc::new(Mutex::new(Vec::new())),
            kept_open: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// A seat open to new players while this value lives; see [`Rejoins::offer_seat`].
#[derive(Debug)]
pub struct OpenSeat<G: NetGame> {
    id: u64,
    guests: Receiver<Guest<G>>,
    rejoins: Rejoins<G>,
}

impl<G: NetGame> OpenSeat<G> {
    /// Wait up to `timeout` for a player to take the seat. Once one did, the seat is no
    /// longer offered: offer it again if starting them fails.
    #[must_use]
    pub fn claim_timeout(&self, timeout: Duration) -> Option<Guest<G>> {
        self.guests.recv_timeout(timeout).ok()
    }
}

impl<G: NetGame> Drop for OpenSeat<G> {
    fn drop(&mut self) {
        self.rejoins.open_lock().retain(|open| open.id != self.id);
        while let Ok(guest) = self.guests.try_recv() {
            guest.refuse("that seat is no longer available");
        }
    }
}

impl<G: NetGame> Rejoins<G> {
    /// No seats yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether no seat accepts reconnections or new players any more.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty() && self.open_lock().is_empty()
    }

    /// Keep [`serve_rejoins`] listening even when no seat is waiting, because seats may be
    /// [offered](Self::offer_seat) later.
    pub fn keep_open(&self) {
        self.kept_open.store(true, Ordering::SeqCst);
    }

    fn is_closed(&self) -> bool {
        !self.kept_open.load(Ordering::SeqCst) && self.is_empty()
    }

    /// Offer a seat to the next new player who connects (while the returned guard lives).
    #[must_use]
    pub fn offer_seat(&self) -> OpenSeat<G> {
        self.offer_seat_for(None)
    }

    /// [`offer_seat`](Self::offer_seat), also letting the player with `ticket` reconnect to
    /// it.
    #[must_use]
    pub fn offer_seat_for(&self, ticket: Option<u64>) -> OpenSeat<G> {
        let id = rand::random::<u64>();
        let (connect, guests) = mpsc::channel();
        self.open_lock().push(Open {
            id,
            ticket,
            connect,
        });
        OpenSeat {
            id,
            guests,
            rejoins: self.clone(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Slot<G>>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open_lock(&self) -> std::sync::MutexGuard<'_, Vec<Open<G>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hand a player to an open seat (which is then taken): a new player to any, a
    /// reconnecting one to the seat kept for their ticket. Gives it back if there is none.
    fn seat_new(&self, mut guest: Guest<G>) -> Result<(), Guest<G>> {
        let mut open = self.open_lock();
        loop {
            let found = open
                .iter()
                .position(|seat| guest.ticket.is_none() || seat.ticket == guest.ticket);
            let Some(index) = found else {
                return Err(guest);
            };
            let seat = open.remove(index);
            match seat.connect.send(guest) {
                Ok(()) => return Ok(()),
                Err(SendError(back)) => guest = back,
            }
        }
    }

    pub(super) fn register(&self, ticket: u64) -> Receiver<Guest<G>> {
        let (connect, slot) = mpsc::channel();
        self.lock().push(Slot { ticket, connect });
        slot
    }

    pub(super) fn unregister(&self, ticket: u64) {
        self.lock().retain(|slot| slot.ticket != ticket);
    }

    /// Hand a reconnecting guest to its seat; gives it back if no seat has its ticket.
    fn deliver(&self, guest: Guest<G>) -> Result<(), Guest<G>> {
        let slots = self.lock();
        let Some(slot) = slots.iter().find(|slot| Some(slot.ticket) == guest.ticket) else {
            return Err(guest);
        };
        slot.connect.send(guest).map_err(|SendError(guest)| guest)
    }
}

/// Accept reconnecting players on `listener` and hand them back their seats, on a new thread.
/// New players get an [open seat](Rejoins::offer_seat) if there is one, and are refused
/// otherwise. Start it after the seats were given out; it stops when `cancelled` returns
/// `true` or no seat accepts players any more (unless [kept open](Rejoins::keep_open)).
///
/// # Errors
///
/// Returns an error if the listener cannot be shared with the thread.
pub fn serve_rejoins<G: NetGame>(
    listener: &TcpListener,
    game_id: &str,
    rejoins: &Rejoins<G>,
    mut cancelled: impl FnMut() -> bool + Send + 'static,
) -> Result<JoinHandle<()>, NetError> {
    let listener = listener.try_clone()?;
    let game_id: Arc<str> = Arc::from(game_id);
    let rejoins = rejoins.clone();
    let running = Arc::new(Handshakes::default());
    Ok(thread::spawn(move || {
        let mut failures = 0;
        loop {
            let stream = match accept_until(&listener, || cancelled() || rejoins.is_closed()) {
                Ok(Some(stream)) => stream,
                // Usually brief (too many open files, a network change): try again for a
                // while before letting nobody back in.
                Err(_) if failures < MAX_ACCEPT_FAILURES => {
                    failures += 1;
                    thread::sleep(ACCEPT_POLL.saturating_mul(4));
                    continue;
                }
                // Cancelled, or the listener kept failing.
                Ok(None) | Err(_) => break,
            };
            failures = 0;
            let rejoins = rejoins.clone();
            handshake_in_background(stream, &game_id, &running, move |guest: Guest<G>| {
                if !guest.is_rejoining() {
                    if let Err(guest) = rejoins.seat_new(guest) {
                        guest.refuse("the game has already started");
                    }
                } else if let Err(guest) = rejoins
                    .deliver(guest)
                    .or_else(|guest| rejoins.seat_new(guest))
                {
                    guest.refuse("that seat is no longer available");
                }
            });
        }
    }))
}
