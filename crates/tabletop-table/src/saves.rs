//! The saved games a menu offers.

use tabletop_core::NetGame;
use tabletop_save::{SaveDir, SaveEntry, SaveFile};

/// A game's saves, as the menu shows them: local games to continue, load or delete, and the
/// hosted game to continue.
#[derive(Debug, Default)]
pub struct SaveList {
    dir: Option<SaveDir>,
    saves: Vec<SaveEntry>,
    hosted: Option<SaveEntry>,
}

impl SaveList {
    /// Read the saves in `dir` again.
    pub fn refresh(&mut self, dir: Option<SaveDir>) {
        let (network, local): (Vec<SaveEntry>, Vec<SaveEntry>) = dir
            .as_ref()
            .and_then(|dir| dir.list().ok())
            .unwrap_or_default()
            .into_iter()
            .partition(|entry| entry.header.network);
        self.saves = local;
        self.hosted = network.into_iter().find(|entry| !entry.header.finished);
        self.dir = dir;
    }

    /// The local games' saves, newest first.
    #[must_use]
    pub fn saves(&self) -> &[SaveEntry] {
        &self.saves
    }

    /// The newest local game that is not over, to continue.
    #[must_use]
    pub fn latest(&self) -> Option<(usize, &SaveEntry)> {
        self.saves
            .iter()
            .enumerate()
            .find(|(_, entry)| !entry.header.finished)
    }

    /// The hosted game to continue, if there is one.
    #[must_use]
    pub const fn hosted(&self) -> Option<&SaveEntry> {
        self.hosted.as_ref()
    }

    /// Load local save `index` to continue it.
    ///
    /// # Errors
    ///
    /// Returns a message for the player if it is gone, over or unreadable.
    pub fn load<G: NetGame>(&self, index: usize) -> Result<SaveFile<G>, String> {
        let (Some(dir), Some(entry)) = (&self.dir, self.saves.get(index)) else {
            return Err("That save is gone.".to_owned());
        };
        let file: SaveFile<G> = dir
            .load(&entry.slot)
            .map_err(|error| format!("Could not load it: {error}"))?;
        if file.header.finished {
            return Err("That game is over; there is nothing to continue.".to_owned());
        }
        Ok(file)
    }

    /// Load the hosted game to continue it.
    ///
    /// # Errors
    ///
    /// Returns a message for the player if there is none or it is unreadable.
    pub fn load_hosted<G: NetGame>(&self) -> Result<SaveFile<G>, String> {
        let (Some(dir), Some(entry)) = (&self.dir, &self.hosted) else {
            return Err("There is no hosted game to continue.".to_owned());
        };
        dir.load(&entry.slot)
            .map_err(|error| format!("Could not load it: {error}"))
    }

    /// Delete local save `index`. Returns a message for the player.
    pub fn delete(&mut self, index: usize) -> String {
        let message = match (&self.dir, self.saves.get(index)) {
            (Some(dir), Some(entry)) => match dir.delete(&entry.slot) {
                Ok(()) => format!("Deleted {}.", entry.slot),
                Err(error) => format!("Could not delete it: {error}"),
            },
            _ => "That save is gone.".to_owned(),
        };
        let dir = self.dir.take();
        self.refresh(dir);
        message
    }
}
