//! Accepting connections: listening, handshakes and the lobby.

use std::collections::HashMap;
use std::io::{self, Read};
use std::net::IpAddr;
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, SendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self};
use std::time::{Duration, Instant};

use tabletop_core::NetGame;

use super::relay::Guest;
use super::{
    ACCEPT_POLL, HANDSHAKE_TIMEOUT, LISTEN_RETRY, MAX_HANDSHAKES, MAX_HANDSHAKES_PER_PEER,
    MAX_HELLO_LEN, MAX_NAME,
};
use crate::{ClientMsg, NetConfig, NetError, ServerMsg};

/// Listen on `port` on every network interface. If the port is still held (for example by
/// the previous game's [`serve_rejoins`](super::serve_rejoins), which stops shortly after its game), keep trying
/// for a moment.
///
/// # Errors
///
/// Returns an error if the port cannot be bound.
pub fn listen(port: u16) -> io::Result<TcpListener> {
    let started = Instant::now();
    loop {
        match TcpListener::bind(("0.0.0.0", port)) {
            Err(error)
                if error.kind() == io::ErrorKind::AddrInUse && started.elapsed() < LISTEN_RETRY =>
            {
                thread::sleep(ACCEPT_POLL);
            }
            result => return result,
        }
    }
}

/// Wait for one connection on `listener`, giving up (with `Ok(None)`) as soon as `cancelled`
/// returns `true`.
///
/// # Errors
///
/// Returns an error if the listener fails.
pub fn accept_until(
    listener: &TcpListener,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Option<TcpStream>, NetError> {
    listener.set_nonblocking(true)?;
    let accepted = loop {
        match accept_now(listener) {
            Ok(Some(stream)) => break Ok(Some(stream)),
            Ok(None) => {
                if cancelled() {
                    break Ok(None);
                }
                thread::sleep(ACCEPT_POLL);
            }
            Err(error) => break Err(error),
        }
    };
    listener.set_nonblocking(false)?;
    Ok(accepted?)
}

/// Accept a pending connection on a non-blocking `listener`, if there is one. Connections
/// that failed before they could be accepted are skipped.
pub(crate) fn accept_now(listener: &TcpListener) -> io::Result<Option<TcpStream>> {
    match listener.accept() {
        // Some platforms let accepted sockets inherit the listener's non-blocking mode.
        Ok((stream, _)) => Ok(stream.set_nonblocking(false).ok().map(|()| stream)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock
                    | io::ErrorKind::Interrupted
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Read the client's first message within [`HANDSHAKE_TIMEOUT`] in total. A plain read
/// timeout would not do: it applies to each read, so a client sending a byte at a time could
/// take forever.
pub(super) fn read_hello<G: NetGame>(socket: &TcpStream) -> Result<ClientMsg<G>, NetError> {
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let mut len = [0; 4];
    read_before(socket, &mut len, deadline)?;
    let len = usize::try_from(u32::from_be_bytes(len))
        .map_err(|_| NetError::FrameTooLarge(usize::MAX))?;
    if len > MAX_HELLO_LEN {
        return Err(NetError::FrameTooLarge(len));
    }
    let mut body = vec![0; len];
    read_before(socket, &mut body, deadline)?;
    Ok(serde_json::from_slice(&body)?)
}

/// Fill `buf` from `socket`, failing if that is not done by `deadline`.
pub(super) fn read_before(
    mut socket: &TcpStream,
    buf: &mut [u8],
    deadline: Instant,
) -> io::Result<()> {
    let mut filled = 0;
    while let Some(rest) = buf.get_mut(filled..).filter(|rest| !rest.is_empty()) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the handshake took too long",
            ));
        }
        // A zero timeout is an error; below a millisecond, some platforms round down to it.
        socket.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
        match socket.read(rest) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The handshakes in progress, per address.
#[derive(Debug, Default)]
pub(crate) struct Handshakes {
    running: Mutex<HashMap<Option<IpAddr>, usize>>,
}

impl Handshakes {
    /// Take a slot for a handshake with `peer`, if there is one free.
    fn begin(self: &Arc<Self>, peer: Option<IpAddr>) -> Option<HandshakeSlot> {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        let total: usize = running.values().sum();
        let mine = running.get(&peer).copied().unwrap_or(0);
        // Players on this computer share one address.
        let limited = peer.is_none_or(|ip| !ip.is_loopback());
        if total >= MAX_HANDSHAKES || (limited && mine >= MAX_HANDSHAKES_PER_PEER) {
            return None;
        }
        *running.entry(peer).or_insert(0) += 1;
        Some(HandshakeSlot {
            handshakes: Arc::clone(self),
            peer,
        })
    }
}

/// A handshake in progress; dropping it frees the slot (even if the handshake panicked).
pub(super) struct HandshakeSlot {
    handshakes: Arc<Handshakes>,
    peer: Option<IpAddr>,
}

impl Drop for HandshakeSlot {
    fn drop(&mut self) {
        let mut running = self
            .handshakes
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = running.get_mut(&self.peer) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                running.remove(&self.peer);
            }
        }
    }
}

/// Check `stream`'s handshake on a new thread, so a slow client holds up nobody, and pass the
/// guest to `then`. Beyond [`MAX_HANDSHAKES`] in progress (or [`MAX_HANDSHAKES_PER_PEER`]
/// from one address), the connection is closed at once.
pub(crate) fn handshake_in_background<G: NetGame>(
    stream: TcpStream,
    game_id: &Arc<str>,
    running: &Arc<Handshakes>,
    then: impl FnOnce(Guest<G>) + Send + 'static,
) {
    let peer = stream.peer_addr().ok().map(|addr| addr.ip());
    let Some(slot) = running.begin(peer) else {
        return;
    };
    let game_id = Arc::clone(game_id);
    thread::spawn(move || {
        let guest = Guest::handshake(stream, &game_id);
        drop(slot);
        // A stray or incompatible connection is dropped (it was told why if it can be).
        if let Ok(guest) = guest {
            then(guest);
        }
    });
}

/// A player name as given, without control characters (which could disturb a terminal),
/// surrounding spaces or more than [`MAX_NAME`] characters.
pub(super) fn clean_name(name: &str) -> String {
    let printable: String = name.chars().filter(|c| !c.is_control()).collect();
    printable.trim().chars().take(MAX_NAME).collect()
}

/// Accept clients on `listener` until `needed` have joined, telling every waiting client how
/// many are in after each join (and pinging them as `config` says). Connections with a bad
/// handshake are refused and skipped; clients that disconnect while waiting are dropped (and
/// the others told).
///
/// Returns `Ok(None)` if `cancelled` returned `true` (waiting clients are disconnected).
/// `on_join` is called with the number of players in the lobby whenever it changes.
///
/// # Errors
///
/// Returns an error if the listener fails.
pub fn gather<G: NetGame>(
    listener: &TcpListener,
    game_id: &str,
    needed: usize,
    config: &NetConfig,
    mut cancelled: impl FnMut() -> bool,
    mut on_join: impl FnMut(usize),
) -> Result<Option<Vec<Guest<G>>>, NetError> {
    let heartbeat = config.heartbeat;
    let game_id: Arc<str> = Arc::from(game_id);
    let running = Arc::new(Handshakes::default());
    // Handshakes run in the background (a slow client must not hold up the lobby) and send
    // the new guests here.
    let (joined_tx, joined) = mpsc::channel::<Guest<G>>();
    let mut guests: Vec<Guest<G>> = Vec::new();
    let mut last_ping = Instant::now();
    listener.set_nonblocking(true)?;
    let gathered = loop {
        if guests.len() >= needed {
            break Ok(true);
        }
        match accept_now(listener) {
            Ok(Some(stream)) => {
                let joined_tx = joined_tx.clone();
                handshake_in_background(stream, &game_id, &running, move |guest: Guest<G>| {
                    if guest.is_rejoining() {
                        guest.refuse("no game is in progress");
                    } else if let Err(SendError(guest)) = joined_tx.send(guest) {
                        guest.refuse("the game is full");
                    }
                });
                continue;
            }
            Ok(None) => {}
            Err(error) => break Err(error),
        }
        while guests.len() < needed
            && let Ok(guest) = joined.try_recv()
        {
            guests.push(guest);
            tell_everyone(&mut guests, needed, heartbeat);
            on_join(guests.len());
        }
        if let Some(interval) = heartbeat
            && last_ping.elapsed() >= interval
        {
            last_ping = Instant::now();
            let before = guests.len();
            guests.retain_mut(|guest| guest.writer.write(&ServerMsg::<G>::Ping).is_ok());
            if guests.len() != before {
                tell_everyone(&mut guests, needed, heartbeat);
                on_join(guests.len());
            }
        }
        if cancelled() {
            break Ok(false);
        }
        thread::sleep(ACCEPT_POLL);
    };
    // Guests whose handshake finishes from now on are told the game is full.
    drop(joined_tx);
    for guest in joined.try_iter() {
        guest.refuse("the game is full");
    }
    drop(joined);
    listener.set_nonblocking(false)?;
    Ok(gathered?.then_some(guests))
}

/// Tell every waiting guest how full the lobby is; this also finds clients that left.
pub(super) fn tell_everyone<G: NetGame>(
    guests: &mut Vec<Guest<G>>,
    needed: usize,
    heartbeat: Option<Duration>,
) {
    loop {
        let joined = guests.len();
        guests.retain_mut(|guest| guest.notify_with(joined, needed, heartbeat).is_ok());
        if guests.len() == joined {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::clean_name;

    #[test]
    fn names_lose_control_characters_and_length() {
        assert_eq!(clean_name("  Ann\u{1b}[2J\n "), "Ann[2J");
        assert_eq!(clean_name(&"x".repeat(100)).len(), 40);
    }
}
