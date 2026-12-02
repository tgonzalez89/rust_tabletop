//! Client side: obtain a seat handle backed by a remote host.
//!
//! The client answers the host's pings and treats three missed pings as a lost connection.
//! With [`NetConfig::reconnect`] set, it then reconnects to the same seat on its own; the seat
//! handle stays the same, so front ends only notice a pause.

use std::io;
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use tabletop_core::NetGame;
use tabletop_session::{SeatHandle, SeatInput, Submission, Update, action_channel};

use crate::diff;
use crate::host::WRITE_TIMEOUT;
use crate::{
    ClientMsg, FrameReader, FrameWriter, NetConfig, NetError, PROTOCOL_VERSION, ServerMsg,
};

/// How long to wait for the host to answer the handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long to try reaching each of the host's addresses.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// How often a client waiting in the lobby checks whether it should give up.
const LOBBY_POLL: Duration = Duration::from_millis(100);

/// Pause between reconnection attempts.
const RECONNECT_PAUSE: Duration = Duration::from_millis(250);

/// The current connection to the host. Writing has its own lock, so a write blocked on a
/// slow connection holds up nobody else.
#[derive(Debug, Clone)]
struct Link {
    stream: Arc<TcpStream>,
    writer: Arc<Mutex<FrameWriter<TcpStream>>>,
}

impl Link {
    fn new(stream: TcpStream, writer: FrameWriter<TcpStream>) -> Self {
        Self {
            stream: Arc::new(stream),
            writer: Arc::new(Mutex::new(writer)),
        }
    }

    /// Send `message`. A failed write may leave half a message on the wire, so the
    /// connection is cut: the reader notices and reconnects with a clean one.
    fn send<G: NetGame>(&self, message: &ClientMsg<G>) {
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if writer.write(message).is_err() {
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }
}

/// State shared by the connection threads and [`Disconnect`].
#[derive(Debug)]
struct Shared<G: NetGame> {
    /// Feeds the seat handle; taken out (and dropped) to close the handle.
    updates: Option<mpsc::Sender<Update<G>>>,
    /// `None` while reconnecting.
    link: Option<Link>,
    /// The player left or the game is over: never reconnect.
    closed: bool,
    /// Why the connection ended, if not because the game did or the player left.
    ended: Option<String>,
}

type SharedState<G> = Arc<Mutex<Shared<G>>>;

fn lock<G: NetGame>(shared: &SharedState<G>) -> MutexGuard<'_, Shared<G>> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<G: NetGame> Shared<G> {
    /// Close for good, telling the host if `leave` is set.
    fn close(&mut self, leave: bool) {
        self.closed = true;
        self.updates.take();
        if let Some(link) = self.link.take() {
            // The host may already be gone. A write in progress (blocked on a slow
            // connection) is not waited for: leaving must not hang.
            let said_goodbye = leave
                && link
                    .writer
                    .try_lock()
                    .is_ok_and(|mut writer| writer.write(&ClientMsg::<G>::Leave).is_ok());
            if said_goodbye {
                // Close only our sending side: the goodbye is delivered, then the host closes
                // the connection. Closing both sides with unread pings pending would reset
                // the connection on some platforms (Windows), and the host could lose the
                // goodbye and wait out the reconnection grace instead.
                let _ = link.stream.shutdown(Shutdown::Write);
            } else {
                let _ = link.stream.shutdown(Shutdown::Both);
            }
        }
    }
}

/// Closes a client connection from outside, e.g. when the player leaves the game while an AI
/// still holds the seat handle. Dropping it does nothing.
#[derive(Debug)]
pub struct Disconnect<G: NetGame> {
    shared: SharedState<G>,
    ticket: u64,
}

impl<G: NetGame> Disconnect<G> {
    /// The ticket the host gave this seat. Keep it to get the seat back when the host goes on
    /// with the game after saving it (see [`JoinOptions::ticket`]).
    #[must_use]
    pub const fn ticket(&self) -> u64 {
        self.ticket
    }

    /// Leave the game: the host is told (so the seat is given up at once) and the seat handle
    /// reports the session as closed right away (it does not wait for the socket, since a
    /// blocked read is not woken up on every platform).
    pub fn disconnect(&self) {
        lock(&self.shared).close(true);
    }

    /// Why the connection ended, if it was not the game ending or the player leaving: the
    /// host refused to take the player back, or the connection was lost for good.
    #[must_use]
    pub fn end_reason(&self) -> Option<String> {
        lock(&self.shared).ended.clone()
    }

    /// Cut the connection as a network failure would, without telling the host. The client
    /// reconnects if [`NetConfig::reconnect`] allows it. Meant for tests and diagnostics.
    pub fn interrupt(&self) {
        if let Some(link) = &lock(&self.shared).link {
            let _ = link.stream.shutdown(Shutdown::Both);
        }
    }
}

/// A joined game: the seat handle and a way to leave it.
pub type Joined<G> = (SeatHandle<G>, Disconnect<G>);

/// Progress while waiting in the host's lobby.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lobby {
    /// Players in the lobby, including this one.
    pub joined: usize,
    /// Players needed to start.
    pub needed: usize,
}

/// Connect to a host and join its game as `game_id`, waiting until the game starts.
///
/// The returned handle behaves like a local [`SeatHandle`]: updates arrive through it and
/// actions submitted to it are sent to the host, which validates them.
///
/// # Errors
///
/// Returns an error if the connection fails or the host refuses the handshake.
pub fn connect<G: NetGame>(
    addr: impl ToSocketAddrs,
    game_id: &str,
) -> Result<SeatHandle<G>, NetError> {
    join(addr, game_id).map(|(handle, _)| handle)
}

/// Like [`connect`], also returning a [`Disconnect`] to end the connection early.
///
/// # Errors
///
/// Returns an error if the connection fails or the host refuses the handshake.
pub fn join<G: NetGame>(addr: impl ToSocketAddrs, game_id: &str) -> Result<Joined<G>, NetError> {
    join_with(addr, game_id, &NetConfig::DEFAULT, |_| true)?
        .ok_or_else(|| NetError::Protocol("joining was cancelled".to_owned()))
}

/// Who is joining.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JoinOptions {
    /// The player's name, shown to the host (and used to find their seat in a saved game).
    pub name: String,
    /// A ticket from an earlier connection to this host (see [`Disconnect::ticket`]): the
    /// seat it stands for is asked for first. If the host does not know it any more, the
    /// player joins as a new player.
    pub ticket: Option<u64>,
}

/// [`join_with`] as a named player, possibly getting an earlier seat back.
///
/// # Errors
///
/// As [`join_with`].
pub fn join_as<G: NetGame>(
    addr: impl ToSocketAddrs,
    game_id: &str,
    options: &JoinOptions,
    config: &NetConfig,
    mut waiting: impl FnMut(Option<Lobby>) -> bool,
) -> Result<Option<Joined<G>>, NetError> {
    let addrs: Vec<SocketAddr> = addr.to_socket_addrs()?.collect();
    if let Some(ticket) = options.ticket {
        match join_once(
            &addrs,
            game_id,
            &options.name,
            Some(ticket),
            config,
            &mut waiting,
        ) {
            // The host has no seat for that ticket: join as a new player.
            Err(NetError::Refused(_)) => {}
            other => return other,
        }
    }
    join_once(&addrs, game_id, &options.name, None, config, &mut waiting)
}

/// Join a host's game, reporting lobby progress while waiting for the game to start.
///
/// `waiting` is called about every 100 ms while in the lobby, with `Some` when the number of
/// players changed; return `false` from it to give up, which returns `Ok(None)`. `config`
/// says whether to reconnect after losing the connection (the host decides about pings).
///
/// # Errors
///
/// Returns an error if the connection fails, the host refuses the handshake or does not
/// answer it in time, or the host closes the lobby.
pub fn join_with<G: NetGame>(
    addr: impl ToSocketAddrs,
    game_id: &str,
    config: &NetConfig,
    waiting: impl FnMut(Option<Lobby>) -> bool,
) -> Result<Option<Joined<G>>, NetError> {
    join_as(addr, game_id, &JoinOptions::default(), config, waiting)
}

/// One attempt to join: as a new player, or with `ticket`.
fn join_once<G: NetGame>(
    addrs: &[SocketAddr],
    game_id: &str,
    name: &str,
    ticket: Option<u64>,
    config: &NetConfig,
    waiting: &mut impl FnMut(Option<Lobby>) -> bool,
) -> Result<Option<Joined<G>>, NetError> {
    let addrs = addrs.to_vec();
    let stream = connect_any(&addrs)?;
    stream.set_nodelay(true)?;
    // All reads (and the timeouts and modes they depend on) go through the reader's own
    // handle: on some platforms (Windows) cloned socket handles do not share these settings.
    let mut reader = FrameReader::new(stream.try_clone()?);
    let mut writer = FrameWriter::new(stream.try_clone()?);
    // A host that stops reading must not block the client (writes happen under a lock).
    writer.get_ref().set_write_timeout(Some(WRITE_TIMEOUT))?;

    let hello = match ticket {
        Some(ticket) => ClientMsg::<G>::Rejoin {
            game: game_id.to_owned(),
            version: PROTOCOL_VERSION,
            ticket,
        },
        None => ClientMsg::<G>::Hello {
            game: game_id.to_owned(),
            version: PROTOCOL_VERSION,
            name: name.to_owned(),
        },
    };
    writer.write(&hello)?;

    let Some(welcome) = wait_for_welcome::<G>(&mut reader, &mut writer, waiting)? else {
        let _ = stream.shutdown(Shutdown::Both);
        return Ok(None);
    };
    reader
        .get_ref()
        .set_read_timeout(NetConfig::silence_limit(welcome.heartbeat))?;

    let (updates_tx, updates_rx) = mpsc::channel();
    let (actions_tx, actions_rx) = action_channel::<G>();
    let shared: SharedState<G> = Arc::new(Mutex::new(Shared {
        updates: Some(updates_tx),
        link: Some(Link::new(stream, writer)),
        closed: false,
        ended: None,
    }));

    // Host → handle, answering pings and reconnecting when the connection is lost.
    {
        let shared = Arc::clone(&shared);
        let rejoin = Rejoin {
            addrs,
            game_id: game_id.to_owned(),
            ticket: welcome.ticket,
            grace: config.reconnect,
        };
        thread::spawn(move || receive(reader, &shared, &rejoin));
    }

    // Handle → host. Ends when the handle is dropped, which leaves the game.
    {
        let shared = Arc::clone(&shared);
        thread::spawn(move || {
            while let Some(input) = actions_rx.recv() {
                let message = match input {
                    SeatInput::Submit(Submission { action, epoch, .. }) => {
                        ClientMsg::<G>::Submit { action, epoch }
                    }
                    SeatInput::Propose(ask) => ClientMsg::Propose { ask },
                    SeatInput::Answer { id, accept } => ClientMsg::Answer { id, accept },
                };
                let link = {
                    let guard = lock(&shared);
                    if guard.closed {
                        return;
                    }
                    guard.link.clone()
                };
                // While reconnecting, messages are dropped; the player sees the state again
                // once the connection is back.
                if let Some(link) = link {
                    link.send(&message);
                }
            }
            lock(&shared).close(true);
        });
    }

    Ok(Some((
        SeatHandle::new(welcome.seat, updates_rx, actions_tx),
        Disconnect {
            shared,
            ticket: welcome.ticket,
        },
    )))
}

/// What the host said when it gave us a seat.
struct Welcome<S> {
    seat: S,
    ticket: u64,
    heartbeat: Option<Duration>,
}

/// How to get the seat back after losing the connection.
struct Rejoin {
    addrs: Vec<SocketAddr>,
    game_id: String,
    ticket: u64,
    grace: Option<Duration>,
}

/// Rebuilds full updates from patches: keeps the last state update received on the current
/// connection.
struct Decoder {
    base: Option<serde_json::Value>,
}

impl Decoder {
    fn full<G: NetGame>(&mut self, update: &Update<G>) {
        if matches!(update, Update::State { .. }) {
            self.base = serde_json::to_value(update).ok();
        }
    }

    fn patch<G: NetGame>(&mut self, patch: diff::Patch) -> Result<Update<G>, NetError> {
        let base = self
            .base
            .as_mut()
            .ok_or_else(|| NetError::Protocol("patch before any full update".to_owned()))?;
        diff::apply(base, patch)?;
        Ok(serde_json::from_value(base.clone())?)
    }
}

/// Read the host's messages until the game is over, reconnecting as allowed.
///
/// After a reconnection the host sends its latest state again, which may be one the handle
/// already has: states are passed on only if they are newer than the last one (by `seq`).
/// Events of states missed while disconnected are lost; the state itself is current.
fn receive<G: NetGame>(
    mut reader: FrameReader<TcpStream>,
    shared: &SharedState<G>,
    rejoin: &Rejoin,
) {
    let mut decoder = Decoder { base: None };
    let mut last_seq = None;
    let mut ended = None;
    loop {
        let message = match reader.read::<ServerMsg<G>>() {
            Ok(ServerMsg::Patch(patch)) => decoder.patch(patch).map(ServerMsg::Update),
            other => other,
        };
        match message {
            Ok(ServerMsg::Update(update)) => {
                decoder.full(&update);
                if let Update::State { seq, .. } = &update {
                    if last_seq.is_some_and(|last| *seq <= last) {
                        continue;
                    }
                    last_seq = Some(*seq);
                }
                let guard = lock(shared);
                let Some(tx) = guard.updates.as_ref() else {
                    break;
                };
                if tx.send(update).is_err() {
                    break;
                }
            }
            Ok(ServerMsg::Ping) => {
                let link = lock(shared).link.clone();
                if let Some(link) = link {
                    link.send(&ClientMsg::<G>::Pong);
                }
            }
            Ok(ServerMsg::Bye) => break,
            // Decoded above.
            Ok(ServerMsg::Patch(_)) => {}
            Ok(ServerMsg::Welcome { .. } | ServerMsg::Lobby { .. } | ServerMsg::Refused { .. })
            | Err(_) => {
                let failure = match message {
                    Err(error) => format!("Lost the connection to the host ({error})."),
                    Ok(_) => "The host sent something unexpected.".to_owned(),
                };
                {
                    let mut guard = lock(shared);
                    if guard.closed {
                        break;
                    }
                    guard.link = None;
                }
                let Some(grace) = rejoin.grace else {
                    ended = Some(failure);
                    break;
                };
                match reconnect::<G>(rejoin, grace, shared) {
                    Ok(new_reader) => {
                        // A new connection starts with a full update.
                        decoder.base = None;
                        reader = new_reader;
                    }
                    Err(why) => {
                        ended = why;
                        break;
                    }
                }
            }
        }
    }
    // Game over, left, or the connection is gone for good.
    let mut guard = lock(shared);
    if !guard.closed {
        guard.ended = ended;
    }
    guard.close(false);
}

/// Try to get the seat back until `grace` runs out. Installs the new link and returns its
/// reader. Fails with why the seat could not be recovered (`None` if the player left
/// meanwhile).
fn reconnect<G: NetGame>(
    rejoin: &Rejoin,
    grace: Duration,
    shared: &SharedState<G>,
) -> Result<FrameReader<TcpStream>, Option<String>> {
    let deadline = Instant::now().checked_add(grace);
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        if lock(shared).closed {
            return Err(None);
        }
        match try_rejoin::<G>(rejoin) {
            Ok((reader, link)) => {
                let mut guard = lock(shared);
                if guard.closed {
                    let _ = link.stream.shutdown(Shutdown::Both);
                    return Err(None);
                }
                guard.link = Some(link);
                return Ok(reader);
            }
            // The host no longer has the seat: stop trying.
            Err(NetError::Refused(reason)) => {
                return Err(Some(format!("The host did not take you back: {reason}.")));
            }
            Err(_) => thread::sleep(RECONNECT_PAUSE),
        }
    }
    Err(Some(
        "Lost the connection to the host and could not get back in time.".to_owned(),
    ))
}

fn try_rejoin<G: NetGame>(rejoin: &Rejoin) -> Result<(FrameReader<TcpStream>, Link), NetError> {
    let stream = connect_any(&rejoin.addrs)?;
    stream.set_nodelay(true)?;
    let mut reader = FrameReader::new(stream.try_clone()?);
    let mut writer = FrameWriter::new(stream.try_clone()?);
    writer.get_ref().set_write_timeout(Some(WRITE_TIMEOUT))?;
    writer.write(&ClientMsg::<G>::Rejoin {
        game: rejoin.game_id.clone(),
        version: PROTOCOL_VERSION,
        ticket: rejoin.ticket,
    })?;
    reader.get_ref().set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let heartbeat = match reader.read::<ServerMsg<G>>()? {
        ServerMsg::Welcome { heartbeat, .. } => heartbeat,
        ServerMsg::Refused { reason } => return Err(NetError::Refused(reason)),
        _ => return Err(NetError::Protocol("expected Welcome".to_owned())),
    };
    reader
        .get_ref()
        .set_read_timeout(NetConfig::silence_limit(heartbeat))?;
    Ok((reader, Link::new(stream, writer)))
}

/// Read lobby messages until the host assigns a seat. `None` if `waiting` gave up.
///
/// Waiting polls for data without consuming it (`peek` on a non-blocking socket), so giving up
/// never cuts a message in half; whole messages are read in blocking mode with a timeout.
fn wait_for_welcome<G: NetGame>(
    reader: &mut FrameReader<TcpStream>,
    writer: &mut FrameWriter<TcpStream>,
    waiting: &mut impl FnMut(Option<Lobby>) -> bool,
) -> Result<Option<Welcome<G::Seat>>, NetError> {
    let mut last_heard = Instant::now();
    // Until the host has answered, it gets the handshake timeout; then three missed pings.
    let mut silence_limit = Some(HANDSHAKE_TIMEOUT);
    loop {
        let socket = reader.get_ref();
        socket.set_nonblocking(true)?;
        let peeked = socket.peek(&mut [0; 1]);
        socket.set_nonblocking(false)?;
        match peeked {
            Ok(0) => {
                return Err(NetError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the host closed the connection",
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if silence_limit.is_some_and(|limit| last_heard.elapsed() > limit) {
                    return Err(NetError::Io(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the host stopped answering",
                    )));
                }
                if !waiting(None) {
                    return Ok(None);
                }
                thread::sleep(LOBBY_POLL);
                continue;
            }
            Err(error) => return Err(error.into()),
        }

        reader.get_ref().set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let message = reader.read::<ServerMsg<G>>();
        reader.get_ref().set_read_timeout(None)?;
        last_heard = Instant::now();
        match message? {
            ServerMsg::Welcome {
                seat,
                ticket,
                heartbeat,
            } => {
                return Ok(Some(Welcome {
                    seat,
                    ticket,
                    heartbeat,
                }));
            }
            ServerMsg::Lobby {
                joined,
                needed,
                heartbeat,
            } => {
                silence_limit = NetConfig::silence_limit(heartbeat);
                if !waiting(Some(Lobby { joined, needed })) {
                    return Ok(None);
                }
            }
            ServerMsg::Ping => writer.write(&ClientMsg::<G>::Pong)?,
            ServerMsg::Refused { reason } => return Err(NetError::Refused(reason)),
            ServerMsg::Update(_) | ServerMsg::Patch(_) | ServerMsg::Bye => {
                return Err(NetError::Protocol("expected Welcome".to_owned()));
            }
        }
    }
}

/// Try every address, with a timeout each.
fn connect_any(addrs: &[SocketAddr]) -> Result<TcpStream, NetError> {
    let mut last_error = None;
    for candidate in addrs {
        match TcpStream::connect_timeout(candidate, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "address did not resolve"))
        .into())
}
