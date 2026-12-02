//! Conformance checks any [`Game`] can run in its tests.
//!
//! - [`random_play`] plays many random games on the [`Engine`](tabletop_core::Engine): every
//!   action a view offers must be accepted, timers fire, players leave, and each game's replay
//!   must rebuild the same state for every seat. [`random_play_saved`] also writes each
//!   replay as JSON and reads it back first, as saving and loading a game does.
//! - [`network_play`] plays random games with every seat on a loopback network client: slow
//!   players, dropped connections that reconnect, and either update encoding. Every client
//!   must end with the host's final view of its seat.
//!
//! Both take the game's way of listing the actions a view offers: [`legal`] for views that
//! implement [`LegalActions`], or [`walked`] for views that implement [`ActionTree`] (which
//! also checks that front ends can build every action one choice at a time).

use std::fmt::Debug;

use tabletop_core::choice::{ActionTree, Choice, ChoicePath, Picked, all_actions};
use tabletop_core::{Game, LegalActions};

mod local;
mod network;

pub use local::{Plan, random_play, random_play_saved};
pub use network::{NetPlan, network_play};

/// Lists the actions a view offers its seat.
pub type Offered<G> = fn(&<G as Game>::View) -> Vec<<G as Game>::Action>;

/// A broken rule, with enough context to reproduce it (the seed of the failing game).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Failure(pub String);

/// What a run covered, to check that it exercised what it should.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// Games played.
    pub games: u64,
    /// Games that reached an outcome.
    pub finished: u64,
    /// Actions accepted.
    pub actions: u64,
    /// Steps where a timer fired.
    pub timeouts: u64,
    /// Players who left.
    pub leaves: u64,
    /// Connections dropped on purpose (network play).
    pub interrupts: u64,
}

/// The actions of a view that implements [`LegalActions`].
pub fn legal<G>(view: &G::View) -> Vec<G::Action>
where
    G: Game,
    G::View: LegalActions<Action = G::Action>,
{
    view.legal_actions()
}

/// The actions of a view that implements [`ActionTree`], found by walking the tree with a
/// [`ChoicePath`] the way a front end does (picking options by index, one level at a time).
///
/// The walk must find exactly the actions of [`all_actions`], in the same order; if not, it
/// returns an empty list (so a random game fails on a seat that is awaited but offered
/// nothing) — use [`check_tree`] to see why.
pub fn walked<G>(view: &G::View) -> Vec<G::Action>
where
    G: Game,
    G::View: ActionTree<Action = G::Action>,
    G::Action: PartialEq + Debug,
{
    check_tree(view).unwrap_or_default()
}

/// Walk `tree` with a [`ChoicePath`] and compare the actions found with [`all_actions`].
///
/// # Errors
///
/// Returns a [`Failure`] if they differ, a level has no options, or the path misbehaves.
pub fn check_tree<T>(tree: &T) -> Result<Vec<T::Action>, Failure>
where
    T: ActionTree,
    T::Action: PartialEq + Debug,
{
    let mut found = Vec::new();
    walk(tree, &mut ChoicePath::new(), &mut found)?;
    let listed = all_actions(tree);
    if found == listed {
        Ok(found)
    } else {
        Err(Failure(format!(
            "walking the action tree found {found:?}, but all_actions lists {listed:?}"
        )))
    }
}

fn walk<T>(
    tree: &T,
    path: &mut ChoicePath<T::Step>,
    found: &mut Vec<T::Action>,
) -> Result<(), Failure>
where
    T: ActionTree,
    T::Action: PartialEq + Debug,
{
    let options = path.options(tree);
    if options.is_empty() && !path.steps().is_empty() {
        return Err(Failure(format!(
            "the action tree has no options after {:?}",
            path.steps()
        )));
    }
    for (index, option) in options.into_iter().enumerate() {
        let before = path.clone();
        match (path.pick(tree, index), option) {
            (Some(Picked::Action(action)), Choice::Done(_, expected)) if action == expected => {
                found.push(action);
                // Picking an action returns to the first level; go back to where we were.
                *path = before;
            }
            (Some(Picked::Deeper), Choice::More(_)) => {
                walk(tree, path, found)?;
                path.back();
            }
            (picked, option) => {
                return Err(Failure(format!(
                    "picking option {index} after {:?} gave {picked:?}, expected {option:?}",
                    before.steps(),
                )));
            }
        }
    }
    Ok(())
}
