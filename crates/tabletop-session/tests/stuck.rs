//! A game whose deadline does not move after it fires does not make the session spin.

use std::fmt;
use std::time::Duration;

use tabletop_core::{Ctx, Events, Game, ReplayStep, Setup, Status};
use tabletop_session::{Update, spawn_session};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One player; a timer that is always due and ignored when it fires; any action ends the game.
#[derive(Debug, Clone)]
struct Stubborn {
    done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NoError;

impl fmt::Display for NoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no error")
    }
}

impl std::error::Error for NoError {}

impl Game for Stubborn {
    type Seat = ();
    type Config = ();
    type Action = ();
    type Event = ();
    type View = bool;
    type Outcome = ();
    type Error = NoError;

    fn seats((): &()) -> Result<Vec<()>, NoError> {
        Ok(vec![()])
    }

    fn new((): &(), _ctx: &mut Ctx<'_>) -> Result<Setup<Self>, NoError> {
        Ok(Setup::quiet(Self { done: false }))
    }

    fn status(&self) -> Status<(), ()> {
        if self.done {
            Status::Finished(())
        } else {
            Status::Awaiting(vec![()])
        }
    }

    fn apply(&mut self, (): (), (): (), _ctx: &mut Ctx<'_>) -> Result<Events<Self>, NoError> {
        self.done = true;
        Ok(Vec::new())
    }

    fn view(&self, (): ()) -> bool {
        self.done
    }

    fn deadline(&self) -> Option<Duration> {
        (!self.done).then_some(Duration::ZERO)
    }

    fn on_timeout(&mut self, _ctx: &mut Ctx<'_>) -> Events<Self> {
        Vec::new()
    }

    fn on_leave(&mut self, (): (), _ctx: &mut Ctx<'_>) -> Events<Self> {
        Vec::new()
    }
}

#[test]
fn a_deadline_that_does_not_move_is_not_fired_over_and_over() -> TestResult {
    let (session, mut handles) = spawn_session::<Stubborn>((), 0)?;
    let handle = handles.pop().ok_or("no seat")?;
    assert!(matches!(handle.recv()?, Update::State { .. }));
    std::thread::sleep(Duration::from_millis(200));
    handle.submit(())?;
    assert!(matches!(handle.recv()?, Update::State { status, .. } if status.is_over()));

    let replay = session.join().ok_or("no replay")?;
    let advances = replay
        .steps()
        .iter()
        .filter(|step| matches!(step, ReplayStep::Advance { .. }))
        .count();
    assert!(advances <= 3, "the session spun: {advances} timeouts fired");
    Ok(())
}
