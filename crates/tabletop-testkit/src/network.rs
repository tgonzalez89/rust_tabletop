//! Random games over loopback network connections.

use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use tabletop_core::{Game, GameRng, NetGame, Status};
use tabletop_net::host::{Rejoins, gather, serve_rejoins};
use tabletop_net::{Encoding, NetConfig, client};
use tabletop_session::{Update, spawn_session};

use crate::{Failure, Offered, Summary};

/// Game identifier used in the handshakes.
const GAME_ID: &str = "tabletop-testkit";

/// How long a client waits for news on its turn before acting again on the state it has (an
/// accepted action that changes nothing for the seat brings no update).
const ACT_AGAIN_AFTER: Duration = Duration::from_millis(200);

/// How [`network_play`] plays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetPlan {
    /// Games to play; game `i` uses seed `seed + i`.
    pub games: u64,
    /// Seed of the first game.
    pub seed: u64,
    /// How the host sends updates.
    pub encoding: Encoding,
    /// Clients think a random time up to this before acting.
    pub max_think: Duration,
    /// Chance (in percent) that a client drops its connection (and reconnects) instead of
    /// acting.
    pub interrupt_percent: u32,
    /// A game still running after this long fails the check.
    pub time_limit: Duration,
}

impl Default for NetPlan {
    fn default() -> Self {
        Self {
            games: 3,
            seed: 0,
            encoding: Encoding::Full,
            max_think: Duration::from_millis(10),
            interrupt_percent: 3,
            time_limit: Duration::from_secs(60),
        }
    }
}

/// Play random games of `config` with every seat on a loopback client (pings every 100 ms,
/// a 5-second reconnection grace, `plan.encoding`), and check:
///
/// - every game finishes within the time limit;
/// - every client sees states in order and only once (by `seq`), across reconnections;
/// - every client ends with the host's final view of its seat and the host's outcome.
///
/// Clients pick random offered actions after a random delay. A late action may be rejected
/// (the state moved on meanwhile); the client then picks again.
///
/// # Errors
///
/// Returns the first [`Failure`], naming the seed of the game that broke a rule.
pub fn network_play<G>(
    config: &G::Config,
    offered: Offered<G>,
    plan: &NetPlan,
) -> Result<Summary, Failure>
where
    G: NetGame,
    G::Outcome: PartialEq,
{
    let mut summary = Summary::default();
    for game in 0..plan.games {
        let seed = plan.seed.wrapping_add(game);
        play_one::<G>(config, offered, plan, seed, &mut summary)
            .map_err(|Failure(why)| Failure(format!("networked game with seed {seed}: {why}")))?;
        summary.games += 1;
    }
    Ok(summary)
}

fn fail(what: &str) -> impl FnOnce(String) -> Failure {
    move |error| Failure(format!("{what}: {error}"))
}

fn play_one<G>(
    config: &G::Config,
    offered: Offered<G>,
    plan: &NetPlan,
    seed: u64,
    summary: &mut Summary,
) -> Result<(), Failure>
where
    G: NetGame,
    G::Outcome: PartialEq,
{
    let seats = G::seats(config)
        .map_err(|error| fail("bad configuration")(error.to_string()))?
        .len();
    let net = NetConfig {
        heartbeat: Some(Duration::from_millis(100)),
        reconnect: Some(Duration::from_secs(5)),
        encoding: plan.encoding,
    };
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| fail("cannot listen")(e.to_string()))?;
    let addr = listener
        .local_addr()
        .map_err(|e| fail("no address")(e.to_string()))?;
    let clients: Vec<JoinHandle<Result<ClientEnd<G>, Failure>>> = (0..seats)
        .map(|index| {
            let plan = *plan;
            let seed = seed.wrapping_mul(31).wrapping_add(index as u64);
            thread::spawn(move || run_client::<G>(addr, offered, &plan, &net, seed))
        })
        .collect();

    let guests = gather::<G>(&listener, GAME_ID, seats, &net, || false, |_| {})
        .map_err(|e| fail("the lobby failed")(e.to_string()))?
        .ok_or_else(|| Failure("the lobby was cancelled".to_owned()))?;
    let (session, handles) = spawn_session::<G>(config.clone(), seed)
        .map_err(|error| fail("the session did not start")(error.to_string()))?;
    let control = session.control();
    let rejoins = Rejoins::new();
    for (guest, handle) in guests.into_iter().zip(handles) {
        let control = control.clone();
        let seat = handle.seat();
        drop(
            guest
                .start_with(handle, &net, Some(&rejoins), move || control.leave(seat))
                .map_err(|e| fail("a seat could not start")(e.to_string()))?,
        );
    }
    let done = Arc::new(AtomicBool::new(false));
    let serving = {
        let done = Arc::clone(&done);
        serve_rejoins(&listener, GAME_ID, &rejoins, move || {
            done.load(Ordering::Relaxed)
        })
        .map_err(|e| fail("cannot serve reconnections")(e.to_string()))?
    };

    // Stop a game that runs too long.
    let (finished, watch) = mpsc::channel::<()>();
    let time_limit = plan.time_limit;
    let watchdog = thread::spawn(move || {
        if watch.recv_timeout(time_limit) == Err(mpsc::RecvTimeoutError::Timeout) {
            control.stop();
        }
    });
    let replay = session.join();
    drop(finished);
    let _ = watchdog.join();
    let host = replay
        .ok_or_else(|| Failure("the session panicked".to_owned()))?
        .run()
        .map_err(|error| fail("the replay failed")(error.to_string()))?;
    let outcome = match host.status() {
        Status::Finished(outcome) => outcome,
        Status::Awaiting(seats) => {
            return Err(Failure(format!(
                "not finished after {time_limit:?}; awaiting {seats:?}"
            )));
        }
    };

    for client in clients {
        let end = client
            .join()
            .map_err(|_| Failure("a client panicked".to_owned()))??;
        let expected = host.view(end.seat);
        if end.view.as_ref() != Some(&expected) {
            return Err(Failure(format!(
                "{:?} ended with {:?}, the host with {expected:?}",
                end.seat, end.view
            )));
        }
        if end.outcome.as_ref() != Some(&outcome) {
            return Err(Failure(format!(
                "{:?} saw outcome {:?}, the host {outcome:?}",
                end.seat, end.outcome
            )));
        }
        summary.actions += end.actions;
        summary.interrupts += end.interrupts;
    }
    summary.finished += 1;
    done.store(true, Ordering::Relaxed);
    let _ = serving.join();
    Ok(())
}

/// What a client saw by the end of the game.
struct ClientEnd<G: Game> {
    seat: G::Seat,
    view: Option<G::View>,
    outcome: Option<G::Outcome>,
    actions: u64,
    interrupts: u64,
}

fn run_client<G: NetGame>(
    addr: SocketAddr,
    offered: Offered<G>,
    plan: &NetPlan,
    net: &NetConfig,
    seed: u64,
) -> Result<ClientEnd<G>, Failure> {
    let (handle, disconnect) = client::join_with::<G>(addr, GAME_ID, net, |_| true)
        .map_err(|e| fail("a client could not join")(e.to_string()))?
        .ok_or_else(|| Failure("joining was cancelled".to_owned()))?;
    let mut rng = GameRng::seed_from_u64(seed);
    let seat = handle.seat();
    let mut end = ClientEnd {
        seat,
        view: None,
        outcome: None,
        actions: 0,
        interrupts: 0,
    };
    let mut last_seq = None;
    let mut my_turn = false;
    while let Ok(update) = handle.recv_timeout(ACT_AGAIN_AFTER) {
        match update {
            Some(Update::State {
                seq, view, status, ..
            }) => {
                if let Some(last) = last_seq.filter(|last| seq <= *last) {
                    return Err(Failure(format!(
                        "{seat:?} got state {seq} after state {last}"
                    )));
                }
                last_seq = Some(seq);
                end.view = Some(view);
                if status.outcome.is_some() {
                    end.outcome = status.outcome;
                    break;
                }
                my_turn = status.your_turn;
            }
            // The state moved on before the action arrived: pick again.
            Some(Update::Rejected { .. } | Update::Notice(_)) | None => {}
        }
        let Some(view) = end.view.as_ref().filter(|_| my_turn) else {
            continue;
        };
        thread::sleep(plan.max_think.mul_f64(rng.random_range(0.0..1.0)));
        if rng.random_range(0..100) < plan.interrupt_percent {
            disconnect.interrupt();
            end.interrupts += 1;
            continue;
        }
        if let Some(action) = offered(view).choose(&mut rng).cloned() {
            if handle.submit(action).is_err() {
                break;
            }
            end.actions += 1;
        }
    }
    Ok(end)
}
