//! What a front end shows, rebuilt from the updates of a table's seats.

use std::fmt;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use tabletop_core::{Game, NetGame};
use tabletop_session::{Ask, Notice, SeatHandle, SeatStatus, Update};

use crate::Table;

/// Something [`Model::poll`] picked up, for front ends that narrate the game.
#[derive(Debug, Clone)]
pub enum Happening<G: Game> {
    /// A new state, with the events seen by the seat it came to.
    State {
        /// That seat, or `None` for the watched seat.
        source: Option<G::Seat>,
        /// What happened since the previous state.
        events: Vec<G::Event>,
    },
    /// An action of a seat played here was refused.
    Rejected(String),
    /// News from the session.
    Notice(Notice<G::Seat>),
    /// The game is gone: every update source has closed.
    Closed,
}

/// The latest view and status of a game, and the session news around it.
#[derive(Debug)]
pub struct Model<G: Game> {
    view: Option<G::View>,
    /// The latest view of each seat played here (they differ when the game hides things).
    views: Vec<(G::Seat, G::View)>,
    status: Option<SeatStatus<G>>,
    active: Option<G::Seat>,
    seq: u64,
    message: Option<String>,
    closed: bool,
    suspended: bool,
    /// Why the connection ended, when known.
    end_reason: Option<String>,
    /// The open request: its id, who asked and what for.
    proposal: Option<(u64, G::Seat, Ask)>,
    /// Game time of the latest state, and when it arrived (to run clocks between updates).
    clock_base: Option<(Duration, Instant)>,
}

impl<G: Game> Default for Model<G> {
    fn default() -> Self {
        Self {
            view: None,
            views: Vec::new(),
            status: None,
            active: None,
            seq: 0,
            message: None,
            closed: false,
            suspended: false,
            end_reason: None,
            proposal: None,
            clock_base: None,
        }
    }
}

impl<G: NetGame> Model<G>
where
    G::Seat: fmt::Display,
{
    /// Apply every pending update of `table`'s seats, returning what happened in order.
    pub fn poll(&mut self, table: &Table<G>) -> Vec<Happening<G>> {
        let mut happened = Vec::new();
        let mut open = 0;
        for handle in table.controlled() {
            loop {
                match handle.try_recv() {
                    Ok(Some(update)) => happened.extend(self.apply(update, Some(handle.seat()))),
                    Ok(None) => {
                        open += 1;
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        if let Some(watch) = table.watch() {
            loop {
                match watch.try_recv() {
                    Ok(update) => happened.extend(self.apply(update, None)),
                    Err(TryRecvError::Empty) => {
                        open += 1;
                        break;
                    }
                    Err(TryRecvError::Disconnected) => break,
                }
            }
        }
        if open == 0 && !self.closed {
            self.closed = true;
            self.end_reason = table.end_reason();
            happened.push(Happening::Closed);
        }
        happened
    }
}

impl<G: Game> Model<G>
where
    G::Seat: fmt::Display,
{
    fn apply(&mut self, update: Update<G>, source: Option<G::Seat>) -> Option<Happening<G>> {
        match update {
            Update::State {
                seq,
                at,
                view,
                status,
                events,
                ..
            } => {
                if status.your_turn && source.is_some() {
                    self.active = source;
                } else if self.active == source {
                    self.active = None;
                }
                if status.outcome.is_some() {
                    self.active = None;
                }
                if seq > self.seq {
                    self.clock_base = Some((at, Instant::now()));
                }
                self.seq = self.seq.max(seq);
                if let Some(seat) = source {
                    match self.views.iter_mut().find(|(s, _)| *s == seat) {
                        Some((_, latest)) => latest.clone_from(&view),
                        None => self.views.push((seat, view.clone())),
                    }
                }
                self.view = Some(view);
                self.status = Some(status);
                Some(Happening::State { source, events })
            }
            // The watched copy repeats rejections meant for whoever plays the watched seat.
            Update::Rejected { .. } if source.is_none() => None,
            Update::Rejected { error } => {
                self.message = Some(error.clone());
                Some(Happening::Rejected(error))
            }
            Update::Notice(notice) => {
                self.suspended |= notice == Notice::Suspended;
                self.settle(&notice);
                self.message = Some(notice.to_string());
                Some(Happening::Notice(notice))
            }
        }
    }

    /// Keep track of the open request.
    fn settle(&mut self, notice: &Notice<G::Seat>) {
        let open = self.proposal.as_ref().map(|(id, _, ask)| (*id, *ask));
        let settled = match notice {
            Notice::Proposed { id, by, ask } => {
                self.proposal = Some((*id, *by, *ask));
                return;
            }
            Notice::Declined { id, .. } | Notice::Withdrawn { id, .. } => {
                open.is_some_and(|(open, _)| open == *id)
            }
            Notice::Suspended => true,
            // What an agreed request does.
            Notice::Undone => open.is_some_and(|(_, ask)| ask == Ask::Undo),
            Notice::Paused => open.is_some_and(|(_, ask)| ask == Ask::Pause),
            _ => false,
        };
        if settled {
            self.proposal = None;
        }
    }

    /// The latest view.
    #[must_use]
    pub const fn view(&self) -> Option<&G::View> {
        self.view.as_ref()
    }

    /// The latest view of `seat`, if it is played here. With several seats played here (a
    /// hot-seat game), [`Model::view`] is whichever arrived last; use this to show each seat
    /// only what it may see.
    #[must_use]
    pub fn view_of(&self, seat: G::Seat) -> Option<&G::View> {
        self.views
            .iter()
            .find(|(s, _)| *s == seat)
            .map(|(_, view)| view)
    }

    /// The latest status.
    #[must_use]
    pub const fn status(&self) -> Option<&SeatStatus<G>> {
        self.status.as_ref()
    }

    /// The latest state's sequence number (0 before the first).
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// The seat played here whose input is awaited.
    #[must_use]
    pub const fn active(&self) -> Option<G::Seat> {
        self.active
    }

    /// The seat whose input is awaited, if it is played here.
    #[must_use]
    pub fn active_seat<'t>(&self, table: &'t Table<G>) -> Option<&'t SeatHandle<G>>
    where
        G: NetGame,
    {
        let seat = self.active?;
        table
            .controlled()
            .iter()
            .find(|handle| handle.seat() == seat)
    }

    /// The game result, once known.
    #[must_use]
    pub fn outcome(&self) -> Option<&G::Outcome> {
        self.status.as_ref().and_then(|s| s.outcome.as_ref())
    }

    /// Whether the game is paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.paused)
    }

    /// Whether the session is gone (every update source closed).
    #[must_use]
    pub const fn is_closed(&self) -> bool {
        self.closed
    }

    /// Whether the host stopped the game to continue it later.
    #[must_use]
    pub const fn is_suspended(&self) -> bool {
        self.suspended
    }

    /// Whether there is nothing more to play: the game has a result or the session is gone.
    #[must_use]
    pub fn is_over(&self) -> bool {
        self.outcome().is_some() || self.closed
    }

    /// Why the game ended without a result, once the session is gone.
    #[must_use]
    pub fn ended_text(&self) -> Option<String> {
        if !self.closed || self.outcome().is_some() {
            return None;
        }
        Some(if self.suspended {
            Notice::<G::Seat>::Suspended.to_string()
        } else if let Some(reason) = &self.end_reason {
            reason.clone()
        } else {
            "The game ended unexpectedly (connection lost?)".to_owned()
        })
    }

    /// Game time now: the latest state's, plus the time since it arrived unless paused.
    #[must_use]
    pub fn now(&self) -> Duration {
        self.clock_base.map_or(Duration::ZERO, |(at, since)| {
            if self.is_paused() {
                at
            } else {
                at.saturating_add(since.elapsed())
            }
        })
    }

    /// Time left until the next deadline, if any.
    #[must_use]
    pub fn time_left(&self) -> Option<Duration> {
        let deadline = self.status.as_ref()?.deadline?;
        Some(deadline.saturating_sub(self.now()))
    }

    /// The open request: its id and who asked.
    #[must_use]
    pub fn proposal(&self) -> Option<(u64, G::Seat)> {
        self.proposal.map(|(id, by, _)| (id, by))
    }

    /// The open request asked by someone else, waiting for this table's answer (`None` if
    /// the table plays no seat, so cannot answer).
    #[must_use]
    pub fn request(&self, table: &Table<G>) -> Option<u64>
    where
        G: NetGame,
    {
        if table.controlled().is_empty() {
            return None;
        }
        self.proposal()
            .filter(|(_, by)| !table.is_mine(*by))
            .map(|(id, _)| id)
    }

    /// Take the open request asked by someone else, to answer it.
    pub fn take_request(&mut self, table: &Table<G>) -> Option<u64>
    where
        G: NetGame,
    {
        let id = self.request(table)?;
        self.proposal = None;
        Some(id)
    }

    /// Show `message` like session news.
    pub fn show(&mut self, message: String) {
        self.message = Some(message);
    }

    /// Take the latest message (a refused action or session news).
    pub const fn take_message(&mut self) -> Option<String> {
        self.message.take()
    }
}

#[cfg(test)]
mod tests {
    use std::fmt;
    use std::time::Duration;

    use tabletop_core::{Ctx, Events, Game, Setup, Status};
    use tabletop_session::{Ask, Notice, SeatStatus, Update};

    use super::Model;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Never;

    impl fmt::Display for Never {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("never")
        }
    }

    impl std::error::Error for Never {}

    /// Just enough of a game to build updates: the view is the move count.
    #[derive(Debug, Clone)]
    struct Count;

    impl Game for Count {
        type Seat = u8;
        type Config = ();
        type Action = ();
        type Event = ();
        type View = u32;
        type Outcome = u8;
        type Error = Never;

        fn seats((): &()) -> Result<Vec<u8>, Never> {
            Ok(vec![0, 1])
        }

        fn new((): &(), _ctx: &mut Ctx<'_>) -> Result<Setup<Self>, Never> {
            Ok(Setup::quiet(Self))
        }

        fn status(&self) -> Status<u8, u8> {
            Status::Awaiting(vec![0])
        }

        fn apply(&mut self, _seat: u8, (): (), _ctx: &mut Ctx<'_>) -> Result<Events<Self>, Never> {
            Ok(Vec::new())
        }

        fn view(&self, _seat: u8) -> u32 {
            0
        }

        fn on_leave(&mut self, _seat: u8, _ctx: &mut Ctx<'_>) -> Events<Self> {
            Vec::new()
        }
    }

    fn state(seq: u64, your_turn: bool, outcome: Option<u8>, paused: bool) -> Update<Count> {
        Update::State {
            seq,
            epoch: 0,
            at: Duration::from_secs(1),
            view: u32::try_from(seq).unwrap_or_default(),
            events: Vec::new(),
            status: SeatStatus {
                your_turn,
                awaiting: Vec::new(),
                outcome,
                deadline: None,
                paused,
            },
        }
    }

    fn notice(model: &mut Model<Count>, notice: Notice<u8>) {
        model.apply(Update::Notice(notice), Some(0));
    }

    #[test]
    fn each_seat_keeps_its_own_view() {
        let mut model = Model::<Count>::default();
        model.apply(state(1, true, None, false), Some(0));
        model.apply(state(2, false, None, false), Some(1));
        model.apply(state(3, false, None, false), None);
        assert_eq!(model.view_of(0), Some(&1));
        assert_eq!(model.view_of(1), Some(&2));
        assert_eq!(model.view(), Some(&3));
        assert_eq!(model.view_of(2), None);
    }

    #[test]
    fn a_request_stays_open_until_it_is_settled() {
        let mut model = Model::<Count>::default();
        notice(
            &mut model,
            Notice::Proposed {
                id: 1,
                by: 1,
                ask: Ask::Pause,
            },
        );
        notice(&mut model, Notice::Resumed);
        notice(&mut model, Notice::Redone);
        notice(&mut model, Notice::Undone);
        notice(
            &mut model,
            Notice::Declined {
                id: 7,
                ask: Ask::Pause,
            },
        );
        assert_eq!(model.proposal(), Some((1, 1)));
        notice(&mut model, Notice::Paused);
        assert_eq!(model.proposal(), None, "the pause was agreed");

        notice(
            &mut model,
            Notice::Proposed {
                id: 2,
                by: 1,
                ask: Ask::Undo,
            },
        );
        notice(&mut model, Notice::Paused);
        assert_eq!(model.proposal(), Some((2, 1)));
        notice(
            &mut model,
            Notice::Withdrawn {
                id: 2,
                ask: Ask::Undo,
            },
        );
        assert_eq!(model.proposal(), None);

        notice(
            &mut model,
            Notice::Proposed {
                id: 3,
                by: 1,
                ask: Ask::Stop,
            },
        );
        notice(&mut model, Notice::Suspended);
        assert_eq!(model.proposal(), None);
        assert!(model.is_suspended());
    }

    #[test]
    fn only_a_played_seat_is_active() {
        let mut model = Model::<Count>::default();
        model.apply(state(1, true, None, false), None);
        assert_eq!(model.active(), None, "the watched seat is not played here");
        model.apply(state(2, true, None, false), Some(1));
        assert_eq!(model.active(), Some(1));
        model.apply(state(3, false, None, false), Some(1));
        assert_eq!(model.active(), None);
        model.apply(state(4, true, None, false), Some(0));
        model.apply(state(5, true, Some(0), false), Some(0));
        assert_eq!(model.active(), None, "the game is over");
    }

    #[test]
    fn an_older_state_does_not_turn_back_the_sequence() {
        let mut model = Model::<Count>::default();
        model.apply(state(5, false, None, false), Some(0));
        model.apply(state(3, false, None, false), Some(1));
        assert_eq!(model.seq(), 5);
    }

    #[test]
    fn time_stands_still_while_paused() {
        let mut model = Model::<Count>::default();
        model.apply(state(1, false, None, true), Some(0));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(model.now(), Duration::from_secs(1));
        model.apply(state(2, false, None, false), Some(0));
        std::thread::sleep(Duration::from_millis(20));
        assert!(model.now() > Duration::from_secs(1));
    }

    #[test]
    fn why_a_game_ended() {
        let mut model = Model::<Count>::default();
        assert_eq!(model.ended_text(), None, "still going");
        model.closed = true;
        assert!(
            model
                .ended_text()
                .is_some_and(|text| text.contains("unexpectedly"))
        );
        notice(&mut model, Notice::Suspended);
        assert_eq!(
            model.ended_text(),
            Some(Notice::<u8>::Suspended.to_string())
        );
        model.apply(state(1, false, Some(0), false), Some(0));
        assert_eq!(model.ended_text(), None, "it has a result");
    }
}
