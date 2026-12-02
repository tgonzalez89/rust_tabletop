//! Random games on the engine, with simulated time.

use std::time::Duration;

use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use tabletop_core::{Engine, Game, GameRng, NetGame, Replay, Status};

use crate::{Failure, Offered, Summary};

/// How [`random_play`] plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// Games to play; game `i` uses seed `seed + i`.
    pub games: u64,
    /// Seed of the first game.
    pub seed: u64,
    /// Steps after which a game that has not ended is cut short (and still checked).
    pub max_steps: usize,
    /// Chance (in percent) that a step lets the running timer run out instead of acting.
    pub timeout_percent: u32,
    /// Chance (in percent) that a step makes a random player leave.
    pub leave_percent: u32,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            games: 200,
            seed: 0,
            max_steps: 2000,
            timeout_percent: 10,
            leave_percent: 1,
        }
    }
}

/// Play random games of `config` and check, at every step and after every game:
///
/// - every seat the game awaits is offered at least one action, and every offered action
///   is accepted;
/// - the game never stalls (someone is awaited or a timer runs);
/// - the replay rebuilds the same status, deadline, and view for every seat.
///
/// Between actions, game time moves on by a random amount that stays before the next
/// deadline, or jumps to the deadline to let the timer fire. Like a session, the engine
/// fires due deadlines before each input.
///
/// # Errors
///
/// Returns the first [`Failure`], naming the seed of the game that broke a rule.
pub fn random_play<G>(
    config: &G::Config,
    offered: Offered<G>,
    plan: &Plan,
) -> Result<Summary, Failure>
where
    G: Game,
    G::Outcome: PartialEq,
{
    let mut summary = Summary::default();
    for game in 0..plan.games {
        let seed = plan.seed.wrapping_add(game);
        play_one::<G>(config, offered, plan, seed, &mut summary, same::<G>)
            .map_err(|Failure(why)| Failure(format!("game with seed {seed}: {why}")))?;
        summary.games += 1;
    }
    Ok(summary)
}

/// [`random_play`], and also check that saving works: each game's replay is written as JSON
/// and read back (as a save file would be) before it is replayed, so the game's
/// configuration and actions must survive serialization.
///
/// # Errors
///
/// Returns the first [`Failure`], naming the seed of the game that broke a rule.
pub fn random_play_saved<G>(
    config: &G::Config,
    offered: Offered<G>,
    plan: &Plan,
) -> Result<Summary, Failure>
where
    G: NetGame,
    G::Outcome: PartialEq,
{
    let mut summary = Summary::default();
    for game in 0..plan.games {
        let seed = plan.seed.wrapping_add(game);
        play_one::<G>(config, offered, plan, seed, &mut summary, through_json::<G>)
            .map_err(|Failure(why)| Failure(format!("game with seed {seed}: {why}")))?;
        summary.games += 1;
    }
    Ok(summary)
}

/// Produces the replay to check a game against.
type Reload<G> = fn(&Replay<G>) -> Result<Replay<G>, Failure>;

#[expect(clippy::unnecessary_wraps, reason = "must fit the `Reload` signature")]
fn same<G: Game>(replay: &Replay<G>) -> Result<Replay<G>, Failure> {
    Ok(replay.clone())
}

fn through_json<G: NetGame>(replay: &Replay<G>) -> Result<Replay<G>, Failure> {
    let text = serde_json::to_string(replay)
        .map_err(|error| Failure(format!("the replay cannot be saved: {error}")))?;
    serde_json::from_str(&text)
        .map_err(|error| Failure(format!("the saved replay cannot be read back: {error}")))
}

fn play_one<G>(
    config: &G::Config,
    offered: Offered<G>,
    plan: &Plan,
    seed: u64,
    summary: &mut Summary,
    reload: Reload<G>,
) -> Result<(), Failure>
where
    G: Game,
    G::Outcome: PartialEq,
{
    let (mut engine, _) = Engine::<G>::new(config.clone(), seed)
        .map_err(|error| Failure(format!("the game did not start: {error}")))?;
    let mut rng = GameRng::seed_from_u64(seed ^ 0x7e57_c0de);
    let mut now = Duration::ZERO;
    for _ in 0..plan.max_steps {
        let Status::Awaiting(awaiting) = engine.status() else {
            break;
        };
        check_offers(&engine, &awaiting, offered)?;
        let roll = rng.random_range(0..100);
        if roll < plan.leave_percent {
            let present: Vec<G::Seat> = engine
                .seats()
                .iter()
                .copied()
                .filter(|seat| !engine.has_left(*seat))
                .collect();
            if let Some(&seat) = present.choose(&mut rng) {
                engine.leave(seat, now);
                summary.leaves += 1;
                continue;
            }
        }
        let deadline = engine.deadline();
        let wants_timeout = deadline.is_some() && roll < plan.leave_percent + plan.timeout_percent;
        let seat = awaiting
            .choose(&mut rng)
            .copied()
            .filter(|_| !wants_timeout);
        match (deadline, seat) {
            (Some(deadline), None) => {
                now = now.max(deadline);
                fire(&mut engine, now, summary);
            }
            (_, Some(seat)) => {
                now = now.saturating_add(think_time(&mut rng, now, deadline));
                if fire(&mut engine, now, summary) {
                    // The state changed under the player; look again.
                    continue;
                }
                act(&mut engine, &mut rng, seat, offered, now)?;
                summary.actions += 1;
            }
            (None, None) => {
                return Err(Failure(
                    "nobody is awaited and no timer runs: the game is stuck".to_owned(),
                ));
            }
        }
    }
    if engine.is_finished() {
        summary.finished += 1;
    }
    check_replay(&engine, reload)
}

/// Every awaited seat must be offered something.
fn check_offers<G: Game>(
    engine: &Engine<G>,
    awaiting: &[G::Seat],
    offered: Offered<G>,
) -> Result<(), Failure> {
    for &seat in awaiting {
        if offered(&engine.view(seat)).is_empty() {
            return Err(Failure(format!(
                "{seat:?} is awaited but offered nothing; its view: {:?}",
                engine.view(seat)
            )));
        }
    }
    Ok(())
}

/// How long a player thinks: a random part of the time left before the deadline (some
/// random time up to a second if no timer runs).
fn think_time(rng: &mut GameRng, now: Duration, deadline: Option<Duration>) -> Duration {
    let room = deadline.map_or(Duration::from_secs(1), |deadline| {
        deadline.saturating_sub(now) / 2
    });
    room.mul_f64(rng.random_range(0.0..1.0))
}

/// Fire the deadlines due at `now`, as a session does before each input. Returns whether
/// any fired.
fn fire<G: Game>(engine: &mut Engine<G>, now: Duration, summary: &mut Summary) -> bool {
    let before = engine.replay().steps().len();
    engine.advance(now);
    let fired = engine.replay().steps().len() > before;
    if fired {
        summary.timeouts += 1;
    }
    fired
}

/// Submit a random offered action for `seat`; it must be accepted.
fn act<G: Game>(
    engine: &mut Engine<G>,
    rng: &mut GameRng,
    seat: G::Seat,
    offered: Offered<G>,
    now: Duration,
) -> Result<(), Failure> {
    let view = engine.view(seat);
    let Some(action) = offered(&view).choose(rng).cloned() else {
        return Err(Failure(format!("{seat:?} is awaited but offered nothing")));
    };
    engine
        .submit(seat, action.clone(), now)
        .map(drop)
        .map_err(|error| {
            Failure(format!(
                "{seat:?} was offered {action:?} at {now:?} but it was rejected ({error}); \
                 its view: {view:?}"
            ))
        })
}

/// The replay must rebuild the same game.
fn check_replay<G>(engine: &Engine<G>, reload: Reload<G>) -> Result<(), Failure>
where
    G: Game,
    G::Outcome: PartialEq,
{
    let replayed = reload(engine.replay())?
        .run()
        .map_err(|error| Failure(format!("the replay failed: {error}")))?;
    if replayed.status() != engine.status() || replayed.deadline() != engine.deadline() {
        return Err(Failure(format!(
            "the replay ends with status {:?} and deadline {:?}, the game with {:?} and {:?}",
            replayed.status(),
            replayed.deadline(),
            engine.status(),
            engine.deadline()
        )));
    }
    for &seat in engine.seats() {
        if replayed.view(seat) != engine.view(seat) {
            return Err(Failure(format!(
                "the replay shows {seat:?} {:?}, the game {:?}",
                replayed.view(seat),
                engine.view(seat)
            )));
        }
    }
    Ok(())
}
