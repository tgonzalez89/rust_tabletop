//! Counterplay as a [`tabletop_core::Game`].
//!
//! Players take turns playing a card that matches the lead card's colour or face, or drawing.
//! The first to empty their hand wins.
//!
//! Skips and Gifts open a *response window*: every other player may answer with a Cancel
//! before the effect happens. A Cancel opens a new window in which the others (including the
//! original player) may cancel the Cancel, and so on. When a window closes with no Cancel, an
//! even number of Cancels means the effect happens; an odd number means it is undone.
//!
//! Windows are fair: if several players cancel at once, the one earliest in turn order after
//! the player who triggered the window wins, regardless of who was quicker. Silence until the
//! response timer runs out is a pass. A player whose turn timer runs out draws a card.

use std::fmt;
use std::time::Duration;

use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use tabletop_core::clock::{ResponseWindow, Timer, WindowError};
use tabletop_core::{Ctx, Events, Game, Reversal, Setup, Status, Visible};

use crate::cards::{Card, deck};

/// Fewest players.
pub const MIN_PLAYERS: u8 = 2;
/// Most players.
pub const MAX_PLAYERS: u8 = 5;
/// Largest starting hand.
pub const MAX_HAND_SIZE: u8 = 10;

/// A seat at the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Player(pub u8);

impl Player {
    const fn index(self) -> usize {
        self.0 as usize
    }
}

impl fmt::Display for Player {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Player {}", u16::from(self.0) + 1)
    }
}

/// Game options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Number of players ([`MIN_PLAYERS`] to [`MAX_PLAYERS`]).
    pub players: u8,
    /// Cards dealt to each player (1 to [`MAX_HAND_SIZE`]).
    pub hand_size: u8,
    /// Time for each turn; when it runs out the player draws a card. `None` for no limit.
    pub turn_time: Option<Duration>,
    /// Time each response window stays open; silence is a pass. `None` waits for everyone.
    pub response_time: Option<Duration>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            players: 3,
            hand_size: 7,
            turn_time: Some(Duration::from_secs(30)),
            response_time: Some(Duration::from_secs(5)),
        }
    }
}

/// How the game was won.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WinBy {
    /// The winner played their last card.
    EmptyHand,
    /// Everyone else left.
    LastStanding,
    /// Nobody could play or draw any more; the winner held the fewest cards.
    FewestCards,
}

/// How the game ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    /// Who won.
    pub winner: Player,
    /// How.
    pub by: WinBy,
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let how = match self.by {
            WinBy::EmptyHand => "played their last card",
            WinBy::LastStanding => "is the last player left",
            WinBy::FewestCards => "holds the fewest cards",
        };
        write!(f, "{} wins: {how}", self.winner)
    }
}

/// An input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    /// On your turn: play a number card, a Skip, or discard a Cancel.
    Play(Card),
    /// On your turn: play `gift` (a Gift card) to give `card` to `to`.
    Gift {
        /// The Gift card played.
        gift: Card,
        /// The card to give away.
        card: Card,
        /// Who receives it.
        to: Player,
    },
    /// On your turn: draw a card (ends your turn).
    Draw,
    /// In a response window: play a Cancel.
    Cancel,
    /// In a response window: let it happen.
    Pass,
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Play(card) => write!(f, "play {card}"),
            Self::Gift { gift, card, to } => write!(f, "play {gift}: give {card} to {to}"),
            Self::Draw => f.write_str("draw a card"),
            Self::Cancel => f.write_str("Cancel!"),
            Self::Pass => f.write_str("pass"),
        }
    }
}

/// Something that happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// Your starting hand (private).
    Dealt(Vec<Card>),
    /// A card was played on a turn.
    Played {
        /// Who played it.
        by: Player,
        /// The card.
        card: Card,
    },
    /// A player drew. The card is shown only to them.
    Drew {
        /// Who drew.
        by: Player,
        /// The card (only in the drawer's copy of the event).
        card: Option<Card>,
    },
    /// The draw pile and the discard pile are both empty.
    CouldNotDraw(Player),
    /// The discard pile was shuffled into a new draw pile.
    Reshuffled,
    /// A player's turn timer ran out.
    TurnTimedOut(Player),
    /// A response window opened (a Skip or Gift was played, or a Cancel answered).
    WindowOpened {
        /// Seats that may answer, in priority order.
        order: Vec<Player>,
        /// Game time when it closes, if limited.
        deadline: Option<Duration>,
    },
    /// A Cancel was played on the chain.
    Cancelled(Player),
    /// The chain resolved.
    Resolved {
        /// The card whose effect was in question.
        card: Card,
        /// Whether the effect happened (an even number of Cancels).
        happened: bool,
    },
    /// A player lost their turn.
    Skipped(Player),
    /// A card changed hands. The card is shown only to the giver and the receiver.
    Gifted {
        /// The giver.
        from: Player,
        /// The receiver.
        to: Player,
        /// The card (only in the two players' copies of the event).
        card: Option<Card>,
    },
    /// A player left; their hand was discarded.
    Left(Player),
    /// The game ended.
    GameOver(Outcome),
}

/// Why an action was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RuleError {
    /// The configuration is invalid.
    #[error("{0}")]
    Config(&'static str),
    /// The card is not in your hand.
    #[error("you do not hold that card")]
    NotInHand,
    /// The card does not match the lead card.
    #[error("that card does not match the lead card")]
    DoesNotMatch,
    /// Gifts are played with [`Action::Gift`].
    #[error("say what to give and to whom")]
    GiftNeedsTarget,
    /// The card is not a Gift.
    #[error("that is not a Gift card")]
    NotAGift,
    /// The gift's receiver is not in the game (or is you).
    #[error("you cannot give a card to that player")]
    BadReceiver,
    /// A response window is open.
    #[error("respond with Cancel or Pass")]
    WindowOpen,
    /// No response window is open.
    #[error("there is nothing to respond to")]
    NoWindow,
    /// Cancel without a Cancel card.
    #[error("you have no Cancel card")]
    NoCancel,
    /// The window refused the answer.
    #[error("{0}")]
    Window(#[from] WindowError),
}

/// The effect waiting in a response window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Effect {
    /// The player after the actor loses their turn.
    Skip,
    /// `card` (held aside) goes to `to`.
    Gift { card: Card, to: Player },
}

/// A Skip or Gift waiting for responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Chain {
    actor: Player,
    card: Card,
    effect: Effect,
    cancels: Vec<Player>,
    window: ResponseWindow<Player, ()>,
}

/// What a player sees of an open response window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowView {
    /// Who played the Skip or Gift.
    pub actor: Player,
    /// The Skip or Gift.
    pub card: Card,
    /// Who would be skipped, or who would receive the gift.
    pub target: Player,
    /// Cancels played so far (odd: the effect is currently undone).
    pub cancels: Vec<Player>,
    /// Seats that may still answer this window.
    pub awaiting: Vec<Player>,
    /// Game time when the window closes, if limited.
    pub deadline: Option<Duration>,
}

impl WindowView {
    /// Whether the effect happens if the window closes now.
    #[must_use]
    pub const fn would_happen(&self) -> bool {
        self.cancels.len().is_multiple_of(2)
    }
}

/// What one player sees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct View {
    /// The viewing seat.
    pub me: Player,
    /// Your cards.
    pub hand: Vec<Card>,
    /// Players still in the game with their number of cards, in turn order.
    pub table: Vec<(Player, usize)>,
    /// The card to match.
    pub lead: Card,
    /// Cards left in the draw pile.
    pub draw_pile: usize,
    /// Whose turn it is (`None` once the game is over).
    pub turn: Option<Player>,
    /// Game time when the current turn times out, if limited (and no window is open).
    pub turn_deadline: Option<Duration>,
    /// The open response window, if any.
    pub window: Option<WindowView>,
    /// The result, once the game is over.
    pub outcome: Option<Outcome>,
}

/// The complete game state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counterplay {
    config: Config,
    /// Every seat, in turn order.
    seats: Vec<Player>,
    /// Seats still playing.
    active: Vec<Player>,
    /// Hands, indexed by seat number.
    hands: Vec<Vec<Card>>,
    draw: Vec<Card>,
    discard: Vec<Card>,
    lead: Card,
    turn: Player,
    turn_timer: Timer,
    chain: Option<Chain>,
    /// Consecutive turns in which nothing could be played or drawn.
    stalled: usize,
    outcome: Option<Outcome>,
}

impl Counterplay {
    /// A player's hand (empty for unknown seats).
    #[must_use]
    pub fn hand(&self, player: Player) -> &[Card] {
        self.hands.get(player.index()).map_or(&[], Vec::as_slice)
    }

    /// The card to match.
    #[must_use]
    pub const fn lead(&self) -> Card {
        self.lead
    }

    /// Players still in the game, in turn order.
    #[must_use]
    pub fn active(&self) -> &[Player] {
        &self.active
    }

    fn hand_mut(&mut self, player: Player) -> Option<&mut Vec<Card>> {
        self.hands.get_mut(player.index())
    }

    fn holds(&self, player: Player, card: Card) -> bool {
        self.hand(player).contains(&card)
    }

    /// Remove one `card` from `player`'s hand.
    fn take(&mut self, player: Player, card: Card) -> Result<(), RuleError> {
        let hand = self.hand_mut(player).ok_or(RuleError::NotInHand)?;
        let at = hand
            .iter()
            .position(|c| *c == card)
            .ok_or(RuleError::NotInHand)?;
        hand.remove(at);
        Ok(())
    }

    fn give(&mut self, player: Player, card: Card) {
        if let Some(hand) = self.hand_mut(player) {
            hand.push(card);
        }
    }

    fn is_active(&self, player: Player) -> bool {
        self.active.contains(&player)
    }

    /// The next active seat after `player` in turn order (works for seats that left).
    fn after(&self, player: Player) -> Player {
        let start = self.seats.iter().position(|s| *s == player).unwrap_or(0);
        self.seats
            .iter()
            .cycle()
            .skip(start + 1)
            .take(self.seats.len())
            .copied()
            .find(|s| self.is_active(*s))
            .unwrap_or(player)
    }

    /// Active seats after `player`, in turn order, excluding `player`.
    fn others_after(&self, player: Player) -> Vec<Player> {
        let mut order = Vec::new();
        let mut seat = self.after(player);
        while seat != player && !order.contains(&seat) {
            order.push(seat);
            seat = self.after(seat);
        }
        order
    }

    fn start_turn(&mut self, player: Player, now: Duration) {
        self.turn = player;
        self.turn_timer.start(now, self.config.turn_time);
    }

    fn end_turn(&mut self, now: Duration) {
        self.start_turn(self.after(self.turn), now);
    }

    fn finish(&mut self, winner: Player, by: WinBy) -> Visible<Player, Event> {
        let outcome = Outcome { winner, by };
        self.outcome = Some(outcome);
        self.turn_timer.stop();
        self.chain = None;
        Visible::public(Event::GameOver(outcome))
    }

    /// End the game if someone (checked in turn order from `from`) has no cards left.
    fn check_empty_hands(&mut self, from: Player) -> Option<Visible<Player, Event>> {
        let mut order = vec![from];
        order.extend(self.others_after(from));
        let winner = order
            .into_iter()
            .find(|p| self.is_active(*p) && self.hand(*p).is_empty())?;
        Some(self.finish(winner, WinBy::EmptyHand))
    }

    /// Draw a card for `player`, reshuffling the discard pile if needed.
    fn draw_for(&mut self, player: Player, ctx: &mut Ctx<'_>) -> Events<Self> {
        let mut events = Vec::new();
        if self.draw.is_empty() && self.discard.len() > 1 {
            // Keep the top card; shuffle the rest into a new draw pile.
            let top = self.discard.pop();
            self.draw.append(&mut self.discard);
            self.draw.shuffle(ctx.rng);
            self.discard.extend(top);
            events.push(Visible::public(Event::Reshuffled));
        }
        if let Some(card) = self.draw.pop() {
            self.give(player, card);
            self.stalled = 0;
            events.push(Visible::private(
                player,
                Event::Drew {
                    by: player,
                    card: Some(card),
                },
            ));
            events.push(Visible::except_seats(
                vec![player],
                Event::Drew {
                    by: player,
                    card: None,
                },
            ));
        } else {
            self.stalled += 1;
            events.push(Visible::public(Event::CouldNotDraw(player)));
        }
        events
    }

    /// After a turn without a played card: end the turn, or the game if nobody can move.
    fn after_draw(&mut self, now: Duration) -> Option<Visible<Player, Event>> {
        if self.stalled >= self.active.len() {
            let winner = self
                .active
                .iter()
                .copied()
                .min_by_key(|p| self.hand(*p).len())
                .unwrap_or(self.turn);
            return Some(self.finish(winner, WinBy::FewestCards));
        }
        self.end_turn(now);
        None
    }

    fn open_window(&self, after: Player, now: Duration) -> ResponseWindow<Player, ()> {
        ResponseWindow::open(self.others_after(after), now, self.config.response_time)
    }

    fn window_opened(window: &ResponseWindow<Player, ()>) -> Visible<Player, Event> {
        Visible::public(Event::WindowOpened {
            order: window.order().to_vec(),
            deadline: window.deadline(),
        })
    }

    /// Start a chain for a Skip or Gift just played by the player on turn.
    fn start_chain(&mut self, card: Card, effect: Effect, now: Duration) -> Events<Self> {
        let actor = self.turn;
        self.turn_timer.stop();
        let window = self.open_window(actor, now);
        let opened = Self::window_opened(&window);
        self.chain = Some(Chain {
            actor,
            card,
            effect,
            cancels: Vec::new(),
            window,
        });
        // With no one else left to answer, the chain resolves at once.
        let mut events = vec![opened];
        events.extend(self.settle(now));
        events
    }

    /// Close the open window if it is over: a Cancel reopens it for the others, otherwise
    /// the chain resolves.
    fn settle(&mut self, now: Duration) -> Events<Self> {
        let mut events = Vec::new();
        loop {
            let Some(chain) = &self.chain else {
                return events;
            };
            if !chain.window.is_closed(now) {
                return events;
            }
            let Some((canceller, ())) = chain.window.winner() else {
                events.extend(self.resolve(now));
                return events;
            };
            // Only the winning Cancel is spent; slower Cancels stay in their owners' hands.
            if self.take(canceller, Card::Cancel).is_ok() {
                self.discard.push(Card::Cancel);
            }
            let window = self.open_window(canceller, now);
            events.push(Visible::public(Event::Cancelled(canceller)));
            events.push(Self::window_opened(&window));
            if let Some(chain) = &mut self.chain {
                chain.cancels.push(canceller);
                chain.window = window;
            }
        }
    }

    fn resolve(&mut self, now: Duration) -> Events<Self> {
        let Some(chain) = self.chain.take() else {
            return Vec::new();
        };
        let happened = chain.cancels.len().is_multiple_of(2);
        let mut events = vec![Visible::public(Event::Resolved {
            card: chain.card,
            happened,
        })];
        let mut next = self.after(chain.actor);
        match chain.effect {
            Effect::Skip if happened => {
                events.push(Visible::public(Event::Skipped(next)));
                next = self.after(next);
            }
            Effect::Skip => {}
            Effect::Gift { card, to } if happened && self.is_active(to) => {
                self.give(to, card);
                events.push(Visible::to_seats(
                    vec![chain.actor, to],
                    Event::Gifted {
                        from: chain.actor,
                        to,
                        card: Some(card),
                    },
                ));
                events.push(Visible::except_seats(
                    vec![chain.actor, to],
                    Event::Gifted {
                        from: chain.actor,
                        to,
                        card: None,
                    },
                ));
            }
            Effect::Gift { card, .. } => {
                // Undone: the card goes back (or to the discard pile if its owner left).
                if self.is_active(chain.actor) {
                    self.give(chain.actor, card);
                } else {
                    self.discard.insert(0, card);
                }
            }
        }
        if let Some(over) = self.check_empty_hands(chain.actor) {
            events.push(over);
            return events;
        }
        self.start_turn(next, now);
        events
    }

    fn respond(
        &mut self,
        seat: Player,
        action: Action,
        now: Duration,
    ) -> Result<Events<Self>, RuleError> {
        let response = match action {
            Action::Cancel if self.holds(seat, Card::Cancel) => Some(()),
            Action::Cancel => return Err(RuleError::NoCancel),
            Action::Pass => None,
            Action::Play(_) | Action::Gift { .. } | Action::Draw => {
                return Err(RuleError::WindowOpen);
            }
        };
        if let Some(chain) = &mut self.chain {
            chain.window.answer(seat, response)?;
        }
        Ok(self.settle(now))
    }

    fn play_turn(
        &mut self,
        seat: Player,
        action: Action,
        ctx: &mut Ctx<'_>,
    ) -> Result<Events<Self>, RuleError> {
        let now = ctx.now;
        match action {
            Action::Draw => {
                let mut events = self.draw_for(seat, ctx);
                events.extend(self.after_draw(now));
                Ok(events)
            }
            Action::Play(card) => {
                if !self.holds(seat, card) {
                    return Err(RuleError::NotInHand);
                }
                if !card.matches(self.lead) {
                    return Err(RuleError::DoesNotMatch);
                }
                if matches!(card, Card::Gift(_)) {
                    return Err(RuleError::GiftNeedsTarget);
                }
                self.take(seat, card)?;
                self.discard.push(card);
                self.stalled = 0;
                if card != Card::Cancel {
                    self.lead = card;
                }
                let mut events = vec![Visible::public(Event::Played { by: seat, card })];
                if card.is_special() {
                    events.extend(self.start_chain(card, Effect::Skip, now));
                } else if let Some(over) = self.check_empty_hands(seat) {
                    events.push(over);
                } else {
                    self.end_turn(now);
                }
                Ok(events)
            }
            Action::Gift { gift, card, to } => {
                if !matches!(gift, Card::Gift(_)) {
                    return Err(RuleError::NotAGift);
                }
                if !gift.matches(self.lead) {
                    return Err(RuleError::DoesNotMatch);
                }
                if to == seat || !self.is_active(to) {
                    return Err(RuleError::BadReceiver);
                }
                self.take(seat, gift)?;
                self.take(seat, card)?;
                self.discard.push(gift);
                self.lead = gift;
                self.stalled = 0;
                let mut events = vec![Visible::public(Event::Played {
                    by: seat,
                    card: gift,
                })];
                events.extend(self.start_chain(gift, Effect::Gift { card, to }, now));
                Ok(events)
            }
            Action::Cancel | Action::Pass => Err(RuleError::NoWindow),
        }
    }

    fn window_view(&self, chain: &Chain) -> WindowView {
        WindowView {
            actor: chain.actor,
            card: chain.card,
            target: match chain.effect {
                Effect::Skip => self.after(chain.actor),
                Effect::Gift { to, .. } => to,
            },
            cancels: chain.cancels.clone(),
            awaiting: chain.window.awaiting(),
            deadline: chain.window.deadline(),
        }
    }
}

impl Game for Counterplay {
    type Seat = Player;
    type Config = Config;
    type Action = Action;
    type Event = Event;
    type View = View;
    type Outcome = Outcome;
    type Error = RuleError;

    fn seats(config: &Config) -> Result<Vec<Player>, RuleError> {
        if !(MIN_PLAYERS..=MAX_PLAYERS).contains(&config.players) {
            return Err(RuleError::Config("Counterplay is for 2 to 5 players"));
        }
        if !(1..=MAX_HAND_SIZE).contains(&config.hand_size) {
            return Err(RuleError::Config("hands must have 1 to 10 cards"));
        }
        Ok((0..config.players).map(Player).collect())
    }

    fn new(config: &Config, ctx: &mut Ctx<'_>) -> Result<Setup<Self>, RuleError> {
        let seats = Self::seats(config)?;
        let mut draw = deck();
        draw.shuffle(ctx.rng);

        let mut hands = Vec::new();
        let mut events = Vec::new();
        for &seat in &seats {
            let at = draw.len().saturating_sub(usize::from(config.hand_size));
            let hand = draw.split_off(at);
            events.push(Visible::private(seat, Event::Dealt(hand.clone())));
            hands.push(hand);
        }
        // Turn up cards until a number card leads.
        let mut discard = Vec::new();
        let lead = loop {
            match draw.pop() {
                Some(card @ Card::Number(..)) => break card,
                Some(card) => discard.push(card),
                None => return Err(RuleError::Config("the deck ran out while dealing")),
            }
        };
        discard.push(lead);

        let first = seats.first().copied().unwrap_or(Player(0));
        let state = Self {
            config: *config,
            active: seats.clone(),
            seats,
            hands,
            draw,
            discard,
            lead,
            turn: first,
            turn_timer: Timer::starting(ctx.now, config.turn_time),
            chain: None,
            stalled: 0,
            outcome: None,
        };
        Ok(Setup { state, events })
    }

    fn status(&self) -> Status<Player, Outcome> {
        if let Some(outcome) = self.outcome {
            return Status::Finished(outcome);
        }
        match &self.chain {
            Some(chain) => Status::Awaiting(chain.window.awaiting()),
            None => Status::Awaiting(vec![self.turn]),
        }
    }

    fn apply(
        &mut self,
        seat: Player,
        action: Action,
        ctx: &mut Ctx<'_>,
    ) -> Result<Events<Self>, RuleError> {
        if self.chain.is_some() {
            self.respond(seat, action, ctx.now)
        } else {
            self.play_turn(seat, action, ctx)
        }
    }

    fn reversal(&self, _seat: Player, action: &Action) -> Reversal {
        match action {
            // Seen by everyone: the others must agree, since they may have planned on it
            // (and a gift's receiver has seen the card).
            Action::Play(_) | Action::Gift { .. } => Reversal::WithConsent,
            // A drawn card cannot be unseen; answers in a window are part of a race.
            Action::Draw | Action::Cancel | Action::Pass => Reversal::Never,
        }
    }

    fn view(&self, seat: Player) -> View {
        View {
            me: seat,
            hand: self.hand(seat).to_vec(),
            table: self
                .active
                .iter()
                .map(|p| (*p, self.hand(*p).len()))
                .collect(),
            lead: self.lead,
            draw_pile: self.draw.len(),
            turn: self.outcome.is_none().then_some(self.turn),
            turn_deadline: self.turn_timer.deadline(),
            window: self.chain.as_ref().map(|chain| self.window_view(chain)),
            outcome: self.outcome,
        }
    }

    fn deadline(&self) -> Option<Duration> {
        if self.outcome.is_some() {
            return None;
        }
        match &self.chain {
            Some(chain) => chain.window.deadline(),
            None => self.turn_timer.deadline(),
        }
    }

    fn on_timeout(&mut self, ctx: &mut Ctx<'_>) -> Events<Self> {
        let now = ctx.now;
        if self.chain.is_some() {
            // Silent seats pass.
            return self.settle(now);
        }
        if !self.turn_timer.expired(now) {
            return Vec::new();
        }
        let player = self.turn;
        let mut events = vec![Visible::public(Event::TurnTimedOut(player))];
        events.extend(self.draw_for(player, ctx));
        events.extend(self.after_draw(now));
        events
    }

    fn on_leave(&mut self, seat: Player, ctx: &mut Ctx<'_>) -> Events<Self> {
        if self.outcome.is_some() || !self.is_active(seat) {
            return Vec::new();
        }
        let now = ctx.now;
        self.active.retain(|p| *p != seat);
        let hand = self.hand_mut(seat).map_or_default(std::mem::take);
        // The hand goes under the discard pile, so it comes back after a reshuffle.
        self.discard.splice(0..0, hand);
        let mut events = vec![Visible::public(Event::Left(seat))];

        if let [last] = self.active.as_slice() {
            let last = *last;
            events.push(self.finish(last, WinBy::LastStanding));
            return events;
        }
        if let Some(chain) = &mut self.chain {
            chain.window.remove(seat);
            events.extend(self.settle(now));
        } else if self.turn == seat {
            self.end_turn(now);
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cards::Color::{Blue, Green, Red, Yellow};
    use tabletop_core::LegalActions;

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    const P0: Player = Player(0);
    const P1: Player = Player(1);
    const P2: Player = Player(2);

    /// A three-player table with known hands; P0 to play on a Red 3.
    fn table(hands: [Vec<Card>; 3]) -> Counterplay {
        Counterplay {
            config: Config {
                players: 3,
                hand_size: 3,
                turn_time: Some(secs(30)),
                response_time: Some(secs(5)),
            },
            seats: vec![P0, P1, P2],
            active: vec![P0, P1, P2],
            hands: hands.into(),
            draw: vec![Card::Number(Yellow, 1), Card::Number(Yellow, 2)],
            discard: vec![Card::Number(Red, 3)],
            lead: Card::Number(Red, 3),
            turn: P0,
            turn_timer: Timer::starting(Duration::ZERO, Some(secs(30))),
            chain: None,
            stalled: 0,
            outcome: None,
        }
    }

    struct Table {
        game: Counterplay,
        rng: tabletop_core::GameRng,
    }

    impl Table {
        fn new(hands: [Vec<Card>; 3]) -> Self {
            use rand::SeedableRng;
            Self {
                game: table(hands),
                rng: tabletop_core::GameRng::seed_from_u64(1),
            }
        }

        fn act(
            &mut self,
            seat: Player,
            action: Action,
            at: u64,
        ) -> Result<Events<Counterplay>, RuleError> {
            if !self.game.status().awaits(&seat) {
                return Err(RuleError::NoWindow);
            }
            let mut ctx = Ctx {
                rng: &mut self.rng,
                now: secs(at),
            };
            self.game.apply(seat, action, &mut ctx)
        }

        fn timeout(&mut self, at: u64) -> Events<Counterplay> {
            let mut ctx = Ctx {
                rng: &mut self.rng,
                now: secs(at),
            };
            self.game.on_timeout(&mut ctx)
        }

        fn leave(&mut self, seat: Player, at: u64) -> Events<Counterplay> {
            let mut ctx = Ctx {
                rng: &mut self.rng,
                now: secs(at),
            };
            self.game.on_leave(seat, &mut ctx)
        }
    }

    fn red(n: u8) -> Card {
        Card::Number(Red, n)
    }

    #[test]
    fn number_cards_pass_the_turn() -> Result<(), RuleError> {
        let mut t = Table::new([vec![red(5), red(6)], vec![red(1)], vec![red(2)]]);
        t.act(P0, Action::Play(red(5)), 1)?;
        assert_eq!(t.game.status(), Status::Awaiting(vec![P1]));
        assert_eq!(t.game.lead(), red(5));
        assert_eq!(
            t.act(P1, Action::Play(Card::Number(Blue, 4)), 2),
            Err(RuleError::NotInHand)
        );
        Ok(())
    }

    #[test]
    fn simultaneous_cancels_go_to_the_earliest_seat_in_turn_order() -> Result<(), RuleError> {
        let mut t = Table::new([
            vec![Card::Skip(Red), red(1)],
            vec![Card::Cancel, red(2)],
            vec![Card::Cancel, red(3)],
        ]);
        t.act(P0, Action::Play(Card::Skip(Red)), 1)?;
        assert_eq!(t.game.status(), Status::Awaiting(vec![P1, P2]));
        // P2 is faster, but P1 comes first after P0: the window waits for P1.
        t.act(P2, Action::Cancel, 2)?;
        assert!(t.game.chain.as_ref().is_some_and(|c| c.cancels.is_empty()));
        t.act(P1, Action::Cancel, 3)?;
        let chain = t.game.chain.as_ref().ok_or(RuleError::NoWindow)?;
        assert_eq!(chain.cancels, vec![P1]);
        assert_eq!(t.game.hand(P1), &[red(2)], "P1's Cancel was spent");
        assert_eq!(t.game.hand(P2), &[Card::Cancel, red(3)], "P2 keeps theirs");
        // The new window is for everyone but P1, starting after P1.
        assert_eq!(t.game.status(), Status::Awaiting(vec![P2, P0]));
        Ok(())
    }

    #[test]
    fn cancel_chains_resolve_by_parity() -> Result<(), RuleError> {
        let mut t = Table::new([
            vec![Card::Skip(Red), Card::Cancel, red(1)],
            vec![Card::Cancel, red(2)],
            vec![red(3)],
        ]);
        t.act(P0, Action::Play(Card::Skip(Red)), 1)?;
        t.act(P1, Action::Cancel, 2)?; // 1 Cancel: undone
        t.act(P2, Action::Pass, 3)?;
        t.act(P0, Action::Cancel, 3)?; // 2 Cancels: happens again
        // Window for P1, P2: both pass.
        t.act(P1, Action::Pass, 4)?;
        let events = t.act(P2, Action::Pass, 4)?;
        assert!(events.iter().any(|e| e.event
            == Event::Resolved {
                card: Card::Skip(Red),
                happened: true
            }));
        assert!(events.iter().any(|e| e.event == Event::Skipped(P1)));
        assert_eq!(t.game.status(), Status::Awaiting(vec![P2]));
        Ok(())
    }

    #[test]
    fn a_silent_window_times_out_as_passes() -> Result<(), RuleError> {
        let mut t = Table::new([vec![Card::Skip(Red), red(1)], vec![red(2)], vec![red(3)]]);
        t.act(P0, Action::Play(Card::Skip(Red)), 1)?;
        assert_eq!(t.game.deadline(), Some(secs(6)));
        let events = t.timeout(6);
        assert!(events.iter().any(|e| e.event == Event::Skipped(P1)));
        assert_eq!(t.game.status(), Status::Awaiting(vec![P2]));
        // P2's turn timer starts when the window closes.
        assert_eq!(t.game.deadline(), Some(secs(36)));
        Ok(())
    }

    #[test]
    fn a_turn_timeout_draws_a_card() {
        let mut t = Table::new([vec![red(1)], vec![red(2)], vec![red(3)]]);
        assert_eq!(t.timeout(29), Vec::new());
        let events = t.timeout(30);
        assert!(events.iter().any(|e| e.event == Event::TurnTimedOut(P0)));
        assert_eq!(t.game.hand(P0).len(), 2);
        assert_eq!(t.game.status(), Status::Awaiting(vec![P1]));
    }

    #[test]
    fn gifts_are_seen_only_by_the_two_players() -> Result<(), RuleError> {
        let mut t = Table::new([
            vec![Card::Gift(Red), Card::Number(Green, 7), red(1)],
            vec![red(2)],
            vec![red(3)],
        ]);
        let gift = Action::Gift {
            gift: Card::Gift(Red),
            card: Card::Number(Green, 7),
            to: P2,
        };
        t.act(P0, gift, 1)?;
        t.act(P1, Action::Pass, 2)?;
        let events = t.act(P2, Action::Pass, 2)?;
        let gifted: Vec<_> = events
            .iter()
            .filter(|e| matches!(e.event, Event::Gifted { .. }))
            .collect();
        for seat in [P0, P1, P2] {
            let seen: Vec<_> = gifted
                .iter()
                .filter(|e| e.audience.includes(&seat))
                .collect();
            assert_eq!(seen.len(), 1, "{seat} sees exactly one gift event");
            let card = match seen.first().map(|e| &e.event) {
                Some(Event::Gifted { card, .. }) => *card,
                _ => None,
            };
            let expected = (seat != P1).then_some(Card::Number(Green, 7));
            assert_eq!(card, expected, "{seat}");
        }
        assert!(t.game.hand(P2).contains(&Card::Number(Green, 7)));
        Ok(())
    }

    #[test]
    fn a_cancelled_gift_returns_the_card() -> Result<(), RuleError> {
        let mut t = Table::new([
            vec![Card::Gift(Red), red(7), red(1)],
            vec![Card::Cancel, red(2)],
            vec![red(3)],
        ]);
        t.act(
            P0,
            Action::Gift {
                gift: Card::Gift(Red),
                card: red(7),
                to: P1,
            },
            1,
        )?;
        t.act(P1, Action::Cancel, 2)?;
        t.timeout(10);
        assert_eq!(t.game.hand(P0), &[red(1), red(7)]);
        assert_eq!(t.game.hand(P1), &[red(2)]);
        Ok(())
    }

    #[test]
    fn leaving_mid_window_lets_the_others_finish_it() -> Result<(), RuleError> {
        let mut t = Table::new([vec![Card::Skip(Red), red(1)], vec![red(2)], vec![red(3)]]);
        t.act(P0, Action::Play(Card::Skip(Red)), 1)?;
        t.act(P2, Action::Pass, 2)?;
        // P1 was the only one left to answer; leaving closes the window.
        let events = t.leave(P1, 3);
        assert!(events.iter().any(|e| e.event == Event::Left(P1)));
        assert!(
            events
                .iter()
                .any(|e| matches!(e.event, Event::Resolved { .. }))
        );
        assert_eq!(t.game.active(), &[P0, P2]);
        assert_eq!(t.game.hand(P1), &[] as &[Card]);
        Ok(())
    }

    #[test]
    fn the_last_player_standing_wins() {
        let mut t = Table::new([vec![red(1)], vec![red(2)], vec![red(3)]]);
        t.leave(P0, 1);
        assert_eq!(
            t.game.status(),
            Status::Awaiting(vec![P1]),
            "the turn moves on"
        );
        t.leave(P2, 2);
        assert_eq!(
            t.game.status(),
            Status::Finished(Outcome {
                winner: P1,
                by: WinBy::LastStanding
            })
        );
    }

    #[test]
    fn playing_the_last_card_wins() -> Result<(), RuleError> {
        let mut t = Table::new([vec![red(9)], vec![red(2)], vec![red(3)]]);
        t.act(P0, Action::Play(red(9)), 1)?;
        assert_eq!(
            t.game.status(),
            Status::Finished(Outcome {
                winner: P0,
                by: WinBy::EmptyHand
            })
        );
        Ok(())
    }

    #[test]
    fn a_gift_is_chosen_in_three_steps() {
        use crate::ai::Step;
        use tabletop_core::choice::{ActionTree, Choice};
        let t = Table::new([
            vec![Card::Gift(Red), red(7), red(7)],
            vec![red(2)],
            vec![red(3)],
        ]);
        let view = t.game.view(P0);
        let gift = Step::Play(Card::Gift(Red));
        assert!(view.options(&[]).contains(&Choice::More(gift)));
        assert_eq!(
            view.options(&[gift]),
            vec![Choice::More(Step::Give(red(7)))],
            "one entry per distinct card; the only Gift cannot give itself"
        );
        let receivers = view.options(&[gift, Step::Give(red(7))]);
        assert_eq!(receivers.len(), 2);
        assert!(receivers.contains(&Choice::Done(
            Step::To(P2),
            Action::Gift {
                gift: Card::Gift(Red),
                card: red(7),
                to: P2
            }
        )));
        assert_eq!(
            view.options(&[gift, Step::Give(Card::Cancel)]),
            Vec::new(),
            "not in hand"
        );
    }

    #[test]
    fn legal_actions_follow_the_situation() -> Result<(), RuleError> {
        let mut t = Table::new([
            vec![Card::Skip(Red), Card::Number(Blue, 4)],
            vec![Card::Cancel],
            vec![red(3)],
        ]);
        let mine = t.game.view(P0).legal_actions();
        assert!(mine.contains(&Action::Play(Card::Skip(Red))));
        assert!(mine.contains(&Action::Draw));
        assert!(!mine.contains(&Action::Play(Card::Number(Blue, 4))));
        assert_eq!(t.game.view(P1).legal_actions(), Vec::new());

        t.act(P0, Action::Play(Card::Skip(Red)), 1)?;
        assert_eq!(
            t.game.view(P1).legal_actions(),
            vec![Action::Pass, Action::Cancel]
        );
        assert_eq!(t.game.view(P2).legal_actions(), vec![Action::Pass]);
        Ok(())
    }
}
