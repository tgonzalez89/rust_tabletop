//! Building the screen for the current phase.

use std::net::IpAddr;

use bevy::prelude::*;
use bevy::text::TextReadWriteMode;
use tabletop_session::Ask;
use tic_tac_toe::Mark;

use super::board::spawn_board;
use super::state::{MenuText, Phase, ScreenRoot, Shared, StatusText, UiAction};
use super::widgets::{button, heading, message_text, small_button, text_box};
use super::{DIM_TEXT, TEXT_COLOR};
use crate::menu::app::{AppMenu, Screen};
use crate::setup::{Seating, Table};
use crate::ui::Model;
use tabletop_menu::{ItemKind, Menu};
use tabletop_table::{PublicIp, ShareInfo};

/// Rebuild the screen when the phase or the menu changed.
#[expect(
    clippy::needless_pass_by_value,
    reason = "Bevy passes system parameters by value"
)]
pub(super) fn rebuild_screen(
    mut commands: Commands,
    shared: Res<Shared>,
    roots: Query<Entity, With<ScreenRoot>>,
    mut drawn: Local<Option<(u64, u64)>>,
) {
    let Ok(state) = shared.0.lock() else {
        return;
    };
    let key = state.screen_key();
    if *drawn == Some(key) {
        return;
    }
    *drawn = Some(key);
    for root in &roots {
        commands.entity(root).despawn();
    }

    let mut root = commands.spawn((
        ScreenRoot,
        Node {
            width: percent(100),
            height: percent(100),
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            row_gap: px(12),
            ..default()
        },
    ));
    root.with_children(|parent| match &state.phase {
        Phase::Menu => spawn_menu(parent, &state.menu),
        Phase::Waiting {
            text,
            progress,
            share,
            copied,
            early,
            ..
        } => {
            parent.spawn(heading(text.clone(), 24.0));
            if let Some(progress) = progress {
                parent.spawn(heading(progress.clone(), 18.0));
            }
            if let Some(share) = share {
                spawn_share(parent, share, *copied);
            }
            if *early {
                parent.spawn(button(UiAction::StartNow, "Start without them".to_owned()));
            }
            parent.spawn(button(UiAction::CancelWaiting, "Cancel".to_owned()));
        }
        Phase::Playing {
            over,
            players,
            paused,
            model,
            ..
        } => {
            parent.spawn((StatusText, heading(String::new(), 26.0)));
            spawn_board(parent);
            if *over || state.menu.screen() == Screen::SaveGame {
                spawn_menu_items(parent, &state.menu);
            } else {
                if players.is_local() {
                    let label = if *paused { "Resume" } else { "Pause" };
                    parent.spawn(button(UiAction::TogglePause, label.to_owned()));
                    parent.spawn(button(UiAction::OpenSave, "Save...".to_owned()));
                    parent.spawn(button(UiAction::Undo, "Undo".to_owned()));
                    parent.spawn(button(UiAction::Redo, "Redo".to_owned()));
                    for mark in [Mark::X, Mark::O] {
                        if let Some(kind) = players.kind(mark) {
                            let label = format!("{mark}: {}", kind.label());
                            parent.spawn(button(UiAction::HandOver(mark), label));
                        }
                    }
                }
                if !players.is_local() {
                    spawn_network_buttons(parent, players, model);
                }
                parent.spawn(button(UiAction::LeaveGame, "Leave game".to_owned()));
                parent.spawn(message_text());
            }
        }
    });
}
/// Requests (and answers) in a network game.
pub(super) fn spawn_network_buttons(
    parent: &mut ChildSpawnerCommands,
    players: &Table,
    model: &Model,
) {
    if model.request(players).is_some() {
        parent.spawn(button(UiAction::Answer(true), "Agree".to_owned()));
        parent.spawn(button(UiAction::Answer(false), "Refuse".to_owned()));
        return;
    }
    parent.spawn(button(
        UiAction::Ask(Ask::Undo),
        "Ask to take back".to_owned(),
    ));
    parent.spawn(button(UiAction::Redo, "Play it again".to_owned()));
    let (ask, label) = if model.is_paused() {
        (Ask::Resume, "Go on")
    } else {
        (Ask::Pause, "Ask to pause")
    };
    parent.spawn(button(UiAction::Ask(ask), label.to_owned()));
    parent.spawn(button(
        UiAction::Ask(Ask::Stop),
        "Ask to save and stop".to_owned(),
    ));
}
pub(super) fn spawn_menu(parent: &mut ChildSpawnerCommands, menu: &Menu<AppMenu>) {
    parent.spawn(heading(menu.title(), 34.0));
    spawn_menu_items(parent, menu);
}
pub(super) fn spawn_menu_items(parent: &mut ChildSpawnerCommands, menu: &Menu<AppMenu>) {
    for (index, item) in menu.items().into_iter().enumerate() {
        match item.kind {
            ItemKind::Choice {
                options, selected, ..
            } => {
                let value = options.get(selected).cloned().unwrap_or_default();
                parent.spawn(button(
                    UiAction::MenuItem(index),
                    format!("{}:  < {value} >", item.label),
                ));
            }
            ItemKind::Text { value, .. } => {
                parent
                    .spawn(Node {
                        width: px(300),
                        height: px(44),
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        ..default()
                    })
                    .with_children(|row| {
                        row.spawn((
                            Text::new(item.label),
                            TextFont::from_font_size(20.0),
                            TextColor(TEXT_COLOR),
                        ));
                        row.spawn((
                            text_box(value, TextReadWriteMode::Editable),
                            MenuText(index),
                        ));
                    });
            }
            ItemKind::Open(_) | ItemKind::Back | ItemKind::Home | ItemKind::Action(_) => {
                parent.spawn(button(UiAction::MenuItem(index), item.label));
            }
        }
    }
    parent.spawn(message_text());
    if menu.can_go_back() {
        parent.spawn((
            Text::new("Esc: back"),
            TextFont::from_font_size(14.0),
            TextColor(DIM_TEXT),
        ));
    }
}
/// The addresses a host shares, each selectable and with a Copy button.
pub(super) fn spawn_share(
    parent: &mut ChildSpawnerCommands,
    share: &ShareInfo,
    copied: Option<IpAddr>,
) {
    parent.spawn((
        Text::new("Tell the other player one of these addresses and the port:"),
        TextFont::from_font_size(16.0),
        TextColor(DIM_TEXT),
        TextLayout::justify(Justify::Center),
        Node {
            max_width: px(420),
            ..default()
        },
    ));
    let public = match share.public() {
        PublicIp::Found(ip) => Some(*ip),
        PublicIp::LookingUp | PublicIp::Unavailable => None,
    };
    let rows = [
        ("Local network", share.local_text(), share.local),
        ("Internet", share.public_text(), public),
        ("Port", share.port.to_string(), None),
    ];
    for (label, value, ip) in rows {
        parent
            .spawn(Node {
                width: px(440),
                height: px(44),
                align_items: AlignItems::Center,
                column_gap: px(8),
                ..default()
            })
            .with_children(|row| {
                row.spawn((
                    Text::new(label),
                    TextFont::from_font_size(17.0),
                    TextColor(TEXT_COLOR),
                    Node {
                        width: px(150),
                        ..default()
                    },
                ));
                row.spawn(text_box(value, TextReadWriteMode::ReadOnly));
                if let Some(ip) = ip {
                    let label = if copied == Some(ip) { "Copied" } else { "Copy" };
                    row.spawn(small_button(UiAction::Copy(ip), label));
                }
            });
    }
    parent.spawn((
        Text::new(share.internet_note()),
        TextFont::from_font_size(14.0),
        TextColor(DIM_TEXT),
        TextLayout::justify(Justify::Center),
        Node {
            max_width: px(420),
            ..default()
        },
    ));
}
