//! Pausing, epochs, snapshots, recording and resuming a session.

use std::fmt;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tabletop_core::{Ctx, Events, Game, ReplayStep, Reversal, Setup, Status};
use tabletop_session::{
    Ask, Notice, Record, SeatHandle, SeatStatus, SessionOptions, Strategy, Update, resume_session,
    spawn_ai, spawn_session, spawn_session_with,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// Two players take turns; each turn has a time limit, after which it passes to the other.
/// The game ends after four moves, or when seat 1 leaves (seat 0 may leave and it goes on).
#[derive(Debug, Clone)]
struct Relay {
    limit: Duration,
    turn: u8,
    started: Duration,
    moves: u32,
    timeouts: u32,
    forfeited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RelayView {
    turn: u8,
    moves: u32,
    timeouts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NoError;

impl fmt::Display for NoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no error")
    }
}

impl std::error::Error for NoError {}

impl Game for Relay {
    type Seat = u8;
    type Config = Duration;
    type Action = ();
    type Event = ();
    type View = RelayView;
    type Outcome = u32;
    type Error = NoError;

    fn seats(_limit: &Duration) -> Result<Vec<u8>, NoError> {
        Ok(vec![0, 1])
    }

    fn new(limit: &Duration, ctx: &mut Ctx<'_>) -> Result<Setup<Self>, NoError> {
        Ok(Setup::quiet(Self {
            limit: *limit,
            turn: 0,
            started: ctx.now,
            moves: 0,
            timeouts: 0,
            forfeited: false,
        }))
    }

    fn status(&self) -> Status<u8, u32> {
        if self.moves >= 4 || self.forfeited {
            Status::Finished(self.timeouts)
        } else {
            Status::Awaiting(vec![self.turn])
        }
    }

    fn apply(&mut self, _seat: u8, (): (), ctx: &mut Ctx<'_>) -> Result<Events<Self>, NoError> {
        self.moves += 1;
        self.pass(ctx.now);
        Ok(Vec::new())
    }

    fn view(&self, _seat: u8) -> RelayView {
        RelayView {
            turn: self.turn,
            moves: self.moves,
            timeouts: self.timeouts,
        }
    }

    fn deadline(&self) -> Option<Duration> {
        (self.moves < 4 && !self.forfeited).then(|| self.started.saturating_add(self.limit))
    }

    fn on_timeout(&mut self, ctx: &mut Ctx<'_>) -> Events<Self> {
        self.timeouts += 1;
        self.pass(ctx.now);
        Vec::new()
    }

    fn on_leave(&mut self, seat: u8, _ctx: &mut Ctx<'_>) -> Events<Self> {
        self.forfeited |= seat == 1;
        Vec::new()
    }

    fn reversal(&self, _seat: u8, (): &()) -> Reversal {
        Reversal::Free
    }
}

impl Relay {
    const fn pass(&mut self, now: Duration) {
        self.turn = 1 - self.turn;
        self.started = now;
    }
}

/// The next update that is not a notice, collecting notices on the way.
fn next_state(
    handle: &SeatHandle<Relay>,
    notices: &mut Vec<Notice<u8>>,
) -> Result<Update<Relay>, Box<dyn std::error::Error>> {
    loop {
        match handle.recv()? {
            Update::Notice(notice) => notices.push(notice),
            update => return Ok(update),
        }
    }
}

#[test]
fn a_paused_game_stands_still() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(ms(150), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    let mut notices = Vec::new();
    assert!(matches!(
        next_state(&a, &mut notices)?,
        Update::State { .. }
    ));
    let control = session.control();
    control.pause();
    assert!(matches!(
        next_state(&a, &mut notices)?,
        Update::State { status, epoch: 0, .. } if status.paused
    ));
    assert_eq!(notices, vec![Notice::Paused]);

    // No timer fires and actions are refused while paused.
    a.submit(())?;
    assert!(matches!(
        next_state(&a, &mut notices)?,
        Update::Rejected { error } if error.contains("paused")
    ));
    thread::sleep(ms(400));
    let snapshot = control.snapshot().ok_or("no snapshot")?;
    assert!(snapshot.replay.steps().is_empty(), "nothing happened");
    assert!(
        snapshot.at < ms(150),
        "game time stood still: {:?}",
        snapshot.at
    );

    // Going on starts a new epoch, and the clock runs again.
    control.unpause();
    assert!(matches!(
        next_state(&a, &mut notices)?,
        Update::State { status, epoch: 1, .. } if !status.paused
    ));
    assert_eq!(notices, vec![Notice::Paused, Notice::Resumed]);
    // B got the start, the pause, and the new epoch.
    let paused: Vec<(u64, bool)> = (0..3)
        .map(|_| match next_state(&b, &mut Vec::new()) {
            Ok(Update::State { epoch, status, .. }) => Ok((epoch, status.paused)),
            other => Err(format!("{other:?}")),
        })
        .collect::<Result<_, _>>()?;
    assert_eq!(paused, vec![(0, false), (0, true), (1, false)]);
    assert!(matches!(
        next_state(&a, &mut notices)?,
        Update::State {
            view: RelayView { timeouts: 1, .. },
            ..
        }
    ));
    session.stop();
    Ok(())
}

#[test]
fn an_action_chosen_in_an_older_epoch_is_rejected() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    drop(handles.pop());
    let a = handles.pop().ok_or("no seat 0")?;
    assert!(matches!(a.recv()?, Update::State { epoch: 0, .. }));
    let control = session.control();
    control.pause();
    control.unpause();
    // `a` has not looked at the new epoch yet: its action is from epoch 0.
    thread::sleep(ms(100));
    a.submit(())?;
    let mut updates = Vec::new();
    loop {
        match a.recv()? {
            Update::Rejected { error } => {
                assert!(error.contains("changed"), "{error}");
                break;
            }
            update => updates.push(update),
        }
    }
    // Having seen the new state, the same action is accepted.
    a.submit(())?;
    assert!(matches!(
        a.recv()?,
        Update::State {
            view: RelayView { moves: 1, .. },
            epoch: 1,
            ..
        }
    ));
    session.stop();
    Ok(())
}

#[test]
fn the_recorder_sees_every_change() -> TestResult {
    let (records_tx, records) = mpsc::channel();
    let options = SessionOptions {
        recorder: Some(Box::new(move |record: Record<'_, Relay>| {
            let _ = records_tx.send((record.replay.steps().len(), record.finished));
        })),
        ..SessionOptions::default()
    };
    let (session, handles) = spawn_session_with::<Relay>(Duration::from_secs(60), 0, options)?;
    for turn in 0..4 {
        let handle = handles.get(turn % 2).ok_or("no seat")?;
        while !matches!(handle.recv()?, Update::State { status, .. } if status.your_turn) {}
        handle.submit(())?;
    }
    let replay = session.join().ok_or("session panicked")?;
    assert_eq!(replay.steps().len(), 4);
    let seen: Vec<_> = records.try_iter().collect();
    assert_eq!(seen, vec![(1, false), (2, false), (3, false), (4, true)]);
    Ok(())
}

#[test]
fn a_resumed_game_goes_on_where_it_was_saved() -> TestResult {
    let limit = ms(300);
    let (session, handles) = spawn_session::<Relay>(limit, 7)?;
    let a = handles.first().ok_or("no seat 0")?;
    assert!(matches!(a.recv()?, Update::State { .. }));
    a.submit(())?;
    assert!(matches!(a.recv()?, Update::State { view, .. } if view.moves == 1));
    thread::sleep(ms(100));
    let saved = session.control().snapshot().ok_or("no snapshot")?;
    session.stop();
    drop(session.join());

    // The time the game was closed does not count.
    thread::sleep(ms(400));
    let (resumed, handles) =
        resume_session::<Relay>(&saved.replay, saved.at, SessionOptions::default())?;
    let b = handles.get(1).ok_or("no seat 1")?;
    let Update::State {
        at, view, status, ..
    } = b.recv()?
    else {
        return Err("expected a state".into());
    };
    assert_eq!(view.moves, 1);
    assert_eq!(
        view.timeouts, 0,
        "no timeout fired while the game was closed"
    );
    assert!(status.your_turn);
    assert!(at >= saved.at);
    // B's turn timer runs out about 200 ms later (300 ms from A's move, 100 ms of which
    // passed before saving).
    let next = b.recv_timeout(Duration::from_secs(2))?;
    assert!(
        matches!(&next, Some(Update::State { view, .. }) if view.timeouts == 1),
        "{next:?}"
    );
    resumed.stop();
    let replay = resumed.join().ok_or("session panicked")?;
    assert_eq!(replay.steps().get(..1), saved.replay.steps().get(..1));
    assert!(matches!(
        replay.steps().get(1),
        Some(ReplayStep::Advance { at }) if *at >= limit
    ));
    Ok(())
}

#[test]
fn a_seat_changes_hands_and_watchers_follow_it() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let _b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    assert!(matches!(a.recv()?, Update::State { epoch: 0, .. }));
    let control = session.control();
    let watch = control.watch(0).ok_or("no watch")?;
    assert!(matches!(watch.recv()?, Update::State { epoch: 0, .. }));

    let new_a = control.reassign(0).ok_or("no new handle")?;
    // The old controller is cut off, and what it still sends is dropped without a word.
    assert!(a.recv().is_err(), "the old stream closed");
    a.submit(())?;
    assert!(matches!(new_a.recv()?, Update::State { epoch: 1, .. }));
    assert!(matches!(watch.recv()?, Update::State { epoch: 1, .. }));
    new_a.submit(())?;
    assert!(matches!(
        new_a.recv()?,
        Update::State {
            view: RelayView { moves: 1, .. },
            ..
        }
    ));
    assert!(matches!(
        watch.recv()?,
        Update::State {
            view: RelayView { moves: 1, .. },
            ..
        }
    ));

    assert!(control.is_running());
    session.stop();
    drop(session.join());
    assert!(!control.is_running());
    assert!(control.reassign(0).is_none());
    Ok(())
}

/// Wait for the next state on `handle` (skipping notices) and return its move count.
fn moves(handle: &SeatHandle<Relay>) -> Result<u32, Box<dyn std::error::Error>> {
    loop {
        if let Update::State { view, .. } = handle.recv()? {
            return Ok(view.moves);
        }
    }
}

/// Wait for a notice on `handle` matching `pred`.
fn notice(
    handle: &SeatHandle<Relay>,
    mut pred: impl FnMut(&Notice<u8>) -> bool,
) -> Result<Notice<u8>, Box<dyn std::error::Error>> {
    loop {
        if let Update::Notice(notice) = handle.recv()?
            && pred(&notice)
        {
            return Ok(notice);
        }
    }
}

#[test]
fn undo_gives_time_back_and_redo_restores_the_moves() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    assert_eq!(moves(&a)?, 0);
    thread::sleep(ms(100));
    a.submit(())?;
    assert_eq!(moves(&b)?, 0);
    assert_eq!(moves(&b)?, 1);
    b.submit(())?;
    assert_eq!(moves(&a)?, 1);
    assert_eq!(moves(&a)?, 2);
    thread::sleep(ms(300));
    let control = session.control();

    // Taking back seat 0's move takes back seat 1's answer too.
    control.undo(&[0])?;
    assert_eq!(moves(&a)?, 0);
    let at = control.snapshot().ok_or("no snapshot")?.at;
    assert!(
        at >= ms(100) && at < ms(300),
        "back to the move's time: {at:?}"
    );
    assert!(control.undo(&[0]).is_err(), "nothing left to take back");

    control.redo()?;
    assert_eq!(moves(&a)?, 2);
    let at = control.snapshot().ok_or("no snapshot")?.at;
    assert!(at >= ms(400), "time as it was when taken back: {at:?}");
    assert!(control.redo().is_err(), "nothing left to play again");
    session.stop();
    Ok(())
}

#[test]
fn a_takeback_needs_the_others_agreement() -> TestResult {
    let options = SessionOptions {
        takebacks: true,
        request_cooldown: Duration::ZERO,
        ..SessionOptions::default()
    };
    let (session, mut handles) = spawn_session_with::<Relay>(Duration::from_secs(60), 0, options)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    a.submit(())?;
    assert_eq!(moves(&b)?, 0);
    assert_eq!(moves(&b)?, 1);

    // Refused: nothing changes.
    a.propose(Ask::Undo)?;
    let Notice::Proposed { id, ask, .. } = notice(&b, |n| matches!(n, Notice::Proposed { .. }))?
    else {
        return Err("no request".into());
    };
    assert_eq!(ask, Ask::Undo);
    b.answer(id, false)?;
    notice(&a, |n| matches!(n, Notice::Declined { ask: Ask::Undo, .. }))?;

    // Agreed: the move is taken back, and only its player may play it again.
    a.propose(Ask::Undo)?;
    let Notice::Proposed { id, .. } = notice(&b, |n| matches!(n, Notice::Proposed { .. }))? else {
        return Err("no request".into());
    };
    b.answer(id, true)?;
    notice(&a, |n| *n == Notice::Undone)?;
    assert_eq!(moves(&b)?, 0);
    b.propose(Ask::Redo)?;
    assert!(matches!(b.recv()?, Update::Rejected { .. }));
    a.propose(Ask::Redo)?;
    notice(&b, |n| *n == Notice::Redone)?;
    assert_eq!(moves(&b)?, 1);
    session.stop();
    Ok(())
}

#[test]
fn takebacks_can_be_off_and_pauses_need_agreement() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    assert_eq!(moves(&a)?, 0);
    a.submit(())?;
    assert_eq!(moves(&a)?, 1);
    a.propose(Ask::Undo)?;
    assert!(matches!(
        a.recv()?,
        Update::Rejected { error } if error.contains("off")
    ));

    a.propose(Ask::Pause)?;
    let Notice::Proposed { id, .. } = notice(&b, |n| matches!(n, Notice::Proposed { .. }))? else {
        return Err("no request".into());
    };
    b.answer(id, true)?;
    notice(&a, |n| *n == Notice::Paused)?;
    // Going on needs nobody's agreement.
    b.propose(Ask::Resume)?;
    notice(&a, |n| *n == Notice::Resumed)?;
    session.stop();
    Ok(())
}

/// The id of the next request `handle` is asked to answer.
fn request(handle: &SeatHandle<Relay>) -> Result<u64, Box<dyn std::error::Error>> {
    match notice(handle, |n| matches!(n, Notice::Proposed { .. }))? {
        Notice::Proposed { id, .. } => Ok(id),
        _ => Err("no request".into()),
    }
}

/// Assert that `handle` was not told the game paused. `session` is asked for a snapshot
/// first, so everything sent before has arrived.
fn assert_not_paused(
    handle: &SeatHandle<Relay>,
    session: &tabletop_session::Session<Relay>,
) -> TestResult {
    session.control().snapshot().ok_or("no snapshot")?;
    while let Some(update) = handle.try_recv()? {
        assert!(
            !matches!(update, Update::Notice(Notice::Paused)),
            "the request was carried out"
        );
    }
    Ok(())
}

#[test]
fn states_after_an_undo_carry_the_time_it_went_back_to() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let _b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    assert_eq!(moves(&a)?, 0);
    thread::sleep(ms(100));
    a.submit(())?;
    assert_eq!(moves(&a)?, 1);
    thread::sleep(ms(300));
    session.control().undo(&[0])?;
    let at = loop {
        if let Update::State { at, view, .. } = a.recv()?
            && view.moves == 0
        {
            break at;
        }
    };
    assert!(
        at >= ms(100) && at < ms(300),
        "the time of the move: {at:?}"
    );
    session.stop();
    Ok(())
}

#[test]
fn a_request_is_withdrawn_when_its_player_leaves() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    a.propose(Ask::Pause)?;
    let id = request(&b)?;
    session.control().leave(0);
    notice(&b, |n| {
        matches!(
            n,
            Notice::Withdrawn {
                ask: Ask::Pause,
                ..
            }
        )
    })?;
    b.answer(id, true)?;
    assert_not_paused(&b, &session)?;
    session.stop();
    Ok(())
}

#[test]
fn a_request_is_carried_out_when_the_last_player_to_answer_leaves() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    b.propose(Ask::Pause)?;
    request(&a)?;
    // Seat 0 leaving does not end the game.
    session.control().leave(0);
    notice(&b, |n| *n == Notice::Paused)?;
    session.stop();
    Ok(())
}

#[test]
fn a_pending_stop_is_dropped_when_a_leave_ends_the_game() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    a.propose(Ask::Stop)?;
    request(&b)?;
    // Seat 1 leaving ends the game: there is nothing left to save.
    session.control().leave(1);
    let mut notices = Vec::new();
    loop {
        match a.recv()? {
            Update::Notice(notice) => notices.push(notice),
            Update::State { status, .. } if status.outcome.is_some() => break,
            _ => {}
        }
    }
    assert!(
        notices
            .iter()
            .any(|n| matches!(n, Notice::Withdrawn { ask: Ask::Stop, .. })),
        "{notices:?}"
    );
    assert!(!notices.contains(&Notice::Suspended), "{notices:?}");
    Ok(())
}

#[test]
fn an_unanswered_request_runs_out() -> TestResult {
    let options = SessionOptions {
        answer_time: ms(100),
        ..SessionOptions::default()
    };
    let (session, mut handles) = spawn_session_with::<Relay>(Duration::from_secs(60), 0, options)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    a.propose(Ask::Pause)?;
    let id = request(&b)?;
    notice(&a, |n| {
        matches!(
            n,
            Notice::Declined {
                ask: Ask::Pause,
                ..
            }
        )
    })?;
    // Too late.
    b.answer(id, true)?;
    assert_not_paused(&b, &session)?;
    session.stop();
    Ok(())
}

#[test]
fn a_takeback_request_lapses_when_the_game_moves_on() -> TestResult {
    let options = SessionOptions {
        takebacks: true,
        ..SessionOptions::default()
    };
    let (session, mut handles) = spawn_session_with::<Relay>(Duration::from_secs(60), 0, options)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    a.submit(())?;
    assert_eq!(moves(&b)?, 0);
    assert_eq!(moves(&b)?, 1);
    a.propose(Ask::Undo)?;
    request(&b)?;
    b.submit(())?;
    notice(&a, |n| {
        matches!(n, Notice::Withdrawn { ask: Ask::Undo, .. })
    })?;
    session.stop();
    Ok(())
}

#[test]
fn an_agreed_stop_saves_the_time_it_stopped() -> TestResult {
    let (records_tx, records) = mpsc::channel();
    let options = SessionOptions {
        recorder: Some(Box::new(move |record: Record<'_, Relay>| {
            let _ = records_tx.send((record.at, record.finished));
        })),
        ..SessionOptions::default()
    };
    let (session, mut handles) = spawn_session_with::<Relay>(Duration::from_secs(60), 0, options)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    a.submit(())?;
    assert_eq!(moves(&a)?, 0);
    assert_eq!(moves(&a)?, 1);
    thread::sleep(ms(200));
    a.propose(Ask::Stop)?;
    let id = request(&b)?;
    b.answer(id, true)?;
    notice(&a, |n| *n == Notice::Suspended)?;
    session.join().ok_or("session panicked")?;
    let (at, finished) = records.try_iter().last().ok_or("nothing recorded")?;
    assert!(at >= ms(200), "saved with the time it stopped: {at:?}");
    assert!(!finished);
    Ok(())
}

#[test]
fn closing_a_session_saves_the_time_it_closed() -> TestResult {
    let (records_tx, records) = mpsc::channel();
    let options = SessionOptions {
        recorder: Some(Box::new(move |record: Record<'_, Relay>| {
            let _ = records_tx.send(record.at);
        })),
        ..SessionOptions::default()
    };
    let (session, handles) = spawn_session_with::<Relay>(Duration::from_secs(60), 0, options)?;
    let a = handles.first().ok_or("no seat 0")?;
    a.submit(())?;
    assert_eq!(moves(a)?, 0);
    assert_eq!(moves(a)?, 1);
    thread::sleep(ms(200));
    session.stop();
    session.join().ok_or("session panicked")?;
    let at = records.try_iter().last().ok_or("nothing recorded")?;
    assert!(at >= ms(200), "saved with the time it closed: {at:?}");
    Ok(())
}

/// Always plays.
struct Eager;

impl Strategy<Relay> for Eager {
    fn choose(&mut self, _view: &RelayView, _status: &SeatStatus<Relay>) -> Option<()> {
        Some(())
    }
}

#[test]
fn computer_players_agree_to_requests() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    let ai = spawn_ai(b, Eager, Duration::ZERO);
    a.propose(Ask::Pause)?;
    notice(&a, |n| *n == Notice::Paused)?;
    session.stop();
    drop(ai.join());
    Ok(())
}

#[test]
fn a_declined_player_waits_before_asking_again() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    a.propose(Ask::Pause)?;
    let id = request(&b)?;
    b.answer(id, false)?;
    notice(&a, |n| matches!(n, Notice::Declined { .. }))?;
    a.propose(Ask::Pause)?;
    loop {
        match a.recv()? {
            Update::Rejected { error } => {
                assert!(error.contains("wait"), "{error}");
                break;
            }
            Update::Notice(Notice::Proposed { .. }) => return Err("asked again at once".into()),
            _ => {}
        }
    }
    // Others may still ask.
    b.propose(Ask::Pause)?;
    request(&a)?;
    session.stop();
    Ok(())
}

/// Breaks when asked to play.
struct Broken;

impl Strategy<Relay> for Broken {
    fn choose(&mut self, _view: &RelayView, _status: &SeatStatus<Relay>) -> Option<()> {
        #[expect(
            clippy::panic,
            reason = "the test is about a computer player that panics"
        )]
        {
            panic!("broken computer player")
        }
    }
}

#[test]
fn a_broken_computer_player_leaves_instead_of_holding_the_game_up() -> TestResult {
    let (session, mut handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let b = handles.pop().ok_or("no seat 1")?;
    let a = handles.pop().ok_or("no seat 0")?;
    let ai = spawn_ai(b, Broken, Duration::ZERO);
    a.submit(())?;
    // Seat 1 leaving ends the game.
    while !matches!(a.recv()?, Update::State { status, .. } if status.is_over()) {}
    assert!(ai.join().is_ok(), "the panic was caught");
    drop(session.join());
    Ok(())
}

#[test]
fn a_control_knows_when_the_session_ended() -> TestResult {
    let (session, _handles) = spawn_session::<Relay>(Duration::from_secs(60), 0)?;
    let control = session.control();
    assert!(control.is_running());
    session.stop();
    drop(session.join());
    assert!(!control.is_running());
    Ok(())
}
