//! AI drivers give up on a state after a few rejected actions instead of retrying forever.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tabletop_core::{Ctx, Events, Game, Setup, Status};
use tabletop_session::{SeatStatus, Strategy, spawn_ai, spawn_session};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One player who may never do anything right.
#[derive(Debug, Clone)]
struct Picky;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wrong;

impl fmt::Display for Wrong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("wrong")
    }
}

impl std::error::Error for Wrong {}

impl Game for Picky {
    type Seat = ();
    type Config = ();
    type Action = ();
    type Event = ();
    type View = ();
    type Outcome = ();
    type Error = Wrong;

    fn seats((): &()) -> Result<Vec<()>, Wrong> {
        Ok(vec![()])
    }

    fn new((): &(), _ctx: &mut Ctx<'_>) -> Result<Setup<Self>, Wrong> {
        Ok(Setup::quiet(Self))
    }

    fn status(&self) -> Status<(), ()> {
        Status::Awaiting(vec![()])
    }

    fn apply(&mut self, (): (), (): (), _ctx: &mut Ctx<'_>) -> Result<Events<Self>, Wrong> {
        Err(Wrong)
    }

    fn view(&self, (): ()) {}

    fn on_leave(&mut self, (): (), _ctx: &mut Ctx<'_>) -> Events<Self> {
        Vec::new()
    }
}

/// Always tries the same (illegal) action, counting its attempts.
struct Stubborn(Arc<AtomicUsize>);

impl Strategy<Picky> for Stubborn {
    fn choose(&mut self, (): &(), _status: &SeatStatus<Picky>) -> Option<()> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Some(())
    }
}

#[test]
fn an_ai_stops_retrying_rejected_actions() -> TestResult {
    let (session, mut handles) = spawn_session::<Picky>((), 0)?;
    let handle = handles.pop().ok_or("no seat")?;
    let attempts = Arc::new(AtomicUsize::new(0));
    let ai = spawn_ai(handle, Stubborn(Arc::clone(&attempts)), Duration::ZERO);
    std::thread::sleep(Duration::from_millis(300));
    let tried = attempts.load(Ordering::Relaxed);
    assert!(
        (1..=4).contains(&tried),
        "one try plus three retries, got {tried}"
    );
    session.stop();
    ai.join().map_err(|_| "the AI panicked")?;
    Ok(())
}
