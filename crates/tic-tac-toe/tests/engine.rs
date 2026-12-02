//! Contract tests for `tabletop_core::Engine`, using Tic-Tac-Toe as the game.

use std::time::Duration;

use tabletop_core::{Engine, EngineError, Status};
use tic_tac_toe::{Cell, ClockConfig, Config, Event, Mark, MoveError, Outcome, TicTacToe, WinBy};

const T0: Duration = Duration::ZERO;

const fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn new_engine() -> Result<Engine<TicTacToe>, MoveError> {
    Engine::new(Config::default(), 7).map(|(engine, _)| engine)
}

#[test]
fn starts_with_x_to_move() -> TestResult {
    let engine = new_engine()?;
    assert_eq!(engine.status(), Status::Awaiting(vec![Mark::X]));
    Ok(())
}

#[test]
fn rejects_moves_out_of_turn() -> TestResult {
    let mut engine = new_engine()?;
    assert_eq!(
        engine.submit(Mark::O, Cell::new(0, 0), T0),
        Err(EngineError::NotAwaiting)
    );
    Ok(())
}

#[test]
fn rejected_moves_leave_state_and_replay_untouched() -> TestResult {
    let mut engine = new_engine()?;
    engine.submit(Mark::X, Cell::new(1, 1), T0)?;
    let before = engine.state().clone();

    assert_eq!(
        engine.submit(Mark::O, Cell::new(1, 1), T0),
        Err(EngineError::Rules(MoveError::Occupied))
    );
    assert_eq!(
        engine.submit(Mark::O, Cell::new(3, 0), T0),
        Err(EngineError::Rules(MoveError::OutOfBounds))
    );

    assert_eq!(*engine.state(), before);
    assert_eq!(engine.replay().steps().len(), 1);
    assert_eq!(engine.status(), Status::Awaiting(vec![Mark::O]));
    Ok(())
}

#[test]
fn detects_a_win_and_then_refuses_moves() -> TestResult {
    let mut engine = new_engine()?;
    for (mark, cell) in [
        (Mark::X, Cell::new(0, 0)),
        (Mark::O, Cell::new(1, 0)),
        (Mark::X, Cell::new(0, 1)),
        (Mark::O, Cell::new(1, 1)),
        (Mark::X, Cell::new(0, 2)),
    ] {
        engine.submit(mark, cell, T0)?;
    }
    assert_eq!(
        engine.status(),
        Status::Finished(Outcome::Winner(Mark::X, WinBy::Line))
    );
    assert_eq!(
        engine.submit(Mark::O, Cell::new(2, 2), T0),
        Err(EngineError::GameOver)
    );
    Ok(())
}

#[test]
fn replay_rebuilds_the_same_state() -> TestResult {
    let mut engine = new_engine()?;
    for (mark, cell) in [
        (Mark::X, Cell::new(2, 2)),
        (Mark::O, Cell::new(0, 0)),
        (Mark::X, Cell::new(1, 2)),
    ] {
        engine.submit(mark, cell, T0)?;
    }
    let rebuilt = engine.replay().run()?;
    assert_eq!(rebuilt.state(), engine.state());
    Ok(())
}

#[test]
fn views_only_list_moves_for_the_seat_to_move() -> TestResult {
    use tabletop_core::LegalActions;
    let engine = new_engine()?;
    assert_eq!(engine.view(Mark::X).legal_actions().len(), 9);
    assert_eq!(engine.view(Mark::O).legal_actions(), Vec::new());
    Ok(())
}

fn timed_engine() -> Result<Engine<TicTacToe>, MoveError> {
    let config = Config {
        clock: Some(ClockConfig {
            initial: secs(10),
            increment: secs(2),
        }),
        ..Config::default()
    };
    Engine::new(config, 7).map(|(engine, _)| engine)
}

#[test]
fn the_clock_counts_down_for_the_seat_to_move_only() -> TestResult {
    let mut engine = timed_engine()?;
    assert_eq!(engine.deadline(), Some(secs(10)));
    // X thinks for 4 s, gets 2 s back; now O's clock runs.
    engine.submit(Mark::X, Cell::new(1, 1), secs(4))?;
    let clock = engine.state().clock().ok_or("no clock")?;
    assert_eq!(clock.remaining(Mark::X, secs(4)), secs(8));
    assert_eq!(clock.remaining(Mark::O, secs(7)), secs(7));
    assert_eq!(engine.deadline(), Some(secs(14)));
    Ok(())
}

#[test]
fn running_out_of_time_loses() -> TestResult {
    let mut engine = timed_engine()?;
    engine.submit(Mark::X, Cell::new(1, 1), secs(1))?;
    assert!(engine.advance(secs(5)).is_empty(), "nothing is due yet");
    let events = engine.advance(secs(20));
    assert!(events.iter().any(|e| e.event == Event::Flagged(Mark::O)));
    assert_eq!(
        engine.status(),
        Status::Finished(Outcome::Winner(Mark::X, WinBy::Time))
    );
    assert_eq!(engine.deadline(), None);
    // The timeout is part of the record.
    let rebuilt = engine.replay().run()?;
    assert_eq!(rebuilt.status(), engine.status());
    Ok(())
}

#[test]
fn a_move_after_the_flag_falls_loses_on_time() -> TestResult {
    let mut engine = timed_engine()?;
    // No `advance` call: the late move itself is judged.
    engine.submit(Mark::X, Cell::new(1, 1), secs(11))?;
    assert_eq!(
        engine.status(),
        Status::Finished(Outcome::Winner(Mark::O, WinBy::Time))
    );
    assert_eq!(engine.state().board().get(Cell::new(1, 1)), Some(None));
    Ok(())
}

#[test]
fn leaving_forfeits_and_is_replayed() -> TestResult {
    let mut engine = new_engine()?;
    engine.submit(Mark::X, Cell::new(0, 0), T0)?;
    let events = engine.leave(Mark::X, secs(3));
    assert!(events.iter().any(|e| e.event == Event::Left(Mark::X)));
    assert_eq!(
        engine.status(),
        Status::Finished(Outcome::Winner(Mark::O, WinBy::Forfeit))
    );
    assert!(
        engine.leave(Mark::X, secs(4)).is_empty(),
        "leaving twice does nothing"
    );
    let rebuilt = engine.replay().run()?;
    assert_eq!(rebuilt.state(), engine.state());
    Ok(())
}
