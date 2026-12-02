//! Heartbeats and reconnection, with Tic-Tac-Toe as the game.

use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use tabletop_core::{LegalActions, Status};
use tabletop_net::client::JoinOptions;
use tabletop_net::host::{
    Departure, Guest, Hold, Rejoins, Returning, SeatHost, Substitute, gather_returning, host_seat,
};
use tabletop_net::{
    ClientMsg, Encoding, FrameReader, FrameWriter, NetConfig, PROTOCOL_VERSION, ServerMsg,
};
use tabletop_session::{
    Ask, Notice, SeatHandle, Session, SessionOptions, Update, spawn_session, spawn_session_with,
};
use tic_tac_toe::ai::ais;
use tic_tac_toe::{Cell, Config, Mark, Outcome, TicTacToe, WinBy};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GAME_ID: &str = "tic-tac-toe";

const fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// A host whose X seat is played remotely: returns the session and O's handle.
fn host(
    listener: &TcpListener,
    config: NetConfig,
) -> Result<(Session<TicTacToe>, SeatHandle<TicTacToe>), Box<dyn std::error::Error>> {
    let (stream, _) = listener.accept()?;
    let guest = Guest::<TicTacToe>::handshake(stream, GAME_ID)?;
    let (session, mut handles) = spawn_session::<TicTacToe>(Config::default(), 1)?;
    let o = handles.pop().ok_or("no O")?;
    let x = handles.pop().ok_or("no X")?;
    let control = session.control();
    let rejoins = Rejoins::new();
    drop(guest.start_with(x, &config, Some(&rejoins), move || control.leave(Mark::X))?);
    drop(tabletop_net::host::serve_rejoins(
        listener,
        GAME_ID,
        &rejoins,
        || false,
    )?);
    Ok((session, o))
}

fn outcome(
    session: Session<TicTacToe>,
) -> Result<Status<Mark, Outcome>, Box<dyn std::error::Error>> {
    Ok(session.join().ok_or("session panicked")?.run()?.status())
}

/// Wait up to `limit` for an update on `handle` matching `pred`.
fn wait_for(
    handle: &SeatHandle<TicTacToe>,
    limit: Duration,
    mut pred: impl FnMut(&Update<TicTacToe>) -> bool,
) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        match handle.recv_timeout(ms(50)) {
            Ok(Some(update)) if pred(&update) => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    false
}

fn has_mark(update: &Update<TicTacToe>, cell: Cell, mark: Mark) -> bool {
    matches!(update, Update::State { view, .. } if view.board.get(cell) == Some(Some(mark)))
}

#[test]
fn a_silent_client_is_dropped_after_three_missed_pings() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    // A client that completes the handshake and then never answers.
    let client = thread::spawn(move || -> Result<TcpStream, String> {
        let stream = TcpStream::connect(addr).map_err(|e| e.to_string())?;
        let mut writer = FrameWriter::new(stream.try_clone().map_err(|e| e.to_string())?);
        writer
            .write(&ClientMsg::<TicTacToe>::Hello {
                game: GAME_ID.to_owned(),
                version: PROTOCOL_VERSION,
                name: String::new(),
            })
            .map_err(|e| e.to_string())?;
        Ok(stream)
    });
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: None,
        ..NetConfig::DEFAULT
    };
    let started = Instant::now();
    let (session, _o) = host(&listener, config)?;
    let _silent = client.join().map_err(|_| "client panicked")??;
    assert_eq!(
        outcome(session)?,
        Status::Finished(Outcome::Winner(Mark::O, WinBy::Forfeit))
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "noticed quickly"
    );
    Ok(())
}

#[test]
fn a_client_notices_a_silent_host() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    // A host that welcomes the client, promises pings, and then says nothing.
    let host = thread::spawn(move || -> Result<TcpStream, String> {
        let (stream, _) = listener.accept().map_err(|e| e.to_string())?;
        let mut reader = FrameReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let mut writer = FrameWriter::new(stream.try_clone().map_err(|e| e.to_string())?);
        let _hello: ClientMsg<TicTacToe> = reader.read().map_err(|e| e.to_string())?;
        writer
            .write(&ServerMsg::<TicTacToe>::Welcome {
                seat: Mark::X,
                ticket: 7,
                heartbeat: Some(ms(100)),
            })
            .map_err(|e| e.to_string())?;
        Ok(stream)
    });
    let started = Instant::now();
    let remote = tabletop_net::client::connect::<TicTacToe>(addr, GAME_ID)?;
    let _host = host.join().map_err(|_| "host panicked")??;
    assert!(!wait_for(&remote, Duration::from_secs(3), |_| false));
    assert!(
        remote.try_recv().is_err(),
        "the handle reports the session as closed"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    Ok(())
}

#[test]
fn a_client_reconnects_to_its_seat_after_a_network_failure() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: Some(Duration::from_secs(5)),
        ..NetConfig::DEFAULT
    };
    let client = thread::spawn(move || {
        tabletop_net::client::join_with::<TicTacToe>(addr, GAME_ID, &config, |_| true)
    });
    let (session, o) = host(&listener, config)?;
    let (remote, disconnect) = client
        .join()
        .map_err(|_| "client panicked")??
        .ok_or("cancelled")?;

    remote.submit(Cell::new(1, 1))?;
    assert!(wait_for(&o, Duration::from_secs(2), |u| has_mark(
        u,
        Cell::new(1, 1),
        Mark::X
    )));

    // The connection drops; meanwhile O moves. The client comes back and sees O's move.
    disconnect.interrupt();
    o.submit(Cell::new(0, 0))?;
    assert!(
        wait_for(&remote, Duration::from_secs(4), |u| has_mark(
            u,
            Cell::new(0, 0),
            Mark::O
        )),
        "the reconnected client gets the current state"
    );
    remote.submit(Cell::new(2, 2))?;
    assert!(
        wait_for(&o, Duration::from_secs(2), |u| has_mark(
            u,
            Cell::new(2, 2),
            Mark::X
        )),
        "moves after reconnecting reach the host"
    );
    session.stop();
    assert_eq!(
        outcome(session)?,
        Status::Awaiting(vec![Mark::O]),
        "nobody forfeited"
    );
    Ok(())
}

#[test]
fn a_player_who_does_not_come_back_in_time_leaves() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let host_config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: Some(ms(300)),
        ..NetConfig::DEFAULT
    };
    // This client does not try to reconnect.
    let client = thread::spawn(move || tabletop_net::client::join::<TicTacToe>(addr, GAME_ID));
    let (session, _o) = host(&listener, host_config)?;
    let (remote, disconnect) = client.join().map_err(|_| "client panicked")??;
    disconnect.interrupt();
    assert_eq!(
        outcome(session)?,
        Status::Finished(Outcome::Winner(Mark::O, WinBy::Forfeit))
    );
    // The player is told why the game ended for them.
    while remote.recv().is_ok() {}
    let reason = disconnect.end_reason();
    assert!(
        reason
            .as_deref()
            .is_some_and(|reason| reason.contains("Lost the connection")),
        "{reason:?}"
    );
    Ok(())
}

#[test]
fn leaving_on_purpose_skips_the_grace_period() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: Some(Duration::from_secs(30)),
        ..NetConfig::DEFAULT
    };
    let client = thread::spawn(move || {
        tabletop_net::client::join_with::<TicTacToe>(addr, GAME_ID, &config, |_| true)
    });
    let (session, _o) = host(&listener, config)?;
    let (_remote, disconnect) = client
        .join()
        .map_err(|_| "client panicked")??
        .ok_or("cancelled")?;
    let started = Instant::now();
    disconnect.disconnect();
    assert_eq!(
        outcome(session)?,
        Status::Finished(Outcome::Winner(Mark::O, WinBy::Forfeit))
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "no 30-second wait"
    );
    Ok(())
}

#[test]
fn new_players_are_refused_once_the_game_started() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: Some(Duration::from_secs(5)),
        ..NetConfig::DEFAULT
    };
    let client = thread::spawn(move || tabletop_net::client::join::<TicTacToe>(addr, GAME_ID));
    let (session, _o) = host(&listener, config)?;
    let _first = client.join().map_err(|_| "client panicked")??;
    let late = tabletop_net::client::join::<TicTacToe>(addr, GAME_ID);
    assert!(matches!(late, Err(tabletop_net::NetError::Refused(_))));
    session.stop();
    Ok(())
}

#[test]
fn patched_updates_rebuild_the_full_state() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    // A raw client playing X, to see what travels on the wire.
    let client = thread::spawn(move || TcpStream::connect(addr));
    let config = NetConfig {
        heartbeat: None,
        reconnect: None,
        encoding: Encoding::Patch,
    };
    let stream = client.join().map_err(|_| "client panicked")??;
    let mut writer = FrameWriter::new(stream.try_clone()?);
    let mut reader = FrameReader::new(stream.try_clone()?);
    writer.write(&ClientMsg::<TicTacToe>::Hello {
        game: GAME_ID.to_owned(),
        version: PROTOCOL_VERSION,
        name: String::new(),
    })?;
    let (session, _o) = host(&listener, config)?;

    assert!(matches!(
        reader.read::<ServerMsg<TicTacToe>>()?,
        ServerMsg::Welcome { .. }
    ));
    let ServerMsg::Update(first) = reader.read::<ServerMsg<TicTacToe>>()? else {
        return Err("the first update must be full".into());
    };
    let mut base = serde_json::to_value(&first)?;

    writer.write(&ClientMsg::<TicTacToe>::Submit {
        action: Cell::new(1, 1),
        epoch: None,
    })?;
    let ServerMsg::Patch(patch) = reader.read::<ServerMsg<TicTacToe>>()? else {
        return Err("later updates must be patches".into());
    };
    tabletop_net::diff::apply(&mut base, patch)?;
    let rebuilt: Update<TicTacToe> = serde_json::from_value(base)?;
    assert!(has_mark(&rebuilt, Cell::new(1, 1), Mark::X));
    assert!(matches!(
        rebuilt,
        Update::State { seq: 2, ref status, .. } if status.awaiting == vec![Mark::O]
    ));
    session.stop();
    Ok(())
}

/// A raw connection: the stream, and a reader and writer on it.
type RawClient = (TcpStream, FrameReader<TcpStream>, FrameWriter<TcpStream>);

/// A raw client playing X: completes the handshake (as a new player, or rejoining with a
/// ticket) and returns its reader and writer.
fn raw_client(
    addr: std::net::SocketAddr,
    ticket: Option<u64>,
) -> Result<RawClient, Box<dyn std::error::Error>> {
    let stream = TcpStream::connect(addr)?;
    let reader = FrameReader::new(stream.try_clone()?);
    let mut writer = FrameWriter::new(stream.try_clone()?);
    let game = GAME_ID.to_owned();
    let version = PROTOCOL_VERSION;
    writer.write(&match ticket {
        None => ClientMsg::<TicTacToe>::Hello {
            game,
            version,
            name: String::new(),
        },
        Some(ticket) => ClientMsg::Rejoin {
            game,
            version,
            ticket,
        },
    })?;
    Ok((stream, reader, writer))
}

/// The next message that is not a ping.
fn next_message(
    reader: &mut FrameReader<TcpStream>,
) -> Result<ServerMsg<TicTacToe>, Box<dyn std::error::Error>> {
    loop {
        match reader.read::<ServerMsg<TicTacToe>>()? {
            ServerMsg::Ping => {}
            other => return Ok(other),
        }
    }
}

/// A connection that sends half a message and then nothing.
fn stalled(addr: std::net::SocketAddr) -> Result<TcpStream, Box<dyn std::error::Error>> {
    use std::io::Write as _;
    let mut stream = TcpStream::connect(addr)?;
    stream.write_all(&[0, 0])?;
    Ok(stream)
}

#[test]
fn a_player_back_after_the_game_ended_learns_how_it_ended() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: Some(Duration::from_secs(5)),
        ..NetConfig::DEFAULT
    };
    let client = thread::spawn(move || raw_client(addr, None).map_err(|e| e.to_string()));
    let (session, _o) = host(&listener, config)?;
    let (stream, mut reader, _writer) = client.join().map_err(|_| "client panicked")??;
    let ServerMsg::Welcome { ticket, .. } = next_message(&mut reader)? else {
        return Err("expected Welcome".into());
    };
    assert!(matches!(next_message(&mut reader)?, ServerMsg::Update(_)));

    // X's connection drops; while X is away, O leaves and the game ends.
    stream.shutdown(std::net::Shutdown::Both)?;
    drop((stream, reader));
    thread::sleep(ms(300));
    session.leave(Mark::O);
    assert_eq!(
        outcome(session)?,
        Status::Finished(Outcome::Winner(Mark::X, WinBy::Forfeit))
    );

    // A stalled connection does not keep X from coming back.
    let _stalled = stalled(addr)?;
    let (_stream, mut reader, _writer) = raw_client(addr, Some(ticket))?;
    assert!(matches!(
        next_message(&mut reader)?,
        ServerMsg::Welcome { ticket: t, .. } if t == ticket
    ));
    let last = next_message(&mut reader)?;
    assert!(
        matches!(
            &last,
            ServerMsg::Update(Update::State { status, .. })
                if status.outcome == Some(Outcome::Winner(Mark::X, WinBy::Forfeit))
        ),
        "{last:?}"
    );
    assert!(matches!(next_message(&mut reader)?, ServerMsg::Bye));
    Ok(())
}

#[test]
fn a_stalled_connection_does_not_hold_up_the_lobby() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let _stalled = stalled(addr)?;
    // The client's join only ends with the lobby (it is never given a seat); not awaited.
    drop(thread::spawn(move || {
        tabletop_net::client::join::<TicTacToe>(addr, GAME_ID)
    }));
    let started = Instant::now();
    let guests = tabletop_net::host::gather::<TicTacToe>(
        &listener,
        GAME_ID,
        1,
        &NetConfig::DEFAULT,
        || false,
        |_| {},
    )?
    .ok_or("lobby cancelled")?;
    assert_eq!(guests.len(), 1);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the lobby did not wait out the stalled handshake"
    );
    Ok(())
}

#[test]
fn a_reconnected_client_sees_no_state_twice() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: Some(Duration::from_secs(5)),
        ..NetConfig::DEFAULT
    };
    let client = thread::spawn(move || {
        tabletop_net::client::join_with::<TicTacToe>(addr, GAME_ID, &config, |_| true)
    });
    let (session, o) = host(&listener, config)?;
    let (remote, disconnect) = client
        .join()
        .map_err(|_| "client panicked")??
        .ok_or("cancelled")?;

    let mut seqs = Vec::new();
    let mut record = |update: &Update<TicTacToe>| {
        if let Update::State { seq, .. } = update {
            seqs.push(*seq);
        }
    };
    remote.submit(Cell::new(1, 1))?;
    assert!(wait_for(&remote, Duration::from_secs(2), |u| {
        record(u);
        has_mark(u, Cell::new(1, 1), Mark::X)
    }));
    // The host resends the state the client already has when it comes back.
    disconnect.interrupt();
    thread::sleep(ms(800));
    o.submit(Cell::new(0, 0))?;
    assert!(wait_for(&remote, Duration::from_secs(4), |u| {
        record(u);
        has_mark(u, Cell::new(0, 0), Mark::O)
    }));
    assert!(
        seqs.windows(2).all(|pair| pair.first() < pair.get(1)),
        "states arrive once each, in order: {seqs:?}"
    );
    session.stop();
    Ok(())
}

#[test]
fn pausing_reaches_remote_players_and_actions_carry_the_epoch() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: None,
        encoding: Encoding::Patch,
    };
    let client = thread::spawn(move || {
        tabletop_net::client::join_with::<TicTacToe>(addr, GAME_ID, &config, |_| true)
    });
    let (session, o) = host(&listener, config)?;
    let (remote, _disconnect) = client
        .join()
        .map_err(|_| "client panicked")??
        .ok_or("cancelled")?;
    assert!(matches!(remote.recv()?, Update::State { epoch: 0, .. }));

    let control = session.control();
    control.pause();
    assert!(matches!(remote.recv()?, Update::Notice(Notice::Paused)));
    assert!(matches!(remote.recv()?, Update::State { status, .. } if status.paused));
    remote.submit(Cell::new(1, 1))?;
    assert!(matches!(remote.recv()?, Update::Rejected { error } if error.contains("paused")));

    control.unpause();
    assert!(matches!(remote.recv()?, Update::Notice(Notice::Resumed)));
    assert!(matches!(
        remote.recv()?,
        Update::State { epoch: 1, status, .. } if !status.paused
    ));
    // The handle saw epoch 1, so its action is accepted.
    remote.submit(Cell::new(1, 1))?;
    assert!(wait_for(&o, Duration::from_secs(2), |u| has_mark(
        u,
        Cell::new(1, 1),
        Mark::X
    )));
    session.stop();
    Ok(())
}

#[test]
fn the_computer_takes_over_until_a_new_player_claims_the_seat() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: None,
        ..NetConfig::DEFAULT
    };
    let client = thread::spawn(move || tabletop_net::client::join::<TicTacToe>(addr, GAME_ID));
    let (stream, _) = listener.accept()?;
    let guest = Guest::<TicTacToe>::handshake(stream, GAME_ID)?;
    let (session, mut handles) = spawn_session::<TicTacToe>(Config::default(), 1)?;
    let o = handles.pop().ok_or("no O")?;
    let x = handles.pop().ok_or("no X")?;
    let ai = *ais().last().ok_or("no computer player")?;
    let rejoins = Rejoins::new();
    rejoins.keep_open();
    let host = SeatHost {
        config,
        rejoins: rejoins.clone(),
        control: session.control(),
        departure: Departure::TakeOver(Substitute { ai, delay: ms(0) }),
        on_change: None,
    };
    host_seat(guest, x, None, &host)?;
    let control = session.control();
    drop(tabletop_net::host::serve_rejoins(
        &listener,
        GAME_ID,
        &rejoins,
        move || !control.is_running(),
    )?);

    // X leaves before moving: the computer moves for X.
    let (_first, disconnect) = client.join().map_err(|_| "client panicked")??;
    disconnect.disconnect();
    let my_turn =
        |u: &Update<TicTacToe>| matches!(u, Update::State { status, .. } if status.your_turn);
    assert!(wait_for(&o, Duration::from_secs(3), my_turn), "X moved");

    // A new player takes X over from the computer.
    let (second, _keep) = tabletop_net::client::join::<TicTacToe>(addr, GAME_ID)?;
    assert_eq!(second.seat(), Mark::X);
    let mut free = None;
    assert!(
        wait_for(&o, Duration::from_secs(3), |u| match u {
            Update::State { status, view, .. } if status.your_turn => {
                free = view.legal_actions().first().copied();
                true
            }
            _ => false,
        }),
        "O to move"
    );
    o.submit(free.ok_or("no free cell")?)?;
    assert!(
        wait_for(&second, Duration::from_secs(3), my_turn),
        "the new player plays X"
    );
    session.stop();
    Ok(())
}

#[test]
fn players_of_a_saved_game_come_back_by_ticket_or_by_name() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let config = NetConfig {
        heartbeat: Some(ms(100)),
        reconnect: None,
        ..NetConfig::DEFAULT
    };
    let expected = [
        Returning {
            ticket: 42,
            name: "Ann".to_owned(),
            by_name: false,
        },
        // Saved without a ticket.
        Returning {
            ticket: 7,
            name: "Bob".to_owned(),
            by_name: true,
        },
    ];
    let host = thread::spawn(move || {
        gather_returning::<TicTacToe>(
            &listener,
            GAME_ID,
            &expected,
            &config,
            || Hold::Wait,
            |_| {},
        )
    });
    let join = |name: &str, ticket: Option<u64>| {
        let options = JoinOptions {
            name: name.to_owned(),
            ticket,
        };
        thread::spawn(move || {
            tabletop_net::client::join_as::<TicTacToe>(addr, GAME_ID, &options, &config, |_| true)
        })
    };
    // A stranger is turned away.
    let stranger = join("Eve", None).join().map_err(|_| "client panicked")?;
    assert!(matches!(stranger, Err(tabletop_net::NetError::Refused(_))));
    // Ann has a ticket: her name alone is not enough.
    let impostor = join("Ann", None).join().map_err(|_| "client panicked")?;
    assert!(matches!(impostor, Err(tabletop_net::NetError::Refused(_))));
    // Ann has her ticket (and no name); Bob only his name, in other letters.
    let ann = join("", Some(42));
    thread::sleep(ms(200));
    let bob = join("bob", None);

    let back = host
        .join()
        .map_err(|_| "host panicked")??
        .ok_or("cancelled")?;
    let (session, mut handles) = spawn_session::<TicTacToe>(Config::default(), 1)?;
    let o = handles.pop().ok_or("no O")?;
    let x = handles.pop().ok_or("no X")?;
    let mut back = back.into_iter();
    let (Some(Some(first)), Some(Some(second))) = (back.next(), back.next()) else {
        return Err("someone is missing".into());
    };
    assert_eq!(second.name(), "bob");
    drop(first.start_with_ticket(x, 42, &config, None, || {})?);
    drop(second.start_with_ticket(o, 7, &config, None, || {})?);
    let (ann_seat, ann_link) = ann
        .join()
        .map_err(|_| "client panicked")??
        .ok_or("cancelled")?;
    let (bob_seat, bob_link) = bob
        .join()
        .map_err(|_| "client panicked")??
        .ok_or("cancelled")?;
    assert_eq!((ann_seat.seat(), ann_link.ticket()), (Mark::X, 42));
    assert_eq!((bob_seat.seat(), bob_link.ticket()), (Mark::O, 7));
    session.stop();
    Ok(())
}

#[test]
fn a_saved_game_can_start_without_its_missing_players() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let expected = [Returning {
        ticket: 1,
        name: String::new(),
        by_name: false,
    }];
    let back = gather_returning::<TicTacToe>(
        &listener,
        GAME_ID,
        &expected,
        &NetConfig::DEFAULT,
        || Hold::Start,
        |_| {},
    )?
    .ok_or("cancelled")?;
    assert!(back.iter().all(Option::is_none));
    Ok(())
}

#[test]
fn a_stale_ticket_joins_as_a_new_player() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let client = thread::spawn(move || {
        let options = JoinOptions {
            name: "Ann".to_owned(),
            ticket: Some(99),
        };
        tabletop_net::client::join_as::<TicTacToe>(
            addr,
            GAME_ID,
            &options,
            &NetConfig::DEFAULT,
            |_| true,
        )
    });
    let guests = tabletop_net::host::gather::<TicTacToe>(
        &listener,
        GAME_ID,
        1,
        &NetConfig::DEFAULT,
        || false,
        |_| {},
    )?
    .ok_or("cancelled")?;
    let guest = guests.into_iter().next().ok_or("nobody joined")?;
    assert_eq!(guest.name(), "Ann");
    let (session, mut handles) = spawn_session::<TicTacToe>(Config::default(), 1)?;
    let x = handles.remove(0);
    drop(guest.start(x, || {})?);
    let (seat, _link) = client
        .join()
        .map_err(|_| "client panicked")??
        .ok_or("cancelled")?;
    assert_eq!(seat.seat(), Mark::X);
    session.stop();
    Ok(())
}

#[test]
fn a_remote_player_takes_a_move_back_when_the_host_agrees() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let client = thread::spawn(move || tabletop_net::client::join::<TicTacToe>(addr, GAME_ID));
    let (stream, _) = listener.accept()?;
    let guest = Guest::<TicTacToe>::handshake(stream, GAME_ID)?;
    let options = SessionOptions {
        takebacks: true,
        ..SessionOptions::default()
    };
    let (session, mut handles) = spawn_session_with::<TicTacToe>(Config::default(), 1, options)?;
    let o = handles.pop().ok_or("no O")?;
    let x = handles.pop().ok_or("no X")?;
    drop(guest.start(x, || {})?);
    let (remote, _link) = client.join().map_err(|_| "client panicked")??;

    let corner = Cell::new(0, 0);
    assert!(wait_for(&remote, Duration::from_secs(3), |u| matches!(
        u,
        Update::State { status, .. } if status.your_turn
    )));
    remote.submit(corner)?;
    assert!(wait_for(&o, Duration::from_secs(3), |u| has_mark(
        u,
        corner,
        Mark::X
    )));

    remote.propose(Ask::Undo)?;
    let mut request = None;
    assert!(wait_for(&o, Duration::from_secs(3), |u| match u {
        Update::Notice(Notice::Proposed { id, .. }) => {
            request = Some(*id);
            true
        }
        _ => false,
    }));
    o.answer(request.ok_or("no request")?, true)?;
    assert!(wait_for(&remote, Duration::from_secs(3), |u| matches!(
        u,
        Update::Notice(Notice::Undone)
    )));
    assert!(wait_for(&remote, Duration::from_secs(3), |u| matches!(
        u,
        Update::State { view, status, .. }
            if status.your_turn && view.board.get(corner) == Some(None)
    )));
    session.stop();
    Ok(())
}
