//! The seats played at this computer.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use tabletop_core::NetGame;
use tabletop_net::client::Disconnect;
use tabletop_save::{SaveDir, SaveFile, SeatRecord, SharedSeats, Slot};
use tabletop_session::{
    AiProfile, Ask, Notice, SeatHandle, Session, SessionControl, spawn_ai, tee,
};

/// The result of a game the player left before it ended.
pub const LEFT_GAME: &str = "You left the game";

/// Ends the game when the table is dropped.
#[derive(Debug)]
enum Link<G: NetGame> {
    /// This machine runs the session.
    Session(Session<G>),
    /// This machine is connected to a remote host.
    Remote(Disconnect<G>),
}

/// What a local game needs for undo, pausing, saving and handing seats over.
#[derive(Debug)]
struct LocalGame<G: NetGame> {
    control: SessionControl<G>,
    seats: SharedSeats<G::Seat>,
    name: String,
}

/// The seats a front end plays, in a local, hosted or joined game. Dropping it ends the game
/// (stopping computer players and closing network connections); a hosted game is announced
/// as stopped to be continued later, since it is autosaved.
#[derive(Debug)]
pub struct Table<G: NetGame> {
    controlled: Vec<SeatHandle<G>>,
    watch: Option<Receiver<tabletop_session::Update<G>>>,
    link: Link<G>,
    local: Option<LocalGame<G>>,
    hosted: bool,
    /// Where this player's ticket for a joined game is kept.
    ticket: Option<String>,
    saves: Option<SaveDir>,
    delay: Duration,
}

impl<G: NetGame> Drop for Table<G> {
    fn drop(&mut self) {
        match &self.link {
            Link::Session(session) => {
                // Only a saved game can be continued later.
                if self.hosted && self.saves.is_some() {
                    session.control().announce(Notice::Suspended);
                }
                session.stop();
            }
            Link::Remote(disconnect) => disconnect.disconnect(),
        }
    }
}

impl<G: NetGame> Table<G> {
    const fn new(link: Link<G>, saves: Option<SaveDir>, delay: Duration) -> Self {
        Self {
            controlled: Vec::new(),
            watch: None,
            link,
            local: None,
            hosted: false,
            ticket: None,
            saves,
            delay,
        }
    }

    /// A game with every seat at this computer. `seats` says who plays each seat (kept up to
    /// date by [`Table::with_seats`]), `name` is what a save is offered under, `saves` is the
    /// save folder and `delay` the pause before computer moves.
    #[must_use]
    pub fn local(
        session: Session<G>,
        seats: SharedSeats<G::Seat>,
        name: String,
        saves: Option<SaveDir>,
        delay: Duration,
    ) -> Self {
        let control = session.control();
        let mut table = Self::new(Link::Session(session), saves, delay);
        table.local = Some(LocalGame {
            control,
            seats,
            name,
        });
        table
    }

    /// A game this machine hosts for remote players.
    #[must_use]
    pub const fn hosted(session: Session<G>, saves: Option<SaveDir>, delay: Duration) -> Self {
        let mut table = Self::new(Link::Session(session), saves, delay);
        table.hosted = true;
        table
    }

    /// A game joined at `host` (like `"192.168.1.5:47321"`). The ticket for getting the seat
    /// back is kept in `saves` under `host`, in case the host continues the game later.
    #[must_use]
    pub fn joined(
        disconnect: Disconnect<G>,
        host: String,
        saves: Option<SaveDir>,
        delay: Duration,
    ) -> Self {
        if let Some(dir) = &saves {
            // Best effort: without it, the player joins as someone new next time.
            let _ = dir.set_ticket(&host, Some(disconnect.ticket()));
        }
        let mut table = Self::new(Link::Remote(disconnect), saves, delay);
        table.ticket = Some(host);
        table
    }

    /// Have `handle` played by the computer player `ai`, or by the front end if `None`.
    pub fn attach(&mut self, handle: SeatHandle<G>, ai: Option<AiProfile<G>>) {
        match ai {
            Some(ai) => drop(spawn_ai(handle, (ai.make)(), self.delay)),
            None => self.controlled.push(handle),
        }
    }

    /// Show the game through `handle`'s eyes when nobody here plays (returns the handle to
    /// attach). Does nothing if the table already has something to watch.
    pub fn follow(&mut self, handle: SeatHandle<G>) -> SeatHandle<G> {
        if self.watch.is_some() {
            return handle;
        }
        let (controller, observer) = tee(handle);
        self.watch = Some(observer);
        controller
    }

    /// Show the game through `seat`'s eyes, whoever plays it (local games only).
    pub fn follow_seat(&mut self, seat: G::Seat) {
        if let Some(local) = &self.local {
            self.watch = local.control.watch(seat);
        }
    }

    /// Take `seat` from whoever plays it, to attach it again (local games only).
    pub fn reassign(&mut self, seat: G::Seat) -> Option<SeatHandle<G>> {
        let handle = self.local.as_ref()?.control.reassign(seat)?;
        self.controlled.retain(|handle| handle.seat() != seat);
        Some(handle)
    }

    /// Read or change the record of who plays each seat (local games only).
    pub fn with_seats<R>(&self, f: impl FnOnce(&mut Vec<SeatRecord<G::Seat>>) -> R) -> Option<R> {
        let local = self.local.as_ref()?;
        let mut seats = local
            .seats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(f(&mut seats))
    }

    /// The seats played by the front end.
    #[must_use]
    pub fn controlled(&self) -> &[SeatHandle<G>] {
        &self.controlled
    }

    /// The first seat played by the front end (the only one, in most games).
    #[must_use]
    pub fn me(&self) -> Option<&SeatHandle<G>> {
        self.controlled.first()
    }

    /// Updates of a seat played elsewhere, for display.
    #[must_use]
    pub const fn watch(&self) -> Option<&Receiver<tabletop_session::Update<G>>> {
        self.watch.as_ref()
    }

    /// Why a joined game's connection ended, if it was not the game ending or the player
    /// leaving (see [`Disconnect::end_reason`]).
    #[must_use]
    pub fn end_reason(&self) -> Option<String> {
        match &self.link {
            Link::Remote(disconnect) => disconnect.end_reason(),
            Link::Session(_) => None,
        }
    }

    /// Whether `seat` is played at this computer.
    #[must_use]
    pub fn is_mine(&self, seat: G::Seat) -> bool {
        self.controlled.iter().any(|handle| handle.seat() == seat)
    }

    /// Whether this is a local game (which can be paused, saved and taken back at once).
    #[must_use]
    pub const fn is_local(&self) -> bool {
        self.local.is_some()
    }

    /// Whether this machine hosts the game (which is then autosaved).
    #[must_use]
    pub const fn is_hosting(&self) -> bool {
        self.hosted
    }

    /// Take back a move: in a local game at once (the latest move of a seat played here, or
    /// of any seat when only the computer plays), in a network game by asking the others.
    /// Returns a message if there is something to say.
    #[must_use]
    pub fn undo(&self) -> Option<String> {
        let Some(local) = &self.local else {
            return self.ask(Ask::Undo);
        };
        let mut seats: Vec<G::Seat> = self.controlled.iter().map(SeatHandle::seat).collect();
        if seats.is_empty() {
            seats = self
                .with_seats(|records| records.iter().map(|record| record.seat).collect())
                .unwrap_or_default();
        }
        local
            .control
            .undo(&seats)
            .err()
            .map(|error| format!("Nothing taken back: {error}."))
    }

    /// Play again what was taken back. Returns a message if there is something to say.
    #[must_use]
    pub fn redo(&self) -> Option<String> {
        let Some(local) = &self.local else {
            return self.ask(Ask::Redo);
        };
        local
            .control
            .redo()
            .err()
            .map(|error| format!("Nothing played again: {error}."))
    }

    /// Ask the other players for something (network games). Returns a message if there is
    /// something to say.
    #[must_use]
    pub fn ask(&self, ask: Ask) -> Option<String> {
        if self.me()?.propose(ask).is_err() {
            return None;
        }
        matches!(ask, Ask::Undo | Ask::Pause | Ask::Stop)
            .then(|| format!("Asked to {ask}; waiting for an answer..."))
    }

    /// Answer request `id` for every seat played here.
    pub fn answer(&self, id: u64, accept: bool) {
        for handle in &self.controlled {
            // A closed session shows up as the game ending on the next poll.
            let _ = handle.answer(id, accept);
        }
    }

    /// Pause or go on (local games only).
    pub fn set_paused(&self, paused: bool) {
        if let Some(local) = &self.local {
            if paused {
                local.control.pause();
            } else {
                local.control.unpause();
            }
        }
    }

    /// The player leaves the game for good (the ticket of a joined game is forgotten).
    /// Returns how to pick the game up again, if it can be.
    #[must_use = "the hint tells the player how to pick the game up"]
    pub fn leave(&self) -> Option<&'static str> {
        self.forget_ticket();
        if self.saves.is_none() {
            None
        } else if self.is_local() {
            Some("The game is autosaved: choose Continue in the menu to pick it up.")
        } else if self.hosted {
            Some("The game is saved: choose Continue hosted game in the menu to pick it up.")
        } else {
            None
        }
    }

    /// The joined game is over (or was left for good): its ticket is of no more use.
    pub fn forget_ticket(&self) {
        if let (Some(host), Some(dir)) = (&self.ticket, &self.saves) {
            // Best effort: a stale ticket only costs a refused first try next time.
            let _ = dir.set_ticket(host, None);
        }
    }

    /// The name a save of this game is offered under.
    #[must_use]
    pub fn save_name(&self) -> String {
        self.local
            .as_ref()
            .map_or_else(String::new, |local| local.name.clone())
    }

    /// Save the game under `name` (local games only). Returns a message for the player.
    #[must_use]
    pub fn save(&self, name: &str) -> String {
        let saved = (|| {
            let local = self
                .local
                .as_ref()
                .ok_or("Only local games can be saved.")?;
            let dir = self
                .saves
                .as_ref()
                .ok_or("There is no folder for saved games.")?;
            let snapshot = local.control.snapshot().ok_or("The game is over.")?;
            let mut file = SaveFile::from_snapshot(dir.game(), snapshot);
            file.seats = self.with_seats(|seats| seats.clone()).unwrap_or_default();
            dir.save(&Slot::Named(name.to_owned()), &mut file)
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(format!("Saved as \"{}\".", name.trim()))
        })();
        saved.unwrap_or_else(|error| format!("Not saved: {error}"))
    }
}
