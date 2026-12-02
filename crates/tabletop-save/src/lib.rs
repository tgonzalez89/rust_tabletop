//! Saved games: a file that records a game so it can go on later, and the folder that keeps
//! a game's saves.
//!
//! A [`SaveFile`] holds the game's [`Replay`] (configuration, seed and every accepted step)
//! and the game time it was saved at. Loading rebuilds the game by replaying it, which checks
//! every move again, then [`resume_session`](tabletop_session::resume_session) goes on from
//! there. The replay includes the seed, so a save reveals every hidden card: keep saves where
//! the players cannot read them (in network games, only the host saves).
//!
//! A [`SaveDir`] keeps one game's saves in the per-user data folder:
//!
//! - **named saves** ([`Slot::Named`]), made by the player; saving under a name that is
//!   already taken replaces that save (names are compared ignoring case and punctuation);
//! - two **autosave** slots ([`Slot::Autosave`]), one for local and one for network games,
//!   rewritten after every move by an [`autosaver`] and cleared when the game ends;
//! - **Continue** is [`SaveDir::latest`]: the newest save of a game that is not over.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tabletop_core::{Game, NetGame, Replay};
pub use tabletop_session::{Controller, SeatRecord, SharedSeats, shared_seats};
use tabletop_session::{Record, Recorder, Snapshot};

/// Bumped when the save file format changes incompatibly.
pub const FORMAT_VERSION: u32 = 1;

/// Which game saves belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameId {
    /// Game identifier (e.g. `"tic-tac-toe"`).
    pub id: &'static str,
    /// Bump it whenever a rules change could make old games play out differently; saves made
    /// under other rules are refused.
    pub rules_version: u32,
}

/// Why saving or loading failed.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// Reading or writing the file failed.
    #[error("file error: {0}")]
    Io(#[from] io::Error),
    /// The file is not a valid save.
    #[error("not a valid save file: {0}")]
    Format(#[from] serde_json::Error),
    /// The operating system has no per-user data folder.
    #[error("no folder for saved games")]
    NoDataFolder,
    /// The name has nothing usable for a file name.
    #[error("{0:?} cannot be used as a save name")]
    BadName(String),
    /// The save is for another game.
    #[error("this save is for {found}, not {expected}")]
    WrongGame {
        /// The save's game.
        found: String,
        /// This folder's game.
        expected: String,
    },
    /// The save was made by a newer version of the program.
    #[error("this save was made by a newer version (format {0})")]
    NewerFormat(u32),
    /// The save was made under other rules.
    #[error("this save was made under other rules (version {saved}, now {current})")]
    RulesChanged {
        /// The save's rules version.
        saved: u32,
        /// The current rules version.
        current: u32,
    },
}

/// What a save is about, readable without loading the whole game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveHeader {
    /// [`FORMAT_VERSION`] when written.
    pub format: u32,
    /// [`GameId::id`].
    pub game: String,
    /// [`GameId::rules_version`].
    pub rules_version: u32,
    /// Name shown to the player.
    pub name: String,
    /// When it was saved, in milliseconds since 1970 (UTC).
    pub saved_at: u64,
    /// Game time to go on from.
    pub paused_at: Duration,
    /// Whether the game is over.
    pub finished: bool,
    /// Whether it is a network game (hosted here).
    pub network: bool,
}

/// A saved game.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(serialize = "G: NetGame", deserialize = "G: NetGame"))]
pub struct SaveFile<G: Game> {
    /// What the save is about.
    pub header: SaveHeader,
    /// Who controlled each seat.
    pub seats: Vec<SeatRecord<G::Seat>>,
    /// The game so far.
    pub replay: Replay<G>,
}

impl<G: NetGame> SaveFile<G> {
    /// A save of `replay`, to go on at game time `paused_at`; unnamed, local, not finished
    /// and without seat records (fill in the public fields as needed).
    #[must_use]
    pub fn new(game: GameId, replay: Replay<G>, paused_at: Duration) -> Self {
        Self {
            header: SaveHeader {
                format: FORMAT_VERSION,
                game: game.id.to_owned(),
                rules_version: game.rules_version,
                name: String::new(),
                saved_at: now_millis(),
                paused_at,
                finished: false,
                network: false,
            },
            seats: Vec::new(),
            replay,
        }
    }

    /// A save of a running session's [`Snapshot`].
    #[must_use]
    pub fn from_snapshot(game: GameId, snapshot: Snapshot<G>) -> Self {
        let mut file = Self::new(game, snapshot.replay, snapshot.at);
        file.header.finished = snapshot.finished;
        file
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Where a save is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slot {
    /// A save the player named.
    Named(String),
    /// The automatic save of the local or the network game in progress.
    Autosave {
        /// Network game (hosted here) rather than local.
        network: bool,
    },
}

impl fmt::Display for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(name) => f.write_str(name),
            Self::Autosave { network: false } => f.write_str("Autosave"),
            Self::Autosave { network: true } => f.write_str("Autosave (network game)"),
        }
    }
}

/// A save found in a [`SaveDir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveEntry {
    /// Where it is kept.
    pub slot: Slot,
    /// What it is about.
    pub header: SaveHeader,
}

impl SaveEntry {
    /// A line for a list of saves, like `Friday night, 5 min ago` or
    /// `Human vs Hard AI (autosave), 2 days ago (finished)`.
    #[must_use]
    pub fn label(&self) -> String {
        let name = match (&self.slot, self.header.name.is_empty()) {
            (Slot::Named(name), _) => name.clone(),
            (slot @ Slot::Autosave { .. }, true) => slot.to_string(),
            (Slot::Autosave { network: false }, false) => {
                format!("{} (autosave)", self.header.name)
            }
            (Slot::Autosave { network: true }, false) => {
                format!("{} (network autosave)", self.header.name)
            }
        };
        let finished = if self.header.finished {
            " (finished)"
        } else {
            ""
        };
        format!("{name}, {}{finished}", age(self.header.saved_at))
    }
}

/// How long ago `millis` (since 1970) was, roughly.
fn age(millis: u64) -> String {
    let minutes = now_millis().saturating_sub(millis) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        1440..2880 => "yesterday".to_owned(),
        _ => format!("{} days ago", minutes / 1440),
    }
}

const NAMED_PREFIX: &str = "save-";
const AUTOSAVE_LOCAL: &str = "autosave-local.json";
const AUTOSAVE_NETWORK: &str = "autosave-network.json";
const TICKETS: &str = "tickets.json";

/// The folder that keeps one game's saves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveDir {
    root: PathBuf,
    game: GameId,
}

impl SaveDir {
    /// The saves of `game` in the per-user data folder of the program `app` (for example
    /// `%APPDATA%\app\data\saves` on Windows, `~/.local/share/app/saves` on Linux). Creates it
    /// if needed.
    ///
    /// # Errors
    ///
    /// Returns an error if there is no such folder or it cannot be created.
    pub fn for_app(app: &str, game: GameId) -> Result<Self, SaveError> {
        let dirs = directories::ProjectDirs::from("", "", app).ok_or(SaveError::NoDataFolder)?;
        Self::at(dirs.data_dir().join("saves"), game)
    }

    /// The saves of `game` in `root` (created if needed).
    ///
    /// # Errors
    ///
    /// Returns an error if the folder cannot be created.
    pub fn at(root: impl Into<PathBuf>, game: GameId) -> Result<Self, SaveError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root, game })
    }

    /// The folder.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.root
    }

    /// The game whose saves these are.
    #[must_use]
    pub const fn game(&self) -> GameId {
        self.game
    }

    /// The kept tickets. A missing file means none; any other failure is an error, so a file
    /// that cannot be read right now is never overwritten with fewer tickets.
    fn tickets(&self) -> Result<std::collections::BTreeMap<String, u64>, SaveError> {
        match read(&self.root.join(TICKETS)) {
            Err(SaveError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                Ok(std::collections::BTreeMap::new())
            }
            tickets => tickets,
        }
    }

    /// The ticket a host gave this player for the game hosted at `host` (for example
    /// `"192.168.1.5:47321"`), if it was kept.
    #[must_use]
    pub fn ticket(&self, host: &str) -> Option<u64> {
        self.tickets().ok()?.get(host).copied()
    }

    /// Keep (or with `None`, forget) the ticket for the game hosted at `host`, so the player
    /// can get their seat back when the host goes on with a saved game.
    ///
    /// # Errors
    ///
    /// Returns an error if the kept tickets cannot be read or writing fails.
    pub fn set_ticket(&self, host: &str, ticket: Option<u64>) -> Result<(), SaveError> {
        let mut tickets = self.tickets()?;
        let changed = match ticket {
            Some(ticket) => tickets.insert(host.to_owned(), ticket) != Some(ticket),
            None => tickets.remove(host).is_some(),
        };
        if changed {
            replace(
                &self.root.join(TICKETS),
                &serde_json::to_vec_pretty(&tickets)?,
            )?;
        }
        Ok(())
    }

    fn file(&self, slot: &Slot) -> Result<PathBuf, SaveError> {
        let name = match slot {
            Slot::Named(name) => {
                let stem: String = name
                    .trim()
                    .chars()
                    .map(|c| if c == ' ' { '_' } else { c })
                    .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                    .flat_map(char::to_lowercase)
                    .collect();
                if stem.is_empty() {
                    return Err(SaveError::BadName(name.clone()));
                }
                format!("{NAMED_PREFIX}{stem}.json")
            }
            Slot::Autosave { network: false } => AUTOSAVE_LOCAL.to_owned(),
            Slot::Autosave { network: true } => AUTOSAVE_NETWORK.to_owned(),
        };
        Ok(self.root.join(name))
    }

    /// Write `file` to `slot`, replacing what was there. The time is stamped; a named slot
    /// also sets the name, an autosave slot whether it is a network game. Written to a
    /// temporary file first, so a crash never leaves half a save.
    ///
    /// # Errors
    ///
    /// Returns an error if the save is for another game, the name is unusable, or writing
    /// fails.
    pub fn save<G: NetGame>(&self, slot: &Slot, file: &mut SaveFile<G>) -> Result<(), SaveError> {
        self.check(&file.header, false)?;
        match slot {
            Slot::Named(name) => name.trim().clone_into(&mut file.header.name),
            Slot::Autosave { network } => file.header.network = *network,
        }
        file.header.saved_at = now_millis();
        replace(&self.file(slot)?, &serde_json::to_vec_pretty(file)?)
    }

    /// Read the save in `slot`.
    ///
    /// # Errors
    ///
    /// Returns an error if there is none, it cannot be read, or it is for another game,
    /// format or rules version.
    pub fn load<G: NetGame>(&self, slot: &Slot) -> Result<SaveFile<G>, SaveError> {
        let file: SaveFile<G> = read(&self.file(slot)?)?;
        self.check(&file.header, true)?;
        Ok(file)
    }

    /// Delete the save in `slot` (nothing happens if there is none).
    ///
    /// # Errors
    ///
    /// Returns an error if the name is unusable or the file cannot be deleted.
    pub fn delete(&self, slot: &Slot) -> Result<(), SaveError> {
        match fs::remove_file(self.file(slot)?) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Every save of this game, newest first. Files that cannot be read, or belong to another
    /// game, format or rules version, are left out.
    ///
    /// # Errors
    ///
    /// Returns an error if the folder cannot be read.
    pub fn list(&self) -> Result<Vec<SaveEntry>, SaveError> {
        let mut entries = Vec::new();
        for item in fs::read_dir(&self.root)? {
            let path = item?.path();
            let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let named = file_name.starts_with(NAMED_PREFIX)
                && path
                    .extension()
                    .is_some_and(|extension| extension == "json");
            let autosave = match file_name {
                AUTOSAVE_LOCAL => Some(false),
                AUTOSAVE_NETWORK => Some(true),
                _ => None,
            };
            if !named && autosave.is_none() {
                continue;
            }
            // Only the header is read; the replay is skipped.
            let Ok(Headed { header }) = read::<Headed>(&path) else {
                continue;
            };
            if self.check(&header, true).is_err() {
                continue;
            }
            let slot = autosave.map_or_else(
                || Slot::Named(header.name.clone()),
                |network| Slot::Autosave { network },
            );
            entries.push(SaveEntry { slot, header });
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.header.saved_at));
        Ok(entries)
    }

    /// The save **Continue** loads: the newest of a game that is not over.
    ///
    /// # Errors
    ///
    /// Returns an error if the folder cannot be read.
    pub fn latest(&self) -> Result<Option<SaveEntry>, SaveError> {
        Ok(self
            .list()?
            .into_iter()
            .find(|entry| !entry.header.finished))
    }

    fn check(&self, header: &SaveHeader, loading: bool) -> Result<(), SaveError> {
        if header.game != self.game.id {
            return Err(SaveError::WrongGame {
                found: header.game.clone(),
                expected: self.game.id.to_owned(),
            });
        }
        if loading && header.format > FORMAT_VERSION {
            return Err(SaveError::NewerFormat(header.format));
        }
        if header.rules_version != self.game.rules_version {
            return Err(SaveError::RulesChanged {
                saved: header.rules_version,
                current: self.game.rules_version,
            });
        }
        Ok(())
    }
}

/// A save file's header alone.
#[derive(Deserialize)]
struct Headed {
    header: SaveHeader,
}

/// Replace `path` with `bytes` through a temporary file, so a crash never leaves half a file.
/// The temporary name is unique, so two writers (two threads, or two copies of the program)
/// never write into the same temporary file.
fn replace(path: &Path, bytes: &[u8]) -> Result<(), SaveError> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let unique = WRITES.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_extension(format!("{}.{unique}.tmp", std::process::id()));
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        // Best effort: a leftover temporary file is only clutter.
        let _ = fs::remove_file(&temporary);
    })?;
    Ok(())
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T, SaveError> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

/// A [`Recorder`] that keeps the [autosave](Slot::Autosave) slot up to date: after every
/// move it saves the game (named `name`, with `seats`) on a background thread, and clears the
/// slot once the game is over (right away, so it cannot outlive the program). Writing is best
/// effort: a failed write is skipped, and if moves come faster than the disk, only the latest
/// is written.
pub fn autosaver<G: NetGame>(
    dir: SaveDir,
    network: bool,
    name: String,
    seats: SharedSeats<G::Seat>,
) -> Recorder<G> {
    let (latest, files) = mpsc::channel::<SaveFile<G>>();
    let slot = Slot::Autosave { network };
    let game = dir.game;
    // Once the game is over, nothing may be written again; `disk` keeps a write in progress
    // from finishing after the slot was cleared.
    let over = Arc::new(AtomicBool::new(false));
    let disk = Arc::new(Mutex::new(()));
    let writer = (
        dir.clone(),
        slot.clone(),
        Arc::clone(&over),
        Arc::clone(&disk),
    );
    thread::spawn(move || {
        let (dir, slot, over, disk) = writer;
        while let Ok(mut file) = files.recv() {
            // Skip to the newest.
            while let Ok(newer) = files.try_recv() {
                file = newer;
            }
            let _writing = disk.lock().unwrap_or_else(PoisonError::into_inner);
            if over.load(Ordering::Acquire) {
                return;
            }
            // Best effort: a failed autosave must not stop the game.
            let _ = dir.save(&slot, &mut file);
        }
    });
    Box::new(move |record: Record<'_, G>| {
        if record.finished {
            over.store(true, Ordering::Release);
            let _writing = disk.lock().unwrap_or_else(PoisonError::into_inner);
            // Best effort: a leftover autosave of a finished game is never offered (Continue
            // skips finished games).
            let _ = dir.delete(&slot);
            return;
        }
        let mut file = SaveFile::new(game, record.replay.clone(), record.at);
        file.header.name.clone_from(&name);
        file.seats
            .clone_from(&seats.lock().unwrap_or_else(PoisonError::into_inner));
        // The writer stops only if it panicked; then autosaving simply stops.
        let _ = latest.send(file);
    })
}
