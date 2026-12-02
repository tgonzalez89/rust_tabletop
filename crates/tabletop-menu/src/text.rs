//! Text fields shared by the games' menus.

use std::fmt::Display;

/// The longest player name, in characters.
pub const MAX_NAME: usize = 40;

/// The name of the person logged in, as a first guess at the player's name.
#[must_use]
pub fn default_name() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default()
        .trim()
        .chars()
        .take(MAX_NAME)
        .collect()
}

/// A player name as typed.
///
/// # Errors
///
/// Returns a message if it is too long.
pub fn parse_name(text: &str) -> Result<String, String> {
    let name = text.trim();
    if name.chars().count() > MAX_NAME {
        return Err(format!("A name has at most {MAX_NAME} characters"));
    }
    Ok(name.to_owned())
}

/// An error message as a sentence (capitalised).
#[must_use]
pub fn sentence(error: impl Display) -> String {
    let text = error.to_string();
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
