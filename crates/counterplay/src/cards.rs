//! Cards and the deck.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A card colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Color {
    /// Red.
    Red,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Yellow.
    Yellow,
}

impl Color {
    /// Every colour.
    pub const ALL: [Self; 4] = [Self::Red, Self::Green, Self::Blue, Self::Yellow];
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Yellow => "Yellow",
        })
    }
}

/// Highest number on a number card (numbers run from 1).
pub const MAX_NUMBER: u8 = 7;

/// A card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Card {
    /// A plain number card.
    Number(Color, u8),
    /// The next player loses their turn (can be cancelled).
    Skip(Color),
    /// Give one of your cards to a player of your choice (can be cancelled).
    Gift(Color),
    /// Played in response to a Skip, a Gift or another Cancel to undo it. On your own turn it
    /// can also be discarded on anything (it does not change the lead card).
    Cancel,
}

impl Card {
    /// The card's colour (Cancels have none).
    #[must_use]
    pub const fn color(self) -> Option<Color> {
        match self {
            Self::Number(color, _) | Self::Skip(color) | Self::Gift(color) => Some(color),
            Self::Cancel => None,
        }
    }

    /// Whether this card has an effect that opens a response window.
    #[must_use]
    pub const fn is_special(self) -> bool {
        matches!(self, Self::Skip(_) | Self::Gift(_))
    }

    /// Whether this card may be played on `lead` (the last coloured card played).
    #[must_use]
    pub fn matches(self, lead: Self) -> bool {
        let same_face = match (self, lead) {
            (Self::Number(_, a), Self::Number(_, b)) => a == b,
            (Self::Skip(_), Self::Skip(_)) | (Self::Gift(_), Self::Gift(_)) => true,
            _ => false,
        };
        self == Self::Cancel
            || same_face
            || (self.color().is_some() && self.color() == lead.color())
    }
}

impl fmt::Display for Card {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(color, n) => write!(f, "{color} {n}"),
            Self::Skip(color) => write!(f, "{color} Skip"),
            Self::Gift(color) => write!(f, "{color} Gift"),
            Self::Cancel => f.write_str("Cancel"),
        }
    }
}

/// A full, unshuffled deck: two of each number, Skip and Gift per colour, and six Cancels
/// (78 cards).
#[must_use]
pub fn deck() -> Vec<Card> {
    let mut cards = Vec::new();
    for _ in 0..2 {
        for color in Color::ALL {
            cards.extend((1..=MAX_NUMBER).map(|n| Card::Number(color, n)));
            cards.push(Card::Skip(color));
            cards.push(Card::Gift(color));
        }
    }
    cards.extend([Card::Cancel; 6]);
    cards
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_follows_colour_or_face() {
        let lead = Card::Number(Color::Red, 3);
        assert!(Card::Number(Color::Red, 5).matches(lead));
        assert!(Card::Number(Color::Blue, 3).matches(lead));
        assert!(Card::Skip(Color::Red).matches(lead));
        assert!(Card::Cancel.matches(lead));
        assert!(!Card::Number(Color::Blue, 4).matches(lead));
        assert!(!Card::Gift(Color::Green).matches(lead));
        assert!(Card::Gift(Color::Green).matches(Card::Gift(Color::Blue)));
    }

    #[test]
    fn the_deck_has_78_cards() {
        let deck = deck();
        assert_eq!(deck.len(), 78);
        assert_eq!(deck.iter().filter(|c| **c == Card::Cancel).count(), 6);
    }
}
