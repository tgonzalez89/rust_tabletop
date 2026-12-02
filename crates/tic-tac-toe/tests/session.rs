//! End-to-end tests of the threaded session and the network layer with AI players.

use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use tabletop_core::Status;
use tabletop_session::{RandomStrategy, SeatHandle, Update, spawn_ai, spawn_session};
use tic_tac_toe::ai::HardStrategy;
use tic_tac_toe::{ClockConfig, Config, Mark, Outcome, TicTacToe, WinBy};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GAME_ID: &str = "tic-tac-toe";

fn split(mut handles: Vec<SeatHandle<TicTacToe>>) -> Result<[SeatHandle<TicTacToe>; 2], String> {
    let o = handles.pop().ok_or("missing O handle")?;
    let x = handles.pop().ok_or("missing X handle")?;
    Ok([x, o])
}

#[test]
fn hard_ai_against_itself_draws() -> TestResult {
    let (session, handles) = spawn_session::<TicTacToe>(Config::default(), 1)?;
    let [x, o] = split(handles)?;
    let ax = spawn_ai(x, HardStrategy, Duration::ZERO);
    let ao = spawn_ai(o, HardStrategy, Duration::ZERO);
    let replay = session.join().ok_or("session panicked")?;
    ax.join().map_err(|_| "AI panicked")?;
    ao.join().map_err(|_| "AI panicked")?;

    let engine = replay.run()?;
    assert_eq!(engine.status(), Status::Finished(Outcome::Draw));
    Ok(())
}

#[test]
fn hard_ai_never_loses_to_random_play() -> TestResult {
    for seed in 0..20 {
        let (session, handles) = spawn_session::<TicTacToe>(Config::default(), seed)?;
        let [x, o] = split(handles)?;
        let ax = spawn_ai(x, RandomStrategy::new(seed), Duration::ZERO);
        let ao = spawn_ai(o, HardStrategy, Duration::ZERO);
        let engine = session.join().ok_or("session panicked")?.run()?;
        ax.join().map_err(|_| "AI panicked")?;
        ao.join().map_err(|_| "AI panicked")?;
        assert_ne!(
            engine.status().outcome().and_then(|o| o.winner()),
            Some(Mark::X),
            "seed {seed}"
        );
    }
    Ok(())
}

#[test]
fn rejected_actions_are_reported_to_the_sender_only() -> TestResult {
    let (_session, handles) = spawn_session::<TicTacToe>(Config::default(), 3)?;
    let [x, o] = split(handles)?;
    // Initial state for both.
    assert!(matches!(x.recv()?, Update::State { .. }));
    assert!(matches!(o.recv()?, Update::State { .. }));

    o.submit(tic_tac_toe::Cell::new(0, 0))?;
    assert!(matches!(o.recv()?, Update::Rejected { .. }));
    assert!(
        x.recv_timeout(Duration::from_millis(100))?.is_none(),
        "X must not hear about O's rejection"
    );
    Ok(())
}

#[test]
fn network_game_matches_the_hosts_result() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;

    let (session, handles) = spawn_session::<TicTacToe>(Config::default(), 11)?;
    let [x, o] = split(handles)?;

    // Host lends seat O to the remote client.
    let host = thread::spawn(move || tabletop_net::host::serve_seat(&listener, o, GAME_ID, || {}));
    let remote = tabletop_net::client::connect::<TicTacToe>(addr, GAME_ID)?;
    assert_eq!(remote.seat(), Mark::O);
    let relay = host.join().map_err(|_| "host panicked")??;

    // The client side is driven by an AI that only sees its network handle; it reports what it saw.
    let (observer_tx, observer_rx) = std::sync::mpsc::channel();
    let client = thread::spawn(move || {
        let (seat, updates, actions) = remote.into_parts();
        let (tee_tx, tee_rx) = std::sync::mpsc::channel();
        let tee = thread::spawn(move || {
            let mut last = None;
            while let Ok(update) = updates.recv() {
                if let Update::State { status, .. } = &update {
                    last = status.outcome.or(last);
                }
                if tee_tx.send(update).is_err() {
                    break;
                }
            }
            let _ = observer_tx.send(last);
        });
        let ai = spawn_ai(
            SeatHandle::new(seat, tee_rx, actions),
            RandomStrategy::new(5),
            Duration::ZERO,
        );
        let _ = ai.join();
        let _ = tee.join();
    });
    let local = spawn_ai(x, HardStrategy, Duration::ZERO);

    let host_result = session.join().ok_or("session panicked")?.run()?.status();
    local.join().map_err(|_| "AI panicked")?;
    relay.join().map_err(|_| "relay panicked")?;
    client.join().map_err(|_| "client panicked")?;

    let client_saw = observer_rx.recv()?;
    assert_eq!(
        Status::Finished(client_saw.ok_or("client saw no outcome")?),
        host_result
    );
    Ok(())
}

#[test]
fn host_refuses_the_wrong_game() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let (_session, handles) = spawn_session::<TicTacToe>(Config::default(), 0)?;
    let [_x, o] = split(handles)?;
    let host = thread::spawn(move || {
        tabletop_net::host::serve_seat(&listener, o, GAME_ID, || {}).is_err()
    });
    let result = tabletop_net::client::connect::<TicTacToe>(addr, "chess");
    assert!(matches!(result, Err(tabletop_net::NetError::Refused(_))));
    assert!(host.join().map_err(|_| "host panicked")?);
    Ok(())
}

/// Wait until `handle` reports the session as closed, failing after a few seconds.
fn wait_until_closed(handle: &SeatHandle<TicTacToe>) -> TestResult {
    for _ in 0..100 {
        if handle.recv_timeout(Duration::from_millis(50)).is_err() {
            return Ok(());
        }
    }
    Err("the session did not close".into())
}

#[test]
fn stop_ends_a_game_while_an_ai_still_holds_a_seat() -> TestResult {
    let (session, handles) = spawn_session::<TicTacToe>(Config::default(), 5)?;
    let [x, o] = split(handles)?;
    // O never moves, so without `stop` the AI on X would wait forever.
    let ai = spawn_ai(x, HardStrategy, Duration::ZERO);
    session.stop();
    wait_until_closed(&o)?;
    ai.join().map_err(|_| "AI panicked")?;
    session.join().ok_or("session panicked")?;
    Ok(())
}

#[test]
fn disconnect_closes_both_sides() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let (session, handles) = spawn_session::<TicTacToe>(Config::default(), 6)?;
    let [x, o] = split(handles)?;
    let control = session.control();
    let host = thread::spawn(move || {
        tabletop_net::host::serve_seat(&listener, x, GAME_ID, move || control.leave(Mark::X))
    });
    let (remote, disconnect) = tabletop_net::client::join::<TicTacToe>(addr, GAME_ID)?;
    host.join().map_err(|_| "host panicked")??;
    disconnect.disconnect();
    wait_until_closed(&remote)?;
    // The host's own seat notices that the opponent left, and wins by forfeit.
    wait_until_closed(&o)?;
    let engine = session.join().ok_or("session panicked")?.run()?;
    assert_eq!(
        engine.status(),
        Status::Finished(Outcome::Winner(Mark::O, WinBy::Forfeit))
    );
    Ok(())
}

#[test]
fn accept_until_gives_up_when_cancelled() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut polls = 0;
    let accepted = tabletop_net::host::accept_until(&listener, || {
        polls += 1;
        polls > 2
    })?;
    assert!(accepted.is_none());
    Ok(())
}

#[test]
fn a_long_pause_does_not_drop_the_connection() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let (session, handles) = spawn_session::<TicTacToe>(Config::default(), 7)?;
    let [x, o] = split(handles)?;
    let control = session.control();
    let host = thread::spawn(move || {
        tabletop_net::host::serve_seat(&listener, x, GAME_ID, move || control.leave(Mark::X))
    });
    let remote = tabletop_net::client::connect::<TicTacToe>(addr, GAME_ID)?;
    host.join().map_err(|_| "host panicked")??;

    // Longer than the handshake timeout: a slow player must not lose the connection.
    thread::sleep(Duration::from_secs(11));
    remote.submit(tic_tac_toe::Cell::new(1, 1))?;
    let moved = (0..100).any(|_| {
        matches!(
            o.recv_timeout(Duration::from_millis(50)),
            Ok(Some(Update::State { view, .. })) if view.board.get(tic_tac_toe::Cell::new(1, 1)) == Some(Some(Mark::X))
        )
    });
    assert!(moved, "the move after the pause never reached the host");
    Ok(())
}

#[test]
fn the_session_flags_a_player_who_never_moves() -> TestResult {
    let config = Config {
        clock: Some(ClockConfig {
            initial: Duration::from_millis(200),
            increment: Duration::ZERO,
        }),
        ..Config::default()
    };
    let (session, handles) = spawn_session::<TicTacToe>(config, 8)?;
    let [x, o] = split(handles)?;
    // Nobody moves: the session must end the game by itself when X's time is up.
    wait_until_closed(&x)?;
    wait_until_closed(&o)?;
    let engine = session.join().ok_or("session panicked")?.run()?;
    assert_eq!(
        engine.status(),
        Status::Finished(Outcome::Winner(Mark::O, WinBy::Time))
    );
    Ok(())
}
