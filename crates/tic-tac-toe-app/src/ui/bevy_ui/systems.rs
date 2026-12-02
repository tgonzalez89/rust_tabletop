//! The systems that move between phases and react to input.

use bevy::clipboard::Clipboard;
use bevy::input_focus::InputFocus;
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui_widgets::Activate;

use super::state::{MenuText, MessageText, Phase, Shared, UiAction};
use crate::menu::app::Screen;
use crate::ui::{Board, Model};
use tabletop_menu::{ItemKind, MenuInput};
use tabletop_table::{LEFT_GAME, ShareInfo};

/// Move between phases: setup finished, or the game ended.
#[expect(
    clippy::needless_pass_by_value,
    reason = "Bevy passes system parameters by value"
)]
pub(super) fn advance(shared: Res<Shared>) {
    let Ok(mut state) = shared.0.lock() else {
        return;
    };
    match &mut state.phase {
        Phase::Menu => {}
        Phase::Waiting {
            pending,
            kind,
            share,
            progress,
            ..
        } => {
            let kind = *kind;
            let mut news = None;
            while let Some(text) = pending.progress() {
                news = Some(text);
            }
            if news.is_some() {
                *progress = news;
                state.phase_id += 1;
                return;
            }
            if share.as_mut().is_some_and(ShareInfo::poll) {
                // Redraw to show the internet address.
                state.phase_id += 1;
                return;
            }
            match pending.poll() {
                None => {}
                Some(Ok(Some(players))) => state.set_phase(Phase::Playing {
                    players,
                    model: Model::default(),
                    kind,
                    over: false,
                    paused: false,
                    resume_after_save: false,
                }),
                Some(Ok(None)) => state.set_phase(Phase::Menu),
                Some(Err(message)) => {
                    state.set_phase(Phase::Menu);
                    state.menu.set_message(Some(message));
                }
            }
        }
        Phase::Playing {
            players,
            model,
            kind,
            over,
            ..
        } => {
            let proposal = model.proposal().map(|(id, _)| id);
            model.poll(players);
            let message = model.take_message();
            // The answer buttons come and go with requests.
            let redraw = model.proposal().map(|(id, _)| id) != proposal;
            let ended = (model.is_over() && !*over).then(|| {
                *over = true;
                if model.outcome().is_some() {
                    players.forget_ticket();
                }
                (*kind, model.status_line(players))
            });
            if let Some(message) = message {
                state.menu.set_message(Some(message));
            }
            if redraw {
                state.phase_id += 1;
            }
            if let Some((kind, result)) = ended {
                // Stay on the board, with the after-game menu below it.
                state.end_game(kind, result);
                state.phase_id += 1;
            }
        }
    }
}
/// Escape goes back one menu screen.
#[expect(
    clippy::needless_pass_by_value,
    reason = "Bevy passes system parameters by value"
)]
pub(super) fn go_back_on_escape(keys: Res<ButtonInput<KeyCode>>, shared: Res<Shared>) {
    if !keys.just_pressed(KeyCode::Escape) {
        return;
    }
    if let Ok(mut state) = shared.0.lock()
        && matches!(state.phase, Phase::Menu)
    {
        state.menu.handle(MenuInput::Back);
    }
}
/// Keep text boxes and the menu in step.
///
/// Valid text is stored as it is typed. Invalid text is left alone while the user is still
/// typing (for example "" just before typing a number); once the box loses focus (a click
/// elsewhere, or Enter) it is submitted, rejected with a message, and the screen is redrawn
/// with the previous value.
#[expect(
    clippy::needless_pass_by_value,
    reason = "Bevy passes system parameters by value"
)]
pub(super) fn sync_text_inputs(
    shared: Res<Shared>,
    keys: Res<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    inputs: Query<(Entity, &MenuText, &EditableText)>,
    mut editing: Local<Option<Entity>>,
) {
    let Ok(mut state) = shared.0.lock() else {
        return;
    };
    let is_text_box = |entity: Entity| inputs.contains(entity);
    if keys.just_pressed(KeyCode::Enter) && focus.get().is_some_and(is_text_box) {
        focus.clear();
    }

    let items = state.menu.items();
    let stored = |index: usize| match items.get(index).map(|item| &item.kind) {
        Some(ItemKind::Text { value, .. }) => Some(value.clone()),
        _ => None,
    };
    for (entity, MenuText(index), editable) in &inputs {
        let value = editable.value().to_string();
        if stored(*index).is_none_or(|current| current == value) {
            continue;
        }
        let left_the_box = *editing == Some(entity) && focus.get() != Some(entity);
        if left_the_box || state.menu.check_text(*index, &value).is_ok() {
            state.menu.handle(MenuInput::SetText {
                item: *index,
                value,
            });
        }
    }
    *editing = focus.get().filter(|&entity| is_text_box(entity));
}
/// A button was clicked (or activated with the keyboard).
#[expect(
    clippy::needless_pass_by_value,
    reason = "Bevy passes observer parameters by value"
)]
pub(super) fn on_activate(
    activate: On<Activate>,
    actions: Query<&UiAction>,
    shared: Res<Shared>,
    mut exit: MessageWriter<AppExit>,
    mut clipboard: ResMut<Clipboard>,
) {
    let Ok(action) = actions.get(activate.entity) else {
        return;
    };
    let Ok(mut state) = shared.0.lock() else {
        return;
    };
    match *action {
        UiAction::MenuItem(index) => {
            let action = state.menu.handle(MenuInput::Activate(index));
            // The after-game menu and the save form sit under the board; any other screen
            // replaces the board.
            if matches!(state.phase, Phase::Playing { .. })
                && !matches!(state.menu.screen(), Screen::AfterGame | Screen::SaveGame)
            {
                state.set_phase(Phase::Menu);
            }
            if let Some(menu_action) = action {
                state.perform(menu_action, &mut exit);
            }
        }
        UiAction::Cell(cell) => {
            if let Phase::Playing { players, model, .. } = &state.phase
                && let Some(handle) = model.active_seat(players)
            {
                // A closed session is reported through the status line on the next poll.
                let _ = handle.submit(cell);
            }
        }
        UiAction::CancelWaiting => state.set_phase(Phase::Menu),
        UiAction::StartNow => {
            if let Phase::Waiting { pending, .. } = &state.phase {
                pending.start_now();
            }
        }
        UiAction::Copy(ip) => {
            if let Err(error) = clipboard.set_text(ip.to_string()) {
                warn!("could not copy to the clipboard: {error}");
            } else if let Phase::Waiting { copied, .. } = &mut state.phase {
                *copied = Some(ip);
                state.phase_id += 1;
            }
        }
        UiAction::LeaveGame => {
            if let Phase::Playing { kind, players, .. } = &state.phase {
                let (kind, hint) = (*kind, players.leave());
                state.set_phase(Phase::Menu);
                state.end_game(kind, LEFT_GAME.to_owned());
                if let Some(hint) = hint {
                    state.menu.set_message(Some(hint.to_owned()));
                }
            }
        }
        UiAction::TogglePause => state.toggle_pause(),
        UiAction::OpenSave => state.open_save_form(),
        UiAction::HandOver(mark) => state.hand_over(mark),
        UiAction::Undo | UiAction::Redo | UiAction::Ask(_) | UiAction::Answer(_) => {
            state.game_command(*action);
        }
    }
}
/// Show the menu's error message (it changes while typing, without a rebuild).
#[expect(
    clippy::needless_pass_by_value,
    reason = "Bevy passes system parameters by value"
)]
pub(super) fn refresh_message(shared: Res<Shared>, mut texts: Query<&mut Text, With<MessageText>>) {
    let Ok(state) = shared.0.lock() else {
        return;
    };
    let message = state.menu.message().unwrap_or_default();
    for mut text in &mut texts {
        if text.0 != message {
            message.clone_into(&mut text.0);
        }
    }
}
