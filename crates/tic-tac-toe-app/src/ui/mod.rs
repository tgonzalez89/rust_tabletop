//! Front ends and the display model they share.

#[cfg(feature = "bevy")]
mod bevy_ui;
pub(crate) mod cli;

use tic_tac_toe::{Cell, Mark, TicTacToe};

use crate::setup::Table;

/// Run the Bevy front end.
#[cfg(feature = "bevy")]
pub(crate) fn run_bevy() -> Result<(), Box<dyn std::error::Error>> {
    bevy_ui::run()
}

/// Fallback when the binary was built without the `bevy` feature.
#[cfg(not(feature = "bevy"))]
pub(crate) fn run_bevy() -> Result<(), Box<dyn std::error::Error>> {
    Err("this binary was built without the `bevy` feature".into())
}

/// What a front end needs to draw, rebuilt from session updates.
pub(crate) type Model = tabletop_table::Model<TicTacToe>;

/// What the front ends show of a Tic-Tac-Toe model.
pub(crate) trait Board {
    /// The mark at `cell`.
    fn mark_at(&self, cell: Cell) -> Option<Mark>;

    /// The chess clocks, like `X 0:42 | O 1:05`, with the running clock marked; `None` if
    /// the game is untimed. Counts down between updates.
    fn clock_line(&self) -> Option<String>;

    /// One-line description of the situation.
    fn status_line(&self, players: &Table) -> String;
}

impl Board for Model {
    fn mark_at(&self, cell: Cell) -> Option<Mark> {
        self.view().and_then(|v| v.board.get(cell).flatten())
    }

    fn clock_line(&self) -> Option<String> {
        let clock = self.view()?.clock.as_ref()?;
        let now = self.now();
        let text = [Mark::X, Mark::O]
            .map(|mark| {
                let left = clock.remaining(mark, now).as_secs();
                let running = if clock.running() == Some(mark) {
                    "*"
                } else {
                    ""
                };
                format!("{mark}{running} {}:{:02}", left / 60, left % 60)
            })
            .join(" | ");
        Some(text)
    }

    fn status_line(&self, players: &Table) -> String {
        if let Some(outcome) = self.outcome() {
            return outcome.to_string();
        }
        if let Some(ended) = self.ended_text() {
            return ended;
        }
        if self.is_paused() {
            return "Paused".to_owned();
        }
        let to_move = self.view().and_then(|v| v.to_move);
        match (self.active_seat(players), to_move) {
            (Some(handle), _) => format!("Player {}'s move", handle.seat()),
            (None, Some(mark)) => format!("Waiting for {mark}..."),
            (None, None) => "Waiting for the game to start...".to_owned(),
        }
    }
}
