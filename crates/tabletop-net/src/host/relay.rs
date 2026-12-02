//! Relaying a seat between the session and a remote player, who may reconnect.

use std::marker::PhantomData;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tabletop_core::NetGame;
use tabletop_session::{ActionSender, SeatHandle, Submission, Update};

use super::accept::{clean_name, read_hello};
use super::rejoin::Rejoins;
use super::{FINAL_STATE_WAIT, RELAY_POLL, WRITE_TIMEOUT};
use crate::diff;
use crate::{
    ClientMsg, Encoding, FrameReader, FrameWriter, NetConfig, NetError, PROTOCOL_VERSION, ServerMsg,
};

/// A client that completed the handshake and is waiting for a seat.
#[derive(Debug)]
pub struct Guest<G: NetGame> {
    stream: TcpStream,
    reader: FrameReader<TcpStream>,
    pub(crate) writer: FrameWriter<TcpStream>,
    peer: Option<SocketAddr>,
    /// Set if the client asked to reconnect to a seat.
    pub(super) ticket: Option<u64>,
    /// The name the player gave (empty if none).
    name: String,
    game: PhantomData<fn() -> G>,
}

impl<G: NetGame> Guest<G> {
    /// Check a new connection's handshake (game identifier and protocol version). The client
    /// has ten seconds to send it, however slowly it trickles in.
    ///
    /// # Errors
    ///
    /// Returns an error if the client speaks another game or version (it is told why), takes
    /// too long, or the socket fails.
    pub fn handshake(stream: TcpStream, game_id: &str) -> Result<Self, NetError> {
        stream.set_nodelay(true)?;
        // Set timeouts on the handle that uses them: on some platforms (Windows) a cloned
        // socket handle does not share the original's timeouts.
        let reader = FrameReader::new(stream.try_clone()?);
        let mut writer = FrameWriter::new(stream.try_clone()?);
        writer.get_ref().set_write_timeout(Some(WRITE_TIMEOUT))?;

        let (game, version, ticket, name) = match read_hello::<G>(reader.get_ref())? {
            ClientMsg::Hello {
                game,
                version,
                name,
            } => (game, version, None, name),
            ClientMsg::Rejoin {
                game,
                version,
                ticket,
            } => (game, version, Some(ticket), String::new()),
            _ => return Err(NetError::Protocol("expected Hello".to_owned())),
        };
        if game != game_id || version != PROTOCOL_VERSION {
            let reason = format!("expected {game_id} v{PROTOCOL_VERSION}, got {game} v{version}");
            writer.write(&ServerMsg::<G>::Refused {
                reason: reason.clone(),
            })?;
            return Err(NetError::Refused(reason));
        }
        reader.get_ref().set_read_timeout(None)?;
        Ok(Self {
            peer: stream.peer_addr().ok(),
            stream,
            reader,
            writer,
            ticket,
            name: clean_name(&name),
            game: PhantomData,
        })
    }

    /// The name the player gave (empty if none).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The ticket the client asked to reconnect with, if any.
    #[must_use]
    pub const fn ticket(&self) -> Option<u64> {
        self.ticket
    }

    /// The client's address, if known.
    #[must_use]
    pub const fn peer(&self) -> Option<SocketAddr> {
        self.peer
    }

    /// Whether the client asked to reconnect to an existing seat (rather than join).
    #[must_use]
    pub const fn is_rejoining(&self) -> bool {
        self.ticket.is_some()
    }

    /// Tell the client how full the lobby is.
    ///
    /// # Errors
    ///
    /// Returns an error if the client is gone.
    pub fn notify(&mut self, joined: usize, needed: usize) -> Result<(), NetError> {
        self.notify_with(joined, needed, NetConfig::DEFAULT.heartbeat)
    }

    pub(crate) fn notify_with(
        &mut self,
        joined: usize,
        needed: usize,
        heartbeat: Option<Duration>,
    ) -> Result<(), NetError> {
        self.writer.write(&ServerMsg::<G>::Lobby {
            joined,
            needed,
            heartbeat,
        })
    }

    /// Refuse the client (it is told why) and close the connection.
    pub fn refuse(mut self, reason: &str) {
        // The client may already be gone.
        let _ = self.writer.write(&ServerMsg::<G>::Refused {
            reason: reason.to_owned(),
        });
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// Give the client `handle`'s seat with the default settings: pings on, no reconnection.
    /// See [`Guest::start_with`].
    ///
    /// # Errors
    ///
    /// Returns an error if the client is gone or the socket fails.
    pub fn start(
        self,
        handle: SeatHandle<G>,
        on_leave: impl FnOnce() + Send + 'static,
    ) -> Result<JoinHandle<()>, NetError> {
        self.start_with(handle, &NetConfig::DEFAULT, None, on_leave)
    }

    /// Give the client `handle`'s seat and relay the connection on background threads.
    ///
    /// `on_leave` runs once if the player leaves before the session ends: on purpose, or by
    /// losing the connection and not reconnecting within [`NetConfig::reconnect`] (which
    /// requires `rejoins`). Typically it calls
    /// [`SessionControl::leave`](tabletop_session::SessionControl::leave). The returned thread
    /// ends when the seat is given up or the session ends.
    ///
    /// # Errors
    ///
    /// Returns an error if the client is gone or the socket fails.
    pub fn start_with(
        self,
        handle: SeatHandle<G>,
        config: &NetConfig,
        rejoins: Option<&Rejoins<G>>,
        on_leave: impl FnOnce() + Send + 'static,
    ) -> Result<JoinHandle<()>, NetError> {
        self.start_with_ticket(handle, rand::random(), config, rejoins, on_leave)
    }

    /// [`Guest::start_with`], giving the seat this `ticket` (for example the one it had
    /// before a saved game was continued).
    ///
    /// # Errors
    ///
    /// Returns an error if the client is gone or the socket fails.
    pub fn start_with_ticket(
        mut self,
        handle: SeatHandle<G>,
        ticket: u64,
        config: &NetConfig,
        rejoins: Option<&Rejoins<G>>,
        on_leave: impl FnOnce() + Send + 'static,
    ) -> Result<JoinHandle<()>, NetError> {
        let config = *config;
        let (seat, updates, actions) = handle.into_parts();
        self.welcome(seat, ticket, config.heartbeat)?;
        let waiting = match (rejoins, config.reconnect) {
            (Some(rejoins), Some(grace)) => {
                Some((rejoins.clone(), rejoins.register(ticket), grace))
            }
            _ => None,
        };

        Ok(thread::spawn(move || {
            let seat_link = SeatLink {
                seat,
                ticket,
                actions,
                config,
            };
            let slot = waiting.as_ref().map(|(_, slot, grace)| (slot, *grace));
            let left = seat_link.serve(self, updates, slot);
            if let Some((rejoins, slot, _)) = &waiting {
                rejoins.unregister(ticket);
                // Reconnections that came too late.
                while let Ok(guest) = slot.try_recv() {
                    guest.refuse("that seat is no longer available");
                }
            }
            if left {
                on_leave();
            }
        }))
    }

    fn welcome(
        &mut self,
        seat: G::Seat,
        ticket: u64,
        heartbeat: Option<Duration>,
    ) -> Result<(), NetError> {
        self.writer.write(&ServerMsg::<G>::Welcome {
            seat,
            ticket,
            heartbeat,
        })
    }
}

/// What a seat's thread needs to serve its player's connections.
pub(super) struct SeatLink<G: NetGame> {
    seat: G::Seat,
    ticket: u64,
    actions: ActionSender<G>,
    config: NetConfig,
}

impl<G: NetGame> SeatLink<G> {
    /// Serve `guest`, and the connections it comes back on (from `slot`, within the grace
    /// period) after losing one. Returns whether the player left before the session ended.
    fn serve(
        &self,
        guest: Guest<G>,
        mut updates: Receiver<Update<G>>,
        slot: Option<(&Receiver<Guest<G>>, Duration)>,
    ) -> bool {
        let mut connection = Some(guest);
        let mut last = None;
        loop {
            if let Some(guest) = connection.take() {
                let (rx, ended) = relay(
                    guest,
                    updates,
                    &self.actions,
                    self.seat,
                    &self.config,
                    &mut last,
                );
                updates = rx;
                match ended {
                    Ended::SessionClosed => return false,
                    Ended::Left => return true,
                    Ended::Lost => {}
                }
            }
            let Some((slot, grace)) = slot else {
                return true;
            };
            match wait_for_rejoin(slot, &updates, grace, &mut last) {
                Waited::Back(mut guest) => {
                    if self.resume(&mut guest, last.as_ref()).is_ok() {
                        connection = Some(guest);
                    }
                }
                Waited::BackAfterEnd(mut guest) => {
                    // The game ended while they were away: show them how, then say goodbye.
                    let _ = self
                        .resume(&mut guest, last.as_ref())
                        .and_then(|()| guest.writer.write(&ServerMsg::<G>::Bye));
                    let _ = guest.stream.shutdown(Shutdown::Write);
                    return false;
                }
                Waited::SessionClosed => return false,
                Waited::TimedOut => return true,
            }
        }
    }

    /// Welcome a returning player back and send them the latest state in full.
    fn resume(&self, guest: &mut Guest<G>, last: Option<&Update<G>>) -> Result<(), NetError> {
        guest.welcome(self.seat, self.ticket, self.config.heartbeat)?;
        last.map_or(Ok(()), |update| {
            guest.writer.write(&ServerMsg::Update(update.clone()))
        })
    }
}

/// How a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    /// The session is over.
    SessionClosed,
    /// The player said they leave.
    Left,
    /// The connection failed or went silent.
    Lost,
}

/// Pass a client's message on to the session. `false` if the connection should end.
pub(super) fn forward<G: NetGame>(
    message: ClientMsg<G>,
    seat: G::Seat,
    actions: &ActionSender<G>,
) -> bool {
    match message {
        ClientMsg::Submit { action, epoch } => actions
            .send(Submission {
                seat,
                action,
                epoch,
            })
            .is_ok(),
        ClientMsg::Propose { ask } => actions.propose(seat, ask).is_ok(),
        ClientMsg::Answer { id, accept } => actions.answer(seat, id, accept).is_ok(),
        ClientMsg::Pong => true,
        ClientMsg::Leave | ClientMsg::Hello { .. } | ClientMsg::Rejoin { .. } => false,
    }
}

/// Relay one connection until it ends. Returns the update stream (to keep for a
/// reconnection) and why it ended. `last` tracks the latest state sent.
pub(super) fn relay<G: NetGame>(
    guest: Guest<G>,
    updates: Receiver<Update<G>>,
    actions: &ActionSender<G>,
    seat: G::Seat,
    config: &NetConfig,
    last: &mut Option<Update<G>>,
) -> (Receiver<Update<G>>, Ended) {
    let heartbeat = config.heartbeat;
    let mut encoder = Encoder::new(config.encoding);
    let Guest {
        stream,
        mut reader,
        mut writer,
        ..
    } = guest;
    if reader
        .get_ref()
        .set_read_timeout(NetConfig::silence_limit(heartbeat))
        .is_err()
    {
        return (updates, Ended::Lost);
    }
    let alive = Arc::new(AtomicBool::new(true));
    let left = Arc::new(AtomicBool::new(false));
    // Disconnected once the inbound thread is done.
    let (inbound_running, inbound_done) = mpsc::channel::<()>();

    // Client → session. Any message (including pongs) proves the client is there; silence
    // past the read timeout, an error or a goodbye ends the connection.
    {
        let actions = actions.clone();
        let alive = Arc::clone(&alive);
        let left = Arc::clone(&left);
        let stream = stream.try_clone();
        thread::spawn(move || {
            let _running = inbound_running;
            loop {
                match reader.read::<ClientMsg<G>>() {
                    Ok(ClientMsg::Leave) => {
                        left.store(true, Ordering::Relaxed);
                        break;
                    }
                    Ok(message) => {
                        if !forward(message, seat, &actions) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            alive.store(false, Ordering::Relaxed);
            if let Ok(stream) = stream {
                let _ = stream.shutdown(Shutdown::Both);
            }
        });
    }

    // Session → client, plus pings, in this thread. Pings go out on schedule even while
    // updates flow: the client only speaks when pinged (or acting), and the host must hear
    // from it within the silence limit.
    let mut last_ping = Instant::now();
    let ended = loop {
        if !alive.load(Ordering::Relaxed) {
            break if left.load(Ordering::Relaxed) {
                Ended::Left
            } else {
                Ended::Lost
            };
        }
        if let Some(interval) = heartbeat
            && last_ping.elapsed() >= interval
        {
            if writer.write(&ServerMsg::<G>::Ping).is_err() {
                break Ended::Lost;
            }
            last_ping = Instant::now();
        }
        match updates.recv_timeout(RELAY_POLL) {
            Ok(update) => {
                let is_state = matches!(update, Update::State { .. });
                let written = encoder.send(&mut writer, &update);
                if is_state {
                    *last = Some(update);
                }
                if written.is_err() {
                    break Ended::Lost;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                let _ = writer.write(&ServerMsg::<G>::Bye);
                // Close only our sending side: the client reads everything sent, then closes
                // the connection. Closing both sides with unread pongs pending could reset
                // the connection on some platforms (Windows) and lose the final update. The
                // inbound thread ends when the client closes (or goes silent).
                let _ = stream.shutdown(Shutdown::Write);
                return (updates, Ended::SessionClosed);
            }
        }
    };
    let _ = stream.shutdown(Shutdown::Both);
    // Let the inbound thread stop (shutting the socket down wakes its read on most platforms;
    // otherwise its read timeout does). A goodbye it read counts even if a write here failed
    // first because it had closed the socket.
    let _ = inbound_done.recv_timeout(Duration::from_secs(1));
    if left.load(Ordering::Relaxed) {
        (updates, Ended::Left)
    } else {
        (updates, ended)
    }
}

/// Sends state updates in the configured encoding, remembering the last state sent on this
/// connection as the base for the next patch.
pub(super) struct Encoder {
    encoding: Encoding,
    base: Option<serde_json::Value>,
}

impl Encoder {
    const fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            base: None,
        }
    }

    fn send<G: NetGame>(
        &mut self,
        writer: &mut FrameWriter<TcpStream>,
        update: &Update<G>,
    ) -> Result<(), NetError> {
        if self.encoding == Encoding::Full || !matches!(update, Update::State { .. }) {
            return writer.write(&ServerMsg::Update(update.clone()));
        }
        let value = serde_json::to_value(update)?;
        let patch = self.base.as_ref().map(|base| diff::diff(base, &value));
        self.base = Some(value);
        match patch {
            // Only worth it if the patch is smaller than the update.
            Some(patch)
                if serde_json::to_vec(&patch)?.len() < serde_json::to_vec(update)?.len() =>
            {
                writer.write(&ServerMsg::<G>::Patch(patch))
            }
            _ => writer.write(&ServerMsg::Update(update.clone())),
        }
    }
}

/// What happened while a seat waited for its player to come back.
pub(super) enum Waited<G: NetGame> {
    /// The player reconnected; the game goes on.
    Back(Guest<G>),
    /// The player reconnected after the game ended.
    BackAfterEnd(Guest<G>),
    /// The game ended and the player did not come back in time to see it.
    SessionClosed,
    /// The grace period ran out during the game.
    TimedOut,
}

/// Wait up to `grace` for the player to reconnect, keeping the latest state in `last`. If the
/// game ends meanwhile, keep waiting a little (at most [`FINAL_STATE_WAIT`]) so the player can
/// still learn how it ended.
pub(super) fn wait_for_rejoin<G: NetGame>(
    slot: &Receiver<Guest<G>>,
    updates: &Receiver<Update<G>>,
    grace: Duration,
    last: &mut Option<Update<G>>,
) -> Waited<G> {
    let mut deadline = Instant::now() + grace;
    let mut ended = false;
    loop {
        // Catch up with the session first, so a returning player gets the latest state.
        while !ended {
            match updates.try_recv() {
                Ok(update @ Update::State { .. }) => *last = Some(update),
                Ok(Update::Rejected { .. } | Update::Notice(_)) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    ended = true;
                    deadline = deadline.min(Instant::now() + FINAL_STATE_WAIT);
                }
            }
        }
        match slot.try_recv() {
            Ok(guest) if ended => return Waited::BackAfterEnd(guest),
            Ok(guest) => return Waited::Back(guest),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => break,
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(RELAY_POLL);
    }
    if ended {
        Waited::SessionClosed
    } else {
        Waited::TimedOut
    }
}

/// Wait for one client on `listener`, check its handshake, and give it `handle`'s seat with
/// the default settings. A shortcut for two-player games; see [`gather`](super::gather) and
/// [`Guest::start_with`].
///
/// # Errors
///
/// Returns an error if accepting fails or the client's handshake is invalid.
pub fn serve_seat<G: NetGame>(
    listener: &TcpListener,
    handle: SeatHandle<G>,
    game_id: &str,
    on_leave: impl FnOnce() + Send + 'static,
) -> Result<JoinHandle<()>, NetError> {
    let (stream, _) = listener.accept()?;
    Guest::handshake(stream, game_id)?.start(handle, on_leave)
}
