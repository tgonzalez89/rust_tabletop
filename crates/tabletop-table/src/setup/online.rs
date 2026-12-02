//! Hosting and joining network games.

use std::io::ErrorKind;
use std::net::TcpListener;
use std::time::Duration;

use tabletop_core::NetGame;
use tabletop_net::client::{JoinOptions, Lobby};
use tabletop_net::host::{
    Departure, Guest, Rejoins, Returning, SeatHost, Substitute, computer_seat, gather,
    gather_returning, host_seat, returning, track_seats,
};
use tabletop_net::{NetConfig, NetError};
use tabletop_save::{SaveDir, SaveFile, SharedSeats, shared_seats};
use tabletop_session::{
    AiProfile, SeatHandle, Session, SessionControl, SessionOptions, resume_session,
};

use super::{LeavePolicy, SetupCtx, autosave};
use crate::Table;

/// How a game is played over the network.
#[derive(Debug, Clone, Copy)]
pub struct Online {
    /// Identifier sent in the handshake.
    pub game_id: &'static str,
    /// The game's name, for messages.
    pub game_name: &'static str,
    /// Connection settings (before a [`LeavePolicy`] changes the reconnect window).
    pub net: NetConfig,
}

/// How a hosted game runs.
#[derive(Debug, Clone)]
pub struct HostOptions<G: NetGame> {
    /// Port to listen on.
    pub port: u16,
    /// Pause before computer moves.
    pub delay: Duration,
    /// What happens when a remote player leaves for good.
    pub leave: LeavePolicy,
    /// Players may take moves back if the others agree.
    pub takebacks: bool,
    /// The computer player that stands in for missing or departed players.
    pub substitute: Option<AiProfile<G>>,
    /// Where the game is autosaved.
    pub saves: Option<SaveDir>,
}

impl<G: NetGame> HostOptions<G> {
    /// Session options for a hosted game named `name`: autosaved in the network slot, with
    /// `seats` (kept up to date as players come and go).
    #[must_use]
    pub fn session_options(&self, name: &str, seats: &SharedSeats<G::Seat>) -> SessionOptions<G> {
        SessionOptions {
            takebacks: self.takebacks,
            ..autosave(self.saves.clone(), true, name, seats)
        }
    }

    fn substitute(&self) -> Result<Substitute<G>, String> {
        self.substitute
            .map(|ai| Substitute {
                ai,
                delay: self.delay,
            })
            .ok_or_else(|| "there is no computer player".to_owned())
    }
}

/// A hosted game the game started once its players were in (see [`Online::host`]).
#[derive(Debug)]
pub struct Started<G: NetGame> {
    /// The session.
    pub session: Session<G>,
    /// Who plays each seat, saved with the game.
    pub seats: SharedSeats<G::Seat>,
    /// One seat per remote player, in the order they joined.
    pub remote: Vec<SeatHandle<G>>,
    /// The seats this machine plays (people or computer players).
    pub local: Vec<SeatHandle<G>>,
}

/// A running hosted game: the table and the seats this machine plays, to attach.
pub type Hosted<G> = (Table<G>, Vec<SeatHandle<G>>);

/// Where to join a game, and as whom.
#[derive(Debug, Clone)]
pub struct JoinTarget {
    /// Host address.
    pub address: String,
    /// Host port.
    pub port: u16,
    /// This player's name, for the host.
    pub name: String,
}

/// A joined game: the table, and the seat to attach to it.
pub type JoinedTable<G> = (Table<G>, SeatHandle<G>);

impl Online {
    /// Host a game: wait for `players` remote players, then have `start` start the game (it
    /// is shown the players, in the order they joined) and give them their seats. Returns
    /// `Ok(None)` if cancelled.
    ///
    /// # Errors
    ///
    /// Returns a message if listening, waiting or starting failed.
    pub fn host<G: NetGame>(
        &self,
        options: &HostOptions<G>,
        players: usize,
        setup: &SetupCtx,
        start: impl FnOnce(&[Guest<G>]) -> Result<Started<G>, String>,
    ) -> Result<Option<Hosted<G>>, String> {
        let listener = self.listen(options.port)?;
        // Nobody's clock starts until everyone is in: the session is created afterwards.
        let guests = gather::<G>(
            &listener,
            self.game_id,
            players,
            &options.leave.net(self.net),
            || setup.is_cancelled(),
            |joined| setup.say(format!("{joined}/{players} joined.")),
        )
        .map_err(|e| format!("Waiting for players failed: {e}"))?;
        let Some(guests) = guests else {
            return Ok(None);
        };
        let Started {
            session,
            seats,
            remote,
            local,
        } = start(&guests)?;
        if remote.len() < guests.len() {
            return Err("more players than seats".to_owned());
        }
        // A player who leaves (or does not come back in time) is dealt with as the policy
        // says.
        let host = self.seat_host(options, &session.control(), &seats);
        let table = Table::hosted(session, options.saves.clone(), options.delay);
        for (guest, handle) in guests.into_iter().zip(remote) {
            host_seat(guest, handle, None, &host)
                .map_err(|e| format!("A player could not join: {e}"))?;
        }
        self.serve_rejoins(&listener, &host)?;
        Ok(Some((table, local)))
    }

    /// Go on with a saved hosted game once its remote players are back (or without those
    /// still missing, once the front end starts now: the computer plays for them until
    /// someone takes the seat). Returns `Ok(None)` if cancelled.
    ///
    /// # Errors
    ///
    /// Returns a message if listening, waiting or resuming failed.
    pub fn resume_hosted<G: NetGame>(
        &self,
        file: &SaveFile<G>,
        options: &HostOptions<G>,
        setup: &SetupCtx,
    ) -> Result<Option<Hosted<G>>, String> {
        let listener = self.listen(options.port)?;
        let (remote, expected): (Vec<G::Seat>, Vec<Returning>) =
            returning(&file.seats).into_iter().unzip();
        setup.say(format!(
            "Waiting on port {} for {} player(s) to come back...",
            options.port,
            expected.len()
        ));
        let back = gather_returning::<G>(
            &listener,
            self.game_id,
            &expected,
            &options.leave.net(self.net),
            || setup.hold(),
            |name| {
                let who = if name.is_empty() { "A player" } else { name };
                setup.say(format!("{who} is back."));
            },
        )
        .map_err(|e| format!("Waiting for players failed: {e}"))?;
        let Some(mut back) = back else {
            return Ok(None);
        };

        let seats = shared_seats(file.seats.clone());
        let (session, handles) = resume_session(
            &file.replay,
            file.header.paused_at,
            options.session_options(&file.header.name, &seats),
        )
        .map_err(|e| format!("This save cannot be continued: {e}"))?;
        let host = self.seat_host(options, &session.control(), &seats);
        // Missing players' seats can be claimed.
        host.rejoins.keep_open();
        let substitute = options.substitute()?;
        let table = Table::hosted(session, options.saves.clone(), options.delay);
        let mut local = Vec::new();
        for handle in handles {
            let Some(index) = remote.iter().position(|seat| *seat == handle.seat()) else {
                local.push(handle);
                continue;
            };
            let ticket = expected.get(index).map(|player| player.ticket);
            match back.get_mut(index).and_then(Option::take) {
                // If they are gone already, their seat is dealt with as if they had left.
                Some(guest) => {
                    let _ = host_seat(guest, handle, ticket, &host);
                }
                None => computer_seat(handle, &substitute, ticket, &host),
            }
        }
        self.serve_rejoins(&listener, &host)?;
        Ok(Some((table, local)))
    }

    /// Join the game at `target`, coming back to the same seat if a ticket for it was kept
    /// in `saves`. Returns the table and the seat to attach (with `delay` before computer
    /// moves); `Ok(None)` if cancelled.
    ///
    /// # Errors
    ///
    /// Returns a message if joining failed.
    pub fn join<G: NetGame>(
        &self,
        target: &JoinTarget,
        saves: Option<SaveDir>,
        delay: Duration,
        setup: &SetupCtx,
    ) -> Result<Option<JoinedTable<G>>, String> {
        let key = format!("{}:{}", target.address, target.port);
        let options = JoinOptions {
            name: target.name.clone(),
            ticket: saves.as_ref().and_then(|dir| dir.ticket(&key)),
        };
        let joined = tabletop_net::client::join_as::<G>(
            (target.address.as_str(), target.port),
            self.game_id,
            &options,
            &self.net,
            |lobby| {
                if let Some(Lobby { joined, needed }) = lobby {
                    setup.say(format!("In the lobby: {joined}/{needed} players joined."));
                }
                !setup.is_cancelled()
            },
        )
        .map_err(|e| format!("Could not join {key}: {}", self.explain(&e)))?;
        let Some((handle, disconnect)) = joined else {
            return Ok(None);
        };
        let table = Table::joined(disconnect, key, saves, delay);
        if setup.is_cancelled() {
            // Dropping the table closes the connection.
            return Ok(None);
        }
        Ok(Some((table, handle)))
    }

    fn listen(&self, port: u16) -> Result<TcpListener, String> {
        tabletop_net::host::listen(port).map_err(|e| {
            format!(
                "Could not listen on port {port} for {}: {e}",
                self.game_name
            )
        })
    }

    /// Look after the remote seats of a hosted game, keeping `seats` up to date.
    fn seat_host<G: NetGame>(
        &self,
        options: &HostOptions<G>,
        control: &SessionControl<G>,
        seats: &SharedSeats<G::Seat>,
    ) -> SeatHost<G> {
        let rejoins = Rejoins::new();
        let departure = options.leave.departure(options.substitute, options.delay);
        if matches!(departure, Departure::TakeOver(_)) {
            rejoins.keep_open();
        }
        SeatHost {
            config: options.leave.net(self.net),
            rejoins,
            control: control.clone(),
            departure,
            on_change: Some(track_seats(seats)),
        }
    }

    /// Let players back in after a network failure (or new players take a seat the computer
    /// holds) until the game ends.
    fn serve_rejoins<G: NetGame>(
        &self,
        listener: &TcpListener,
        host: &SeatHost<G>,
    ) -> Result<(), String> {
        let control = host.control.clone();
        let thread =
            tabletop_net::host::serve_rejoins(listener, self.game_id, &host.rejoins, move || {
                !control.is_running()
            })
            .map_err(|e| format!("Could not keep listening for players: {e}"))?;
        drop(thread);
        Ok(())
    }

    /// A friendlier description of a failed join.
    fn explain(&self, error: &NetError) -> String {
        match error {
            NetError::Io(io) if io.kind() == ErrorKind::UnexpectedEof => format!(
                "the other side closed the connection (is a {} game hosted there?)",
                self.game_name
            ),
            NetError::Io(io) if io.kind() == ErrorKind::ConnectionRefused => {
                "nobody is hosting a game there".to_owned()
            }
            other => other.to_string(),
        }
    }
}
