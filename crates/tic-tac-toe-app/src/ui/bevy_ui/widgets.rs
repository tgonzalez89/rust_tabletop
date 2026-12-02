//! Reusable pieces of UI.

use bevy::input_focus::tab_navigation::TabIndex;
use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle, TextReadWriteMode};
use bevy::ui_widgets::{Button, TextInput};

use super::state::{MessageText, UiAction};
use super::{BUTTON, ERROR_COLOR, FIELD, SELECTION, TEXT_COLOR};

pub(super) fn heading(text: String, size: f32) -> impl Bundle {
    (
        Text::new(text),
        TextFont::from_font_size(size),
        TextColor(TEXT_COLOR),
        TextLayout::justify(Justify::Center),
        Node {
            max_width: px(440),
            ..default()
        },
    )
}
pub(super) fn button(action: UiAction, label: String) -> impl Bundle {
    (
        Button,
        action,
        Node {
            width: px(300),
            height: px(44),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(px(8)),
            ..default()
        },
        BackgroundColor(BUTTON),
        children![(
            Text::new(label),
            TextFont::from_font_size(20.0),
            TextColor(TEXT_COLOR),
        )],
    )
}
/// The line that shows the menu's message.
pub(super) fn message_text() -> impl Bundle {
    (
        MessageText,
        Text::new(""),
        TextFont::from_font_size(16.0),
        TextColor(ERROR_COLOR),
        TextLayout::justify(Justify::Center),
        Node {
            max_width: px(400),
            ..default()
        },
    )
}
/// A text box. Read-only boxes can still be selected and copied with Ctrl+C.
pub(super) fn text_box(value: String, mode: TextReadWriteMode) -> impl Bundle {
    (
        TextInput,
        // Clicks only focus entities with a tab index.
        TabIndex(0),
        EditableText::new(value),
        mode,
        // Without a cursor style, Bevy draws neither the cursor nor the selection.
        TextCursorStyle {
            color: TEXT_COLOR,
            selection_color: SELECTION,
            unfocused_selection_color: Color::NONE,
            selected_text_color: Some(Color::WHITE),
            selection_radius: 0.15,
        },
        TextFont::from_font_size(20.0),
        TextColor(TEXT_COLOR),
        Node {
            width: px(170),
            // A fixed height keeps the box clickable even when empty.
            height: px(40),
            padding: UiRect::axes(px(8), px(8)),
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(FIELD),
    )
}
pub(super) fn small_button(action: UiAction, label: &str) -> impl Bundle {
    (
        Button,
        action,
        Node {
            width: px(90),
            height: px(40),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(px(6)),
            ..default()
        },
        BackgroundColor(BUTTON),
        children![(
            Text::new(label),
            TextFont::from_font_size(16.0),
            TextColor(TEXT_COLOR),
        )],
    )
}
