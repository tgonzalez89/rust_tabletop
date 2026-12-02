//! The session thread: runs the engine, carries out the seats' inputs and keeps every seat
//! up to date.

mod proposal;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use tabletop_core::{Engine, Events, Game, Replay, ReplayStep};

use self::proposal::Proposal;
use super::clock::GameClock;
use super::{Record, Recorder, Session, SessionControl, SessionOptions, Spawned, Stopped};
use crate::handle::{Input, Snapshot, action_channel};
use crate::{Notice, SeatHandle, SeatStatus, Submission, Update};

pub(super) fn launch<G: Game>(
    engine: Engine<G>,
    events: Events<G>,
    at: Duration,
    options: SessionOptions<G>,
) -> Spawned<G> {
    let (actions_tx, actions_rx) = action_channel();
    let mut ports = Vec::new();
    let mut handles = Vec::new();
    for &seat in engine.seats() {
        let (updates_tx, updates_rx) = mpsc::channel();
        ports.push(Port {
            seat,
            tx: updates_tx,
            since: 0,
            watchers: Vec::new(),
            sent: None,
        });
        handles.push(SeatHandle::new(seat, updates_rx, actions_tx.clone()));
    }
    let actions_rx = actions_rx.0;
    let clock = GameClock::starting_at(at, options.paused);
    let running = Arc::new(AtomicBool::new(true));
    let stopped = Stopped(Arc::clone(&running));
    let thread = thread::spawn(move || {
        // Cleared however the thread ends, panics included.
        let _stopped = stopped;
        Runner {
            engine,
            ports,
            clock,
            seq: 0,
            epoch: 0,
            recorder: options.recorder,
            recorded: None,
            takebacks: options.takebacks,
            answer_time: options.answer_time,
            request_cooldown: options.request_cooldown,
            cooldowns: HashMap::new(),
            redo: None,
            proposal: None,
            next_id: 0,
        }
        .run(&events, &actions_rx)
    });
    (
        Session {
            thread,
            control: SessionControl {
                actions: actions_tx,
                running,
            },
        },
        handles,
    )
}

/// Moves taken back, to play again.
struct Redo<G: Game> {
    /// Who took them back (`None`: the session's owner).
    by: Option<G::Seat>,
    steps: Vec<ReplayStep<G::Seat, G::Action>>,
    /// Game time when they were taken back.
    at: Duration,
}

/// What a seat was last sent: its view and the parts of its status that can change.
type Sent<G> = Option<(<G as Game>::View, SeatStatus<G>)>;

/// Where one seat's updates go.
struct Port<G: Game> {
    seat: G::Seat,
    /// The seat's controller.
    tx: Sender<Update<G>>,
    /// The epoch the current controller took over in; older actions are from a previous one.
    since: u64,
    /// Read-only copies.
    watchers: Vec<Sender<Update<G>>>,
    /// What the seat was last sent.
    sent: Sent<G>,
}

impl<G: Game> Port<G> {
    fn deliver(&mut self, update: Update<G>) {
        self.watchers.retain(|w| w.send(update.clone()).is_ok());
        // A disconnected seat simply misses the update.
        let _ = self.tx.send(update);
    }
}

/// The session thread's state.
struct Runner<G: Game> {
    engine: Engine<G>,
    ports: Vec<Port<G>>,
    clock: GameClock,
    seq: u64,
    epoch: u64,
    recorder: Option<Recorder<G>>,
    /// The record length and finished flag the recorder last saw.
    recorded: Option<(usize, bool)>,
    takebacks: bool,
    /// How long a request waits for answers.
    answer_time: Duration,
    /// How long a declined player waits before asking again.
    request_cooldown: Duration,
    /// When each declined player may ask again.
    cooldowns: HashMap<G::Seat, Instant>,
    redo: Option<Redo<G>>,
    proposal: Option<Proposal<G>>,
    next_id: u64,
}

/// What came of one input.
enum Outcome<G: Game> {
    /// Nothing visible happened.
    Quiet,
    /// The state may have changed: tell the seats.
    Changed,
    /// The seat's action was rejected, with this reason.
    Rejected(G::Seat, String),
    /// End the session.
    Stop,
}

impl<G: Game> Runner<G> {
    fn run(mut self, events: &Events<G>, actions: &Receiver<Input<G>>) -> Replay<G> {
        self.broadcast(events, self.clock.now());

        // A deadline the game left in the past after it fired: waiting for it would spin, so
        // wait for input instead until the deadline changes.
        let mut stuck = None;
        while !self.engine.is_finished() {
            let Ok(input) = self.wait(actions, stuck) else {
                break;
            };

            // Deadlines that passed take effect before the input that arrived after them.
            let at = self.clock.now();
            let mut events = Vec::new();
            let steps = self.engine.replay().steps().len();
            if !self.clock.paused {
                let before = self.engine.deadline();
                events = self.engine.advance(at);
                stuck = self
                    .engine
                    .deadline()
                    .filter(|deadline| *deadline <= at && Some(*deadline) == before);
            }
            // A timeout fired (it may have changed the state without events).
            let fired = self.engine.replay().steps().len() > steps;
            if fired {
                self.redo = None;
            }
            let outcome = match input {
                None => Outcome::Quiet,
                Some(input) => self.handle(input, at, &mut events),
            };
            let stop = matches!(outcome, Outcome::Stop);
            if !stop {
                self.lapse();
            }
            // Undo and redo move the clock: the states carry the time after the input.
            if fired || !events.is_empty() || matches!(outcome, Outcome::Changed) {
                self.broadcast(&events, self.clock.now());
            }
            if let Outcome::Rejected(seat, error) = outcome {
                self.send(seat, Update::Rejected { error });
            }
            if stop {
                break;
            }
            self.record();
        }
        self.record();
        self.engine.replay().clone()
    }

    /// Wait for the next input, or until the next deadline or request runs out (`None`).
    /// `Err` once every sender is gone.
    fn wait(
        &self,
        actions: &Receiver<Input<G>>,
        stuck: Option<Duration>,
    ) -> Result<Option<Input<G>>, ()> {
        let deadline = self
            .engine
            .deadline()
            .filter(|deadline| !self.clock.paused && Some(*deadline) != stuck)
            .map(|deadline| deadline.saturating_sub(self.clock.now()));
        let answer = self
            .proposal
            .as_ref()
            .map(|proposal| proposal.until.saturating_duration_since(Instant::now()));
        let timeout = match (deadline, answer) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match timeout {
            Some(timeout) => match actions.recv_timeout(timeout) {
                Ok(input) => Ok(Some(input)),
                Err(RecvTimeoutError::Timeout) => Ok(None),
                Err(RecvTimeoutError::Disconnected) => Err(()),
            },
            None => actions.recv().map(Some).map_err(drop),
        }
    }

    fn handle(&mut self, input: Input<G>, at: Duration, events: &mut Events<G>) -> Outcome<G> {
        match input {
            Input::Stop => {
                // Save the game as it is now, time included.
                self.recorded = None;
                Outcome::Stop
            }
            Input::Leave(seat) => self.leave(seat, at, events),
            Input::Propose(seat, ask) => self.propose(seat, ask),
            Input::Answer(seat, id, accept) => self.answer(seat, id, accept),
            Input::Undo(seats, reply) => {
                let done = self.undo(&seats, None);
                let changed = done.is_ok();
                // The caller may have given up waiting.
                let _ = reply.send(done);
                if changed {
                    Outcome::Changed
                } else {
                    Outcome::Quiet
                }
            }
            Input::Redo(reply) => {
                let done = self.redo(None);
                let changed = done.is_ok();
                let _ = reply.send(done);
                if changed {
                    Outcome::Changed
                } else {
                    Outcome::Quiet
                }
            }
            Input::Submit(submission) => self.submit(submission, at, events),
            Input::Pause if !self.clock.paused => self.pause(),
            Input::Unpause if self.clock.paused => self.unpause(),
            Input::Pause | Input::Unpause => Outcome::Quiet,
            Input::Announce(notice) => {
                self.notify(&notice);
                Outcome::Quiet
            }
            Input::Reassign(seat, reply) => self.reassign(seat, &reply),
            Input::Watch(seat, reply) => {
                self.watch(seat, &reply, at);
                Outcome::Quiet
            }
            Input::Snapshot(reply) => {
                // The caller may have given up waiting.
                let _ = reply.send(Snapshot {
                    replay: self.engine.replay().clone(),
                    at,
                    finished: self.engine.is_finished(),
                });
                Outcome::Quiet
            }
        }
    }

    fn submit(
        &mut self,
        Submission {
            seat,
            action,
            epoch,
        }: Submission<G>,
        at: Duration,
        events: &mut Events<G>,
    ) -> Outcome<G> {
        if self.clock.paused {
            return Outcome::Rejected(seat, "the game is paused".to_owned());
        }
        let since = self.port(seat).map_or(0, |port| port.since);
        if epoch.is_some_and(|epoch| epoch < since) {
            // From the seat's previous controller: nobody is listening for the answer.
            return Outcome::Quiet;
        }
        if epoch.is_some_and(|epoch| epoch != self.epoch) {
            return Outcome::Rejected(
                seat,
                "the game changed before the action arrived; look again".to_owned(),
            );
        }
        match self.engine.submit(seat, action, at) {
            Ok(more) => {
                events.extend(more);
                self.redo = None;
                Outcome::Changed
            }
            Err(error) => Outcome::Rejected(seat, error.to_string()),
        }
    }

    fn pause(&mut self) -> Outcome<G> {
        self.clock.pause();
        self.notify(&Notice::Paused);
        Outcome::Changed
    }

    fn unpause(&mut self) -> Outcome<G> {
        self.clock.unpause();
        self.new_epoch();
        self.notify(&Notice::Resumed);
        Outcome::Changed
    }

    /// `seat` leaves the game for good. Its request is withdrawn; a request only it still had
    /// to answer is carried out.
    fn leave(&mut self, seat: G::Seat, at: Duration, events: &mut Events<G>) -> Outcome<G> {
        events.extend(self.engine.leave(seat, at));
        self.redo = None;
        // A takeback request lapses: the leave is a new step.
        self.lapse();
        if let Some(proposal) = self.proposal.take_if(|proposal| proposal.by == seat) {
            self.notify(&Notice::Withdrawn {
                id: proposal.id,
                ask: proposal.ask,
            });
        } else if let Some(outcome) = self.excuse(seat) {
            match outcome {
                Outcome::Stop => return Outcome::Stop,
                Outcome::Rejected(by, error) => self.send(by, Update::Rejected { error }),
                Outcome::Quiet | Outcome::Changed => {}
            }
        }
        // The seats must hear of the leave, whatever became of a request.
        Outcome::Changed
    }

    /// Take back the latest move of any of `seats` (asked for by `by`).
    fn undo(&mut self, seats: &[G::Seat], by: Option<G::Seat>) -> Result<(), String> {
        let keep = self.engine.undo_point(seats).map_err(|e| e.to_string())?;
        let (engine, mut steps) = self.engine.rewound(keep).map_err(|e| e.to_string())?;
        let back_to = steps
            .first()
            .map_or_else(|| self.clock.now(), ReplayStep::at);
        let mut at = self.clock.now();
        // Taking back again: playing again restores everything, in order.
        if let Some(earlier) = self.redo.take() {
            steps.extend(earlier.steps);
            at = earlier.at;
        }
        self.engine = engine;
        self.clock.set(back_to);
        self.redo = Some(Redo { by, steps, at });
        self.new_epoch();
        self.notify(&Notice::Undone);
        Ok(())
    }

    /// Play again what was taken back (`by` must be who took it back, if given).
    fn redo(&mut self, by: Option<G::Seat>) -> Result<(), String> {
        let redo = self
            .redo
            .take()
            .ok_or_else(|| "there is nothing to play again".to_owned())?;
        if by.is_some() && redo.by != by {
            self.redo = Some(redo);
            return Err("only the player who took the move back can play it again".to_owned());
        }
        let mut engine = self.engine.clone();
        for step in &redo.steps {
            if let ReplayStep::Action { seat, action, at } = step
                && let Err(error) = engine.submit(*seat, action.clone(), *at)
            {
                self.redo = Some(redo);
                return Err(error.to_string());
            }
        }
        self.engine = engine;
        self.clock.set(redo.at);
        self.new_epoch();
        self.notify(&Notice::Redone);
        Ok(())
    }

    /// Start a new epoch: every seat gets its state again.
    fn new_epoch(&mut self) {
        self.epoch += 1;
        for port in &mut self.ports {
            port.sent = None;
        }
    }

    fn port(&self, seat: G::Seat) -> Option<&Port<G>> {
        self.ports.iter().find(|port| port.seat == seat)
    }

    fn port_mut(&mut self, seat: G::Seat) -> Option<&mut Port<G>> {
        self.ports.iter_mut().find(|port| port.seat == seat)
    }

    fn send(&mut self, seat: G::Seat, update: Update<G>) {
        if let Some(port) = self.port_mut(seat) {
            port.deliver(update);
        }
    }

    /// Tell every seat still in the game.
    fn notify(&mut self, notice: &Notice<G::Seat>) {
        for port in &mut self.ports {
            if !self.engine.has_left(port.seat) {
                port.deliver(Update::Notice(notice.clone()));
            }
        }
    }

    /// Give `seat` a new controller stream.
    fn reassign(&mut self, seat: G::Seat, reply: &Sender<Receiver<Update<G>>>) -> Outcome<G> {
        if self.engine.has_left(seat) {
            return Outcome::Quiet;
        }
        self.new_epoch();
        let epoch = self.epoch;
        let Some(port) = self.port_mut(seat) else {
            return Outcome::Quiet;
        };
        let (tx, rx) = mpsc::channel();
        port.tx = tx;
        port.since = epoch;
        // The caller may have given up waiting; the seat then has no controller.
        let _ = reply.send(rx);
        Outcome::Changed
    }

    /// Add a watcher to `seat` and send it the current state.
    fn watch(&mut self, seat: G::Seat, reply: &Sender<Receiver<Update<G>>>, at: Duration) {
        let status = self.status_for(seat);
        let view = self.engine.view(seat);
        let (seq, epoch) = (self.seq, self.epoch);
        let Some(port) = self.port_mut(seat) else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let state = Update::State {
            seq,
            epoch,
            at,
            view,
            events: Vec::new(),
            status,
        };
        if tx.send(state).is_ok() && reply.send(rx).is_ok() {
            port.watchers.push(tx);
        }
    }

    fn status_for(&self, seat: G::Seat) -> SeatStatus<G> {
        let mut status = SeatStatus::new(seat, self.engine.status(), self.engine.deadline());
        status.paused = self.clock.paused;
        status
    }

    /// Show the recorder the record if it changed.
    fn record(&mut self) {
        let Some(recorder) = self.recorder.as_mut() else {
            return;
        };
        let replay = self.engine.replay();
        let state = (replay.steps().len(), self.engine.is_finished());
        if self.recorded != Some(state) {
            self.recorded = Some(state);
            recorder(Record {
                replay,
                at: self.clock.now(),
                finished: state.1,
            });
        }
    }

    /// Send every seat its update, skipping seats for which nothing changed: no events for
    /// them, the same view and the same status as last time.
    fn broadcast(&mut self, events: &Events<G>, at: Duration) {
        self.seq += 1;
        let status = self.engine.status();
        let deadline = self.engine.deadline();
        for port in &mut self.ports {
            let seat = port.seat;
            if self.engine.has_left(seat) {
                continue;
            }
            let view = self.engine.view(seat);
            let events: Vec<G::Event> = events
                .iter()
                .filter(|e| e.audience.includes(&seat))
                .map(|e| e.event.clone())
                .collect();
            let mut status = SeatStatus::new(seat, status.clone(), deadline);
            status.paused = self.clock.paused;
            let unchanged = events.is_empty()
                && port.sent.as_ref().is_some_and(|(before, before_status)| {
                    *before == view && same_status(before_status, &status)
                });
            if unchanged {
                continue;
            }
            port.sent = Some((view.clone(), status.clone()));
            let update = Update::State {
                seq: self.seq,
                epoch: self.epoch,
                at,
                view,
                events,
                status,
            };
            port.deliver(update);
        }
    }
}

/// Whether `status` tells the seat nothing new compared with `before`.
fn same_status<G: Game>(before: &SeatStatus<G>, status: &SeatStatus<G>) -> bool {
    status.outcome.is_none()
        && before.your_turn == status.your_turn
        && before.awaiting == status.awaiting
        && before.deadline == status.deadline
        && before.paused == status.paused
}
