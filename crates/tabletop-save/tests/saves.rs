//! Saving, listing, loading and resuming games.

use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tabletop_core::{Ctx, Engine, Events, Game, Setup, Status};
use tabletop_save::{
    Controller, GameId, SaveDir, SaveError, SaveFile, SeatRecord, Slot, autosaver,
};
use tabletop_session::{SessionOptions, Update, resume_session, spawn_session, spawn_session_with};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PILE: GameId = GameId {
    id: "pile",
    rules_version: 1,
};

/// Two players take 1 or 2 from a pile of 7; whoever takes the last one wins.
#[derive(Debug, Clone)]
struct Pile {
    left: u32,
    turn: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PileView {
    left: u32,
    turn: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TakeOneOrTwo;

impl fmt::Display for TakeOneOrTwo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("take 1 or 2")
    }
}

impl std::error::Error for TakeOneOrTwo {}

impl Game for Pile {
    type Seat = u8;
    type Config = ();
    type Action = u32;
    type Event = ();
    type View = PileView;
    type Outcome = u8;
    type Error = TakeOneOrTwo;

    fn seats((): &()) -> Result<Vec<u8>, TakeOneOrTwo> {
        Ok(vec![0, 1])
    }

    fn new((): &(), _ctx: &mut Ctx<'_>) -> Result<Setup<Self>, TakeOneOrTwo> {
        Ok(Setup::quiet(Self { left: 7, turn: 0 }))
    }

    fn status(&self) -> Status<u8, u8> {
        if self.left == 0 {
            Status::Finished(1 - self.turn)
        } else {
            Status::Awaiting(vec![self.turn])
        }
    }

    fn apply(
        &mut self,
        _seat: u8,
        take: u32,
        _ctx: &mut Ctx<'_>,
    ) -> Result<Events<Self>, TakeOneOrTwo> {
        if !(1..=2).contains(&take) || take > self.left {
            return Err(TakeOneOrTwo);
        }
        self.left -= take;
        self.turn = 1 - self.turn;
        Ok(Vec::new())
    }

    fn view(&self, _seat: u8) -> PileView {
        PileView {
            left: self.left,
            turn: self.turn,
        }
    }

    fn on_leave(&mut self, _seat: u8, _ctx: &mut Ctx<'_>) -> Events<Self> {
        Vec::new()
    }
}

/// A fresh folder under the system's temporary folder, deleted when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(test: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        Self(std::env::temp_dir().join(format!(
            "tabletop-save-{test}-{}-{nanos}",
            std::process::id()
        )))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Best effort.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A game after taking each of `takes` in turn.
fn played(takes: &[u32]) -> Result<Engine<Pile>, Box<dyn std::error::Error>> {
    let (mut engine, _) = Engine::<Pile>::new((), 0)?;
    for (step, take) in (0_u64..).zip(takes) {
        let seat = engine.status().clone();
        let Status::Awaiting(seats) = seat else {
            return Err("over".into());
        };
        let seat = *seats.first().ok_or("nobody")?;
        engine.submit(seat, *take, Duration::from_secs(step))?;
    }
    Ok(engine)
}

fn save_of(takes: &[u32]) -> Result<SaveFile<Pile>, Box<dyn std::error::Error>> {
    let engine = played(takes)?;
    let mut file = SaveFile::new(PILE, engine.replay().clone(), Duration::from_secs(10));
    file.header.finished = engine.is_finished();
    Ok(file)
}

#[test]
fn a_named_save_loads_back_the_same_game() -> TestResult {
    let scratch = Scratch::new("named");
    let dir = SaveDir::at(&scratch.0, PILE)?;
    let mut file = save_of(&[2, 1])?;
    file.seats = vec![
        SeatRecord {
            seat: 0,
            controller: Controller::Local { name: None },
        },
        SeatRecord {
            seat: 1,
            controller: Controller::Ai {
                id: "hard".to_owned(),
            },
        },
    ];
    let slot = Slot::Named("Friday night!".to_owned());
    dir.save(&slot, &mut file)?;

    let loaded = dir.load::<Pile>(&slot)?;
    assert_eq!(loaded.header.name, "Friday night!");
    assert_eq!(loaded.seats, file.seats);
    assert_eq!(loaded.header.paused_at, Duration::from_secs(10));
    let engine = loaded.replay.run()?;
    assert_eq!(engine.view(0), played(&[2, 1])?.view(0));

    let entries = dir.list()?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries.first().map(|e| &e.slot), Some(&slot));
    Ok(())
}

#[test]
fn the_same_name_replaces_and_unusable_names_are_refused() -> TestResult {
    let scratch = Scratch::new("names");
    let dir = SaveDir::at(&scratch.0, PILE)?;
    dir.save(&Slot::Named("Game one".to_owned()), &mut save_of(&[1])?)?;
    dir.save(&Slot::Named("game_ONE".to_owned()), &mut save_of(&[1, 1])?)?;
    let entries = dir.list()?;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(
        dir.load::<Pile>(&Slot::Named("Game one".to_owned()))?
            .replay
            .steps()
            .len(),
        2
    );
    assert!(matches!(
        dir.save(&Slot::Named("?!".to_owned()), &mut save_of(&[1])?),
        Err(SaveError::BadName(_))
    ));
    dir.delete(&Slot::Named("game one".to_owned()))?;
    assert_eq!(dir.list()?, Vec::new());
    dir.delete(&Slot::Named("game one".to_owned()))?;
    Ok(())
}

#[test]
fn continue_picks_the_newest_game_that_is_not_over() -> TestResult {
    let scratch = Scratch::new("latest");
    let dir = SaveDir::at(&scratch.0, PILE)?;
    assert_eq!(dir.latest()?, None);
    dir.save(&Slot::Named("old".to_owned()), &mut save_of(&[1])?)?;
    std::thread::sleep(Duration::from_millis(5));
    dir.save(&Slot::Autosave { network: true }, &mut save_of(&[1, 2])?)?;
    std::thread::sleep(Duration::from_millis(5));
    // Newest, but over.
    dir.save(
        &Slot::Named("done".to_owned()),
        &mut save_of(&[2, 2, 2, 1])?,
    )?;

    let latest = dir.latest()?.ok_or("nothing to continue")?;
    assert_eq!(latest.slot, Slot::Autosave { network: true });
    assert!(latest.header.network);
    let slots: Vec<String> = dir.list()?.iter().map(|e| e.slot.to_string()).collect();
    assert_eq!(slots, vec!["done", "Autosave (network game)", "old"]);
    Ok(())
}

#[test]
fn saves_of_other_games_rules_or_formats_are_refused() -> TestResult {
    let scratch = Scratch::new("refused");
    let dir = SaveDir::at(&scratch.0, PILE)?;
    let slot = Slot::Named("x".to_owned());
    dir.save(&slot, &mut save_of(&[1])?)?;

    let newer_rules = SaveDir::at(
        &scratch.0,
        GameId {
            rules_version: 2,
            ..PILE
        },
    )?;
    assert!(matches!(
        newer_rules.load::<Pile>(&slot),
        Err(SaveError::RulesChanged {
            saved: 1,
            current: 2
        })
    ));
    assert_eq!(newer_rules.list()?, Vec::new());

    let other = SaveDir::at(
        &scratch.0,
        GameId {
            id: "other",
            rules_version: 1,
        },
    )?;
    assert!(matches!(
        other.load::<Pile>(&slot),
        Err(SaveError::WrongGame { .. })
    ));
    assert!(matches!(
        other.save(&slot, &mut save_of(&[1])?),
        Err(SaveError::WrongGame { .. })
    ));

    let path = scratch.0.join("save-x.json");
    let text = std::fs::read_to_string(&path)?.replace("\"format\": 1", "\"format\": 99");
    std::fs::write(&path, text)?;
    assert!(matches!(
        dir.load::<Pile>(&slot),
        Err(SaveError::NewerFormat(99))
    ));
    std::fs::write(&path, "not json")?;
    assert!(matches!(dir.load::<Pile>(&slot), Err(SaveError::Format(_))));
    assert_eq!(dir.list()?, Vec::new(), "unreadable saves are left out");
    Ok(())
}

/// Wait up to two seconds for `done`.
fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn the_autosave_follows_the_game_and_goes_away_when_it_ends() -> TestResult {
    let scratch = Scratch::new("autosave");
    let dir = SaveDir::at(&scratch.0, PILE)?;
    let slot = Slot::Autosave { network: false };
    let options = SessionOptions {
        recorder: Some(autosaver(
            dir.clone(),
            false,
            "Pile".to_owned(),
            tabletop_save::shared_seats(Vec::new()),
        )),
        ..SessionOptions::default()
    };
    let (session, handles) = spawn_session_with::<Pile>((), 0, options)?;
    let mut turn = 0;
    for take in [2, 2] {
        let handle = handles.get(turn).ok_or("no seat")?;
        while !matches!(handle.recv()?, Update::State { status, .. } if status.your_turn) {}
        handle.submit(take)?;
        turn = 1 - turn;
    }
    assert!(eventually(|| dir.load::<Pile>(&slot).is_ok_and(
        |file| file.replay.steps().len() == 2 && file.header.name == "Pile"
    )));

    for take in [2, 1] {
        let handle = handles.get(turn).ok_or("no seat")?;
        while !matches!(handle.recv()?, Update::State { status, .. } if status.your_turn) {}
        handle.submit(take)?;
        turn = 1 - turn;
    }
    drop(session.join());
    // Cleared by the time the session ends, not some time later.
    assert_eq!(dir.list()?, Vec::new());
    Ok(())
}

#[test]
fn unreadable_tickets_are_not_overwritten() -> TestResult {
    let scratch = Scratch::new("bad-tickets");
    let dir = SaveDir::at(&scratch.0, PILE)?;
    let path = scratch.0.join("tickets.json");
    std::fs::write(&path, "not json")?;
    assert_eq!(dir.ticket("a:1"), None);
    assert!(dir.set_ticket("a:1", Some(5)).is_err());
    assert_eq!(std::fs::read_to_string(&path)?, "not json");
    Ok(())
}

#[test]
fn a_saved_session_resumes() -> TestResult {
    let scratch = Scratch::new("resume");
    let dir = SaveDir::at(&scratch.0, PILE)?;
    let (session, handles) = spawn_session::<Pile>((), 0)?;
    let first = handles.first().ok_or("no seat")?;
    assert!(matches!(first.recv()?, Update::State { .. }));
    first.submit(2)?;
    assert!(matches!(first.recv()?, Update::State { .. }));
    let snapshot = session.control().snapshot().ok_or("no snapshot")?;
    session.stop();
    let mut file = SaveFile::from_snapshot(PILE, snapshot);
    dir.save(&Slot::Named("later".to_owned()), &mut file)?;

    let file = dir.load::<Pile>(&Slot::Named("later".to_owned()))?;
    let (resumed, handles) = resume_session(
        &file.replay,
        file.header.paused_at,
        SessionOptions::default(),
    )?;
    let second = handles.get(1).ok_or("no seat")?;
    assert!(matches!(
        second.recv()?,
        Update::State { view: PileView { left: 5, turn: 1 }, status, .. } if status.your_turn
    ));
    resumed.stop();
    Ok(())
}

#[test]
fn tickets_are_kept_per_host_and_forgotten() -> Result<(), Box<dyn std::error::Error>> {
    let scratch = Scratch::new("tickets");
    let dir = SaveDir::at(&scratch.0, PILE)?;
    assert_eq!(dir.ticket("host:1"), None);
    dir.set_ticket("host:1", Some(5))?;
    dir.set_ticket("host:2", Some(6))?;
    assert_eq!(dir.ticket("host:1"), Some(5));
    dir.set_ticket("host:1", None)?;
    assert_eq!(dir.ticket("host:1"), None);
    assert_eq!(dir.ticket("host:2"), Some(6));
    // The ticket file is not a save.
    assert_eq!(dir.list()?.len(), 0);
    Ok(())
}
