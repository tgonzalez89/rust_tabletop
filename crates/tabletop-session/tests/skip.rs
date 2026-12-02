//! Seats are only sent updates that tell them something new.

use std::fmt;
use std::time::Duration;

use tabletop_core::{Ctx, Events, Game, Setup, Status, Visible};
use tabletop_session::{Update, spawn_session};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Two players each place a secret bid (and may change it) until both have bid.
#[derive(Debug, Clone)]
struct SealedBids {
    bids: [Option<u32>; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Bidder {
    A,
    B,
}

impl Bidder {
    const fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BidView {
    mine: Option<u32>,
    revealed: Option<[u32; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NoError;

impl fmt::Display for NoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no error")
    }
}

impl std::error::Error for NoError {}

impl SealedBids {
    fn revealed(&self) -> Option<[u32; 2]> {
        match self.bids {
            [Some(a), Some(b)] => Some([a, b]),
            _ => None,
        }
    }
}

impl Game for SealedBids {
    type Seat = Bidder;
    type Config = ();
    type Action = u32;
    type Event = [u32; 2];
    type View = BidView;
    type Outcome = [u32; 2];
    type Error = NoError;

    fn seats((): &()) -> Result<Vec<Bidder>, NoError> {
        Ok(vec![Bidder::A, Bidder::B])
    }

    fn new((): &(), _ctx: &mut Ctx<'_>) -> Result<Setup<Self>, NoError> {
        Ok(Setup::quiet(Self { bids: [None; 2] }))
    }

    fn status(&self) -> Status<Bidder, [u32; 2]> {
        self.revealed().map_or_else(
            || Status::Awaiting(vec![Bidder::A, Bidder::B]),
            Status::Finished,
        )
    }

    fn apply(
        &mut self,
        seat: Bidder,
        bid: u32,
        _ctx: &mut Ctx<'_>,
    ) -> Result<Events<Self>, NoError> {
        if let Some(slot) = self.bids.get_mut(seat.index()) {
            *slot = Some(bid);
        }
        Ok(self.revealed().map(Visible::public).into_iter().collect())
    }

    fn view(&self, seat: Bidder) -> BidView {
        BidView {
            mine: self.bids.get(seat.index()).copied().flatten(),
            revealed: self.revealed(),
        }
    }

    fn on_leave(&mut self, _seat: Bidder, _ctx: &mut Ctx<'_>) -> Events<Self> {
        Vec::new()
    }
}

#[test]
fn a_seat_whose_view_did_not_change_gets_no_update() -> TestResult {
    let (_session, mut handles) = spawn_session::<SealedBids>((), 0)?;
    let b = handles.pop().ok_or("no B")?;
    let a = handles.pop().ok_or("no A")?;
    assert!(matches!(a.recv()?, Update::State { .. }));
    assert!(matches!(b.recv()?, Update::State { .. }));

    // A's secret bids change only A's view.
    for bid in [5, 6] {
        a.submit(bid)?;
        assert!(matches!(
            a.recv()?,
            Update::State { view: BidView { mine: Some(m), .. }, .. } if m == bid
        ));
        assert!(
            b.recv_timeout(Duration::from_millis(100))?.is_none(),
            "B learns nothing, so it is sent nothing"
        );
    }

    // B's bid ends the game: both are told.
    b.submit(7)?;
    for handle in [&a, &b] {
        assert!(matches!(
            handle.recv()?,
            Update::State { events, status, .. } if events == vec![[6, 7]] && status.is_over()
        ));
    }
    Ok(())
}
