//! Graphical front end built with Bevy UI (no image assets: plain coloured nodes and text).
//!
//! The window shows one of three phases: the menu, a waiting screen while a game is set up,
//! or the board. The whole screen is rebuilt when the phase or the menu changes; the board is
//! refreshed in place every frame.

mod board;
mod screens;
mod state;
mod systems;
mod widgets;

use std::sync::Mutex;

use bevy::prelude::*;

use self::board::refresh_board;
use self::screens::rebuild_screen;
use self::state::{Phase, Shared, State};
use self::systems::{advance, go_back_on_escape, on_activate, refresh_message, sync_text_inputs};
use crate::menu::app::AppMenu;

pub(super) const CELL_SIZE: f32 = 110.0;
pub(super) const BACKGROUND: Color = Color::srgb(0.12, 0.13, 0.16);
pub(super) const BUTTON: Color = Color::srgb(0.22, 0.24, 0.29);
pub(super) const FIELD: Color = Color::srgb(0.08, 0.09, 0.11);
pub(super) const CELL_IDLE: Color = Color::srgb(0.22, 0.24, 0.29);
pub(super) const CELL_PLAYABLE: Color = Color::srgb(0.27, 0.33, 0.45);
pub(super) const X_COLOR: Color = Color::srgb(0.35, 0.6, 1.0);
pub(super) const O_COLOR: Color = Color::srgb(1.0, 0.6, 0.25);
pub(super) const TEXT_COLOR: Color = Color::srgb(0.92, 0.92, 0.92);
pub(super) const DIM_TEXT: Color = Color::srgb(0.6, 0.62, 0.66);
pub(super) const ERROR_COLOR: Color = Color::srgb(1.0, 0.45, 0.45);
pub(super) const SELECTION: Color = Color::srgb(0.25, 0.45, 0.8);

/// Open a window and run until it is closed or the user quits.
pub(super) fn run() -> Result<(), Box<dyn std::error::Error>> {
    let exit = App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Tic-Tac-Toe".to_owned(),
                resolution: (480, 660).into(),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(ClearColor(BACKGROUND))
        .insert_resource(Shared(Mutex::new(State {
            menu: {
                let mut menu = AppMenu::new_menu();
                menu.spec_mut().refresh_saves();
                menu
            },
            phase: Phase::Menu,
            phase_id: 0,
        })))
        .add_systems(Startup, |mut commands: Commands| {
            commands.spawn(Camera2d);
        })
        .add_systems(
            Update,
            (
                advance,
                go_back_on_escape,
                sync_text_inputs,
                rebuild_screen,
                refresh_board,
                refresh_message,
            )
                .chain(),
        )
        .add_observer(on_activate)
        .run();
    if exit.is_error() {
        Err(format!("Bevy exited with an error: {exit:?}").into())
    } else {
        Ok(())
    }
}
