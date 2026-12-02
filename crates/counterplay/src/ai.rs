//! Legal actions (as a tree of choices) and a simple computer player.

use std::fmt;

use tabletop_core::LegalActions;
use tabletop_core::choice::{ActionTree, Choice, all_actions};
use tabletop_session::{AiProfile, RandomStrategy, SeatStatus, Strategy};

use crate::cards::Card;
use crate::game::{Action, Counterplay, Player, View};

/// One decision while building an action (see [`ActionTree`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Play this card (a Gift leads to choosing what to give).
    Play(Card),
    /// Give away this card.
    Give(Card),
    /// To this player.
    To(Player),
    /// Draw a card.
    Draw,
    /// Answer with a Cancel.
    Cancel,
    /// Let it happen.
    Pass,
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Play(card @ Card::Gift(_)) => write!(f, "play {card}..."),
            Self::Play(card) => write!(f, "play {card}"),
            Self::Give(card) => write!(f, "give {card}..."),
            Self::To(player) => write!(f, "to {player}"),
            Self::Draw => f.write_str("draw a card"),
            Self::Cancel => f.write_str("Cancel!"),
            Self::Pass => f.write_str("pass"),
        }
    }
}

impl View {
    /// The distinct cards in hand, in hand order.
    fn distinct_cards(&self) -> Vec<Card> {
        let mut distinct: Vec<Card> = Vec::new();
        for card in &self.hand {
            if !distinct.contains(card) {
                distinct.push(*card);
            }
        }
        distinct
    }

    /// Cards that can be given away with `gift` (the Gift itself only if there is a second
    /// copy).
    fn giveable(&self, gift: Card) -> Vec<Card> {
        let copies = self.hand.iter().filter(|c| **c == gift).count();
        self.distinct_cards()
            .into_iter()
            .filter(|card| *card != gift || copies > 1)
            .collect()
    }

    fn receivers(&self) -> impl Iterator<Item = Player> + '_ {
        self.table.iter().map(|(p, _)| *p).filter(|p| *p != self.me)
    }
}

impl ActionTree for View {
    type Action = Action;
    type Step = Step;

    fn options(&self, path: &[Step]) -> Vec<Choice<Step, Action>> {
        if self.outcome.is_some() {
            return Vec::new();
        }
        if let Some(window) = &self.window {
            if !path.is_empty() || !window.awaiting.contains(&self.me) {
                return Vec::new();
            }
            let mut options = vec![Choice::Done(Step::Pass, Action::Pass)];
            if self.hand.contains(&Card::Cancel) {
                options.push(Choice::Done(Step::Cancel, Action::Cancel));
            }
            return options;
        }
        if self.turn != Some(self.me) {
            return Vec::new();
        }
        match *path {
            [] => {
                let mut options: Vec<_> = self
                    .distinct_cards()
                    .into_iter()
                    .filter(|card| card.matches(self.lead))
                    .filter(|card| {
                        !matches!(card, Card::Gift(_)) || !self.giveable(*card).is_empty()
                    })
                    .map(|card| match card {
                        Card::Gift(_) => Choice::More(Step::Play(card)),
                        _ => Choice::Done(Step::Play(card), Action::Play(card)),
                    })
                    .collect();
                options.push(Choice::Done(Step::Draw, Action::Draw));
                options
            }
            [Step::Play(gift @ Card::Gift(_))]
                if self.hand.contains(&gift) && gift.matches(self.lead) =>
            {
                self.giveable(gift)
                    .into_iter()
                    .map(|card| Choice::More(Step::Give(card)))
                    .collect()
            }
            [Step::Play(gift @ Card::Gift(_)), Step::Give(card)]
                if self.giveable(gift).contains(&card) =>
            {
                self.receivers()
                    .map(|to| Choice::Done(Step::To(to), Action::Gift { gift, card, to }))
                    .collect()
            }
            _ => Vec::new(),
        }
    }
}

impl LegalActions for View {
    type Action = Action;

    /// Every leaf of the [`ActionTree`], so the two never disagree.
    fn legal_actions(&self) -> Vec<Action> {
        all_actions(self)
    }
}

/// Plays sensibly without looking ahead: sheds cards, saves Cancels for when they matter.
///
/// - In a window, it cancels only to protect itself (it would be skipped or receive a card),
///   to stop a player who is about to go out, or to restore its own Skip or Gift.
/// - On its turn it prefers a Gift (giving away its highest card to the player with the
///   fewest cards), then a Skip, then a number card, then drawing. It discards a Cancel only
///   when Cancels are all it holds.
#[derive(Debug, Clone, Copy, Default)]
pub struct SimpleStrategy;

impl Strategy<Counterplay> for SimpleStrategy {
    fn choose(&mut self, view: &View, _status: &SeatStatus<Counterplay>) -> Option<Action> {
        let legal = view.legal_actions();
        if legal.is_empty() {
            return None;
        }
        if let Some(window) = &view.window {
            let mine = window.actor == view.me;
            let hurts_me = window.target == view.me;
            let actor_cards = view
                .table
                .iter()
                .find(|(p, _)| *p == window.actor)
                .map_or(usize::MAX, |(_, n)| *n);
            let want = if mine {
                true
            } else {
                !(hurts_me || actor_cards <= 2)
            };
            let cancel = want != window.would_happen() && legal.contains(&Action::Cancel);
            return Some(if cancel { Action::Cancel } else { Action::Pass });
        }

        let leader = view
            .table
            .iter()
            .filter(|(p, _)| *p != view.me)
            .min_by_key(|(_, n)| *n)
            .map(|(p, _)| *p);
        let value = |card: &Card| match card {
            Card::Number(_, n) => u16::from(*n),
            Card::Skip(_) | Card::Gift(_) => 10,
            Card::Cancel => 0,
        };
        let gift = legal
            .iter()
            .filter(|a| matches!(a, Action::Gift { to, card, .. } if Some(*to) == leader && *card != Card::Cancel))
            .max_by_key(|a| match a {
                Action::Gift { card, .. } => value(card),
                _ => 0,
            });
        let skip = legal
            .iter()
            .find(|a| matches!(a, Action::Play(Card::Skip(_))));
        let number = legal
            .iter()
            .filter(|a| matches!(a, Action::Play(Card::Number(..))))
            .max_by_key(|a| match a {
                Action::Play(card) => value(card),
                _ => 0,
            });
        let only_cancels = view.hand.iter().all(|c| *c == Card::Cancel);
        let discard_cancel = only_cancels.then_some(&Action::Play(Card::Cancel));
        gift.or(skip)
            .or(number)
            .or(discard_cancel)
            .or(Some(&Action::Draw))
            .copied()
    }
}

const SIMPLE: AiProfile<Counterplay> = AiProfile {
    id: "simple",
    name: "Simple",
    make: || Box::new(SimpleStrategy),
};

const RANDOM: AiProfile<Counterplay> = AiProfile {
    id: "random",
    name: "Random",
    make: || Box::new(RandomStrategy::new(rand::random())),
};

/// The computer players of Counterplay, strongest first.
#[must_use]
pub fn ais() -> &'static [AiProfile<Counterplay>] {
    const AIS: &[AiProfile<Counterplay>] = &[SIMPLE, RANDOM];
    AIS
}

/// The computer player used when none is chosen (the strongest).
#[must_use]
pub const fn default_ai() -> AiProfile<Counterplay> {
    SIMPLE
}
