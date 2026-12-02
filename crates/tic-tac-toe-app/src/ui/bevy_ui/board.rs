//! The board: built once per game, refreshed every frame.

use bevy::prelude::*;
use bevy::ui_widgets::Button;
use tic_tac_toe::{BOARD_SIZE, Cell, Mark};

use super::state::{CellLabel, Phase, Shared, StatusText, UiAction};
use super::{CELL_IDLE, CELL_PLAYABLE, CELL_SIZE, O_COLOR, TEXT_COLOR, X_COLOR};
use crate::ui::Board;

pub(super) fn spawn_board(parent: &mut ChildSpawnerCommands) {
    parent
        .spawn(Node {
            display: Display::Grid,
            grid_template_columns: RepeatedGridTrack::px(u16::from(BOARD_SIZE), CELL_SIZE),
            grid_template_rows: RepeatedGridTrack::px(u16::from(BOARD_SIZE), CELL_SIZE),
            row_gap: px(8),
            column_gap: px(8),
            ..default()
        })
        .with_children(|grid| {
            for row in 0..BOARD_SIZE {
                for col in 0..BOARD_SIZE {
                    let cell = Cell::new(row, col);
                    grid.spawn((
                        Button,
                        UiAction::Cell(cell),
                        Node {
                            align_items: AlignItems::Center,
                            justify_content: JustifyContent::Center,
                            border_radius: BorderRadius::all(px(10)),
                            ..default()
                        },
                        BackgroundColor(CELL_IDLE),
                    ))
                    .with_child((
                        CellLabel(cell),
                        Text::new(""),
                        TextFont::from_font_size(64.0),
                        TextColor(TEXT_COLOR),
                    ));
                }
            }
        });
}
/// Show the marks, playable cells and status line.
#[expect(
    clippy::needless_pass_by_value,
    reason = "Bevy passes system parameters by value"
)]
pub(super) fn refresh_board(
    shared: Res<Shared>,
    mut labels: Query<(&CellLabel, &mut Text, &mut TextColor), Without<StatusText>>,
    mut buttons: Query<(&UiAction, &mut BackgroundColor)>,
    mut status: Query<&mut Text, (With<StatusText>, Without<CellLabel>)>,
) {
    let Ok(state) = shared.0.lock() else {
        return;
    };
    let Phase::Playing { players, model, .. } = &state.phase else {
        return;
    };
    // Written only when they change: Bevy redoes the layout of whatever was written.
    for (CellLabel(cell), mut text, mut color) in &mut labels {
        let mark = model.mark_at(*cell);
        let shown = mark.map_or_default(|m| m.to_string());
        if text.0 != shown {
            text.0 = shown;
        }
        let tint = match mark {
            Some(Mark::X) => X_COLOR,
            Some(Mark::O) => O_COLOR,
            None => TEXT_COLOR,
        };
        if color.0 != tint {
            color.0 = tint;
        }
    }
    let can_play = model.active_seat(players).is_some();
    for (action, mut background) in &mut buttons {
        if let UiAction::Cell(cell) = action {
            let playable = can_play && model.mark_at(*cell).is_none();
            let tint = if playable { CELL_PLAYABLE } else { CELL_IDLE };
            if background.0 != tint {
                background.0 = tint;
            }
        }
    }
    // Rebuilt every frame, so a running clock ticks down.
    let mut line = model.status_line(players);
    if let Some(clock) = model.clock_line() {
        line = format!("{line}\n{clock}");
    }
    for mut text in &mut status {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
}
