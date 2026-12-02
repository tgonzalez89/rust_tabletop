//! End-to-end tests: engine replays, threaded sessions with AI players, and the network lobby.

use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use counterplay::ai::SimpleStrategy;
use counterplay::{Config, Counterplay, Player, WinBy};
use tabletop_core::{Engine, Status};
use tabletop_net::client::Lobby;
use tabletop_net::{Encoding, NetConfig};
use tabletop_session::{SeatHandle, SeatStatus, Strategy, Update, spawn_ai, spawn_session};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GAME_ID: &str = "counterplay";

fn config(players: u8) -> Config {
    Config {
        players,
        hand_size: 5,
        turn_time: Some(Duration::from_secs(30)),
        response_time: Some(Duration::from_secs(2)),
    }
}

/// Play a whole game on the engine with simulated time: every seat uses `SimpleStrategy`,
/// and every fifth decision a seat "sleeps" so a timer fires instead.
fn simulated_game(
    players: u8,
    seed: u64,
) -> Result<Engine<Counterplay>, Box<dyn std::error::Error>> {
    let (mut engine, _) = Engine::<Counterplay>::new(config(players), seed)?;
    let mut now = Duration::ZERO;
    for step in 0_u32..10_000 {
        let Status::Awaiting(seats) = engine.status() else {
            return Ok(engine);
        };
        now += Duration::from_millis(700);
        if step % 5 == 4 {
            // Nobody answers: jump to the deadline.
            if let Some(deadline) = engine.deadline() {
                now = now.max(deadline);
            }
            engine.advance(now);
            continue;
        }
        engine.advance(now);
        for seat in seats {
            let view = engine.view(seat);
            let status = SeatStatus::new(seat, engine.status(), engine.deadline());
            if !status.your_turn {
                continue;
            }
            if let Some(action) = SimpleStrategy.choose(&view, &status) {
                engine.submit(seat, action, now)?;
            }
        }
    }
    Err("the game did not finish".into())
}

#[test]
fn games_finish_for_every_table_size_and_replay_exactly() -> TestResult {
    for players in 2..=5 {
        for seed in 0..10 {
            let engine = simulated_game(players, seed)?;
            assert!(engine.is_finished(), "{players} players, seed {seed}");
            let rebuilt = engine.replay().run()?;
            assert_eq!(
                rebuilt.state(),
                engine.state(),
                "{players} players, seed {seed}"
            );
        }
    }
    Ok(())
}

#[test]
fn every_action_the_tree_offers_is_accepted() -> TestResult {
    use tabletop_core::LegalActions;
    for seed in 0..5 {
        let (mut engine, _) = Engine::<Counterplay>::new(config(4), seed)?;
        let mut now = Duration::ZERO;
        for _ in 0..2_000 {
            let Status::Awaiting(seats) = engine.status() else {
                break;
            };
            now += Duration::from_millis(100);
            for &seat in &seats {
                for action in engine.view(seat).legal_actions() {
                    let mut probe = engine.clone();
                    probe
                        .submit(seat, action, now)
                        .map_err(|e| format!("{action}: {e}"))?;
                }
            }
            let seat = *seats.first().ok_or("nobody to act")?;
            let view = engine.view(seat);
            let status = SeatStatus::new(seat, engine.status(), engine.deadline());
            if let Some(action) = SimpleStrategy.choose(&view, &status) {
                engine.submit(seat, action, now)?;
            }
        }
    }
    Ok(())
}

#[test]
fn ai_players_finish_a_threaded_game() -> TestResult {
    for seed in 0..5 {
        let (session, handles) = spawn_session::<Counterplay>(config(4), seed)?;
        let ais: Vec<_> = handles
            .into_iter()
            .map(|h| spawn_ai(h, SimpleStrategy, Duration::ZERO))
            .collect();
        let replay = session.join().ok_or("session panicked")?;
        for ai in ais {
            ai.join().map_err(|_| "AI panicked")?;
        }
        assert!(replay.run()?.is_finished(), "seed {seed}");
    }
    Ok(())
}

#[test]
fn the_session_runs_turn_timers_by_itself() -> TestResult {
    let config = Config {
        players: 2,
        hand_size: 5,
        turn_time: Some(Duration::from_millis(100)),
        response_time: None,
    };
    let (session, handles) = spawn_session::<Counterplay>(config, 3)?;
    let watcher = handles.into_iter().next().ok_or("no seat")?;
    // Nobody acts: each turn times out and the player draws.
    let mut hand_sizes = Vec::new();
    for _ in 0..40 {
        if let Some(Update::State { view, .. }) = watcher.recv_timeout(Duration::from_millis(50))? {
            hand_sizes = view.table.iter().map(|(_, n)| *n).collect();
            if hand_sizes.iter().all(|n| *n >= 6) {
                break;
            }
        }
    }
    assert_eq!(hand_sizes, vec![6, 6], "both players drew after timing out");
    session.stop();
    Ok(())
}

/// Wait until `handle` reports the session as closed; returns the last outcome seen.
fn last_outcome(handle: &SeatHandle<Counterplay>) -> Option<counterplay::Outcome> {
    let mut outcome = None;
    for _ in 0..200 {
        match handle.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(Update::State { status, .. })) => outcome = status.outcome.or(outcome),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    outcome
}

#[test]
fn three_clients_gather_in_a_lobby_and_play() -> TestResult {
    lobby_game(NetConfig::DEFAULT)
}

#[test]
fn a_lobby_game_with_patched_updates_matches_the_host() -> TestResult {
    lobby_game(NetConfig {
        encoding: Encoding::Patch,
        ..NetConfig::DEFAULT
    })
}

fn lobby_game(net: NetConfig) -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;

    // Three remote players connect; each records the lobby progress it saw, then plays.
    let (seen_tx, seen_rx) = mpsc::channel();
    let clients: Vec<_> = (0..3)
        .map(|_| {
            let seen_tx = seen_tx.clone();
            thread::spawn(move || -> Result<Option<counterplay::Outcome>, String> {
                let mut lobby: Vec<Lobby> = Vec::new();
                let (handle, _disconnect) = tabletop_net::client::join_with::<Counterplay>(
                    addr,
                    GAME_ID,
                    &NetConfig::DEFAULT,
                    |progress| {
                        lobby.extend(progress);
                        true
                    },
                )
                .map_err(|e| e.to_string())?
                .ok_or("cancelled")?;
                let _ = seen_tx.send((handle.seat(), lobby));
                let (seat, updates, actions) = handle.into_parts();
                let (tee_tx, tee_rx) = mpsc::channel();
                let (outcome_tx, outcome_rx) = mpsc::channel();
                let tee = thread::spawn(move || {
                    let mut outcome = None;
                    while let Ok(update) = updates.recv() {
                        if let Update::State { status, .. } = &update {
                            outcome = status.outcome.or(outcome);
                        }
                        if tee_tx.send(update).is_err() {
                            break;
                        }
                    }
                    let _ = outcome_tx.send(outcome);
                });
                let ai = spawn_ai(
                    SeatHandle::new(seat, tee_rx, actions),
                    SimpleStrategy,
                    Duration::ZERO,
                );
                let _ = ai.join();
                let _ = tee.join();
                outcome_rx.recv().map_err(|e| e.to_string())
            })
        })
        .collect();
    drop(seen_tx);

    let mut joins = Vec::new();
    let guests = tabletop_net::host::gather::<Counterplay>(
        &listener,
        GAME_ID,
        3,
        &net,
        || false,
        |n| joins.push(n),
    )?
    .ok_or("lobby cancelled")?;
    assert_eq!(joins, vec![1, 2, 3]);

    let (session, mut handles) = spawn_session::<Counterplay>(config(4), 21)?;
    let host_seat = handles.remove(0);
    let control = session.control();
    let mut relays = Vec::new();
    for (guest, handle) in guests.into_iter().zip(handles) {
        let control = control.clone();
        let seat = handle.seat();
        relays.push(guest.start_with(handle, &net, None, move || control.leave(seat))?);
    }
    drop(control);
    let host_ai = spawn_ai(host_seat, SimpleStrategy, Duration::ZERO);

    let host_result = session.join().ok_or("session panicked")?.run()?.status();
    host_ai.join().map_err(|_| "AI panicked")?;
    for relay in relays {
        relay.join().map_err(|_| "relay panicked")?;
    }

    let mut seats = Vec::new();
    for (seat, lobby) in seen_rx {
        seats.push(seat);
        let last = lobby.last().ok_or("no lobby progress")?;
        assert_eq!(
            *last,
            Lobby {
                joined: 3,
                needed: 3
            },
            "{seat}"
        );
    }
    seats.sort();
    assert_eq!(seats, vec![Player(1), Player(2), Player(3)]);
    for client in clients {
        let outcome = client.join().map_err(|_| "client panicked")??;
        assert_eq!(Status::Finished(outcome.ok_or("no outcome")?), host_result);
    }
    Ok(())
}

#[test]
fn a_disconnect_leaves_the_last_player_standing() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let client = thread::spawn(move || tabletop_net::client::join::<Counterplay>(addr, GAME_ID));
    let guests = tabletop_net::host::gather::<Counterplay>(
        &listener,
        GAME_ID,
        1,
        &NetConfig::DEFAULT,
        || false,
        |_| {},
    )?
    .ok_or("lobby cancelled")?;

    let (session, mut handles) = spawn_session::<Counterplay>(config(2), 4)?;
    let mine = handles.remove(0);
    let theirs = handles.remove(0);
    let control = session.control();
    let seat = theirs.seat();
    let mut guests = guests.into_iter();
    let guest = guests.next().ok_or("no guest")?;
    drop(guest.start(theirs, move || control.leave(seat))?);

    let (_remote, disconnect) = client.join().map_err(|_| "client panicked")??;
    disconnect.disconnect();
    let outcome = last_outcome(&mine).ok_or("no outcome")?;
    assert_eq!(outcome.winner, mine.seat());
    assert_eq!(outcome.by, WinBy::LastStanding);
    Ok(())
}

#[test]
fn a_quiet_remote_player_is_kept_while_updates_flow() -> TestResult {
    // Updates reach the remote seat more often than the host pings; the client only speaks
    // when pinged, so pings must go out regardless of other traffic.
    let net = NetConfig {
        heartbeat: Some(Duration::from_millis(100)),
        ..NetConfig::DEFAULT
    };
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let client = thread::spawn(move || tabletop_net::client::join::<Counterplay>(addr, GAME_ID));
    let guests =
        tabletop_net::host::gather::<Counterplay>(&listener, GAME_ID, 1, &net, || false, |_| {})?
            .ok_or("lobby cancelled")?;

    let (session, mut handles) = spawn_session::<Counterplay>(
        Config {
            players: 3,
            hand_size: 10,
            turn_time: Some(Duration::from_millis(50)),
            response_time: Some(Duration::from_millis(30)),
        },
        5,
    )?;
    let theirs = handles.remove(0);
    let seat = theirs.seat();
    let control = session.control();
    let guest = guests.into_iter().next().ok_or("no guest")?;
    drop(guest.start_with(theirs, &net, None, move || control.leave(seat))?);
    for handle in handles {
        drop(spawn_ai(handle, SimpleStrategy, Duration::from_millis(20)));
    }

    // The remote player never acts (its turns time out) and just watches for a while.
    let (remote, _disconnect) = client.join().map_err(|_| "client panicked")??;
    let started = std::time::Instant::now();
    let mut updates = 0;
    while started.elapsed() < Duration::from_secs(1) {
        match remote.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(Update::State { events, status, .. })) => {
                updates += 1;
                assert!(
                    !events.contains(&counterplay::Event::Left(seat)),
                    "the quiet player was dropped"
                );
                if status.is_over() {
                    break;
                }
            }
            Ok(_) => {}
            Err(_) => return Err("the connection closed".into()),
        }
    }
    assert!(updates > 10, "updates flowed: {updates}");
    session.stop();
    Ok(())
}
