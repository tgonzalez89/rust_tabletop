//! Starting a game: local, hosted (with a lobby) or joined. Runs on a background thread so the
//! terminal can cancel while waiting for players.

use std::time::Duration;

use counterplay::ai::{ais, default_ai};
use counterplay::{Config, Counterplay, Player};
use tabletop_core::Game;
use tabletop_net::{Encoding, NetConfig};
use tabletop_save::{SaveFile, SharedSeats, shared_seats};
use tabletop_session::{
    AiProfile, SeatHandle, Session, SessionOptions, find_ai_or, resume_session, spawn_session_with,
};
use tabletop_table::ShareInfo;
pub(crate) use tabletop_table::setup::LeavePolicy;
use tabletop_table::setup::{
    HostOptions, JoinTarget, Online, SetupCtx, SetupResult, Started, autosave,
};

use crate::saves;

/// Identifier sent in the network handshake.
pub(crate) const GAME_ID: &str = "counterplay";

/// Pings every 5 s; a player who loses the connection has 30 s to come back (the client
/// reconnects on its own) before they count as having left. Updates after the first only
/// carry what changed.
const NET: NetConfig = NetConfig {
    heartbeat: Some(NetConfig::DEFAULT_HEARTBEAT),
    reconnect: Some(Duration::from_secs(30)),
    encoding: Encoding::Patch,
};

/// How Counterplay is played over the network.
const ONLINE: Online = Online {
    game_id: GAME_ID,
    game_name: "Counterplay",
    net: NET,
};

/// The computer player with this id (the default one if it is unknown).
pub(crate) fn ai(id: &str) -> AiProfile<Counterplay> {
    find_ai_or(ais(), id, default_ai())
}

/// A fully validated request to start a game.
#[derive(Debug, Clone)]
pub(crate) enum Launch {
    /// You against computer players.
    Local {
        /// Game options.
        config: Config,
        /// RNG seed.
        seed: u64,
        /// Pause before computer moves.
        delay: Duration,
        /// The computer player for the other seats.
        ai: &'static str,
    },
    /// Host: wait for `remote` players, computer players take the other seats.
    Host {
        /// Game options.
        config: Config,
        /// Remote players to wait for.
        remote: u8,
        /// Port to listen on.
        port: u16,
        /// RNG seed.
        seed: u64,
        /// Pause before computer moves.
        delay: Duration,
        /// The computer player for the other seats.
        ai: &'static str,
        /// What happens if a remote player leaves.
        leave: LeavePolicy,
        /// Players may take moves back if the others agree.
        takebacks: bool,
    },
    /// Join a hosted game.
    Join {
        /// Host address.
        address: String,
        /// Host port.
        port: u16,
        /// Your name, for the host.
        name: String,
    },
    /// Go on with a saved local game.
    Resume {
        /// The save.
        file: Box<SaveFile<Counterplay>>,
        /// Pause before computer moves.
        delay: Duration,
    },
    /// Go on with a saved hosted game: wait for its players to come back.
    ResumeHosted {
        /// The save.
        file: Box<SaveFile<Counterplay>>,
        /// Port to listen on.
        port: u16,
        /// Pause before computer moves.
        delay: Duration,
        /// What happens if a remote player leaves.
        leave: LeavePolicy,
        /// Players may take moves back if the others agree.
        takebacks: bool,
    },
}

impl Launch {
    /// Whether the game can be started before every player is in (missing players are
    /// replaced by the computer).
    pub(crate) const fn can_start_early(&self) -> bool {
        matches!(self, Self::ResumeHosted { .. })
    }

    /// The addresses to tell the other players, when hosting.
    pub(crate) fn share_info(&self) -> Option<ShareInfo> {
        match *self {
            Self::Host { port, .. } | Self::ResumeHosted { port, .. } => {
                Some(ShareInfo::start(port))
            }
            _ => None,
        }
    }
}

/// Your seat in a running game. Dropping it ends the game (or leaves it, when joined).
pub(crate) type Table = tabletop_table::Table<Counterplay>;

/// A game being set up in the background, with progress messages to show.
pub(crate) type Pending = tabletop_table::setup::Pending<Counterplay>;

/// Start setting up `launch` in the background.
pub(crate) fn spawn(launch: Launch) -> Pending {
    Pending::spawn(move |setup| start(launch, setup))
}

fn start(launch: Launch, setup: &SetupCtx) -> SetupResult<Counterplay> {
    match launch {
        Launch::Local {
            config,
            seed,
            delay,
            ai,
        } => {
            let all = Counterplay::seats(&config).map_err(|e| e.to_string())?;
            let me = *all.first().ok_or("the game has no seats")?;
            let local = NewLocal {
                seats: shared_seats(saves::seats(&all, me, ai)),
                name: saves::describe(all.len()),
            };
            let (session, handles) =
                spawn_session_with::<Counterplay>(config, seed, local.options())
                    .map_err(|e| e.to_string())?;
            local_table(session, handles, me, local, delay)
        }
        Launch::Resume { file, delay } => resume(&file, delay),
        Launch::ResumeHosted {
            file,
            port,
            delay,
            leave,
            takebacks,
        } => resume_hosted(&file, &host_options(port, delay, leave, takebacks), setup),
        Launch::Host {
            config,
            remote,
            port,
            seed,
            delay,
            ai,
            leave,
            takebacks,
        } => host(
            config,
            (remote, seed, ai),
            &host_options(port, delay, leave, takebacks),
            setup,
        ),
        Launch::Join {
            address,
            port,
            name,
        } => {
            setup.say(format!(
                "Connecting to {address}:{port}... (press Enter to cancel)"
            ));
            let target = JoinTarget {
                address,
                port,
                name,
            };
            // Nobody plays for this machine but the player.
            let joined = ONLINE.join(&target, saves::dir(), Duration::ZERO, setup)?;
            Ok(joined.map(|(mut table, me)| {
                table.attach(me, None);
                table
            }))
        }
    }
}

/// How a hosted game runs.
fn host_options(
    port: u16,
    delay: Duration,
    leave: LeavePolicy,
    takebacks: bool,
) -> HostOptions<Counterplay> {
    HostOptions {
        port,
        delay,
        leave,
        takebacks,
        substitute: Some(default_ai()),
        saves: saves::dir(),
    }
}

/// Host a game: wait for `remote` players; you have the first seat, the computer (`ai`)
/// every seat no player takes.
fn host(
    config: Config,
    (remote, seed, ai): (u8, u64, &'static str),
    options: &HostOptions<Counterplay>,
    setup: &SetupCtx,
) -> SetupResult<Counterplay> {
    let needed = usize::from(remote);
    setup.say(format!(
        "Waiting for {needed} player(s)... (press Enter to cancel)"
    ));
    let hosted = ONLINE.host(options, needed, setup, |guests| {
        let all = Counterplay::seats(&config).map_err(|e| e.to_string())?;
        let first = *all.first().ok_or("the game has no seats")?;
        let seats = shared_seats(saves::seats(&all, first, ai));
        let name = saves::describe_hosted(all.len());
        let (session, mut handles) =
            spawn_session_with::<Counterplay>(config, seed, options.session_options(&name, &seats))
                .map_err(|e| e.to_string())?;
        if handles.is_empty() {
            return Err("the game has no seats".to_owned());
        }
        let me = handles.remove(0);
        let others = handles.split_off(guests.len().min(handles.len()));
        let mut local = vec![me];
        local.extend(others);
        Ok(Started {
            session,
            seats,
            remote: handles,
            local,
        })
    })?;
    let Some((mut table, local)) = hosted else {
        return Ok(None);
    };
    let mut local = local.into_iter();
    if let Some(me) = local.next() {
        table.attach(me, None);
    }
    for handle in local {
        table.attach(handle, Some(self::ai(ai)));
    }
    Ok(Some(table))
}

/// Go on with a saved hosted game once its remote players are back (or without those
/// missing, when the player starts now: the computer plays for them until someone takes over).
fn resume_hosted(
    file: &SaveFile<Counterplay>,
    options: &HostOptions<Counterplay>,
    setup: &SetupCtx,
) -> SetupResult<Counterplay> {
    let me = saves::me(file).ok_or("this save has no seat for you")?;
    let Some((mut table, local)) = ONLINE.resume_hosted(file, options, setup)? else {
        return Ok(None);
    };
    for handle in local {
        if handle.seat() == me {
            table.attach(handle, None);
        } else {
            let profile = ai(saves::ai_of(&file.seats, handle.seat()));
            table.attach(handle, Some(profile));
        }
    }
    if table.me().is_none() {
        return Err("your seat is missing".to_owned());
    }
    Ok(Some(table))
}

/// Go on with a saved local game.
fn resume(file: &SaveFile<Counterplay>, delay: Duration) -> SetupResult<Counterplay> {
    let all: Vec<Player> = file.seats.iter().map(|record| record.seat).collect();
    let me = saves::me(file).ok_or("this save has no seat for you")?;
    let name = if file.header.name.is_empty() {
        saves::describe(all.len())
    } else {
        file.header.name.clone()
    };
    let local = NewLocal {
        seats: shared_seats(file.seats.clone()),
        name,
    };
    let (session, handles) = resume_session(&file.replay, file.header.paused_at, local.options())
        .map_err(|e| format!("This save cannot be continued: {e}"))?;
    local_table(session, handles, me, local, delay)
}

/// A local game's saving details (the session control is filled in once it runs).
struct NewLocal {
    seats: SharedSeats<Player>,
    name: String,
}

impl NewLocal {
    /// Autosave the game.
    fn options(&self) -> SessionOptions<Counterplay> {
        autosave(saves::dir(), false, &self.name, &self.seats)
    }
}

/// You at `me`, the computer at every other seat.
fn local_table(
    session: Session<Counterplay>,
    handles: Vec<SeatHandle<Counterplay>>,
    me: Player,
    local: NewLocal,
    delay: Duration,
) -> SetupResult<Counterplay> {
    let mut table = Table::local(session, local.seats, local.name, saves::dir(), delay);
    let records = table.with_seats(|seats| seats.clone()).unwrap_or_default();
    for handle in handles {
        if handle.seat() == me {
            table.attach(handle, None);
        } else {
            let profile = ai(saves::ai_of(&records, handle.seat()));
            table.attach(handle, Some(profile));
        }
    }
    if table.me().is_none() {
        return Err("your seat is missing".to_owned());
    }
    Ok(Some(table))
}
