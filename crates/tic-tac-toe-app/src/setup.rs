//! Wiring: create the session (or connect to one) and attach a controller to every seat.

use std::time::Duration;

use rand::SeedableRng;
use rand::seq::SliceRandom;
use tabletop_core::GameRng;
use tabletop_net::host::Guest;
use tabletop_net::{Encoding, NetConfig};
use tabletop_save::{SaveFile, SharedSeats, shared_seats};
use tabletop_session::{SeatHandle, Session, find_ai, resume_session, spawn_session_with};
use tabletop_table::ShareInfo;
pub(crate) use tabletop_table::setup::LeavePolicy;
use tabletop_table::setup::{
    HostOptions, JoinTarget, Online, SetupCtx, SetupResult, Started, autosave,
};
use tic_tac_toe::ai::{ais, default_ai};
use tic_tac_toe::{Config, Mark, TicTacToe};

use crate::saves;

/// Identifier sent in the network handshake.
pub(crate) const GAME_ID: &str = "tic-tac-toe";

/// Pings every 5 s; a player who loses the connection has 30 s to come back (the client
/// reconnects on its own) before they forfeit.
const NET: NetConfig = NetConfig {
    heartbeat: Some(NetConfig::DEFAULT_HEARTBEAT),
    reconnect: Some(Duration::from_secs(30)),
    encoding: Encoding::Full,
};

/// How Tic-Tac-Toe is played over the network.
const ONLINE: Online = Online {
    game_id: GAME_ID,
    game_name: "Tic-Tac-Toe",
    net: NET,
};

/// Who controls a seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlayerKind {
    /// A person using the front end.
    Human,
    /// The computer player with this id (see [`ais`]).
    Ai(&'static str),
}

impl PlayerKind {
    /// Every choice: a person, then each computer player.
    pub(crate) fn all() -> Vec<Self> {
        std::iter::once(Self::Human)
            .chain(ais().iter().map(|ai| Self::Ai(ai.id)))
            .collect()
    }

    /// The strongest computer player.
    pub(crate) fn strongest() -> Self {
        Self::Ai(default_ai().id)
    }

    /// The computer player with this id (the strongest if it is unknown).
    pub(crate) fn ai(id: &str) -> Self {
        find_ai(ais(), id).map_or_else(Self::strongest, |ai| Self::Ai(ai.id))
    }

    /// Name shown to players.
    pub(crate) fn label(self) -> String {
        match self {
            Self::Human => "Human".to_owned(),
            Self::Ai(id) => format!("{} AI", find_ai(ais(), id).map_or(id, |ai| ai.name)),
        }
    }

    /// The next choice, round and round.
    fn next(self) -> Self {
        let all = Self::all();
        let at = all.iter().position(|kind| *kind == self).unwrap_or(0);
        all.get(at + 1)
            .or_else(|| all.first())
            .copied()
            .unwrap_or(self)
    }
}

/// A fully validated request to start a game.
#[derive(Debug, Clone)]
pub(crate) enum Launch {
    /// Both seats on this machine.
    Local {
        /// Who plays X.
        x: PlayerKind,
        /// Who plays O.
        o: PlayerKind,
        /// Game options.
        config: Config,
        /// RNG seed.
        seed: u64,
        /// Pause before AI moves.
        delay: Duration,
    },
    /// Host a game; the seats are assigned at random.
    Host {
        /// Who plays this machine's seat.
        player: PlayerKind,
        /// Port to listen on.
        port: u16,
        /// Game options.
        config: Config,
        /// RNG seed.
        seed: u64,
        /// Pause before AI moves.
        delay: Duration,
        /// What happens if the other player leaves.
        leave: LeavePolicy,
        /// Table may take moves back if the other agrees.
        takebacks: bool,
    },
    /// Join a hosted game.
    Join {
        /// Who plays this machine's seat.
        player: PlayerKind,
        /// Host address.
        address: String,
        /// Host port.
        port: u16,
        /// Pause before AI moves.
        delay: Duration,
        /// This player's name, for the host.
        name: String,
    },
    /// Go on with a saved hosted game: wait for its players to come back.
    ResumeHosted {
        /// The save.
        file: Box<SaveFile<TicTacToe>>,
        /// Who plays this machine's seat.
        player: PlayerKind,
        /// Port to listen on.
        port: u16,
        /// Pause before AI moves.
        delay: Duration,
        /// What happens if the other player leaves.
        leave: LeavePolicy,
        /// Table may take moves back if the other agrees.
        takebacks: bool,
    },
    /// Go on with a saved local game.
    Resume {
        /// The save.
        file: Box<SaveFile<TicTacToe>>,
        /// Pause before AI moves.
        delay: Duration,
    },
}

impl Launch {
    /// For a hosted game, start finding the addresses the other player can join.
    pub(crate) fn share_info(&self) -> Option<ShareInfo> {
        match *self {
            Self::Host { port, .. } | Self::ResumeHosted { port, .. } => {
                Some(ShareInfo::start(port))
            }
            Self::Local { .. } | Self::Join { .. } | Self::Resume { .. } => None,
        }
    }

    /// Whether the game can be started before every player is in (missing players are
    /// replaced by the computer).
    pub(crate) const fn can_start_early(&self) -> bool {
        matches!(self, Self::ResumeHosted { .. })
    }

    /// What to show while the game is being set up.
    pub(crate) fn waiting_text(&self) -> String {
        match self {
            Self::Local { .. } | Self::Resume { .. } => "Starting...".to_owned(),
            Self::Host { port, .. } => format!("Waiting for an opponent on port {port}..."),
            Self::ResumeHosted { port, .. } => {
                format!("Waiting on port {port} for the other player to come back...")
            }
            Self::Join { address, port, .. } => format!("Connecting to {address}:{port}..."),
        }
    }
}

/// What the front end receives. Dropping it ends the game (stopping AI threads and closing
/// network connections), so leaving to the menu mid-game cleans up after itself.
pub(crate) type Table = tabletop_table::Table<TicTacToe>;

/// Changing who plays a mark in a local game.
pub(crate) trait Seating {
    /// Who controls `mark` in a local game.
    fn kind(&self, mark: Mark) -> Option<PlayerKind>;

    /// Give `mark` to the next kind of player (local games only). Returns a message saying
    /// who plays it now.
    fn hand_over(&mut self, mark: Mark) -> Option<String>;
}

impl Seating for Table {
    fn kind(&self, mark: Mark) -> Option<PlayerKind> {
        self.with_seats(|seats| saves::kinds(seats, mark))
    }

    fn hand_over(&mut self, mark: Mark) -> Option<String> {
        let next = self.kind(mark)?.next();
        let handle = self.reassign(mark)?;
        self.with_seats(|seats| saves::set(seats, mark, next));
        attach(self, handle, next);
        Some(format!("{mark} is now played by: {}", next.label()))
    }
}

/// Give `handle` to `kind`. The first computer-played seat is shown when no other seat is.
fn attach(players: &mut Table, handle: SeatHandle<TicTacToe>, kind: PlayerKind) {
    match kind {
        PlayerKind::Human => players.attach(handle, None),
        PlayerKind::Ai(id) => match find_ai(ais(), id) {
            Some(ai) => {
                let handle = players.follow(handle);
                players.attach(handle, Some(ai));
            }
            // Unknown computer players do not exist in the catalogue.
            None => players.attach(handle, None),
        },
    }
}

/// A game being set up on a background thread, so the front end stays responsive and can
/// cancel (for example while waiting for an opponent).
pub(crate) type Pending = tabletop_table::setup::Pending<TicTacToe>;

/// Start setting up `launch` in the background.
pub(crate) fn spawn(launch: Launch) -> Pending {
    Pending::spawn(move |setup| start(&launch, setup))
}

/// Set up the game described by `launch`, blocking until it can start. `Ok(None)` if it was
/// cancelled while waiting for players.
fn start(launch: &Launch, setup: &SetupCtx) -> SetupResult<TicTacToe> {
    match *launch {
        Launch::Local {
            x,
            o,
            config,
            seed,
            delay,
        } => {
            let name = saves::describe(x, o);
            let seats = shared_seats(saves::seats(x, o));
            let options = autosave(saves::dir(), false, &name, &seats);
            let (session, handles) = spawn_session_with::<TicTacToe>(config, seed, options)
                .map_err(|e| e.to_string())?;
            Ok(Some(local(session, handles, seats, name, delay)))
        }
        Launch::Resume { ref file, delay } => {
            let (x, o) = (
                saves::kinds(&file.seats, Mark::X),
                saves::kinds(&file.seats, Mark::O),
            );
            let name = if file.header.name.is_empty() {
                saves::describe(x, o)
            } else {
                file.header.name.clone()
            };
            let seats = shared_seats(saves::seats(x, o));
            let options = autosave(saves::dir(), false, &name, &seats);
            let (session, handles) = resume_session(&file.replay, file.header.paused_at, options)
                .map_err(|e| format!("This save cannot be continued: {e}"))?;
            Ok(Some(local(session, handles, seats, name, delay)))
        }
        Launch::Host {
            player,
            port,
            config,
            seed,
            delay,
            leave,
            takebacks,
        } => host(
            player,
            config,
            seed,
            &host_options(port, delay, leave, takebacks),
            setup,
        ),
        Launch::ResumeHosted {
            ref file,
            player,
            port,
            delay,
            leave,
            takebacks,
        } => resume_hosted(
            file,
            player,
            &host_options(port, delay, leave, takebacks),
            setup,
        ),
        Launch::Join {
            player,
            ref address,
            port,
            delay,
            ref name,
        } => {
            let target = JoinTarget {
                address: address.clone(),
                port,
                name: name.clone(),
            };
            let joined = ONLINE.join(&target, saves::dir(), delay, setup)?;
            let Some((mut players, handle)) = joined else {
                return Ok(None);
            };
            attach(&mut players, handle, player);
            Ok(Some(players))
        }
    }
}

/// Give the seats of a local game to their players.
fn local(
    session: Session<TicTacToe>,
    handles: Vec<SeatHandle<TicTacToe>>,
    seats: SharedSeats<Mark>,
    name: String,
    delay: Duration,
) -> Table {
    let mut players = Table::local(session, seats, name, saves::dir(), delay);
    // The display follows X's seat when nobody here plays it.
    if players.kind(Mark::X) != Some(PlayerKind::Human) {
        players.follow_seat(Mark::X);
    }
    for handle in handles {
        let kind = players.kind(handle.seat()).unwrap_or(PlayerKind::Human);
        attach(&mut players, handle, kind);
    }
    players
}

/// How a hosted game runs.
fn host_options(
    port: u16,
    delay: Duration,
    leave: LeavePolicy,
    takebacks: bool,
) -> HostOptions<TicTacToe> {
    HostOptions {
        port,
        delay,
        leave,
        takebacks,
        substitute: Some(default_ai()),
        saves: saves::dir(),
    }
}

/// Go on with a saved hosted game once its remote player is back (or without them, when
/// the front end starts now).
fn resume_hosted(
    file: &SaveFile<TicTacToe>,
    player: PlayerKind,
    options: &HostOptions<TicTacToe>,
    setup: &SetupCtx,
) -> SetupResult<TicTacToe> {
    let Some((mut players, local)) = ONLINE.resume_hosted(file, options, setup)? else {
        return Ok(None);
    };
    for handle in local {
        let kind = match saves::kinds(&file.seats, handle.seat()) {
            PlayerKind::Human => player,
            ai @ PlayerKind::Ai(_) => ai,
        };
        attach(&mut players, handle, kind);
    }
    Ok(Some(players))
}

/// Host a game: the seats are drawn at random once the opponent is in (so a chess clock only
/// starts then).
fn host(
    player: PlayerKind,
    config: Config,
    seed: u64,
    options: &HostOptions<TicTacToe>,
    setup: &SetupCtx,
) -> SetupResult<TicTacToe> {
    let hosted = ONLINE.host(options, 1, setup, |guests| {
        // Both seats count as this machine's until the opponent has theirs.
        let seats = shared_seats(saves::seats(player, player));
        let name = saves::describe_hosted(guests.first().map_or("", Guest::name));
        let (session, mut handles) =
            spawn_session_with::<TicTacToe>(config, seed, options.session_options(&name, &seats))
                .map_err(|e| e.to_string())?;
        // Not from the game seed, which the host chooses.
        handles.shuffle(&mut GameRng::seed_from_u64(rand::random()));
        let theirs = handles.pop().ok_or("the game must have two seats")?;
        Ok(Started {
            session,
            seats,
            remote: vec![theirs],
            local: handles,
        })
    })?;
    let Some((mut players, local)) = hosted else {
        return Ok(None);
    };
    for handle in local {
        attach(&mut players, handle, player);
    }
    Ok(Some(players))
}
