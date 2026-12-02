//! The checks catch broken games.

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

use tabletop_core::choice::{ActionTree, Choice};
use tabletop_core::{Ctx, Events, Game, LegalActions, Setup, Status};
use tabletop_testkit::{Plan, check_tree, legal, network_play, random_play};

/// How a [`Countdown`] is broken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Flaw {
    None,
    /// Offers taking 3, which the rules reject.
    OffersIllegal,
    /// Its state depends on something outside the game (so replays differ).
    Leaky,
    /// Stops awaiting anyone before the end.
    Stalls,
}

/// Two players take turns taking 1 or 2 from a pile; whoever takes the last one wins.
#[derive(Debug, Clone)]
struct Countdown {
    pile: u32,
    turn: u8,
    flaw: Flaw,
    outside: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PileView {
    pile: u32,
    mine: bool,
    flaw: Flaw,
    outside: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TooMany;

impl fmt::Display for TooMany {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("take 1 or 2")
    }
}

impl std::error::Error for TooMany {}

/// Changes every time a game is created: a leak from outside the game.
static CREATED: AtomicU32 = AtomicU32::new(0);

impl Game for Countdown {
    type Seat = u8;
    type Config = Flaw;
    type Action = u32;
    type Event = ();
    type View = PileView;
    type Outcome = u8;
    type Error = TooMany;

    fn seats(_flaw: &Flaw) -> Result<Vec<u8>, TooMany> {
        Ok(vec![0, 1])
    }

    fn new(flaw: &Flaw, _ctx: &mut Ctx<'_>) -> Result<Setup<Self>, TooMany> {
        Ok(Setup::quiet(Self {
            pile: 9,
            turn: 0,
            flaw: *flaw,
            outside: CREATED.fetch_add(1, Ordering::Relaxed),
        }))
    }

    fn status(&self) -> Status<u8, u8> {
        match (self.pile, self.flaw) {
            // The previous player took the last one.
            (0, _) => Status::Finished(1 - self.turn),
            (pile, Flaw::Stalls) if pile < 5 => Status::Awaiting(Vec::new()),
            _ => Status::Awaiting(vec![self.turn]),
        }
    }

    fn apply(&mut self, _seat: u8, take: u32, _ctx: &mut Ctx<'_>) -> Result<Events<Self>, TooMany> {
        if !(1..=2).contains(&take) || take > self.pile {
            return Err(TooMany);
        }
        self.pile -= take;
        self.turn = 1 - self.turn;
        Ok(Vec::new())
    }

    fn view(&self, seat: u8) -> PileView {
        PileView {
            pile: self.pile,
            mine: self.status().awaits(&seat),
            flaw: self.flaw,
            outside: if self.flaw == Flaw::Leaky {
                self.outside
            } else {
                0
            },
        }
    }

    fn on_leave(&mut self, seat: u8, _ctx: &mut Ctx<'_>) -> Events<Self> {
        // The other player wins.
        self.pile = 0;
        self.turn = seat;
        Vec::new()
    }
}

impl LegalActions for PileView {
    type Action = u32;

    fn legal_actions(&self) -> Vec<u32> {
        if !self.mine {
            return Vec::new();
        }
        let mut takes: Vec<u32> = (1..=self.pile.min(2)).collect();
        if self.flaw == Flaw::OffersIllegal {
            takes.push(3);
        }
        takes
    }
}

fn plan() -> Plan {
    Plan {
        games: 20,
        ..Plan::default()
    }
}

#[test]
fn a_sound_game_passes() {
    let summary = random_play::<Countdown>(&Flaw::None, legal::<Countdown>, &plan());
    assert!(
        summary.is_ok_and(|summary| summary.games == 20 && summary.actions > 0),
        "a sound game passes"
    );
}

#[test]
fn an_offered_action_that_is_rejected_fails() {
    let failure = random_play::<Countdown>(&Flaw::OffersIllegal, legal::<Countdown>, &plan());
    assert!(
        failure
            .as_ref()
            .is_err_and(|f| f.0.contains("rejected") && f.0.contains("seed")),
        "{failure:?}"
    );
}

#[test]
fn state_from_outside_the_game_fails_the_replay() {
    let failure = random_play::<Countdown>(&Flaw::Leaky, legal::<Countdown>, &plan());
    assert!(
        failure.as_ref().is_err_and(|f| f.0.contains("replay")),
        "{failure:?}"
    );
}

#[test]
fn a_game_that_stalls_fails() {
    let failure = random_play::<Countdown>(&Flaw::Stalls, legal::<Countdown>, &plan());
    assert!(
        failure.as_ref().is_err_and(|f| f.0.contains("stuck")),
        "{failure:?}"
    );
}

#[test]
fn a_sound_game_passes_over_the_network() {
    let plan = tabletop_testkit::NetPlan {
        games: 2,
        interrupt_percent: 20,
        ..tabletop_testkit::NetPlan::default()
    };
    let summary = network_play::<Countdown>(&Flaw::None, legal::<Countdown>, &plan);
    assert!(
        summary.as_ref().is_ok_and(|summary| summary.finished == 2),
        "{summary:?}"
    );
}

/// Pick a letter, then a digit; but `b` leads nowhere.
struct Broken;

impl ActionTree for Broken {
    type Action = (char, u8);
    type Step = char;

    fn options(&self, path: &[char]) -> Vec<Choice<char, (char, u8)>> {
        match path {
            [] => vec![Choice::More('a'), Choice::More('b')],
            ['a'] => vec![Choice::Done('1', ('a', 1)), Choice::Done('2', ('a', 2))],
            _ => Vec::new(),
        }
    }
}

#[test]
fn a_dead_end_in_an_action_tree_fails() {
    let failure = check_tree(&Broken);
    assert!(
        failure.as_ref().is_err_and(|f| f.0.contains("no options")),
        "{failure:?}"
    );
}
