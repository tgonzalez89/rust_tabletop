//! What the window shows, shared between the systems, and the UI components.

use std::net::IpAddr;
use std::sync::Mutex;

use bevy::prelude::*;
use tabletop_session::Ask;
use tic_tac_toe::{Cell, Mark};

use crate::menu::app::{Act, AppMenu, GameKind, MenuAction, Screen};
use crate::setup::{Pending, Seating, Table};
use crate::ui::Model;
use tabletop_menu::Menu;
use tabletop_table::ShareInfo;

/// Everything the systems share. A mutex makes the channels inside `Sync` for Bevy.
#[derive(Resource)]
pub(super) struct Shared(pub(super) Mutex<State>);
#[derive(Debug)]
pub(super) struct State {
    pub(super) menu: Menu<AppMenu>,
    pub(super) phase: Phase,
    /// Bumped on every phase change, so the screen is rebuilt.
    pub(super) phase_id: u64,
}
impl State {
    pub(super) fn set_phase(&mut self, phase: Phase) {
        if matches!(phase, Phase::Menu) {
            self.menu.spec_mut().refresh_saves();
        }
        self.phase = phase;
        self.phase_id += 1;
    }

    /// Identifies what is on screen; when it changes, the screen is rebuilt.
    pub(super) fn screen_key(&self) -> (u64, u64) {
        (self.phase_id, self.menu.revision())
    }

    /// Carry out what a menu item asked for.
    pub(super) fn perform(&mut self, action: MenuAction, exit: &mut MessageWriter<AppExit>) {
        match self.menu.spec_mut().act(action) {
            Act::Quit => {
                exit.write(AppExit::Success);
            }
            Act::Message(message) => self.menu.set_message(Some(message)),
            Act::Save(name) => {
                let message = match &self.phase {
                    Phase::Playing { players, .. } => players.save(&name),
                    _ => "There is no game to save.".to_owned(),
                };
                self.close_save_form();
                self.menu.set_message(Some(message));
            }
            Act::CancelSave => self.close_save_form(),
            Act::Start(launch, kind) => {
                let text = launch.waiting_text();
                let share = launch.share_info();
                let early = launch.can_start_early();
                self.set_phase(Phase::Waiting {
                    progress: None,
                    pending: crate::setup::spawn(launch),
                    kind,
                    text,
                    share,
                    copied: None,
                    early,
                });
            }
        }
    }

    /// Leave a game (finished or not) and show the after-game screen.
    pub(super) fn end_game(&mut self, kind: GameKind, result: String) {
        self.menu.spec_mut().refresh_saves();
        self.menu.spec_mut().finish(kind, result);
        self.menu.show(Screen::AfterGame);
    }

    /// Show the save form under the board, pausing the game meanwhile.
    pub(super) fn open_save_form(&mut self) {
        let Phase::Playing {
            players,
            paused,
            resume_after_save,
            ..
        } = &mut self.phase
        else {
            return;
        };
        if !players.is_local() {
            return;
        }
        if !*paused {
            players.set_paused(true);
            *resume_after_save = true;
        }
        let name = players.save_name();
        self.menu.spec_mut().start_saving(name);
        self.menu.show(Screen::SaveGame);
    }

    /// Back to the game from the save form.
    pub(super) fn close_save_form(&mut self) {
        if let Phase::Playing {
            players,
            resume_after_save,
            ..
        } = &mut self.phase
            && *resume_after_save
        {
            players.set_paused(false);
            *resume_after_save = false;
        }
        self.menu.show(Screen::Main);
    }

    /// Pause or go on.
    pub(super) fn toggle_pause(&mut self) {
        if let Phase::Playing {
            players, paused, ..
        } = &mut self.phase
            && players.is_local()
        {
            *paused = !*paused;
            players.set_paused(*paused);
            self.phase_id += 1;
        }
    }

    /// Undo, redo, ask or answer during a game.
    pub(super) fn game_command(&mut self, action: UiAction) {
        let Phase::Playing { players, model, .. } = &mut self.phase else {
            return;
        };
        let message = match action {
            UiAction::Undo => players.undo(),
            UiAction::Redo => players.redo(),
            UiAction::Ask(ask) => players.ask(ask),
            UiAction::Answer(accept) => {
                if let Some(id) = model.take_request(players) {
                    players.answer(id, accept);
                }
                None
            }
            _ => None,
        };
        if let Some(message) = message {
            self.menu.set_message(Some(message));
        }
        self.phase_id += 1;
    }

    /// Give `mark` to the next kind of player (local games).
    pub(super) fn hand_over(&mut self, mark: Mark) {
        if let Phase::Playing { players, model, .. } = &mut self.phase
            && let Some(message) = players.hand_over(mark)
        {
            model.show(message);
            self.phase_id += 1;
        }
    }
}
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "a single value, replaced only when the phase changes"
)]
pub(super) enum Phase {
    Menu,
    Waiting {
        pending: Pending,
        kind: GameKind,
        text: String,
        /// The latest progress message.
        progress: Option<String>,
        /// Addresses to share, when hosting.
        share: Option<ShareInfo>,
        /// The address last copied to the clipboard, to confirm it on its button.
        copied: Option<IpAddr>,
        /// The game may start before every player is in.
        early: bool,
    },
    Playing {
        players: Table,
        model: Model,
        kind: GameKind,
        over: bool,
        /// Whether a pause was asked for (local games).
        paused: bool,
        /// The game was paused for the save form and goes on after it.
        resume_after_save: bool,
    },
}
/// What a button does.
#[derive(Component, Debug, Clone, Copy)]
pub(super) enum UiAction {
    MenuItem(usize),
    Cell(Cell),
    CancelWaiting,
    StartNow,
    LeaveGame,
    TogglePause,
    OpenSave,
    HandOver(Mark),
    Undo,
    Redo,
    Ask(Ask),
    Answer(bool),
    Copy(IpAddr),
}
/// A text box editing the menu item with this index.
#[derive(Component)]
pub(super) struct MenuText(pub(super) usize);
#[derive(Component)]
pub(super) struct ScreenRoot;
#[derive(Component)]
pub(super) struct CellLabel(pub(super) Cell);
#[derive(Component)]
pub(super) struct StatusText;
#[derive(Component)]
pub(super) struct MessageText;
