//! Requests that need the other players' consent (takebacks, pauses, stopping).

use std::time::Instant;

use tabletop_core::Game;

use super::{Outcome, Runner};
use crate::{Ask, Notice};

/// A request waiting for answers.
pub(super) struct Proposal<G: Game> {
    pub(super) id: u64,
    pub(super) by: G::Seat,
    pub(super) ask: Ask,
    /// Seats yet to agree.
    pub(super) waiting: Vec<G::Seat>,
    /// The record's length when asked.
    pub(super) steps: usize,
    /// Declined if not answered by then.
    pub(super) until: Instant,
}

impl<G: Game> Runner<G> {
    /// `seat` asks for something.
    pub(super) fn propose(&mut self, seat: G::Seat, ask: Ask) -> Outcome<G> {
        if self.engine.has_left(seat) {
            return Outcome::Quiet;
        }
        match ask {
            Ask::Redo => {
                return match self.redo(Some(seat)) {
                    Ok(()) => Outcome::Changed,
                    Err(error) => Outcome::Rejected(seat, error),
                };
            }
            Ask::Resume if self.clock.paused => return self.unpause(),
            Ask::Resume => return Outcome::Quiet,
            Ask::Pause if self.clock.paused => return Outcome::Quiet,
            Ask::Undo if !self.takebacks => {
                return Outcome::Rejected(seat, "takebacks are off in this game".to_owned());
            }
            Ask::Undo => {
                if let Err(error) = self.engine.undo_point(&[seat]) {
                    return Outcome::Rejected(seat, error.to_string());
                }
            }
            Ask::Pause | Ask::Stop => {}
        }
        if self
            .cooldowns
            .get(&seat)
            .is_some_and(|until| Instant::now() < *until)
        {
            return Outcome::Rejected(
                seat,
                "your last request was turned down; wait a little before asking again".to_owned(),
            );
        }
        if self.proposal.is_some() {
            return Outcome::Rejected(seat, "another request is waiting for an answer".to_owned());
        }
        let waiting: Vec<G::Seat> = self
            .engine
            .seats()
            .iter()
            .copied()
            .filter(|other| *other != seat && !self.engine.has_left(*other))
            .collect();
        if waiting.is_empty() {
            return self.carry_out(seat, ask);
        }
        self.next_id += 1;
        let id = self.next_id;
        self.proposal = Some(Proposal {
            id,
            by: seat,
            ask,
            waiting,
            steps: self.engine.replay().steps().len(),
            until: Instant::now() + self.answer_time,
        });
        self.notify(&Notice::Proposed { id, by: seat, ask });
        Outcome::Quiet
    }

    /// `seat` answers request `id`.
    pub(super) fn answer(&mut self, seat: G::Seat, id: u64, accept: bool) -> Outcome<G> {
        let Some(proposal) = self
            .proposal
            .as_mut()
            .filter(|proposal| proposal.id == id && proposal.waiting.contains(&seat))
        else {
            return Outcome::Quiet;
        };
        if !accept {
            let (id, by, ask) = (proposal.id, proposal.by, proposal.ask);
            self.proposal = None;
            self.cool_down(by);
            self.notify(&Notice::Declined { id, ask });
            return Outcome::Quiet;
        }
        self.excuse(seat).unwrap_or(Outcome::Quiet)
    }

    /// `seat` no longer needs to agree (it did, or it left): carry the request out once
    /// nobody else needs to.
    pub(super) fn excuse(&mut self, seat: G::Seat) -> Option<Outcome<G>> {
        let proposal = self.proposal.as_mut()?;
        proposal.waiting.retain(|other| *other != seat);
        if !proposal.waiting.is_empty() {
            return None;
        }
        let (id, by, ask) = (proposal.id, proposal.by, proposal.ask);
        self.proposal = None;
        if self.engine.is_finished() {
            // Nothing to pause, take back or save any more.
            self.notify(&Notice::Withdrawn { id, ask });
            return Some(Outcome::Quiet);
        }
        Some(self.carry_out(by, ask))
    }

    /// Do what everyone agreed to.
    pub(super) fn carry_out(&mut self, by: G::Seat, ask: Ask) -> Outcome<G> {
        match ask {
            Ask::Undo => match self.undo(&[by], Some(by)) {
                Ok(()) => Outcome::Changed,
                Err(error) => Outcome::Rejected(by, error),
            },
            Ask::Pause if !self.clock.paused => self.pause(),
            Ask::Stop => {
                self.notify(&Notice::Suspended);
                // Save the game as it is now, time included.
                self.recorded = None;
                Outcome::Stop
            }
            Ask::Pause | Ask::Redo | Ask::Resume => Outcome::Quiet,
        }
    }

    /// `seat`'s request was declined: it may not ask again for a while.
    pub(super) fn cool_down(&mut self, seat: G::Seat) {
        if let Some(until) = Instant::now().checked_add(self.request_cooldown) {
            self.cooldowns.insert(seat, until);
        }
    }

    /// Drop a request that ran out of time or whose game moved on.
    pub(super) fn lapse(&mut self) {
        let Some(proposal) = &self.proposal else {
            return;
        };
        let notice = if Instant::now() >= proposal.until {
            let by = proposal.by;
            let notice = Notice::Declined {
                id: proposal.id,
                ask: proposal.ask,
            };
            self.cool_down(by);
            notice
        } else if proposal.ask == Ask::Undo && self.engine.replay().steps().len() != proposal.steps
        {
            Notice::Withdrawn {
                id: proposal.id,
                ask: proposal.ask,
            }
        } else {
            return;
        };
        self.proposal = None;
        self.notify(&notice);
    }
}
