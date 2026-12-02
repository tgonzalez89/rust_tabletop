//! The session thread that owns the engine.

mod clock;
mod runner;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::Duration;

use tabletop_core::{Engine, EngineError, Game, Replay};

use self::runner::launch;
use crate::handle::{ActionSender, Input, Snapshot};
use crate::{Notice, SeatHandle, Update};

/// A running game.
///
/// The session thread ends when the game finishes, when [`Session::stop`] is called, or when
/// this value and every seat handle have been dropped. Ending the session closes every seat's
/// update stream, so AI threads and network bridges shut down too.
///
/// Game time starts when the session is spawned (or where a resumed game left off) and
/// stands still while the game is paused.
#[derive(Debug)]
pub struct Session<G: Game> {
    thread: JoinHandle<Replay<G>>,
    control: SessionControl<G>,
}

impl<G: Game> Session<G> {
    /// End the game now, even if seats are still connected (for example when a player leaves
    /// to the menu while an AI is still waiting for its turn). Does nothing if it already ended.
    pub fn stop(&self) {
        self.control.stop();
    }

    /// `seat` left the game (see [`Game::on_leave`](tabletop_core::Game::on_leave)).
    pub fn leave(&self, seat: G::Seat) {
        self.control.leave(seat);
    }

    /// A handle that can stop the session or report leaving seats from another thread (for
    /// example a network bridge noticing a disconnect). It keeps the session alive while it
    /// exists.
    #[must_use]
    pub fn control(&self) -> SessionControl<G> {
        self.control.clone()
    }

    /// Wait for the session to end and return the game record.
    ///
    /// Returns `None` if the session thread panicked.
    #[must_use]
    pub fn join(self) -> Option<Replay<G>> {
        drop(self.control);
        self.thread.join().ok()
    }
}

/// Controls a session from any thread; see [`Session::control`].
#[derive(Debug)]
pub struct SessionControl<G: Game> {
    actions: ActionSender<G>,
    /// Cleared when the session thread ends.
    running: Arc<AtomicBool>,
}

impl<G: Game> Clone for SessionControl<G> {
    fn clone(&self) -> Self {
        Self {
            actions: self.actions.clone(),
            running: Arc::clone(&self.running),
        }
    }
}

impl<G: Game> SessionControl<G> {
    /// Same as [`Session::stop`].
    pub fn stop(&self) {
        self.actions.stop();
    }

    /// Same as [`Session::leave`].
    pub fn leave(&self, seat: G::Seat) {
        self.actions.leave(seat);
    }

    /// Pause the game: game time stands still, so no clock runs and no timer fires, and every
    /// action is rejected until [`unpause`](Self::unpause). Every seat is told (a
    /// [`Notice::Paused`], and [`SeatStatus::paused`](crate::SeatStatus::paused) in its state). Does nothing if already
    /// paused.
    pub fn pause(&self) {
        self.actions.control(Input::Pause);
    }

    /// Go on after a pause. Every seat is sent its state again in a new
    /// [epoch](Update::State::epoch), so actions chosen before the pause are not applied.
    pub fn unpause(&self) {
        self.actions.control(Input::Unpause);
    }

    /// Hand `seat` to a new controller: returns its new handle. The old handle's update stream
    /// closes (so an AI driving it stops), and every seat gets its state again in a new
    /// [epoch](Update::State::epoch), so actions the old controller still sends are dropped.
    /// `None` if the session has ended or the seat has left.
    #[must_use]
    pub fn reassign(&self, seat: G::Seat) -> Option<SeatHandle<G>> {
        let (reply, stream) = mpsc::channel();
        if !self.actions.control(Input::Reassign(seat, reply)) {
            return None;
        }
        let updates = stream.recv().ok()?;
        Some(SeatHandle::new(seat, updates, self.actions.clone()))
    }

    /// A read-only copy of everything `seat` is sent from now on, starting with its current
    /// state. It keeps going when the seat changes hands. `None` if the session has ended.
    #[must_use]
    pub fn watch(&self, seat: G::Seat) -> Option<Receiver<Update<G>>> {
        let (reply, stream) = mpsc::channel();
        if !self.actions.control(Input::Watch(seat, reply)) {
            return None;
        }
        stream.recv().ok()
    }

    /// Tell every seat still in the game `notice` (for example [`Notice::Suspended`] just
    /// before stopping a hosted game that was saved).
    pub fn announce(&self, notice: Notice<G::Seat>) {
        self.actions.control(Input::Announce(notice));
    }

    /// Take back the latest move of any of `seats`, and everything after it, without asking
    /// anyone (for games at one computer; network players use
    /// [`SeatHandle::propose`]). Game time goes back to when that move was made.
    ///
    /// # Errors
    ///
    /// Returns why not (nothing to take back, a move that cannot be, the game is over).
    pub fn undo(&self, seats: &[G::Seat]) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        if !self.actions.control(Input::Undo(seats.to_vec(), reply)) {
            return Err("the game is over".to_owned());
        }
        answer
            .recv()
            .unwrap_or_else(|_| Err("the game is over".to_owned()))
    }

    /// Play again what was taken back last, if nothing happened since. Game time goes back
    /// to when the moves were taken back.
    ///
    /// # Errors
    ///
    /// Returns why not.
    pub fn redo(&self) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        if !self.actions.control(Input::Redo(reply)) {
            return Err("the game is over".to_owned());
        }
        answer
            .recv()
            .unwrap_or_else(|_| Err("the game is over".to_owned()))
    }

    /// Whether the session still runs.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// A copy of the game so far, to save it. `None` if the session has ended.
    ///
    /// Do not call it from a [`SessionOptions::recorder`] (it waits for the session thread).
    #[must_use]
    pub fn snapshot(&self) -> Option<Snapshot<G>> {
        let (reply, snapshot) = mpsc::channel();
        if !self.actions.control(Input::Snapshot(reply)) {
            return None;
        }
        snapshot.recv().ok()
    }
}

/// What a [recorder](SessionOptions::recorder) is shown after each change to the record.
#[derive(Debug)]
pub struct Record<'a, G: Game> {
    /// The game so far.
    pub replay: &'a Replay<G>,
    /// Current game time.
    pub at: Duration,
    /// Whether the game is over.
    pub finished: bool,
}

/// Called on the session thread whenever the game record grows. Keep it quick (for example,
/// hand the record to another thread to write it to disk).
pub type Recorder<G> = Box<dyn FnMut(Record<'_, G>) + Send>;

/// How to run a session.
pub struct SessionOptions<G: Game> {
    /// Start paused (see [`SessionControl::pause`]).
    pub paused: bool,
    /// Sees the record after every change, for example to autosave.
    pub recorder: Option<Recorder<G>>,
    /// Players may ask to take moves back ([`Ask::Undo`](crate::Ask::Undo)).
    pub takebacks: bool,
    /// How long a request waits for answers before it counts as declined.
    pub answer_time: Duration,
    /// How long a player whose request was declined must wait before asking again.
    pub request_cooldown: Duration,
}

impl<G: Game> SessionOptions<G> {
    /// The default [`SessionOptions::answer_time`].
    pub const ANSWER_TIME: Duration = Duration::from_secs(60);
    /// The default [`SessionOptions::request_cooldown`].
    pub const REQUEST_COOLDOWN: Duration = Duration::from_secs(10);
}

impl<G: Game> Default for SessionOptions<G> {
    fn default() -> Self {
        Self {
            paused: false,
            recorder: None,
            takebacks: false,
            answer_time: Self::ANSWER_TIME,
            request_cooldown: Self::REQUEST_COOLDOWN,
        }
    }
}

impl<G: Game> fmt::Debug for SessionOptions<G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionOptions")
            .field("paused", &self.paused)
            .field("recorder", &self.recorder.is_some())
            .field("takebacks", &self.takebacks)
            .field("answer_time", &self.answer_time)
            .field("request_cooldown", &self.request_cooldown)
            .finish()
    }
}

/// A started session and one handle per seat.
pub type Spawned<G> = (Session<G>, Vec<SeatHandle<G>>);

/// Start a game on a new thread. Returns one handle per seat, in the order of
/// [`Game::seats`](tabletop_core::Game::seats).
///
/// Every handle immediately receives an initial [`Update::State`].
///
/// # Errors
///
/// Returns the game's error if the configuration is invalid.
pub fn spawn_session<G: Game>(config: G::Config, seed: u64) -> Result<Spawned<G>, G::Error> {
    spawn_session_with(config, seed, SessionOptions::default())
}

/// [`spawn_session`] with options.
///
/// # Errors
///
/// Returns the game's error if the configuration is invalid.
pub fn spawn_session_with<G: Game>(
    config: G::Config,
    seed: u64,
    options: SessionOptions<G>,
) -> Result<Spawned<G>, G::Error> {
    let (engine, events) = Engine::<G>::new(config, seed)?;
    Ok(launch(engine, events, Duration::ZERO, options))
}

/// Go on with a saved game: rebuild it from `replay` (checking every step again) and continue
/// at game time `at` (where it was saved), so the time the game was closed does not count.
///
/// Every handle immediately receives the current [`Update::State`] (without events).
///
/// # Errors
///
/// Returns an error if the replay no longer fits the rules (it was made by another version
/// of the game, or was edited).
pub fn resume_session<G: Game>(
    replay: &Replay<G>,
    at: Duration,
    options: SessionOptions<G>,
) -> Result<Spawned<G>, EngineError<G::Error>> {
    let engine = replay.run()?;
    let at = at.max(engine.now());
    Ok(launch(engine, Vec::new(), at, options))
}

/// Clears the session's running flag when dropped.
struct Stopped(Arc<AtomicBool>);

impl Drop for Stopped {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
